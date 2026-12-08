//! Immich exports that were rendered but could not be uploaded. They stay in
//! `immich-exports/<batch>/` of the app cache so the user can recover them.
//! The storage panel shows their size and can clear them, and files older than
//! 30 days are removed at startup.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};
use tauri::{AppHandle, Manager};
use walkdir::WalkDir;

pub(super) const FOLDER: &str = "immich-exports";
const MAX_AGE: Duration = Duration::from_secs(30 * 24 * 60 * 60);

fn exports_dir(cache_dir: &Path) -> PathBuf {
    cache_dir.join(FOLDER)
}

pub fn exports_size(cache_dir: &Path) -> u64 {
    WalkDir::new(exports_dir(cache_dir))
        .into_iter()
        .filter_map(|entry| entry.ok())
        .filter_map(|entry| entry.metadata().ok())
        .filter(|meta| meta.is_file())
        .map(|meta| meta.len())
        .sum()
}

/// Removes every kept export except those of a batch that is still running.
pub fn clear_exports(cache_dir: &Path) -> Result<(), String> {
    clear_in(&exports_dir(cache_dir), &super::uploads::export_running)
}

/// Removes kept exports older than 30 days, and the batch folders left empty.
pub(super) fn prune_on_start(app_handle: &AppHandle) {
    match app_handle.path().app_cache_dir() {
        Ok(cache_dir) => {
            tauri::async_runtime::spawn_blocking(move || {
                prune_in(
                    &exports_dir(&cache_dir),
                    SystemTime::now(),
                    &super::uploads::export_running,
                );
            });
        }
        Err(e) => log::warn!("Could not locate the Immich exports cache: {e}"),
    }
}

fn clear_in(root: &Path, running: &dyn Fn(&Path) -> bool) -> Result<(), String> {
    let Ok(entries) = fs::read_dir(root) else {
        return Ok(());
    };
    let mut failed = None;
    for entry in entries.flatten() {
        let path = entry.path();
        if running(&path) {
            continue;
        }
        let removed = if path.is_dir() {
            fs::remove_dir_all(&path)
        } else {
            fs::remove_file(&path)
        };
        if let Err(e) = removed {
            failed = Some(format!("Could not remove {}: {e}", path.display()));
        }
    }
    failed.map_or(Ok(()), Err)
}

fn prune_in(root: &Path, now: SystemTime, running: &dyn Fn(&Path) -> bool) {
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let folder = entry.path();
        if !folder.is_dir() || running(&folder) {
            continue;
        }
        for (path, meta) in fs::read_dir(&folder)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|file| Some((file.path(), file.metadata().ok()?)))
            .filter(|(_, meta)| meta.is_file())
        {
            let old = meta
                .modified()
                .ok()
                .and_then(|modified| now.duration_since(modified).ok())
                .is_some_and(|age| age > MAX_AGE);
            if old && let Err(e) = fs::remove_file(&path) {
                log::warn!("Could not remove old Immich export {}: {e}", path.display());
            }
        }
        // Fails while the folder still holds a newer file, which is what we want.
        let _ = fs::remove_dir(&folder);
    }
}

#[tauri::command]
pub async fn clear_immich_exports(app_handle: AppHandle) -> Result<(), String> {
    let cache_dir = app_handle
        .path()
        .app_cache_dir()
        .map_err(|e| e.to_string())?;
    tauri::async_runtime::spawn_blocking(move || clear_exports(&cache_dir))
        .await
        .map_err(|e| e.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kept_export(root: &Path, batch: &str, name: &str, bytes: usize, age_days: u64) -> PathBuf {
        let folder = root.join(FOLDER).join(batch);
        fs::create_dir_all(&folder).unwrap();
        let path = folder.join(name);
        fs::write(&path, vec![0u8; bytes]).unwrap();
        let modified = SystemTime::now() - Duration::from_secs(age_days * 24 * 60 * 60);
        filetime::set_file_mtime(&path, filetime::FileTime::from_system_time(modified)).unwrap();
        path
    }

    #[test]
    fn size_adds_up_the_kept_files_of_every_batch() {
        let cache = tempfile::tempdir().unwrap();
        assert_eq!(exports_size(cache.path()), 0);
        kept_export(cache.path(), "a", "one.jpg", 100, 0);
        kept_export(cache.path(), "a", "two.jpg", 50, 0);
        kept_export(cache.path(), "b", "three.jpg", 7, 0);
        assert_eq!(exports_size(cache.path()), 157);
    }

    #[test]
    fn clearing_keeps_a_batch_that_is_still_uploading() {
        let cache = tempfile::tempdir().unwrap();
        let done = kept_export(cache.path(), "failed", "one.jpg", 10, 1);
        let running = kept_export(cache.path(), "running", "two.jpg", 10, 0);
        let running_folder = running.parent().unwrap().to_path_buf();
        clear_in(&exports_dir(cache.path()), &|folder| {
            folder == running_folder
        })
        .unwrap();
        assert!(!done.exists());
        assert!(!done.parent().unwrap().exists());
        assert!(running.exists());
        clear_exports(cache.path()).unwrap();
        assert_eq!(exports_size(cache.path()), 0);
        // Nothing to clear is fine.
        clear_exports(cache.path()).unwrap();
        clear_exports(&cache.path().join("missing")).unwrap();
    }

    #[test]
    fn files_older_than_thirty_days_go_and_newer_ones_stay() {
        let cache = tempfile::tempdir().unwrap();
        let old = kept_export(cache.path(), "mixed", "old.jpg", 10, 31);
        let new = kept_export(cache.path(), "mixed", "new.jpg", 10, 29);
        let all_old = kept_export(cache.path(), "stale", "old.jpg", 10, 90);
        let running = kept_export(cache.path(), "running", "old.jpg", 10, 60);
        let running_folder = running.parent().unwrap().to_path_buf();
        prune_in(&exports_dir(cache.path()), SystemTime::now(), &|folder| {
            folder == running_folder
        });
        assert!(!old.exists());
        assert!(new.exists());
        assert!(!all_old.exists());
        assert!(!all_old.parent().unwrap().exists());
        assert!(running.exists());
    }
}
