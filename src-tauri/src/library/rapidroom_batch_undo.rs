//! Library undo for edits written to many photos at once (#888): paste, reset, auto tools, Styles.
//!
//! The Library's undo step holds only a batch id. While a command runs `in_batch`, every sidecar
//! write notes the photo's edits from before the batch and a hash of what the batch wrote. Undo and
//! redo swap the two sides, and leave a photo alone when its edits are no longer the noted ones.

use crate::app::settings::{AppSettings, load_settings};
use crate::app::state::AppState;
use crate::library::file_ops::write_file_atomic_unmerged;
use crate::library::rapidroom_history::{emit_warning, step_history_locked};
use crate::library::sidecars::{
    BatchSidecarFailure, apply_raw_defaults_and_resolve_auto_lens, ensure_online,
    parse_virtual_path,
};
use crate::library::thumbnails::{add_to_thumbnail_queue, stream_thumbnail_regeneration};
use crate::metadata::history::{has_changes, head};
use crate::metadata::sidecar::{
    ImageMetadata, lock_sidecar, note_rapidroom_sidecar_written, sidecar_document,
};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::{Mutex, MutexGuard};
use tauri::{AppHandle, Manager};

/// The newest batch is kept whatever its size.
const MAX_BYTES: usize = 256 * 1024 * 1024;

/// A write that leaves a photo as the batch left it, or as it was before it (`undone`).
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
pub struct BatchMark {
    id: u64,
    undone: bool,
}

struct Photo {
    /// JSON of the edits an undo (or, once undone, a redo) puts back.
    other: Vec<u8>,
    /// Hashes of the edits the photo should have now.
    written: [String; 2],
    undone: bool,
    /// False when the batch only spelled out the defaults of an unedited photo.
    is_visible: bool,
}

#[derive(Default)]
struct Batches {
    kept: BTreeMap<u64, BTreeMap<String, Photo>>,
    newest_dropped: u64,
}

static BATCHES: Mutex<Batches> = Mutex::new(Batches {
    kept: BTreeMap::new(),
    newest_dropped: 0,
});

fn batches() -> MutexGuard<'static, Batches> {
    BATCHES.lock().unwrap_or_else(|e| e.into_inner())
}

impl Batches {
    fn drop_oldest(&mut self, max_bytes: usize) {
        let size = |photos: &BTreeMap<String, Photo>| -> usize {
            photos.values().map(|photo| photo.other.len()).sum()
        };
        let mut total: usize = self.kept.values().map(size).sum();
        while total > max_bytes && self.kept.len() > 1 {
            let (id, photos) = self.kept.pop_first().unwrap();
            total -= size(&photos);
            self.newest_dropped = id;
        }
    }
}

type Edits = [Value; 2];

fn edits_of(document: &Value) -> Edits {
    ["adjustments", "appliedPreset"].map(|key| document.get(key).cloned().unwrap_or(Value::Null))
}

fn hashes(edits: &Edits) -> [String; 2] {
    [head(&edits[0]), head(&edits[1])]
}

thread_local! {
    static WRITING: RefCell<Option<(String, Vec<BatchMark>)>> = const { RefCell::new(None) };
}

/// Runs a write to `path` as part of the batches in `marks`.
pub(crate) fn in_batch<R>(marks: &[BatchMark], path: &str, write: impl FnOnce() -> R) -> R {
    let writing = (!marks.is_empty()).then(|| (path.to_string(), marks.to_vec()));
    let outer = WRITING.replace(writing);
    let result = write();
    WRITING.set(outer);
    result
}

pub(crate) struct NotedWrite<'a> {
    sidecar: &'a Path,
    path: String,
    marks: Vec<BatchMark>,
    before: Edits,
}

