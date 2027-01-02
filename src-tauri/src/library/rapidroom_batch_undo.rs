//! Library undo for edits written to many photos at once (#888): paste, reset, auto tools, Styles.
//!
//! The Library's undo step holds only a batch id. While a command runs `in_batch`, every sidecar
//! write notes the photo's edits from before the batch and a hash of what the batch wrote. Undo and
//! redo swap the two sides, and leave a photo alone when its edits are no longer the noted ones.
//!
//! Masks can take megabytes per photo (#941), so the other side's large parts are only kept when the
//! photo's own file lacks them, and once for all photos. Above the limit they are not kept at all:
//! undo then reads them from the photo's saved History.
//!
//! An import of Lightroom settings (#1184) can also change stars, flag, label and keywords. Those are
//! noted only for a write inside `in_import`, and go back on their own (`rapidroom_batch_values`).

use crate::adjustments::lens_correction::{LENS_NO_ZOOM_OUT_KEY, corrects_distortion};
use crate::app::settings::{AppSettings, load_settings};
use crate::app::state::AppState;
use crate::library::file_ops::write_file_atomic_unmerged;
use crate::library::listing::enqueue_metadata;
use crate::library::rapidroom_arrived_saves::note_newer;
use crate::library::rapidroom_batch_values::{ValueSwap, Values};
use crate::library::rapidroom_history::{emit_warning, read_history, step_history_locked};
use crate::library::rapidroom_write_batch::{spawn_write_batch, thumbnails_after_batch};
use crate::library::sidecars::{
    BatchSidecarFailure, apply_raw_defaults_and_resolve_auto_lens, ensure_online,
    parse_virtual_path,
};
use crate::library::thumbnails::add_to_thumbnail_queue;
use crate::metadata::history::{Blobs, has_changes, head, resolve, stash};
use crate::metadata::rapidroom_sidecar::keep_old_lens_scale;
use crate::metadata::sidecar::{
    ImageMetadata, lock_sidecar, note_rapidroom_sidecar_written, sidecar_document,
};
use rayon::prelude::*;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, Weak};
use tauri::{AppHandle, Manager};

/// Only the small parts of the newest batch can take more, about 1.5 KB per photo.
const MAX_BYTES: usize = 256 * 1024 * 1024;

/// A write that leaves a photo as the batch left it, or as it was before it (`undone`).
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
pub struct BatchMark {
    id: u64,
    undone: bool,
}

/// Compressed JSON; `held` is the sum of all that is kept.
struct Packed {
    bytes: Vec<u8>,
    held: Arc<AtomicUsize>,
}

impl Drop for Packed {
    fn drop(&mut self) {
        self.held.fetch_sub(self.bytes.len(), Relaxed);
    }
}

fn pack(value: &impl Serialize) -> Vec<u8> {
    let json = serde_json::to_vec(value).unwrap_or_default();
    zstd::encode_all(&json[..], 1).unwrap_or_default()
}

fn unpack<T: DeserializeOwned>(packed: &Packed) -> Option<T> {
    serde_json::from_slice(&zstd::decode_all(&packed.bytes[..]).ok()?).ok()
}

/// One side of a batch, without the large parts that the photo's file holds.
#[derive(Clone)]
struct Side {
    small: Arc<Packed>,
    hashes: [String; 2],
    parts: Vec<String>,
    kept: BTreeMap<String, Arc<Packed>>,
}

