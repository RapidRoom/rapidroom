use crate::library::albums::sync_album_path_changes;
use crate::library::file_ops::{ensure_card_tree_writable, ensure_card_writable};
use crate::library::rapidroom_delete::{self, DeleteOutcome};
use anyhow::Result;
use rayon::prelude::*;
use serde::Serialize;
use std::collections::HashSet;
use std::fs;
use std::path::Path;
use tauri::AppHandle;
#[cfg(not(target_os = "android"))]
use tauri::Manager;

#[derive(Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct FolderNode {
    pub name: String,
    pub path: String,
    pub children: Vec<FolderNode>,
    pub is_dir: bool,
    pub image_count: usize,
    pub has_subdirs: bool,
    pub modified: u64,
    pub created: u64,
    pub offline: bool,
}

fn has_subdirs(path: &Path) -> bool {
    if let Ok(entries) = std::fs::read_dir(path) {
        for entry in entries.filter_map(Result::ok) {
            if let Ok(file_type) = entry.file_type()
                && file_type.is_dir()
            {
                let name = entry.file_name();
                if !name.to_string_lossy().starts_with('.') {
                    return true;
                }
            }
        }
    }
    false
}

fn scan_dir_lazy(
    path: &Path,
    expanded_folders: &HashSet<&str>,
    show_image_counts: bool,
    prefetch_one_level: bool,
) -> Result<(Vec<FolderNode>, usize), std::io::Error> {
    let entries = match std::fs::read_dir(path) {
        Ok(entries) => entries,
        Err(e) => {
            log::warn!("Could not scan directory '{}': {}", path.display(), e);
            return Ok((Vec::new(), 0));
        }
    };

    let mut subdirs = Vec::new();
    let mut current_dir_image_count = 0;

    for entry in entries.filter_map(Result::ok) {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        let file_name = entry.file_name();
        if file_name.to_string_lossy().starts_with('.') {
            continue;
        }

        if file_type.is_dir() {
            subdirs.push(entry);
        } else if show_image_counts
            && file_type.is_file()
            && crate::decode::formats::is_supported_image_file(&file_name)
        {
            current_dir_image_count += 1;
        }
    }

    let mut children_folders = subdirs
        .into_par_iter()
        .filter_map(|entry| {
            let meta = entry.metadata().ok()?;
            let mod_time = meta.modified().unwrap_or(std::time::SystemTime::UNIX_EPOCH);
            let cre_time = meta.created().unwrap_or(mod_time);
            let to_secs = |t: std::time::SystemTime| {
                t.duration_since(std::time::SystemTime::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_secs()
            };

            let current_path = entry.path();
            let path_str = current_path.to_string_lossy().into_owned();
            let is_expanded = expanded_folders.contains(path_str.as_str());

            let should_scan = is_expanded || prefetch_one_level;
            let next_prefetch = is_expanded;

            let (grand_children, sub_dir_own_images) = if should_scan {
                match scan_dir_lazy(
                    &current_path,
                    expanded_folders,
                    show_image_counts,
                    next_prefetch,
                ) {
                    Ok(result) => result,
                    Err(e) => return Some(Err(e)),
                }
            } else {
                let count = if show_image_counts {
                    crate::library::folder_counts::count_photos(&current_path, false)
                        .map(|result| result.count)
                        .unwrap_or(0)
                } else {
                    0
                };
                (Vec::new(), count)
            };

            let has_any_subdirs = if should_scan {
                grand_children.iter().any(|c| c.is_dir)
            } else {
                has_subdirs(&current_path)
            };

            Some(Ok(FolderNode {
                name: entry.file_name().to_string_lossy().into_owned(),
                path: path_str,
                children: grand_children,
                is_dir: true,
                image_count: sub_dir_own_images,
                has_subdirs: has_any_subdirs,
                modified: to_secs(mod_time),
                created: to_secs(cre_time),
                offline: false,
            }))
        })
        .collect::<Result<Vec<_>, _>>()?;

    children_folders.sort_by_key(|a| a.name.to_lowercase());

    Ok((children_folders, current_dir_image_count))
}

fn get_folder_tree_sync(
    path: String,
    expanded_folders: Vec<String>,
    show_image_counts: bool,
) -> Result<FolderNode, String> {
    let root_path = Path::new(&path);
    if !root_path.is_dir() {
        return Err(format!("Directory does not exist: {}", path));
    }

    let (modified, created) = root_path
        .metadata()
        .map(|m| {
            let mod_time = m.modified().unwrap_or(std::time::SystemTime::UNIX_EPOCH);
            let cre_time = m.created().unwrap_or(mod_time);
            (
                mod_time
                    .duration_since(std::time::SystemTime::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_secs(),
                cre_time
                    .duration_since(std::time::SystemTime::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_secs(),
            )
        })
        .unwrap_or((0, 0));

    let expanded_set: HashSet<&str> = expanded_folders.iter().map(|s| s.as_str()).collect();

    let (children, own_count) = scan_dir_lazy(root_path, &expanded_set, show_image_counts, true)
        .map_err(|e| e.to_string())?;

    let has_subdirs = children.iter().any(|c| c.is_dir);

    let name = match root_path.file_name() {
        Some(n) => n.to_string_lossy().into_owned(),
        None => {
            let trimmed = path.trim_end_matches(&['/', '\\'][..]);
            if trimmed.is_empty() {
                path.clone()
            } else {
                trimmed.to_string()
            }
        }
    };

    Ok(FolderNode {
        name,
        path: path.clone(),
        children,
        is_dir: true,
        image_count: own_count,
        has_subdirs,
        modified,
        created,
        offline: false,
    })
}

fn get_folder_tree_with_snapshot(
    path: String,
    expanded_folders: Vec<String>,
    show_image_counts: bool,
    app_handle: &AppHandle,
) -> Result<FolderNode, String> {
    if let Err(error) = fs::read_dir(&path) {
        let enabled = crate::app::settings::load_settings(app_handle.clone())
            .unwrap_or_default()
            .enable_offline_browsing
            .unwrap_or(true);
        if enabled {
            let snapshot = crate::library::offline::load_snapshot(app_handle, &path, false)
                .ok()
                .flatten()
                .or_else(|| {
                    crate::library::offline::load_snapshot(app_handle, &path, true)
                        .ok()
                        .flatten()
                });
            if let Some(snapshot) = snapshot {
                let name = Path::new(&path)
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_else(|| path.clone());
                return Ok(FolderNode {
                    name,
                    path,
                    children: Vec::new(),
                    is_dir: true,
                    image_count: snapshot.images.len(),
                    has_subdirs: false,
                    modified: 0,
                    created: 0,
                    offline: true,
                });
            }
        }
        return Err(error.to_string());
    }
    get_folder_tree_sync(path, expanded_folders, show_image_counts)
}

#[tauri::command]
pub async fn get_folder_children(
    path: String,
    show_image_counts: bool,
) -> Result<Vec<FolderNode>, String> {
    match tauri::async_runtime::spawn_blocking(move || {
        let root_path = Path::new(&path);
        if !root_path.is_dir() {
            return Err(format!("Directory does not exist: {}", path));
        }
        let empty_set = HashSet::new();
        let (children, _) = scan_dir_lazy(root_path, &empty_set, show_image_counts, false)
            .map_err(|e| e.to_string())?;

        Ok(children)
    })
    .await
    {
        Ok(Ok(children)) => Ok(children),
        Ok(Err(e)) => Err(e),
        Err(e) => Err(format!("Task failed: {}", e)),
    }
}

#[tauri::command]
pub async fn get_folder_tree(
    path: String,
    expanded_folders: Vec<String>,
    show_image_counts: bool,
    app_handle: AppHandle,
) -> Result<FolderNode, String> {
    match tauri::async_runtime::spawn_blocking(move || {
        get_folder_tree_with_snapshot(path, expanded_folders, show_image_counts, &app_handle)
    })
    .await
    {
        Ok(Ok(folder_node)) => Ok(folder_node),
        Ok(Err(e)) => Err(e),
        Err(e) => Err(format!("Failed to execute folder tree task: {}", e)),
    }
}

#[tauri::command]
pub async fn get_pinned_folder_trees(
    paths: Vec<String>,
    expanded_folders: Vec<String>,
    show_image_counts: bool,
    app_handle: AppHandle,
) -> Result<Vec<FolderNode>, String> {
    let result = tauri::async_runtime::spawn_blocking(move || {
        let results: Vec<Result<FolderNode, String>> = paths
            .par_iter()
            .map(|path| {
                get_folder_tree_with_snapshot(
                    path.clone(),
                    expanded_folders.clone(),
                    show_image_counts,
                    &app_handle,
                )
            })
            .collect();

        let mut folder_nodes = Vec::new();
        for result in results {
            match result {
                Ok(node) => folder_nodes.push(node),
                Err(e) => log::warn!("Failed to get tree for pinned folder: {}", e),
            }
        }
        folder_nodes
    })
    .await;

    match result {
        Ok(nodes) => Ok(nodes),
        Err(e) => Err(format!("Task failed: {}", e)),
    }
}

#[tauri::command]
pub fn create_folder(path: String) -> Result<(), String> {
    let path_obj = Path::new(&path);
    ensure_card_writable(path_obj)?;
    if let (Some(parent), Some(new_folder_name_os)) = (path_obj.parent(), path_obj.file_name())
        && let Some(new_folder_name) = new_folder_name_os.to_str()
        && parent.exists()
    {
        for entry in fs::read_dir(parent).map_err(|e| e.to_string())? {
            if let Ok(entry) = entry
                && entry.file_name().to_string_lossy().to_lowercase()
                    == new_folder_name.to_lowercase()
            {
                return Err("A folder with that name already exists.".to_string());
            }
        }
    }
    fs::create_dir_all(&path).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn rename_folder(path: String, new_name: String, app_handle: AppHandle) -> Result<(), String> {
    let new_folder_str = rename_folder_on_disk(&path, &new_name)?;
    sync_album_path_changes(&app_handle, None, None, Some((&path, &new_folder_str)));
    Ok(())
}

pub(crate) fn rename_folder_on_disk(path: &str, new_name: &str) -> Result<String, String> {
    let p = Path::new(path);
    ensure_card_tree_writable(p)?;
    if !p.is_dir() {
        return Err("Path is not a directory.".to_string());
    }
    if let Some(parent) = p.parent() {
        for entry in fs::read_dir(parent).map_err(|e| e.to_string())? {
            if let Ok(entry) = entry
                && entry.file_name().to_string_lossy().to_lowercase() == new_name.to_lowercase()
                && entry.path() != p
            {
                return Err("A folder with that name already exists.".to_string());
            }
        }
        let new_path = parent.join(new_name);
        fs::rename(p, &new_path).map_err(|e| e.to_string())?;
        Ok(new_path.to_string_lossy().into_owned())
    } else {
        Err("Could not determine parent directory.".to_string())
    }
}

#[tauri::command]
pub fn delete_folder(path: String, app_handle: AppHandle) -> Result<DeleteOutcome, String> {
    let outcome = delete_folder_on_disk(&path)?;
    if outcome.not_trashed.is_empty() {
        let mut deletions = HashSet::new();
        deletions.insert(path);
        sync_album_path_changes(&app_handle, None, Some(&deletions), None);
    }
    Ok(outcome)
}

/// Moves the folder to the trash. If the trash refuses it, the folder stays and the outcome says so.
pub(crate) fn delete_folder_on_disk(path: &str) -> Result<DeleteOutcome, String> {
    ensure_card_tree_writable(Path::new(path))?;
    Ok(rapidroom_delete::trash_folder(
        path,
        &rapidroom_delete::system_trash,
    ))
}

/// Permanent delete of a folder the trash refused, after the user said yes.
#[tauri::command]
pub fn delete_folder_permanently(path: String, app_handle: AppHandle) -> Result<(), String> {
    ensure_card_tree_writable(Path::new(&path))?;
    fs::remove_dir_all(&path).map_err(|e| e.to_string())?;

    let mut deletions = HashSet::new();
    deletions.insert(path);
    sync_album_path_changes(&app_handle, None, Some(&deletions), None);
    Ok(())
}

fn get_internal_library_root_path(app_handle: &AppHandle) -> Result<std::path::PathBuf, String> {
    #[cfg(not(target_os = "android"))]
    {
        let library_dir = app_handle
            .path()
            .app_data_dir()
            .map_err(|e| e.to_string())?
            .join("library");

        if !library_dir.exists() {
            fs::create_dir_all(&library_dir).map_err(|e| e.to_string())?;
        }
        Ok(library_dir)
    }
    #[cfg(target_os = "android")]
    {
        let _ = app_handle;
        crate::platform::android::get_android_internal_library_root()
    }
}

#[tauri::command]
pub fn get_or_create_internal_library_root(app_handle: AppHandle) -> Result<String, String> {
    let library_root = get_internal_library_root_path(&app_handle)?;

    Ok(library_root.to_string_lossy().to_string())
}
