//! Undo and redo of any rename (#938), not only of the last one. The Library's undo step keeps what
//! the rename did; taking that back is itself a rename, and taking *it* back is the redo.
//!
//! Photo by photo: a RAW+JPEG pair goes back with its sidecars, or stays as a whole when a name is
//! taken, the photo is gone or its file changed since.

use super::*;
use crate::library::batch_rename::{
    EntryKind, PathChange, PreviewEntry, add_files_saved_since, mark_conflicts,
};
use crate::library::two_phase_rename::{FileMove, RenameFinalization, execute_with_journal};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::PoisonError;

/// Size and time of a photo's file. The file number is left out: some network drives and exFAT
/// give a file another one after a while.
#[derive(Clone, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
pub struct Stamp(u64, i64, u32);

/// Ratings and labels that RapidRoom writes into a JPEG change its size. By the stamp after such a
/// write: the one from before the first of them, which goes on standing for the file.
static OWN_WRITES: LazyLock<Mutex<HashMap<Stamp, Stamp>>> = LazyLock::new(Mutex::default);

/// Runs a write of the app itself into a photo's file, so that no undo takes it for a change by
/// another program.
pub(crate) fn own_write<R>(photo: &Path, write: impl FnOnce() -> R) -> R {
    let before = stamp(photo);
    let result = write();
    if let (Ok(Some(before)), Ok(after)) = (before, fs::metadata(photo))
        && let Ok(after) = stamp_of(&after)
        && after != before
    {
        let mut writes = OWN_WRITES.lock().unwrap_or_else(PoisonError::into_inner);
        writes.insert(after, before);
    }
    result
}

fn stamp_of(meta: &fs::Metadata) -> Result<Stamp, String> {
    let modified = meta.modified().map_err(|e| e.to_string())?;
    let (seconds, nanos) = crate::library::two_phase_rename::system_time_parts(modified);
    Ok(Stamp(meta.len(), seconds, nanos))
}

/// `None` for a file that is gone. A folder that can't be read proves nothing.
fn stamp(path: &Path) -> Result<Option<Stamp>, String> {
    if let Ok(meta) = fs::metadata(path) {
        let now = stamp_of(&meta)?;
        let writes = OWN_WRITES.lock().unwrap_or_else(PoisonError::into_inner);
        return Ok(Some(writes.get(&now).cloned().unwrap_or(now)));
    }
    let folder = path.parent().unwrap_or(path);
    let is_gone = crate::library::rapidroom_delete::is_gone(path)
        && crate::catalog::index::roots::unavailable_root(folder).is_none()
        && fs::read_dir(folder).is_ok();
    if is_gone {
        Ok(None)
    } else {
        Err(format!("Could not read {}", path.display()))
    }
}

