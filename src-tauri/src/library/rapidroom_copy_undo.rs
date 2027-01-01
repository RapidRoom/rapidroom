//! Undo of a copy (#903): remembers what each copy wrote, so that the undo trashes those files and
//! never one that was there before, was added later or was changed since by somebody else.
//!
//! RapidRoom's own files (`.rrdata`, `.rrhistory`, `.rrexif`) go with the copy, unless the photo got
//! other edits, or another rating, flag, label, keyword or text since (#1195). Its `.xmp` goes only if nobody but RapidRoom wrote to it: `write_xmp` notes each
//! of RapidRoom's writes.

use crate::catalog::index::{note_paths_deleted, roots::unavailable_root};
use crate::library::albums::sync_album_path_changes;
use crate::library::file_ops::{
    ensure_card_tree_writable, find_files_owned_by_photo, write_file_atomic,
};
use crate::library::file_transfer::{self as transfer, TransferOutcome};
use crate::library::folders::delete_folder_on_disk;
use crate::library::rapidroom_delete::{DeleteOutcome, is_gone};
use crate::library::rapidroom_file_ops::{
    find_files_owned_by_photo_in, list_files_in, trash_planned_files,
};
use crate::library::sidecars::{ensure_online, parse_sidecar_name};
use crate::metadata::rapidroom_sidecar::keep_old_lens_scale;
use crate::metadata::sidecar::{Meta, load_sidecar_unlocked};
use crate::metadata::xmp::rapidroom::meta_in_xmp;
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::SystemTime;
use tauri::AppHandle;

const OWN_EXTENSIONS: [&str; 3] = ["rrdata", "rrhistory", "rrexif"];

/// `None` for a folder.
type Stamp = Option<(u64, SystemTime)>;

struct Written {
    stamp: Stamp,
    /// Differs too when a program changed the file and set the file time back.
    touched: Option<(i64, i64)>,
    hash: Option<blake3::Hash>,
    /// Of an `.rrdata`.
    edits: Option<blake3::Hash>,
    /// Of an `.rrdata`, or what the `.xmp` of a photo says: its first `.rrdata` starts with that.
    values: Meta,
}

impl Written {
    fn now(path: &Path, hash: Option<blake3::Hash>) -> Self {
        Self {
            stamp: stamp(path),
            touched: touched(path),
            hash,
            edits: edits(path),
            values: values(path),
        }
    }
}

#[derive(Default)]
struct Copied {
    files: HashMap<PathBuf, Written>,
    /// Files with the photo's name that lay there before the copy.
    found: HashSet<PathBuf>,
}

/// By the photo or folder that the copy created.
static COPIES: LazyLock<Mutex<HashMap<PathBuf, Copied>>> = LazyLock::new(Mutex::default);

fn copies() -> MutexGuard<'static, HashMap<PathBuf, Copied>> {
    COPIES.lock().unwrap_or_else(PoisonError::into_inner)
}

fn stamp(path: &Path) -> Stamp {
    let meta = fs::symlink_metadata(path).ok().filter(|m| !m.is_dir())?;
    Some((meta.len(), meta.modified().ok()?))
}

#[cfg(unix)]
fn touched(path: &Path) -> Option<(i64, i64)> {
    use std::os::unix::fs::MetadataExt;
    let meta = fs::symlink_metadata(path).ok()?;
    Some((meta.ctime(), meta.ctime_nsec()))
}

#[cfg(not(unix))]
fn touched(_: &Path) -> Option<(i64, i64)> {
    None
}

/// The edits in an `.rrdata`; `None` without any, and for other files.
fn edits(path: &Path) -> Option<blake3::Hash> {
    if path.extension()? != "rrdata" {
        return None;
    }
    let mut saved: serde_json::Value = serde_json::from_slice(&fs::read(path).ok()?).ok()?;
    keep_old_lens_scale(&mut saved);
    let adjustments = saved.get("adjustments")?;
    let is_blank = adjustments.is_null() || adjustments.as_object().is_some_and(|a| a.is_empty());
    (!is_blank).then(|| blake3::hash(adjustments.to_string().as_bytes()))
}

/// What the user gave the photo, without what the app notes by itself.
fn users_own(mut meta: Meta) -> Meta {
    let from_ai = std::mem::take(&mut meta.from_ai);
    meta.keywords.retain(|keyword| !from_ai.contains(keyword));
    Meta {
        rating_is_explicit: false,
        flag_is_explicit: false,
        cleared: Vec::new(),
        ..meta
    }
}