impl Side {
    /// The parts that the file no longer holds after a write.
    fn lost<'a>(&self, before: &'a Blobs, after: &Blobs) -> Vec<(String, &'a Value)> {
        let lost = self
            .parts
            .iter()
            .filter(|part| !self.kept.contains_key(*part) && !after.contains_key(*part));
        lost.filter_map(|part| Some((part.clone(), before.get(part)?)))
            .collect()
    }

    /// `None` when a large part is neither kept nor in the file or its saved History.
    fn edits(&self, in_file: &Blobs, sidecar: &Path) -> Option<Edits> {
        let small: Edits = unpack(&self.small)?;
        let mut parts = Blobs::new();
        for part in &self.parts {
            let value = match self.kept.get(part) {
                Some(kept) => unpack(kept),
                None => in_file.get(part).cloned(),
            };
            parts.extend(value.map(|value| (part.clone(), value)));
        }
        let whole = |parts: &Blobs| {
            let mut edits = small.clone();
            edits.iter_mut().for_each(|value| resolve(value, parts));
            (hashes(&edits) == self.hashes).then_some(edits)
        };
        whole(&parts).or_else(|| {
            for step in read_history(sidecar).history?.steps {
                parts.append(&mut split([step.adjustments, Value::Null]).1);
            }
            whole(&parts)
        })
    }
}

#[derive(Clone)]
struct Photo {
    /// The edits an undo (or, once undone, a redo) puts back.
    other: Side,
    /// Hashes of the edits the photo should have now.
    written: [String; 2],
    undone: bool,
    /// False when an import changed only `values`.
    has_edits: bool,
    values: Option<ValueSwap>,
    /// False when the batch only spelled out the defaults of an unedited photo.
    is_visible: bool,
}

impl Photo {
    fn needs(&self, undo: bool) -> bool {
        let values = self.values.as_ref();
        (self.has_edits && self.undone != undo) || values.is_some_and(|v| v.undone != undo)
    }
}

#[derive(Default)]
struct Batches {
    kept: BTreeMap<u64, BTreeMap<String, Photo>>,
    newest_dropped: u64,
    /// Batches with parts that were too large to keep.
    too_large: BTreeSet<u64>,
    held: Arc<AtomicUsize>,
    parts: HashMap<String, Weak<Packed>>,
    /// The photos of the batches, by sidecar.
    paths: HashMap<PathBuf, String>,
}

static BATCHES: LazyLock<Mutex<Batches>> = LazyLock::new(Default::default);

fn batches() -> MutexGuard<'static, Batches> {
    BATCHES.lock().unwrap_or_else(|e| e.into_inner())
}

impl Batches {
    /// Drops batches older than `id` until `bytes` more fit.
    fn make_room(&mut self, id: u64, bytes: usize, max_bytes: usize) -> bool {
        while self.held.load(Relaxed) + bytes > max_bytes {
            let Some(oldest) = self.kept.first_entry().filter(|oldest| *oldest.key() < id) else {
                return false;
            };
            self.newest_dropped = *oldest.key();
            oldest.remove();
        }
        true
    }

    fn hold(&self, bytes: Vec<u8>) -> Arc<Packed> {
        self.held.fetch_add(bytes.len(), Relaxed);
        let held = self.held.clone();
        Arc::new(Packed { bytes, held })
    }

    fn keep(&mut self, id: u64, side: NewSide, max_bytes: usize) -> Side {
        self.make_room(id, side.small.len(), max_bytes);
        Side {
            small: self.hold(side.small),
            hashes: side.hashes,
            parts: side.parts,
            kept: self.hold_parts(id, side.lost, max_bytes),
        }
    }

    /// Any write of the photo's file: the batches keep the parts that it takes out.
    fn keep_lost(&mut self, path: &str, before: &Blobs, after: &Blobs) {
        let ids: Vec<u64> = self.kept.keys().rev().copied().collect();
        for id in ids {
            let photo = self.kept.get(&id).and_then(|photos| photos.get(path));
            let lost = photo.map_or(vec![], |photo| photo.other.lost(before, after));
            // Mostly shared already with the batch that this write belongs to.
            let lost = lost.into_iter().map(|(part, value)| {
                let is_shared = self.parts.get(&part).is_some_and(|p| p.strong_count() > 0);
                (part, if is_shared { vec![] } else { pack(value) })
            });
            let lost = self.hold_parts(id, lost.collect(), MAX_BYTES);
            if let Some(photo) = self.kept.get_mut(&id).and_then(|p| p.get_mut(path)) {
                photo.other.kept.extend(lost);
            }
        }
    }

