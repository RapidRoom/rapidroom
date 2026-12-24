//! Undo of a copy (#903): remembers what each copy wrote, so that the undo trashes those files and
//! never one that was there before, was added later or was changed since by somebody else.
//!
//! RapidRoom's own files (`.rrdata`, `.rrhistory`, `.rrexif`) change whenever the photo is edited
//! and go with the copy. So does its `.xmp` while RapidRoom updates `.xmp` files: who wrote it last
//! can't be told then.

use crate::library::file_ops::{ensure_card_tree_writable, find_files_owned_by_photo};
use crate::library::file_transfer::{self as transfer, TransferOutcome};
use crate::library::folders::delete_folder;
use crate::library::rapidroom_delete::DeleteOutcome;
use crate::library::rapidroom_file_ops::trash_planned_files;
use crate::library::sidecars::ensure_online;
use crate::metadata::xmp;
use crate::video::project_files::settle_writes;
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
    hash: Option<blake3::Hash>,
}

#[derive(Default)]
struct Copied {
    files: HashMap<PathBuf, Written>,
    /// Files that belong to the photo by name but lay there before the copy.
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

pub(crate) fn note_copy(photo: &Path, outcome: &TransferOutcome) {
    let TransferOutcome::Copied { files, .. } = outcome else {
        return;
    };
    let written: HashMap<_, _> = files
        .iter()
        .filter(|file| file.is_new())
        .map(|file| {
            let path = file.destination().to_path_buf();
            let (stamp, hash) = (stamp(&path), file.hash());
            (path, Written { stamp, hash })
        })
        .collect();
    let mut found: HashSet<_> = find_files_owned_by_photo(photo)
        .unwrap_or_default()
        .into_iter()
        .collect();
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
        .map(|(path, _)| {
            let written = Written {
                stamp: stamp(path),
                hash: None,
            };
            (path.clone(), written)
        })
        .collect();
    copies().insert(
        folder.to_path_buf(),
        Copied {
            files,
            ..Default::default()
        },
    );
}

fn has_own_extension(path: &Path) -> bool {
    let extension = path.extension().and_then(|e| e.to_str()).unwrap_or("");
    OWN_EXTENSIONS.contains(&extension)
}

fn written_by_rapidroom(path: &Path) -> bool {
    has_own_extension(path) || (xmp::updates_xmp() && xmp::is_xmp_sidecar_path(path))
}

fn is_unchanged(path: &Path, written: &Written) -> bool {
    written_by_rapidroom(path)
        || stamp(path) == written.stamp
        || written
            .hash
            .is_some_and(|hash| transfer::hash_file(path).is_ok_and(|now| now == hash))
}

/// The files the undo of these copies trashes, and the copies that stay whole because a file of
/// theirs is not the one the copy wrote.
fn plan(paths: &[String]) -> (Vec<PathBuf>, HashSet<String>, Vec<String>) {
    let copies = copies();
    let (mut requests, mut changed) = (HashSet::new(), Vec::new());
    for path in paths {
        let photo = Path::new(path);
        if fs::symlink_metadata(photo).is_err() {
            continue;
        }
        let is_copy = copies.get(photo).is_some_and(|copied| {
            let mut files = copied.files.iter();
            files.all(|(file, written)| !file.exists() || is_unchanged(file, written))
        });
        if is_copy {
            requests.insert(path.clone());
        } else {
            changed.push(path.clone());
        }
    }
    let photos: HashSet<PathBuf> = requests.iter().map(PathBuf::from).collect();
    let mut files = HashSet::new();
    for photo in &photos {
        let copied = &copies[photo];
        files.extend(copied.files.keys().filter(|file| file.exists()).cloned());
        let later = find_files_owned_by_photo(photo).unwrap_or_default();
        files.extend(
            later
                .into_iter()
                .filter(|file| written_by_rapidroom(file) && !copied.found.contains(file)),
        );
    }
    files.retain(|file| {
        photos.contains(file)
            || has_own_extension(file)
            || !transfer::has_remaining_sidecar_owner(file, &photos)
    });
    (files.into_iter().collect(), requests, changed)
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
            None => entry.file_type().is_file() && written_by_rapidroom(entry.path()),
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
    settle_writes(&paths)?;
    let (files, requests, changed) = plan(&paths);
    let outcome = trash_planned_files(&app_handle, files, requests)?;
    Ok(CopyUndo { outcome, changed })
}

/// `None` when the folder holds something the copy did not write: it stays as it is.
#[tauri::command(async)]
pub fn undo_copied_folder(
    path: String,
    app_handle: AppHandle,
) -> Result<Option<DeleteOutcome>, String> {
    ensure_card_tree_writable(Path::new(&path))?;
    settle_writes(&[&path])?;
    if !Path::new(&path).is_dir() {
        return Ok(Some(DeleteOutcome::default()));
    }
    if !is_folder_untouched(Path::new(&path)) {
        return Ok(None);
    }
    delete_folder(path, app_handle).map(Some)
}

#[cfg(test)]
#[path = "rapidroom_copy_undo_tests.rs"]
mod tests;