fn values(path: &Path) -> Meta {
    if path
        .extension()
        .is_some_and(|extension| extension == "rrdata")
    {
        return users_own(load_sidecar_unlocked(path).meta);
    }
    if has_own_extension(path) || !crate::decode::formats::is_supported_image_file(path) {
        return Meta::default();
    }
    users_own(meta_in_xmp(path))
}

/// Whether a file that RapidRoom saved since the copy holds nothing of the user's.
fn is_without_changes(file: &Path, copied: &Copied) -> bool {
    if edits(file).is_some() {
        return false;
    }
    let now = values(file);
    let source = file
        .file_name()
        .and_then(|name| parse_sidecar_name(name.to_str()?))
        .map(|(source, _)| file.with_file_name(source));
    now == Meta::default()
        || source
            .and_then(|source| copied.files.get(&source))
            .is_some_and(|written| now == written.values)
}

pub(crate) fn note_copy(photo: &Path, outcome: &TransferOutcome) {
    let TransferOutcome::Copied { files, .. } = outcome else {
        return;
    };
    let written: HashMap<_, _> = files
        .iter()
        .filter(|file| file.is_new())
        .map(|file| {
            let path = file.destination().to_path_buf();
            let written = Written::now(&path, file.hash());
            (path, written)
        })
        .collect();
    let listed = photo.parent().map(list_files_in).unwrap_or_default();
    let mut found: HashSet<_> = find_files_owned_by_photo_in(photo, &listed)
        .unwrap_or_default()
        .into_iter()
        .collect();
    let stem = stem_of(photo);
    found.extend(listed.into_iter().filter(|path| stem_of(path) == stem));
    found.retain(|path| !written.contains_key(path));
    copies().insert(
        photo.to_path_buf(),
        Copied {
            files: written,
            found,
        },
    );
}

pub(crate) fn note_folder_copy(folder: &Path, created: &[(PathBuf, bool)]) {
    let files = created
        .iter()
        .map(|(path, _)| (path.clone(), Written::now(path, None)))
        .collect();
    copies().insert(
        folder.to_path_buf(),
        Copied {
            files,
            ..Default::default()
        },
    );
}

/// Writes the `.xmp` of `source`. In a copy, a file that somebody else changed stays theirs.
pub(crate) fn write_xmp(source: &Path, xmp: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let is_ours = |copied: &Copied| match copied.files.get(xmp) {
        Some(written) => is_as_copied(xmp, written),
        None => !xmp.exists(),
    };
    let ours: Vec<PathBuf> = {
        let copies = copies();
        source
            .ancestors()
            .filter(|path| copies.get(*path).is_some_and(is_ours))
            .map(Path::to_path_buf)
            .collect()
    };
    write_file_atomic(xmp, bytes)?;
    if ours.is_empty() {
        return Ok(());
    }
    let hash = Some(blake3::hash(bytes));
    let mut copies = copies();
    for path in ours {
        if let Some(copied) = copies.get_mut(&path) {
            let written = Written::now(xmp, hash);
            copied.files.insert(xmp.to_path_buf(), written);
        }
    }
    Ok(())
}

fn has_own_extension(path: &Path) -> bool {
    let extension = path.extension().and_then(|e| e.to_str()).unwrap_or("");
    OWN_EXTENSIONS.contains(&extension)
}

fn is_unchanged(path: &Path, written: &Written) -> bool {
    if has_own_extension(path) {
        return edits(path) == written.edits && values(path) == written.values;
    }
    is_as_copied(path, written)
}

fn is_as_copied(path: &Path, written: &Written) -> bool {
    let is_same_stamp = stamp(path) == written.stamp;
    let Some(hash) = written.hash else {
        return is_same_stamp;
    };
    (is_same_stamp && touched(path) == written.touched)
        || transfer::hash_file(path).is_ok_and(|now| now == hash)
}