    /// The photo of a sidecar when a batch counts on parts in that file.
    fn path_of(&self, sidecar: &Path) -> Option<String> {
        let path = self.paths.get(sidecar)?;
        let mut photos = self.kept.values().filter_map(|photos| photos.get(path));
        photos
            .any(|photo| photo.other.kept.len() < photo.other.parts.len())
            .then(|| path.clone())
    }

    /// Keeps what fits; many photos can share a part.
    fn hold_parts(
        &mut self,
        id: u64,
        parts: Vec<(String, Vec<u8>)>,
        max_bytes: usize,
    ) -> BTreeMap<String, Arc<Packed>> {
        let mut kept = BTreeMap::new();
        for (part, bytes) in parts {
            let shared = self.parts.get(&part).and_then(Weak::upgrade);
            if shared.is_none() && !self.make_room(id, bytes.len(), max_bytes) {
                self.too_large.insert(id);
                continue;
            }
            let held = shared.unwrap_or_else(|| self.hold(bytes));
            self.parts.insert(part.clone(), Arc::downgrade(&held));
            kept.insert(part, held);
        }
        kept
    }
}

type Edits = [Value; 2];

fn edits_of(document: &Value) -> Edits {
    ["adjustments", "appliedPreset"].map(|key| document.get(key).cloned().unwrap_or(Value::Null))
}

fn hashes(edits: &Edits) -> [String; 2] {
    [edit_hash(&edits[0]), head(&edits[1])]
}

/// `head` leaves the lens framing out, so that the saved History of older edits still fits. Here
/// a change of it is an edit like any other.
fn edit_hash(adjustments: &Value) -> String {
    let mut hash = head(adjustments);
    if corrects_distortion(adjustments) && adjustments[LENS_NO_ZOOM_OUT_KEY] == true {
        hash.push_str("-no-zoom-out");
    }
    hash
}

struct NewSide {
    small: Vec<u8>,
    hashes: [String; 2],
    parts: Vec<String>,
    lost: Vec<(String, Vec<u8>)>,
}

impl NewSide {
    /// `in_file` are the large parts of what the photo's file holds.
    fn new(edits: Edits, in_file: &Blobs) -> Self {
        let hashes = hashes(&edits);
        let (small, parts) = split(edits);
        let lost = parts
            .iter()
            .filter(|(part, _)| !in_file.contains_key(*part));
        Self {
            small: pack(&small),
            hashes,
            lost: lost
                .map(|(part, value)| (part.clone(), pack(value)))
                .collect(),
            parts: parts.into_keys().collect(),
        }
    }
}

/// Takes the large parts out.
fn split(mut edits: Edits) -> (Edits, Blobs) {
    let mut parts = Blobs::new();
    for value in &mut edits {
        // The whole is never the same on both sides.
        match value {
            Value::Object(fields) => fields.values_mut().for_each(|v| stash(v, &mut parts)),
            other => stash(other, &mut parts),
        }
    }
    (edits, parts)
}

#[derive(Clone)]
struct Writing {
    path: String,
    marks: Vec<BatchMark>,
    is_import: bool,
}

thread_local! {
    static WRITING: RefCell<Option<Writing>> = const { RefCell::new(None) };
}

/// Runs a write to `path` as part of the batches in `marks`.
pub(crate) fn in_batch<R>(marks: &[BatchMark], path: &str, write: impl FnOnce() -> R) -> R {
    run_noted(marks, path, false, write)
}

/// The same for an import, which can also change stars, flag, label and keywords.
pub(crate) fn in_import<R>(marks: &[BatchMark], path: &str, write: impl FnOnce() -> R) -> R {
    run_noted(marks, path, true, write)
}

