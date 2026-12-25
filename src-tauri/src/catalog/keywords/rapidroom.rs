use super::*;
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

/// A photo that isn't read yet may hold a keyword that nobody knows of.
fn has_unread_photos() -> bool {
    index::get().is_none_or(|index| {
        index
            .read(|conn| {
                conn.query_row(
                    "SELECT EXISTS (SELECT 1 FROM images WHERE pending = 1)",
                    [],
                    |row| row.get(0),
                )
            })
            .unwrap_or(true)
    })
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
    if kept.is_empty() || has_unread_photos() || still_used(moves) {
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
            let metadata = crate::metadata::sidecar::load_sidecar(&parse_virtual_path(path).1);
            let keywords = &metadata.meta.keywords;
            keywords.iter().any(|path| moves.target(path).is_some())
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
/// A keyword that photos `already_used` before the merge goes back to what it was.
pub(super) fn finish_restore(
    created: &[Vec<String>],
    already_used: &[Vec<String>],
    skipped: usize,
) {
    if skipped > 0 || has_unread_photos() {
        return;
    }
    let left = stored_paths();
    let unused: Vec<Vec<String>> = created
        .iter()
        .filter(|path| {
            left.contains(path)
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
