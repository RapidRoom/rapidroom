use super::*;
use crate::library::listing::{ListingContext, emit_folder_changed, refresh_dir};
use crate::library::rapidroom_file_actions::{FileAction, begin_in, moving_folders};
use crate::metadata::sidecar::{ImageMetadata, is_still_there, load_sidecar};
use rusqlite::OptionalExtension;
use std::path::PathBuf;
use tauri::AppHandle;

/// A list that could not be read is tried again every time, so a repair needs no restart.
pub(super) fn current(store: &mut Option<Stored>) -> &mut Stored {
    let path = store_path();
    let retry = path.is_some()
        && store
            .as_ref()
            .is_some_and(|stored| stored.unreadable.is_some());
    if store.is_none() || retry {
        *store = Some(match path {
            None if cfg!(test) => Stored::default(),
            path => load(path),
        });
    }
    store.as_mut().expect("just loaded")
}

pub(super) fn report_unreadable(stored: &Stored) {
    if stored.unreadable.is_some()
        && let Some(app) = crate::catalog::app()
        && let Some(path) = store_path()
    {
        let _ = app.emit("keyword-list-unreadable", path.display().to_string());
    }
}

pub(super) fn load(path: Option<PathBuf>) -> Stored {
    let unreadable = |reason: String| Stored {
        unreadable: Some(reason),
        ..Stored::default()
    };
    let Some(path) = path else {
        return unreadable(unavailable());
    };
    let loaded = match std::fs::read(&path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Stored::default(),
        Err(e) => Err(e.to_string()),
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(text),
    };
    loaded.unwrap_or_else(|e| {
        log::warn!("Keyword store {} is unreadable: {}", path.display(), e);
        let copy = path.with_extension("json.damaged");
        if !copy.exists()
            && let Err(e) = std::fs::copy(&path, copy)
        {
            log::warn!("Could not keep a copy of the keyword store: {}", e);
        }
        unreadable(format!(
            "The keyword list {} could not be read ({e}). Repair it. Removing it makes all private keywords public",
            path.display()
        ))
    })
}

pub fn load_read_only(app_handle: &AppHandle) {
    let path = crate::catalog::library_dir(app_handle).map(|dir| dir.join(FILE_NAME));
    *STORE.lock().unwrap_or_else(PoisonError::into_inner) = Some(load(path));
}

/// A photo that isn't read yet may hold a keyword that nobody knows of. The index can also have lost
/// a photo in the middle of a move whose new folder can't be read now.
fn has_unread_photos() -> bool {
    let is_pending = index::get().is_none_or(|index| {
        index
            .read(|conn| {
                conn.query_row(
                    "SELECT EXISTS (SELECT 1 FROM images WHERE pending = 1)",
                    [],
                    |row| row.get(0),
                )
            })
            .unwrap_or(true)
    });
    is_pending || !unread_after_moves().is_empty()
}

pub(super) fn remap_store_keeping(
    stored: &mut Stored,
    moves: &Moves,
    photos: &Affected,
) -> Vec<StoredKeyword> {
    let may_remain = !photos.is_empty() || has_unread_photos();
    let old: Vec<StoredKeyword> = stored
        .keywords
        .iter()
        .filter(|keyword| {
            may_remain
                && keyword.flags != KeywordFlags::default()
                && moves.target(&keyword.path).is_some()
        })
        .cloned()
        .collect();
    remap_store(stored, moves);
    let kept: Vec<StoredKeyword> = old
        .into_iter()
        .filter(|old| {
            let key = path_key(&old.path);
            !stored
                .keywords
                .iter()
                .any(|known| path_key(&known.path) == key)
        })
        .collect();
    stored.keywords.extend(kept.iter().cloned());
    kept
}

/// Folders that photos were renamed in or moved to, and that were not listed and read since.
fn unread_after_moves() -> HashSet<PathBuf> {
    let mut moved = moved_photos::folders();
    // Other tests move photos at the same time.
    #[cfg(test)]
    moved.retain(|folder| tests::is_own(folder));
    if let Some(index) = index::get() {
        moved.retain(|folder| {
            // An old row of the folder, under a root it no longer belongs to, stays unlisted.
            roots::locate_dir(folder).is_some_and(|(root, rel)| {
                let is_unread = index.read(|conn| {
                    conn.prepare_cached(
                        "SELECT d.listed_key IS NULL OR EXISTS (SELECT 1 FROM files f
                           JOIN images i ON i.file_id = f.file_id WHERE f.dir_id = d.dir_id AND i.pending = 1)
                         FROM dirs d WHERE d.root_id = ?1 AND d.rel_path = ?2",
                    )?
                    .query_row([&root.id, &rel], |row| row.get(0))
                    .optional()
                });
                // A folder outside the library that nobody opened has no row.
                is_unread.map_or(true, |is_unread| {
                    is_unread.unwrap_or_else(|| folder.try_exists().unwrap_or(true))
                })
            })
        });
    }
    moved
}

/// Waits for the renames and moves that run in `folders` or anywhere else, then reads the photos that
/// they left unread in the index: it forgets a photo whose old name is gone (#1013). No other rename
/// or move there starts before the action is dropped. `more` gives further folders to hold.
fn settle_moves(
    mut more: impl FnMut() -> Result<HashSet<PathBuf>, String>,
) -> Result<Option<FileAction>, String> {
    let (mut held, mut read) = (HashSet::new(), HashSet::new());
    let mut action = None;
    loop {
        let start = moved_photos::now();
        let mut folders = moving_folders();
        index::barrier();
        let mut unread = unread_after_moves();
        folders.extend(more()?);
        folders.extend(moving_folders());
        if moved_photos::now() != start {
            // A move ended in between, so the lists can lack its photos.
            continue;
        }
        folders.extend(unread.iter().cloned());
        if !folders.is_subset(&held) {
            held.extend(folders);
            // The old one first: the new one would wait for it.
            drop(action.take());
            action = Some(begin_in(&held)?);
            continue;
        }
        unread.retain(|folder| read.insert(folder.clone()));
        if unread.is_empty() {
            return Ok(action);
        }
        for folder in unread {
            let refreshed = refresh_dir(&folder, &ListingContext::current());
            if refreshed.is_some_and(|now| now.visible_change || now.new_media) {
                emit_folder_changed(&folder.to_string_lossy());
            }
        }
    }
}