/// Called by the sidecar writers right after taking the lock; notes the write when dropped.
pub(crate) fn note_write(sidecar: &Path) -> Option<NotedWrite<'_>> {
    let (path, marks) = WRITING.with_borrow(Clone::clone)?;
    if parse_virtual_path(&path).1 != sidecar {
        return None;
    }
    Some(NotedWrite {
        sidecar,
        path,
        marks,
        before: edits_of(&sidecar_document(sidecar).ok()?),
    })
}

impl Drop for NotedWrite<'_> {
    fn drop(&mut self) {
        let Ok(document) = sidecar_document(self.sidecar) else {
            return;
        };
        let after = edits_of(&document);
        // Also a write that failed: what the photo holds then may be a later edit.
        if self.before == after {
            return;
        }
        let written = hashes(&after);
        let mut batches = batches();
        for mark in &self.marks {
            if mark.id <= batches.newest_dropped {
                continue;
            }
            let photos = batches.kept.entry(mark.id).or_default();
            if let Some(photo) = photos.get_mut(&self.path) {
                if photo.undone == mark.undone {
                    photo.written = written.clone();
                }
            } else if !mark.undone {
                let source = parse_virtual_path(&self.path).0;
                photos.insert(
                    self.path.clone(),
                    Photo {
                        other: serde_json::to_vec(&self.before).unwrap_or_default(),
                        written: written.clone(),
                        undone: false,
                        is_visible: self.before[1] != after[1]
                            || has_changes(&source, &self.before[0], &after[0]),
                    },
                );
            }
        }
    }
}