fn run_noted<R>(marks: &[BatchMark], path: &str, is_import: bool, write: impl FnOnce() -> R) -> R {
    let writing = (!marks.is_empty()).then(|| Writing {
        path: path.to_string(),
        marks: marks.to_vec(),
        is_import,
    });
    let outer = WRITING.replace(writing);
    let result = write();
    WRITING.set(outer);
    result
}

struct Noting<'a> {
    sidecar: &'a Path,
    path: String,
    marks: Vec<BatchMark>,
    before: Edits,
    /// Only for an import.
    values_before: Option<Values>,
    after: Option<Value>,
}

/// Notes the write when dropped. Empty when no batch needs that.
pub(crate) struct NotedWrite<'a>(Option<Noting<'a>>);

impl NotedWrite<'_> {
    /// What the file holds now. Without it the note reads the file again, and is lost if that fails.
    pub(crate) fn wrote(&mut self, bytes: &[u8]) {
        if let Some(noting) = &mut self.0 {
            noting.after = serde_json::from_slice(bytes).ok();
            noting.after.iter_mut().for_each(keep_old_lens_scale);
        }
    }
}

/// Called by the sidecar writers right after taking the lock. An error when the edits that the write
/// replaces can't be read: it must not go on then, as nothing could bring them back (#1193).
pub(crate) fn note_write(sidecar: &Path) -> std::io::Result<NotedWrite<'_>> {
    note_newer(sidecar, None)?;
    note_batch_write(sidecar)
}

/// The same for Auto, which tells the commands before it itself.
pub(crate) fn note_batch_write(sidecar: &Path) -> std::io::Result<NotedWrite<'_>> {
    let writing = WRITING
        .with_borrow(Clone::clone)
        .filter(|writing| parse_virtual_path(&writing.path).1 == sidecar)
        .or_else(|| {
            Some(Writing {
                path: batches().path_of(sidecar)?,
                marks: Vec::new(),
                is_import: false,
            })
        });
    let Some(writing) = writing else {
        return Ok(NotedWrite(None));
    };
    let document = sidecar_document(sidecar)?;
    Ok(NotedWrite(Some(Noting {
        sidecar,
        path: writing.path,
        marks: writing.marks,
        before: edits_of(&document),
        values_before: writing.is_import.then(|| Values::of(&document)),
        after: None,
    })))
}

impl Drop for Noting<'_> {
    fn drop(&mut self) {
        let after = self.after.take();
        let Some(document) = after.or_else(|| sidecar_document(self.sidecar).ok()) else {
            return;
        };
        let after = edits_of(&document);
        let has_edits = self.before != after;
        let values = self.values_before.take().map(|other| ValueSwap {
            other,
            written: Values::of(&document),
            undone: false,
        });
        let values = values.filter(ValueSwap::is_change);
        // Also a write that failed: what the photo holds then may be a later edit.
        if !has_edits && values.is_none() {
            return;
        }
        let is_visible = self.before[1] != after[1]
            || has_changes(
                &parse_virtual_path(&self.path).0,
                &self.before[0],
                &after[0],
            );
        let written = hashes(&after);
        let after = split(after).1;
        let before = std::mem::take(&mut self.before);
        // The sidecar's lock is held: no other write of this photo comes in between.
        for BatchMark { id, undone } in self.marks.drain(..) {
            let is_noted = |batches: &Batches| {
                let photos = batches.kept.get(&id);
                photos.is_some_and(|photos| photos.contains_key(&self.path))
            };
            let other =
                (!undone && !is_noted(&batches())).then(|| NewSide::new(before.clone(), &after));
            let mut batches = batches();
            if id <= batches.newest_dropped {
                continue;
            }
            if let Some(other) = other {
                let photo = Photo {
                    other: batches.keep(id, other, MAX_BYTES),
                    written: written.clone(),
                    undone: false,
                    has_edits,
                    is_visible: is_visible || values.is_some(),
                    values: values.clone(),
                };
                let sidecar = self.sidecar.to_path_buf();
                batches.paths.insert(sidecar, self.path.clone());
                let photos = batches.kept.entry(id).or_default();
                photos.insert(self.path.clone(), photo);
            } else if let Some(photo) = batches
                .kept
                .get_mut(&id)
                .and_then(|p| p.get_mut(&self.path))
                && photo.undone == undone
            {
                photo.written = written.clone();
                photo.has_edits |= has_edits;
                photo.is_visible |= is_visible || values.is_some();
                if let Some(values) = values.clone() {
                    let first = photo.values.get_or_insert_with(|| values.clone());
                    first.written = values.written;
                }
            }
        }
        batches().keep_lost(&self.path, &split(before).1, &after);
    }
}