/// The photos with these keywords, and when they had these names. A rename or move of them that runs
/// now ends first: until then, the index has the old names.
pub(super) fn affected_now(moves: &Moves) -> Result<(Affected, Since), String> {
    let mut photos = Affected::new();
    let _action = settle_moves(|| {
        photos = affected(moves)?;
        let folder_of = |(path, ..): &(String, _, _)| {
            parse_virtual_path(path).0.parent().map(Path::to_path_buf)
        };
        Ok(photos.iter().filter_map(folder_of).collect())
    })?;
    Ok((photos, moved_photos::now()))
}

/// For the end of a rewrite: photos renamed meanwhile would count as unread.
fn read_moved_photos() {
    if let Err(e) = settle_moves(|| Ok(HashSet::new())) {
        log::warn!("Photos moved during a keyword change were not read: {e}");
    }
}

/// Changes a photo where it is now. No rename or move of it runs meanwhile. False when it is gone.
pub(super) fn write_photo(
    path: &str,
    since: Since,
    update: impl FnOnce(&mut ImageMetadata),
) -> bool {
    let written = since.write(path, |path| {
        let (source, sidecar) = parse_virtual_path(path);
        crate::metadata::sidecar::update_sidecar(&sidecar, &source, update).map_err(text)?;
        crate::metadata::xmp::schedule_keyword_rewrite(&source, &sidecar);
        Ok(())
    });
    if let Err(e) = &written {
        log::warn!("Keyword change skipped {}: {}", path, e);
    }
    matches!(written, Ok(Some(())))
}

/// `None` when the photo can't be read now.
pub(super) fn keywords_on(path: &str) -> Option<Vec<Vec<String>>> {
    let (source, sidecar) = parse_virtual_path(path);
    let is_readable =
        source.exists() && crate::metadata::sidecar::refuse_unreadable_overwrite(&sidecar).is_ok();
    is_readable.then(|| load_sidecar(&sidecar).meta.keywords)
}

pub(super) fn report_skipped(event: &str, photos: usize, name: Option<&String>) {
    log::warn!("{event}: {photos} photos, keyword {name:?}");
    if let Some(app) = crate::catalog::app() {
        let _ = app.emit(event, serde_json::json!({ "photos": photos, "name": name }));
    }
}

pub(super) fn finish_rewrite(moves: &Moves, kept: &[StoredKeyword], skipped: usize) {
    if skipped > 0 {
        let name = moves.0.first().and_then(|(from, _)| from.last());
        report_skipped("keyword-photos-skipped", skipped, name);
        return;
    }
    if kept.is_empty() {
        return;
    }
    read_moved_photos();
    if has_unread_photos() || still_used(moves) {
        return;
    }
    let result = change(|stored| {
        stored.keywords.retain(|keyword| {
            !kept
                .iter()
                .any(|kept| path_key(&kept.path) == path_key(&keyword.path))
        });
    });
    if let Err(e) = result {
        log::warn!("Old keyword not removed from the list: {}", e);
    }
}

/// The index can list a photo twice, with an old row under a root it no longer belongs to.
fn still_used(moves: &Moves) -> bool {
    affected(moves).map_or(true, |photos| {
        photos.iter().any(|(path, ..)| {
            is_still_there(path)
                && keywords_on(path)
                    .is_none_or(|keywords| keywords.iter().any(|path| moves.target(path).is_some()))
        })
    })
}

/// Undo of a merge: the entries the merge made leave the list again. One with settings, such as
/// "private", stays at first, because a photo that can't be reached now keeps the keyword.
pub(super) fn forget_created(created: &[Vec<String>], keep_settings: bool) -> Result<(), String> {
    let leaves = |keyword: &StoredKeyword| {
        created.contains(&keyword.path)
            && !(keep_settings && keyword.flags != KeywordFlags::default())
    };
    if with_store(|stored| !stored.keywords.iter().any(leaves)) {
        return Ok(());
    }
    change(|stored| stored.keywords.retain(|keyword| !leaves(keyword)))
}

/// A photo that got the keyword after the merge, such as a virtual copy, keeps it and its settings.
/// A keyword that photos `already_used` before the merge goes back to what it was. One that may be `left`
/// on a photo that the undo missed stands for the merged keyword there, and keeps its settings.
pub(super) fn finish_restore(
    created: &[Vec<String>],
    already_used: &[Vec<String>],
    left: &HashSet<Vec<String>>,
) {
    if !created.is_empty() {
        read_moved_photos();
    }
    if has_unread_photos() {
        return;
    }
    let stored = stored_paths();
    let unused: Vec<Vec<String>> = created
        .iter()
        .filter(|path| {
            stored.contains(path)
                && !left.contains(*path)
                && (already_used.contains(path) || !still_used(&Moves::single(path.to_vec(), None)))
        })
        .cloned()
        .collect();
    if let Err(e) = forget_created(&unused, false) {
        log::warn!(
            "Keyword of an undone merge not removed from the list: {}",
            e
        );
    }
}

#[cfg(test)]
#[path = "rapidroom_tests.rs"]
pub(super) mod tests;