/// The batches that left the photo's saved edits as they are now, for the Editor that loads them.
pub(crate) fn marks_of(path: &str) -> Vec<BatchMark> {
    let noted: Vec<_> = batches()
        .kept
        .iter()
        .filter_map(|(&id, photos)| {
            let Photo {
                undone, written, ..
            } = photos.get(path)?;
            let undone = *undone;
            Some((BatchMark { id, undone }, written.clone()))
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
        if photo.written[0] == head(before) {
            photo.written[0] = head(after);
        }
    }
}

/// The earlier edits stay with their photos when these get other names, also when two swap theirs.
pub(crate) fn follow_rename(renamed: &HashMap<String, String>) {
    for photos in batches().kept.values_mut() {
        *photos = std::mem::take(photos)
            .into_iter()
            .map(|(path, photo)| (renamed.get(&path).cloned().unwrap_or(path), photo))
            .collect();
    }
}

struct Swapped {
    before: Value,
    after: Value,
    warning: Option<String>,
}

enum Outcome {
    Swapped(Swapped),
    /// Edited, moved or deleted after the batch.
    Skipped,
    /// The Editor's own undo was here first.
    Unneeded,
}

fn swap_photo(id: u64, path: &str, undo: bool, settings: &AppSettings) -> Result<Outcome, String> {
    let (source, sidecar) = parse_virtual_path(path);
    ensure_online(&[path.to_string()])?;
    // Without a photo or virtual copy, a write here would bring back a lone sidecar.
    if !source.is_file() || (path.contains("?vc=") && !sidecar.exists()) {
        return Ok(Outcome::Skipped);
    }
    let _guard = lock_sidecar(&sidecar).map_err(|e| e.to_string())?;
    let mut document = sidecar_document(&sidecar).map_err(|e| e.to_string())?;
    let current = edits_of(&document);
    let next: Edits = {
        let batches = batches();
        let photo = batches.kept.get(&id).and_then(|photos| photos.get(path));
        let Some(photo) = photo else {
            return Ok(Outcome::Skipped);
        };
        let next = serde_json::from_slice(&photo.other).map_err(|e| e.to_string())?;
        if photo.written != hashes(&current) {
            return Ok(if hashes(&next) == hashes(&current) {
                Outcome::Unneeded
            } else {
                Outcome::Skipped
            });
        }
        next
    };
    let fields = document.as_object_mut().ok_or("Invalid photo metadata")?;
    fields.insert("adjustments".into(), next[0].clone());
    if next[1] != current[1] {
        fields.insert("appliedPreset".into(), next[1].clone());
    }
    let metadata: ImageMetadata =
        serde_json::from_value(document.clone()).map_err(|e| e.to_string())?;
    let bytes = serde_json::to_vec_pretty(&document).map_err(|e| e.to_string())?;
    write_file_atomic_unmerged(&sidecar, &bytes).map_err(|e| e.to_string())?;
    note_rapidroom_sidecar_written(&sidecar, &metadata);
    if let Some(photo) = batches().kept.get_mut(&id).and_then(|p| p.get_mut(path)) {
        photo.other = serde_json::to_vec(&current).map_err(|e| e.to_string())?;
        photo.written = hashes(&next);
        photo.undone = undo;
    }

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
    let (before, after) = (shown(&current[0]), shown(&next[0]));
    let warning = step_history_locked(&sidecar, &source, &before, &after, undo).err();
    if settings.enable_xmp_sync.unwrap_or(false) {
        let create = settings.create_xmp_if_missing.unwrap_or(false);
        crate::metadata::xmp::sync_metadata_to_xmp(&source, &sidecar, &metadata, create);
    }
    let [before, _] = current;
    let [after, _] = next;
    Ok(Outcome::Swapped(Swapped {
        before,
        after,
        warning,
    }))
}

#[derive(Default, Serialize)]
pub(crate) struct SwapReport {
    restored: Vec<String>,
    skipped: usize,
    failed: Vec<BatchSidecarFailure>,
}

/// `None` when the earlier edits were dropped to save memory.
fn swap_photos(
    id: u64,
    undo: bool,
    settings: &AppSettings,
    swapped: impl Fn(&str, Swapped) + Sync,
) -> Option<SwapReport> {
    let paths: Vec<(String, bool)> = batches()
        .kept
        .get(&id)?
        .iter()
        .filter(|(_, photo)| photo.undone != undo)
        .map(|(path, photo)| (path.clone(), photo.is_visible))
        .collect();
    let report = Mutex::new(SwapReport::default());
    paths.par_iter().for_each(|(path, is_visible)| {
        let result = swap_photo(id, path, undo, settings);
        let mut report = report.lock().unwrap();
        match result {
            Ok(Outcome::Swapped(photo)) => {
                report.restored.push(path.clone());
                drop(report);
                swapped(path, photo);
            }
            Ok(Outcome::Skipped) => report.skipped += usize::from(*is_visible),
            Ok(Outcome::Unneeded) => {}
            Err(error) => report.failed.push(BatchSidecarFailure {
                path: path.clone(),
                error,
            }),
        }
    });
    Some(report.into_inner().unwrap())
}

/// Called once a batch is done: how many photos it visibly changed.
#[tauri::command(async)]
pub(crate) fn count_batch_edits(id: u64) -> usize {
    let mut batches = batches();
    batches.drop_oldest(MAX_BYTES);
    batches.kept.get(&id).map_or(0, |photos| {
        photos.values().filter(|photo| photo.is_visible).count()
    })
}

#[tauri::command]
pub(crate) async fn swap_batch_edits(
    id: u64,
    undo: bool,
    app_handle: AppHandle,
) -> Result<Option<SwapReport>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        use crate::ai::jobs;
        let settings = load_settings(app_handle.clone()).unwrap_or_default();
        let thumbnails = Mutex::new(stream_thumbnail_regeneration(&app_handle, &settings));
        let ai_work = Mutex::new((Vec::new(), Vec::new()));
        let report = swap_photos(id, undo, &settings, |path, photo| {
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
        jobs::enqueue(&app_handle, &open, false);
        jobs::resolve(&app_handle, &resolved);
        Ok(report)
    })
    .await
    .map_err(|error| error.to_string())?
}

#[cfg(test)]
#[path = "rapidroom_batch_undo_tests.rs"]
mod tests;