/// The batches that left the photo's saved edits as they are now, for the Editor that loads them.
pub(crate) fn marks_of(path: &str) -> Vec<BatchMark> {
    let noted: Vec<_> = batches()
        .kept
        .iter()
        .filter_map(|(&id, photos)| {
            let photo = photos.get(path).filter(|photo| photo.has_edits)?;
            let undone = photo.undone;
            Some((BatchMark { id, undone }, photo.written.clone()))
        })
        .collect();
    if noted.is_empty() {
        return Vec::new();
    }
    // Read without the lock: on a hanging share it would stop every other batch.
    let Ok(document) = sidecar_document(&parse_virtual_path(path).1) else {
        return Vec::new();
    };
    let saved = hashes(&edits_of(&document));
    let current = noted.into_iter().filter(|(_, written)| *written == saved);
    current.map(|(mark, _)| mark).collect()
}

/// A background AI result finished what the batch asked for; it is not an edit of the user.
pub(crate) fn follow_ai_result(path: &str, before: &Value, after: &Value) {
    let mut batches = batches();
    for photo in batches.kept.values_mut().filter_map(|p| p.get_mut(path)) {
        if photo.written[0] == edit_hash(before) {
            photo.written[0] = edit_hash(after);
        }
    }
}

/// The earlier edits stay with their photos when these get other names, also when two swap theirs.
/// The edits of a photo that had a name before and is elsewhere now move to the name that became
/// free, so that they don't get mixed up, and come back when the rename is undone.
pub(crate) fn follow_rename(renamed: &HashMap<String, String>) {
    let origins: HashMap<&str, &str> = renamed
        .iter()
        .map(|(from, to)| (to.as_str(), from.as_str()))
        .collect();
    let follow = |path: String| {
        if let Some(to) = renamed.get(&path) {
            return to.clone();
        }
        let mut free = path.as_str();
        while let Some(from) = origins.get(free) {
            free = from;
        }
        free.to_string()
    };
    let mut batches = batches();
    for photos in batches.kept.values_mut() {
        *photos = std::mem::take(photos)
            .into_iter()
            .map(|(path, photo)| (follow(path), photo))
            .collect();
    }
    let paths = batches.kept.values().flat_map(BTreeMap::keys);
    batches.paths = paths
        .map(|path| (parse_virtual_path(path).1, path.clone()))
        .collect();
}

/// The same for moves, and for folders that get another name or place. What a batch knows about the
/// new place goes to the old one meanwhile, so that the way back brings everything back.
pub(crate) fn follow_moves(moved: &[(PathBuf, PathBuf)]) {
    let there: HashMap<&Path, &Path> = moved.iter().map(|(a, b)| (&**a, &**b)).collect();
    let back: HashMap<&Path, &Path> = moved.iter().map(|(a, b)| (&**b, &**a)).collect();
    let place = |path: &str, moved: &HashMap<&Path, &Path>| {
        let (file, copy) = path.split_once("?vc=").unwrap_or((path, ""));
        let part = Path::new(file)
            .ancestors()
            .find(|part| moved.contains_key(part))?;
        let rest = Path::new(file).strip_prefix(part).ok()?;
        let mut to = moved[part].to_path_buf();
        // Joining an empty path would add a separator.
        if !rest.as_os_str().is_empty() {
            to.push(rest);
        }
        let mark = if copy.is_empty() { "" } else { "?vc=" };
        Some(format!("{}{mark}{copy}", to.display()))
    };
    let renamed: HashMap<String, String> = {
        let batches = batches();
        let paths = batches.kept.values().flat_map(BTreeMap::keys);
        let renamed = paths.filter_map(|path| match place(path, &there) {
            Some(to) => Some((path.clone(), to)),
            None => Some((place(path, &back)?, path.clone())),
        });
        renamed.collect()
    };
    if !renamed.is_empty() {
        follow_rename(&renamed);
    }
}

