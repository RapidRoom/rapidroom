//! Undo of a move onto the same photo (#903). The target folder already held the photo, so the move
//! only took the source away and added its sidecars. Moving everything back would take away the photo
//! that was there before: the undo copies back what existed and moves back only what the move added.

use super::*;
use crate::library::albums::AlbumItem;
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
struct MergedFile {
    from: String,
    to: String,
    existed: bool,
}

/// The photo itself is the last file, as in every move.
#[derive(Serialize, Deserialize)]
pub struct MergedPhoto {
    files: Vec<MergedFile>,
    /// An album already held the photo in the target folder and keeps it after the undo.
    in_album: bool,
}

#[derive(Serialize)]
pub struct MovedFiles {
    #[serde(flatten)]
    pub(crate) outcome: MoveOutcome,
    pub(crate) merged: HashMap<String, MergedPhoto>,
}

fn lossy(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn is_in_album(items: &[AlbumItem], photo: &str) -> bool {
    items.iter().any(|item| match item {
        AlbumItem::Album { images, .. } => images
            .iter()
            .any(|image| image.split("?vc=").next() == Some(photo)),
        AlbumItem::Group { children, .. } => is_in_album(children, photo),
        AlbumItem::Smart { .. } => false,
    })
}

/// Moves like `move_with`, and tells which photos met themselves in the target folder.
pub(crate) fn note_merged(
    source_paths: &[String],
    destination_folder: &str,
    albums: &[AlbumItem],
    move_with: impl FnOnce() -> Result<MoveOutcome, String>,
) -> Result<MovedFiles, String> {
    let folder = Path::new(destination_folder);
    let mut merged = HashMap::new();
    let taken = TakenNames::read(folder, source_paths.len());
    for source in source_paths.iter().map(|path| parse_virtual_path(path).0) {
        let name = source.file_name().unwrap_or_default();
        let target = folder.join(name);
        if taken.is_free(name) || !target.is_file() {
            continue;
        }
        let Ok(mut files) = crate::library::file_ops::find_files_owned_by_photo(&source) else {
            continue;
        };
        files.sort_by_key(|file| *file == source);
        let files = files.iter().map(|file| {
            let to = folder.join(file.file_name().unwrap_or_default());
            MergedFile {
                from: lossy(file),
                existed: fs::symlink_metadata(&to).is_ok(),
                to: lossy(&to),
            }
        });
        let photo = MergedPhoto {
            files: files.collect(),
            in_album: is_in_album(albums, &lossy(&target)),
        };
        merged.insert(lossy(&source), photo);
    }
    let outcome = move_with()?;
    merged.retain(|source, _| outcome.moved.contains_key(source));
    Ok(MovedFiles { outcome, merged })
}

fn move_back(photo: &MergedPhoto) -> Result<(String, String), String> {
    let image = photo.files.last().ok_or("No photo to move back")?;
    let (source, dest) = (Path::new(&image.to), Path::new(&image.from));
    let folder = dest.parent().ok_or("Could not get parent directory")?;
    ensure_card_writable(folder)?;
    ensure_card_tree_writable(source)?;
    if !source.is_file() {
        return Err(format!("File not found: {}", image.to));
    }
    let affected = HashSet::from([source.to_path_buf()]);
    let mut members = Vec::new();
    for file in &photo.files {
        let (source, dest) = (PathBuf::from(&file.to), PathBuf::from(&file.from));
        if !source.is_file() {
            continue;
        }
        let mut published = None;
        if fs::symlink_metadata(&dest).is_ok() {
            published = move_file_stamp(&dest).ok();
            if published.is_none() || !transfer::identical(&source, &dest).unwrap_or(false) {
                return Err(format!("File already exists: {}", file.from));
            }
        }
        let is_shared = crate::metadata::xmp::is_xmp_sidecar_path(&source)
            && transfer::has_remaining_sidecar_owner(&source, &affected);
        members.push(PlannedMove {
            is_image: file.to == image.to,
            retain_source: file.existed || is_shared,
            published,
            source,
            dest,
        });
    }
    for member in &mut members {
        let mut link = |from: &Path, to: &Path| fs::hard_link(from, to);
        let mut copy = |from: &Path, to: &Path| fs::copy(from, to).map(|_| ());
        publish_move(member, &mut link, &mut copy)
            .map_err(|e| format!("Move failed during copy for {}: {e}", image.to))?;
    }
    let mut moved = Vec::new();
    let bundle = MoveBundle {
        members,
        is_linked: false,
    };
    let result = finish_move_bundle(bundle, folder, None, &mut moved);
    crate::catalog::index::note_paths_moved(&moved);
    result?;
    // `moved` leaves out a photo that also stays in the target folder.
    let photo = (source.to_path_buf(), dest.to_path_buf());
    crate::library::rapidroom_batch_undo::follow_moves(&[photo]);
    Ok((image.to.clone(), image.from.clone()))
}

pub(crate) fn undo_merged(
    photos: &[MergedPhoto],
    update: impl FnOnce(&HashMap<String, String>) -> Result<(), String>,
) -> Result<MoveOutcome, String> {
    let paths: Vec<_> = photos
        .iter()
        .flat_map(|photo| &photo.files)
        .flat_map(|file| [file.from.clone(), file.to.clone()])
        .collect();
    crate::library::sidecars::ensure_online(&paths)?;
    let _card_use = crate::library::rapidroom_eject::CardUse::hold(&paths);
    with_move_lock(|| {
        // After the move lock, as a move does: the other way round, the two wait for each other.
        let _action = crate::library::rapidroom_file_actions::begin(&paths)?.moving(&paths);
        let (mut moved, mut in_albums) = (HashMap::new(), HashMap::new());
        let mut result = Ok(());
        for photo in photos {
            match move_back(photo) {
                Ok((from, to)) => {
                    if !photo.in_album {
                        in_albums.insert(from.clone(), to.clone());
                    }
                    moved.insert(from, to);
                }
                Err(error) => {
                    result = Err(error);
                    break;
                }
            }
        }
        if !in_albums.is_empty() {
            result = result.and(update(&in_albums));
        }
        Ok(MoveOutcome {
            moved,
            error: result.err(),
        })
    })?
}

/// The photos stay in the folder they were moved to, because they were there before.
#[tauri::command(async)]
pub fn undo_merged_moves(
    photos: Vec<MergedPhoto>,
    app_handle: AppHandle,
) -> Result<MoveOutcome, String> {
    undo_merged(&photos, |renames| {
        crate::library::albums::sync_album_path_changes_checked(
            &app_handle,
            Some(renames),
            None,
            None,
        )
    })
}

#[cfg(test)]
#[path = "rapidroom_move_undo_tests.rs"]
mod tests;