fn stamps_of(paths: &[String]) -> Result<HashMap<String, Stamp>, String> {
    let stamps: Result<Vec<_>, String> = paths
        .par_iter()
        .map(|path| Ok(stamp(Path::new(path))?.map(|stamp| (path.clone(), stamp))))
        .collect();
    Ok(stamps?.into_iter().flatten().collect())
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum LeftReason {
    Taken,
    Changed,
    Gone,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LeftPhoto {
    path: String,
    reason: LeftReason,
    /// Another file has the name that the photo would get.
    is_name_taken: bool,
}

#[derive(Debug, Serialize)]
pub struct TakenBack {
    outcome: RenameOutcome,
    left: Vec<LeftPhoto>,
}

fn is_copy(change: &PathChange) -> bool {
    change.from.contains("?vc=")
}

fn is_there(path: &str) -> bool {
    fs::symlink_metadata(path).is_ok()
}

type PhotoKey = (PathBuf, String);

/// The photo that a path belongs to: its folder and its name without the extension.
fn key_of(image: &str) -> PhotoKey {
    let path = Path::new(image.split("?vc=").next().unwrap_or(image));
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    (
        path.parent().unwrap_or(path).to_path_buf(),
        stem.to_lowercase(),
    )
}

/// The photo of each file. Every rename lists a photo's images before its other files, so a video
/// companion with a name of its own (`GL010001.LRV`) belongs to the photo before it.
fn photos_of_files(renamed: &RenameOutcome) -> Vec<Option<PhotoKey>> {
    let images: HashMap<PhotoKey, PhotoKey> = renamed
        .images
        .iter()
        .filter(|image| !is_copy(image))
        .map(|image| {
            let key = key_of(&image.from);
            let name = Path::new(&image.from).file_name().unwrap_or_default();
            ((key.0.clone(), name.to_string_lossy().to_lowercase()), key)
        })
        .collect();
    let stems: HashSet<&PhotoKey> = images.values().collect();
    let mut last = None;
    let find = |file: &PathChange| {
        let path = Path::new(&file.from);
        let folder = path.parent().unwrap_or(path);
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let name = name.to_lowercase();
        let ends = name.match_indices('.').map(|(at, _)| at);
        let names: Vec<PhotoKey> = std::iter::once(name.len())
            .chain(ends.rev())
            .map(|end| (folder.to_path_buf(), name[..end].to_string()))
            .collect();
        let image = names.iter().find_map(|name| images.get(name));
        image.or_else(|| names.iter().find_map(|name| stems.get(name).copied()))
    };
    renamed
        .files
        .iter()
        .map(|file| {
            last = find(file).cloned().or(last.take());
            last.clone()
        })
        .collect()
}

fn without(renamed: &RenameOutcome, left: &HashSet<PhotoKey>) -> RenameOutcome {
    let photos = photos_of_files(renamed);
    RenameOutcome {
        files: renamed
            .files
            .iter()
            .zip(photos)
            .filter(|(_, photo)| photo.as_ref().is_some_and(|photo| !left.contains(photo)))
            .map(|(file, _)| file.clone())
            .collect(),
        images: renamed
            .images
            .iter()
            .filter(|image| !left.contains(&key_of(&image.from)))
            .cloned()
            .collect(),
    }
}

/// What can go back, with the files RapidRoom saved for the photos since, and what stays.
fn plan(
    renamed: &RenameOutcome,
    stamps: &HashMap<String, Stamp>,
) -> Result<(RenameOutcome, Vec<LeftPhoto>), String> {
    let mut back = renamed.reversed();
    let paths: Vec<String> = back
        .images
        .iter()
        .filter(|image| !is_copy(image))
        .map(|image| image.from.clone())
        .collect();
    let now = stamps_of(&paths)?;

    let mut left: BTreeMap<PhotoKey, LeftReason> = BTreeMap::new();
    let present: HashSet<PhotoKey> = now.keys().map(|path| key_of(path)).collect();
    for path in &paths {
        let key = key_of(path);
        if !present.contains(&key) {
            left.insert(key, LeftReason::Gone);
        } else if let (Some(now), Some(then)) = (now.get(path), stamps.get(path))
            && now != then
            // The app itself saves a video project.
            && !is_video_project_file(path)
        {
            left.insert(key, LeftReason::Changed);
        }
    }
    let asked = back.images.clone();

    // A sidecar, a virtual copy or half of a pair can be deleted since; the rest still goes back.
    let missing: HashSet<String> = back
        .files
        .iter()
        .filter(|file| !is_there(&file.from))
        .map(|file| file.from.clone())
        .collect();
    back.files.retain(|file| !missing.contains(&file.from));
    back.images.retain(|image| {
        let (source, sidecar) = parse_virtual_path(&image.from);
        let file = if is_copy(image) { sidecar } else { source };
        !missing.contains(&*file.to_string_lossy())
    });

    // A photo that stays can hold the name of another one, so look again after each.
    loop {
        let staying: HashSet<PhotoKey> = left.keys().cloned().collect();
        let mut candidate = without(&back, &staying);
        add_files_saved_since(&mut candidate)?;
        let photos = photos_of_files(&candidate);
        let mut entries: Vec<PreviewEntry> = candidate
            .files
            .iter()
            .map(|file| PreviewEntry {
                from: file.from.clone(),
                to: file.to.clone(),
                kind: EntryKind::Image,
                photo: 0,
                conflict: None,
            })
            .collect();
        if mark_conflicts(&mut entries) == 0 {
            let moving: HashSet<&str> = candidate.files.iter().map(|f| f.from.as_str()).collect();
            let filled: HashSet<&str> = candidate.files.iter().map(|f| f.to.as_str()).collect();
            let mut photos: BTreeMap<PhotoKey, LeftPhoto> = BTreeMap::new();
            for image in asked.iter().filter(|image| !is_copy(image)) {
                let key = key_of(&image.from);
                let Some(&reason) = left.get(&key) else {
                    continue;
                };
                let to = image.to.as_str();
                let photo = photos.entry(key).or_insert_with(|| LeftPhoto {
                    path: image.from.clone(),
                    reason,
                    is_name_taken: false,
                });
                photo.is_name_taken |=
                    filled.contains(to) || (is_there(to) && !moving.contains(to));
            }
            return Ok((candidate, photos.into_values().collect()));
        }
        for (entry, photo) in entries.iter().zip(photos) {
            if let (Some(_), Some(photo)) = (entry.conflict, photo) {
                left.insert(photo, LeftReason::Taken);
            }
        }
    }
}

fn take_back(
    renamed: &RenameOutcome,
    stamps: &HashMap<String, Stamp>,
    undo: bool,
    intent_path: &Path,
) -> Result<TakenBack, String> {
    let (outcome, left) = plan(renamed, stamps)?;
    let sources: Vec<String> = outcome.files.iter().map(|file| file.from.clone()).collect();
    ensure_card_writable_for_paths(&sources)?;
    crate::library::sidecars::ensure_online(&sources)?;
    let moves: Vec<FileMove> = outcome
        .files
        .iter()
        .map(|file| FileMove::new(&file.from, &file.to))
        .collect();
    if !moves.is_empty() {
        let record = RenameFinalization::new(outcome.clone(), undo);
        execute_with_journal(&moves, intent_path, record)?;
    }
    Ok(TakenBack { outcome, left })
}

/// Size and time of each photo that is still there.
#[tauri::command(async)]
pub fn photo_stamps(paths: Vec<String>) -> Result<HashMap<String, Stamp>, String> {
    stamps_of(&paths)
}

/// Gives the photos of an earlier rename their names from before it. `stamps` holds their files as
/// the rename left them. `undo` is false for a redo, whose rename is then the last one again.
#[tauri::command(async)]
pub fn take_back_rename(
    renamed: RenameOutcome,
    stamps: HashMap<String, Stamp>,
    undo: bool,
    app_handle: AppHandle,
) -> Result<TakenBack, String> {
    let _rename = rapidroom_file_actions::lock_rename(&RENAME_LOCK)?;
    let files: Vec<&str> = renamed.files.iter().map(|file| file.to.as_str()).collect();
    let _action = rapidroom_file_actions::begin_rename(&files)?;
    let intent_path = rename_intent_path(&app_handle)?;
    recover_rename(&app_handle, &intent_path)?;
    let taken_back = take_back(&renamed, &stamps, undo, &intent_path)?;
    finish_rename(&app_handle, &intent_path, &taken_back.outcome)
        .map_err(|e| format!("Files were renamed but reference updates could not finish: {e}"))?;
    Ok(taken_back)
}

/// Removes the folders that a move to date folders created, if nothing is left in them. Returns
/// those it removed.
#[tauri::command(async)]
pub fn remove_empty_folders(folders: Vec<String>) -> Result<Vec<String>, String> {
    ensure_card_writable_for_paths(&folders)?;
    let _action = rapidroom_file_actions::begin(&folders)?;
    let mut folders = folders;
    // Subfolders first.
    folders.sort_by_key(|folder| std::cmp::Reverse(Path::new(folder).components().count()));
    folders.retain(|folder| fs::remove_dir(folder).is_ok());
    let removed: Vec<PathBuf> = folders.iter().map(PathBuf::from).collect();
    crate::catalog::index::note_paths_deleted(&removed);
    Ok(folders)
}

#[cfg(test)]
#[path = "rapidroom_rename_undo_tests.rs"]
mod tests;