/// The files the undo of these copies trashes, and the copies that stay whole because a file of
/// theirs is not the one the copy wrote.
fn plan(paths: &[String]) -> (Vec<PathBuf>, HashSet<String>, Vec<String>) {
    let copies = copies();
    let (mut requests, mut changed) = (HashSet::new(), Vec::new());
    let (mut saved_since, mut same_stem) = (HashMap::new(), HashMap::new());
    for path in paths {
        let photo = Path::new(path);
        if is_gone(photo) {
            continue;
        }
        let since = copies.get(photo).and_then(|copied| {
            let mut files = copied.files.iter();
            let since = files_since(photo, copied);
            let is_copy = files.all(|(file, written)| is_gone(file) || is_unchanged(file, written))
                && since.iter().all(|file| is_without_changes(file, copied));
            is_copy.then_some(since)
        });
        if let Some(since) = since {
            requests.insert(path.clone());
            saved_since.insert(photo, since);
            let twins: &mut HashSet<PathBuf> = same_stem.entry(stem_of(photo)).or_default();
            twins.insert(photo.to_path_buf());
        } else {
            changed.push(path.clone());
        }
    }
    let mut files = HashSet::new();
    for (photo, since) in saved_since {
        let copied = &copies[photo];
        files.extend(since);
        // A sidecar can belong to another photo with this name: one that stays keeps it, unless it
        // lay there before the copy and so did without it.
        let mut others = same_stem[&stem_of(photo)].clone();
        others.extend(copied.found.iter().cloned());
        files.extend(
            copied
                .files
                .keys()
                .filter(|file| !is_gone(file))
                .filter(|file| {
                    *file == photo
                        || has_own_extension(file)
                        || !transfer::has_remaining_sidecar_owner(file, &others)
                })
                .cloned(),
        );
    }
    (files.into_iter().collect(), requests, changed)
}

/// What RapidRoom saved for the photo since the copy.
fn files_since(photo: &Path, copied: &Copied) -> Vec<PathBuf> {
    let mut files = find_files_owned_by_photo(photo).unwrap_or_default();
    files.retain(|file| {
        has_own_extension(file) && !copied.found.contains(file) && !copied.files.contains_key(file)
    });
    files
}

fn stem_of(path: &Path) -> Option<(PathBuf, String)> {
    let stem = path.file_stem()?.to_string_lossy().to_lowercase();
    Some((path.parent()?.to_path_buf(), stem))
}

/// Whether the folder still holds nothing but what the copy wrote.
fn is_folder_untouched(folder: &Path) -> bool {
    let copies = copies();
    let Some(copied) = copies.get(folder) else {
        return false;
    };
    walkdir::WalkDir::new(folder).into_iter().all(|entry| {
        entry.is_ok_and(|entry| match copied.files.get(entry.path()) {
            Some(written) => is_unchanged(entry.path(), written),
            None => {
                entry.file_type().is_file()
                    && has_own_extension(entry.path())
                    && is_without_changes(entry.path(), copied)
            }
        })
    })
}

#[derive(Serialize)]
pub struct CopyUndo {
    #[serde(flatten)]
    outcome: DeleteOutcome,
    /// Copies that stay because somebody changed or replaced them.
    changed: Vec<String>,
}

#[tauri::command(async)]
pub fn undo_copied_files(paths: Vec<String>, app_handle: AppHandle) -> Result<CopyUndo, String> {
    ensure_online(&paths)?;
    crate::library::file_ops::ensure_card_writable_for_paths(&paths)?;
    let _action = crate::library::rapidroom_file_actions::begin_removal(&paths)?;
    let (files, requests, changed) = plan(&paths);
    let outcome = trash_planned_files(&app_handle, files, requests)?;
    Ok(CopyUndo { outcome, changed })
}

/// `None` when the folder holds something the copy did not write: it stays as it is.
/// `permanently` is for a folder the trash refused, after the user said yes; it can have got other
/// files while the question was open.
#[tauri::command(async)]
pub fn undo_copied_folder(
    path: String,
    permanently: bool,
    app_handle: AppHandle,
) -> Result<Option<DeleteOutcome>, String> {
    ensure_card_tree_writable(Path::new(&path))?;
    let _action = crate::library::rapidroom_file_actions::begin_removal(&[&path])?;
    if !Path::new(&path).is_dir() {
        return Ok(Some(DeleteOutcome::default()));
    }
    if !is_folder_untouched(Path::new(&path)) {
        return Ok(None);
    }
    let outcome = if permanently {
        fs::remove_dir_all(&path).map_err(|e| e.to_string())?;
        DeleteOutcome::default()
    } else {
        delete_folder_on_disk(&path)?
    };
    if outcome.not_trashed.is_empty() {
        note_paths_deleted(&[PathBuf::from(&path)]);
        sync_album_path_changes(&app_handle, None, Some(&HashSet::from([path])), None);
    }
    Ok(Some(outcome))
}

/// Whether nothing is left of what was moved to `folder`. A drive that is off proves nothing.
#[tauri::command(async)]
pub fn are_gone_from(folder: String, paths: Vec<String>) -> bool {
    let folder = Path::new(&folder);
    unavailable_root(folder).is_none()
        && fs::read_dir(folder).is_ok()
        && paths.iter().all(|path| is_gone(Path::new(path)))
}

#[cfg(test)]
#[path = "rapidroom_copy_undo_tests.rs"]
mod tests;