struct SwappedEdits {
    before: Value,
    after: Value,
    warning: Option<String>,
}

struct Swapped {
    /// `None` when only stars, flag, label or keywords went back.
    edits: Option<SwappedEdits>,
    has_values: bool,
}

struct Outcome {
    /// `None` also when the Editor's own undo was here first.
    swapped: Option<Swapped>,
    /// Edited, moved or deleted after a batch that visibly changed it.
    is_skipped: bool,
}

/// Takes the photo through `ids` in their order, with one write.
fn swap_photo(
    ids: &[u64],
    path: &str,
    undo: bool,
    settings: &AppSettings,
) -> Result<Outcome, String> {
    let (source, sidecar) = parse_virtual_path(path);
    ensure_online(&[path.to_string()])?;
    // Without a photo or virtual copy, a write here would bring back a lone sidecar.
    let is_there = source.is_file() || crate::integrations::immich::is_placeholder(&source);
    if !is_there || (path.contains("?vc=") && !sidecar.exists()) {
        let batches = batches();
        let is_skipped = ids.iter().any(|id| {
            let photo = batches.kept.get(id).and_then(|photos| photos.get(path));
            photo.is_some_and(|photo| photo.needs(undo) && photo.is_visible)
        });
        return Ok(Outcome {
            swapped: None,
            is_skipped,
        });
    }
    let _guard = lock_sidecar(&sidecar).map_err(|e| e.to_string())?;
    note_newer(&sidecar, None).map_err(|e| e.to_string())?;
    let mut document = sidecar_document(&sidecar).map_err(|e| e.to_string())?;
    let current = edits_of(&document);
    let mut next = current.clone();
    let mut is_skipped = false;
    let mut steps = Vec::new();
    let mut value_steps = Vec::new();
    let mut in_file = split(current.clone()).1;
    for id in ids {
        let photo = batches().kept.get(id).and_then(|p| p.get(path)).cloned();
        let Some(mut photo) = photo.filter(|photo| photo.needs(undo)) else {
            continue;
        };
        let values = photo.values.take().filter(|values| values.undone != undo);
        let mut has_later_edit = false;
        if !photo.has_edits || photo.undone == undo {
            // Only the values are left to change.
        } else if photo.written == hashes(&next) {
            let other = photo.other.edits(&in_file, &sidecar).ok_or(
                "The other edits of this photo were too large to keep, and its History does not have them",
            )?;
            in_file = split(other.clone()).1;
            let left = NewSide::new(std::mem::replace(&mut next, other), &in_file);
            steps.push((*id, left, photo.other.hashes));
        } else if photo.other.hashes != hashes(&next) {
            is_skipped |= photo.is_visible;
            has_later_edit = true;
        }
        // A photo that was edited since stays as it is, as a whole.
        if let Some(mut values) = values.filter(|_| !has_later_edit) {
            let is_changed = values.swap(undo, &mut document);
            value_steps.push((*id, values, is_changed));
        }
    }
    let has_values = value_steps.iter().any(|(_, _, is_changed)| *is_changed);
    let keep_values = || {
        for (id, values, _) in value_steps {
            let mut batches = batches();
            if let Some(photo) = batches.kept.get_mut(&id).and_then(|p| p.get_mut(path)) {
                photo.values = Some(values);
            }
        }
    };
    if steps.is_empty() && !has_values {
        keep_values();
        return Ok(Outcome {
            swapped: None,
            is_skipped,
        });
    }
    let fields = document.as_object_mut().ok_or("Invalid photo metadata")?;
    if !steps.is_empty() {
        fields.insert("adjustments".into(), next[0].clone());
    }
    if next[1] != current[1] {
        fields.insert("appliedPreset".into(), next[1].clone());
    }
    let metadata: ImageMetadata =
        serde_json::from_value(document.clone()).map_err(|e| e.to_string())?;
    let bytes = serde_json::to_vec_pretty(&document).map_err(|e| e.to_string())?;
    write_file_atomic_unmerged(&sidecar, &bytes).map_err(|e| e.to_string())?;
    note_rapidroom_sidecar_written(&sidecar, &metadata);
    keep_values();
    let has_edits = !steps.is_empty();
    for (id, left, written) in steps {
        let mut batches = batches();
        // The other batches of this swap must stay.
        let other = batches.keep(ids.iter().copied().fold(id, u64::min), left, MAX_BYTES);
        if let Some(photo) = batches.kept.get_mut(&id).and_then(|p| p.get_mut(path)) {
            photo.other = other;
            photo.written = written;
            photo.undone = undo;
        }
    }
    batches().keep_lost(path, &split(current.clone()).1, &in_file);

    // As the batch commands and the Editor resolve them.
    let shown = |adjustments: &Value| {
        let mut metadata = metadata.clone();
        metadata.adjustments = adjustments.clone();
        let lens_db = crate::adjustments::lens_correction::database();
        apply_raw_defaults_and_resolve_auto_lens(
            &mut metadata,
            &source,
            &sidecar,
            settings,
            lens_db,
        );
        match metadata.adjustments {
            Value::Null => crate::render::adjustment_utils::default_adjustments(&source),
            resolved => resolved,
        }
    };
    let edits = has_edits.then(|| {
        let (before, after) = (shown(&current[0]), shown(&next[0]));
        let warning = step_history_locked(&sidecar, &source, &before, &after, undo).err();
        let [before, _] = current;
        let [after, _] = next;
        SwappedEdits {
            before,
            after,
            warning,
        }
    });
    if settings.enable_xmp_sync.unwrap_or(false) {
        let create = settings.create_xmp_if_missing.unwrap_or(false);
        crate::metadata::xmp::sync_metadata_to_xmp(&source, &sidecar, &metadata, create);
    }
    Ok(Outcome {
        swapped: Some(Swapped { edits, has_values }),
        is_skipped,
    })
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SwapReport {
    restored: Vec<String>,
    /// How many others only got their stars, flag, label or keywords back.
    values_only: usize,
    skipped: usize,
    failed: Vec<BatchSidecarFailure>,
}

/// `None` when earlier edits were dropped to save memory.
fn swap_photos(
    ids: &[u64],
    undo: bool,
    settings: &AppSettings,
    swapped: impl Fn(&str, Swapped) + Sync,
) -> Option<SwapReport> {
    let (paths, is_dropped) = {
        let batches = batches();
        let kept = ids.iter().filter_map(|id| batches.kept.get(id));
        let paths: BTreeSet<String> = kept
            .flatten()
            .filter(|(_, photo)| photo.needs(undo))
            .map(|(path, _)| path.clone())
            .collect();
        let is_dropped = ids.iter().any(|id| !batches.kept.contains_key(id));
        (paths, is_dropped)
    };
    let report = Mutex::new(SwapReport::default());
    paths.par_iter().for_each(|path| {
        let result = swap_photo(ids, path, undo, settings);
        let mut report = report.lock().unwrap();
        match result {
            Ok(outcome) => {
                report.skipped += usize::from(outcome.is_skipped);
                if let Some(photo) = outcome.swapped {
                    if photo.edits.is_some() {
                        report.restored.push(path.clone());
                    } else {
                        report.values_only += 1;
                    }
                    drop(report);
                    swapped(path, photo);
                }
            }
            Err(error) => report.failed.push(BatchSidecarFailure {
                path: path.clone(),
                error,
            }),
        }
    });
    (!is_dropped).then(|| report.into_inner().unwrap())
}

/// Restored photos, those of them with only values, skipped photos and failures.
#[cfg(test)]
pub(crate) fn swap_in_test(id: u64, undo: bool, settings: &AppSettings) -> [usize; 4] {
    let report = swap_photos(&[id], undo, settings, |_, _| {}).unwrap();
    let values_only = report.values_only;
    [
        report.restored.len(),
        values_only,
        report.skipped,
        report.failed.len(),
    ]
}

#[cfg(test)]
pub(crate) fn mark_in_test(id: u64) -> [BatchMark; 1] {
    [BatchMark { id, undone: false }]
}

#[derive(Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct BatchCount {
    /// How many photos the batch visibly changed.
    pub(crate) count: usize,
    /// Undo needs the photos' saved History.
    is_too_large: bool,
}

