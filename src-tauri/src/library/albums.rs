use crate::app::settings::load_settings;
use crate::library::file_ops::{
    CARD_READ_ONLY_ERROR, is_card_read_only_path, is_cloud_placeholder, write_file_atomic,
};
use crate::library::listing::{ImageFile, assign_group_ids, build_image_file, modified_secs};
use crate::library::sidecars::parse_virtual_path;
use anyhow::Result;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use tauri::{AppHandle, Emitter, Manager};
#[path = "rapidroom_albums.rs"]
mod rapidroom_albums;
use rapidroom_albums::*;
pub use rapidroom_albums::{
    __cmd__get_albums_snapshot, __cmd__list_smart_album_images,
    __tauri_command_name_get_albums_snapshot, __tauri_command_name_list_smart_album_images,
    AlbumsSnapshot, get_albums_snapshot, list_smart_album_images, update_albums,
};
pub(crate) use rapidroom_albums::{finalize_rename_albums, sync_album_path_changes_checked};
// Re-exported so `albums::finalize_rename_albums_locked` stays. Callers are tests.
#[allow(unused_imports)]
pub(crate) use rapidroom_albums::finalize_rename_albums_locked;

const OPENED_ALBUM_ID: &str = "opened-files";

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum AlbumItem {
    Album {
        id: String,
        name: String,
        icon: Option<String>,
        images: Vec<String>,
    },
    Smart {
        id: String,
        name: String,
        icon: Option<String>,
        rules: serde_json::Value,
    },
    Group {
        id: String,
        name: String,
        icon: Option<String>,
        children: Vec<AlbumItem>,
    },
}

fn get_albums_path(app_handle: &AppHandle) -> Result<PathBuf, String> {
    let data_dir = app_handle
        .path()
        .app_data_dir()
        .map_err(|e| e.to_string())?;
    let albums_dir = data_dir.join("albums");
    if !albums_dir.exists() {
        fs::create_dir_all(&albums_dir).map_err(|e| e.to_string())?;
    }
    Ok(albums_dir.join("albums.json"))
}

pub fn sort_album_tree(items: &mut [AlbumItem]) {
    items.sort_by(|a, b| {
        let get_sort_key = |item: &AlbumItem| match item {
            AlbumItem::Group { name, .. } => (0, name.to_lowercase()),
            AlbumItem::Album { name, .. } | AlbumItem::Smart { name, .. } => {
                (1, name.to_lowercase())
            }
        };

        let key_a = get_sort_key(a);
        let key_b = get_sort_key(b);

        key_a.cmp(&key_b)
    });

    for item in items.iter_mut() {
        if let AlbumItem::Group { children, .. } = item {
            sort_album_tree(children);
        }
    }
}

fn lock_albums() -> MutexGuard<'static, u64> {
    ALBUMS_STATE.lock().unwrap_or_else(PoisonError::into_inner)
}

#[tauri::command]
pub fn get_albums(app_handle: AppHandle) -> Result<Vec<AlbumItem>, String> {
    let _rev = lock_albums();
    let path = get_albums_path(&app_handle)?;
    read_albums_at_path(&path)
}

#[tauri::command]
pub fn save_albums(
    tree: Vec<AlbumItem>,
    expected_revision: u64,
    app_handle: AppHandle,
) -> Result<AlbumsSnapshot, String> {
    let path = get_albums_path(&app_handle)?;
    let saved = save_albums_locked(&path, tree, expected_revision, &mut lock_albums())?;
    let _ = app_handle.emit("albums-changed", ());
    Ok(saved)
}

#[tauri::command]
pub fn add_to_album(
    album_id: String,
    paths: Vec<String>,
    app_handle: AppHandle,
) -> Result<(), String> {
    if let Some(result) = crate::integrations::immich::add_to_album(&app_handle, &album_id, &paths)
    {
        return result;
    }
    let path = get_albums_path(&app_handle)?;
    let changed = {
        let mut rev = lock_albums();
        let (_, changed) = update_albums_locked(&path, &mut rev, |tree| {
            let mut changed = false;
            if let Some(AlbumItem::Album { images, .. }) = find_album(tree, &album_id) {
                for p in paths {
                    if !images.contains(&p) {
                        images.push(p);
                        changed = true;
                    }
                }
            }
            ((), changed)
        })?;
        changed
    };
    if changed {
        let _ = app_handle.emit("albums-changed", ());
    }
    Ok(())
}

fn find_album<'a>(items: &'a mut [AlbumItem], target: &str) -> Option<&'a mut AlbumItem> {
    items.iter_mut().find_map(|item| match item {
        AlbumItem::Album { id, .. } if id == target => Some(item),
        AlbumItem::Group { children, .. } => find_album(children, target),
        AlbumItem::Album { .. } | AlbumItem::Smart { .. } => None,
    })
}

#[tauri::command]
pub fn set_opened_album(
    name: String,
    paths: Vec<String>,
    app_handle: AppHandle,
) -> Result<AlbumItem, String> {
    if paths
        .iter()
        .any(|path| is_card_read_only_path(&parse_virtual_path(path).0))
    {
        return Err(CARD_READ_ONLY_ERROR.to_string());
    }
    let path = get_albums_path(&app_handle)?;
    let opened = {
        let mut rev = lock_albums();
        let (opened, _) = update_albums_locked(&path, &mut rev, |tree| {
            let album = match find_album(tree, OPENED_ALBUM_ID) {
                Some(AlbumItem::Album { images, .. }) => {
                    *images = paths;
                    None
                }
                _ => Some(AlbumItem::Album {
                    id: OPENED_ALBUM_ID.to_string(),
                    name,
                    icon: None,
                    images: paths,
                }),
            };
            tree.extend(album);
            (find_album(tree, OPENED_ALBUM_ID).cloned(), true)
        })?;
        opened
    };
    let _ = app_handle.emit("albums-changed", ());
    opened.ok_or_else(|| "Opened files album is missing".to_string())
}

pub fn sync_album_path_changes(
    app_handle: &AppHandle,
    renames: Option<&HashMap<String, String>>,
    deletions: Option<&HashSet<String>>,
    folder_rename: Option<(&str, &str)>,
) {
    if let Err(error) =
        sync_album_path_changes_checked(app_handle, renames, deletions, folder_rename)
    {
        log::error!("Could not update album paths: {error}");
    }
}

#[tauri::command]
pub async fn get_album_images(
    paths: Vec<String>,
    read_only: Option<bool>,
    app_handle: AppHandle,
) -> Result<Vec<ImageFile>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let settings = load_settings(app_handle.clone()).unwrap_or_default();
        let read_only = read_only.unwrap_or(false);

        let mut result_list: Vec<ImageFile> = paths
            .into_par_iter()
            .filter_map(|virtual_path| {
                let (source_path, sidecar_path) = parse_virtual_path(&virtual_path);
                let metadata = fs::metadata(&source_path).ok()?;
                let size = metadata.len();
                let modified = modified_secs(Ok(metadata), &source_path);
                let is_cloud_placeholder = is_cloud_placeholder(&source_path);

                Some(build_image_file(
                    &app_handle,
                    &settings,
                    &source_path,
                    virtual_path,
                    &sidecar_path,
                    true,
                    modified,
                    size,
                    is_cloud_placeholder,
                    read_only,
                ))
            })
            .collect();

        assign_group_ids(&mut result_list, &settings);
        result_list
    })
    .await
    .map_err(|e| format!("Task failed: {}", e))
}

#[cfg(test)]
#[path = "rapidroom_albums_tests.rs"]
mod tests;