/// Called once a batch is done.
#[tauri::command(async)]
pub(crate) fn count_batch_edits(id: u64) -> BatchCount {
    let mut batches = batches();
    batches.parts.retain(|_, part| part.strong_count() > 0);
    let photos = batches.kept.get(&id).into_iter().flat_map(BTreeMap::values);
    BatchCount {
        count: photos.filter(|photo| photo.is_visible).count(),
        is_too_large: batches.too_large.contains(&id),
    }
}

/// Undoes or redoes the batches in the order of `ids`.
#[tauri::command]
pub(crate) async fn swap_batch_edits(
    ids: Vec<u64>,
    undo: bool,
    app_handle: AppHandle,
) -> Result<Option<SwapReport>, String> {
    let paths: Vec<String> = {
        let batches = batches();
        let kept = ids.iter().filter_map(|id| batches.kept.get(id));
        kept.flat_map(|photos| photos.keys().cloned()).collect()
    };
    spawn_write_batch(paths, move || {
        use crate::ai::jobs;
        let settings = load_settings(app_handle.clone()).unwrap_or_default();
        let thumbnails = Mutex::new(thumbnails_after_batch(&app_handle, &settings));
        let ai_work = Mutex::new((Vec::new(), Vec::new()));
        let since = crate::library::rapidroom_moved_photos::now();
        let report = swap_photos(&ids, undo, &settings, |path, photo| {
            if photo.has_values {
                let (source, sidecar) = parse_virtual_path(path);
                enqueue_metadata(&app_handle, path.to_string(), source, sidecar);
            }
            let Some(photo) = photo.edits else {
                return;
            };
            emit_warning(&app_handle, path, photo.warning);
            jobs::cancel_dropped(
                path,
                &jobs::dropped_bases(path, &photo.before, &photo.after),
            );
            let is_open = jobs::has_ai_results(&photo.after)
                && jobs::source_id(&parse_virtual_path(path).0)
                    .is_some_and(|source| jobs::has_pending_jobs(&photo.after, path, &source));
            let mut work = ai_work.lock().unwrap();
            if is_open { &mut work.0 } else { &mut work.1 }.push(path.to_string());
            drop(work);
            add_to_thumbnail_queue(&app_handle.state::<AppState>(), 1, &app_handle);
            let _ = thumbnails.lock().unwrap().send(path.to_string());
        });
        let (open, resolved) = ai_work.into_inner().unwrap();
        jobs::enqueue(&app_handle, &since.paths_now(&open), false);
        jobs::resolve(&app_handle, &since.paths_now(&resolved));
        Ok(report)
    })
    .await
    .map_err(|error| error.to_string())?
}

#[cfg(test)]
#[path = "rapidroom_batch_undo_tests.rs"]
mod tests;
