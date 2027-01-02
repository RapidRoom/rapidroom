use crate::catalog::index::{self, roots, rows};
use crate::library::albums::sync_album_path_changes;
use crate::library::file_ops::copy_entry;
use crate::library::file_ops::{ensure_card_tree_writable, ensure_card_writable};
use crate::library::listing::is_skipped_dir;
use crate::library::rapidroom_delete::{self, DeleteOutcome};
use anyhow::Result;
use rayon::prelude::*;
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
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
            if entry.file_type().is_ok_and(|file_type| file_type.is_dir())
                && !is_skipped_dir(&entry)
            {
                return true;
            }
        }
    }
    false
}

fn indexed_image_count(path: &Path) -> Option<usize> {
    let (root, rel_path) = roots::locate_dir(path)?;
    let (filter, extra) = rows::subtree_filter(&rel_path);
    let (dirs, unlisted, count) = index::get()?
        .read(|conn| {
            conn.prepare_cached(&format!(
                "SELECT count(*), coalesce(sum(listed_key IS NULL), 0), coalesce(sum(photo_count), 0)
                 FROM dirs WHERE {filter}"
            ))?
            .query_row(
                rusqlite::params_from_iter(rows::subtree_params(&root.id, extra)),
                |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?, row.get::<_, i64>(2)?)),
            )
        })
        .ok()?;
    (dirs > 0 && unlisted == 0).then_some(count as usize)
}

fn indexed_children(path: &Path, show_image_counts: bool) -> Option<(Vec<FolderNode>, usize)> {
    let (root, rel_path) = roots::locate_dir(path)?;
    let (filter, extra) = rows::subtree_filter(&rel_path);
    let dirs: Vec<(String, i64)> = index::get()?
        .read(|conn| {
            conn.prepare_cached(&format!(
                "SELECT rel_path, photo_count FROM dirs WHERE {filter}"
            ))?
            .query_map(
                rusqlite::params_from_iter(rows::subtree_params(&root.id, extra)),
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?
            .collect()
        })
        .ok()?;
    let counts: HashMap<&str, usize> = dirs
        .iter()
        .map(|(rel, count)| (rel.as_str(), *count as usize))
        .collect();
    let mut subdirs: HashMap<&str, Vec<&str>> = HashMap::new();
    for (rel, _) in &dirs {
        if let Some(parent) = roots::rel_parent(rel) {
            subdirs.entry(parent).or_default().push(rel);
        }
    }
    fn nodes(
        path: &Path,
        rel: &str,
        subdirs: &HashMap<&str, Vec<&str>>,
        counts: &HashMap<&str, usize>,
        show_image_counts: bool,
    ) -> Vec<FolderNode> {
        let mut children: Vec<FolderNode> = subdirs
            .get(rel)
            .into_iter()
            .flatten()
            .map(|child| {
                let name = child.rsplit_once('/').map_or(*child, |(_, name)| name);
                let child_path = path.join(name);
                let grand_children = nodes(&child_path, child, subdirs, counts, show_image_counts);
                let image_count = if show_image_counts { counts[child] } else { 0 };
                FolderNode {
                    name: name.to_string(),
                    path: child_path.to_string_lossy().into_owned(),
                    has_subdirs: !grand_children.is_empty(),
                    children: grand_children,
                    is_dir: true,
                    image_count,
                    modified: 0,
                    created: 0,
                    offline: true,
                }
            })
            .collect();
        children.sort_by_key(|a| a.name.to_lowercase());
        children
    }
    let own_count = if show_image_counts {
        counts.get(rel_path.as_str()).copied().unwrap_or(0)
    } else {
        0
    };
    Some((
        nodes(path, &rel_path, &subdirs, &counts, show_image_counts),
        own_count,
    ))
}

fn folder_children(
    path: &Path,
    offline: bool,
    expanded_folders: &HashSet<&str>,
    show_image_counts: bool,
    prefetch_one_level: bool,
) -> Result<(Vec<FolderNode>, usize), String> {
    if offline {
        return indexed_children(path, show_image_counts)
            .ok_or_else(|| format!("Directory is offline: {}", path.display()));
    }
    if !path.is_dir() {
        return Err(format!("Directory does not exist: {}", path.display()));
    }
    scan_dir_lazy(
        path,
        expanded_folders,
        show_image_counts,
        prefetch_one_level,
    )
    .map_err(|e| e.to_string())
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
        .filter(|entry| !is_skipped_dir(entry))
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
                    indexed_image_count(&current_path).unwrap_or_else(|| {
                        crate::library::folder_counts::count_photos(&current_path, false)
                            .map(|result| result.count)
                            .unwrap_or(0)
                    })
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
    let expanded_set: HashSet<&str> = expanded_folders.iter().map(|s| s.as_str()).collect();
    let offline = roots::unavailable_root(root_path).is_some();
    let (children, own_count) =
        folder_children(root_path, offline, &expanded_set, show_image_counts, true)?;

    let metadata = if offline {
        None
    } else {
        root_path.metadata().ok()
    };
    let (modified, created) = metadata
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
        offline,
    })
}

fn get_folder_tree_with_snapshot(
    path: String,
    expanded_folders: Vec<String>,
    show_image_counts: bool,
    app_handle: &AppHandle,
) -> Result<FolderNode, String> {
    let offline_node = |path: String, image_count: usize| {
        let name = Path::new(&path)
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.clone());
        FolderNode {
            name,
            path,
            children: Vec::new(),
            is_dir: true,
            image_count,
            has_subdirs: false,
            modified: 0,
            created: 0,
            offline: true,
        }
    };
    let live = |node: FolderNode| {
        crate::library::offline::mark_online(&node.path, &[]);
        Ok(node)
    };
    match get_folder_tree_sync(path.clone(), expanded_folders, show_image_counts) {
        Ok(node) if node.children.is_empty() && !node.has_subdirs => {
            // An empty root may be the bare mountpoint of a share that is gone.
            match crate::library::offline::offline_folder_rows(app_handle, &path, false) {
                Some(count) => Ok(offline_node(path, count)),
                None => Ok(node),
            }
        }
        Ok(node) if node.offline => Ok(node),
        Ok(node) => live(node),
        Err(error) => match crate::library::offline::offline_folder_rows(app_handle, &path, true) {
            Some(count) => Ok(offline_node(path, count)),
            None => Err(error),
        },
    }
}

#[tauri::command]
pub async fn get_folder_children(
    path: String,
    expanded_folders: Vec<String>,
    show_image_counts: bool,
) -> Result<Vec<FolderNode>, String> {
    match tauri::async_runtime::spawn_blocking(move || {
        let expanded_set: HashSet<&str> = expanded_folders.iter().map(String::as_str).collect();
        let path = Path::new(&path);
        let offline = roots::unavailable_root(path).is_some();
        folder_children(path, offline, &expanded_set, show_image_counts, false)
            .map(|(children, _)| children)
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

#[tauri::command(async)]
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

#[tauri::command(async)]
pub fn rename_folder(path: String, new_name: String, app_handle: AppHandle) -> Result<(), String> {
    let _action = crate::library::rapidroom_file_actions::begin(&[&path])?;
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
        let moved = [(p.to_path_buf(), new_path.clone())];
        crate::catalog::index::note_paths_moved(&moved);
        crate::library::rapidroom_batch_undo::follow_moves(&moved);
        Ok(new_path.to_string_lossy().into_owned())
    } else {
        Err("Could not determine parent directory.".to_string())
    }
}

#[tauri::command(async)]
pub fn delete_folder(path: String, app_handle: AppHandle) -> Result<DeleteOutcome, String> {
    let _action = crate::library::rapidroom_file_actions::begin(&[&path])?;
    let outcome = delete_folder_on_disk(&path)?;
    if outcome.not_trashed.is_empty() {
        crate::catalog::index::note_paths_deleted(&[PathBuf::from(&path)]);
        let mut deletions = HashSet::new();
        deletions.insert(path);
        sync_album_path_changes(&app_handle, None, Some(&deletions), None);
    }
    Ok(outcome)
}

#[tauri::command(async)]
pub fn move_folder(
    path: String,
    destination: String,
    app_handle: AppHandle,
) -> Result<String, String> {
    let source = Path::new(&path);
    ensure_card_tree_writable(source)?;
    ensure_card_writable(Path::new(&destination))?;
    let name = source
        .file_name()
        .ok_or_else(|| "Could not determine the folder name.".to_string())?;
    let target = Path::new(&destination).join(name);
    if target.starts_with(source) {
        return Err("A folder cannot be moved into itself.".to_string());
    }
    if target.exists() {
        return Err("A folder with that name already exists.".to_string());
    }
    let _action = crate::library::rapidroom_file_actions::begin(&[source, &target])?;
    fs::rename(source, &target).map_err(|e| e.to_string())?;
    let moved = [(source.to_path_buf(), target.clone())];
    crate::catalog::index::note_paths_moved(&moved);
    crate::library::rapidroom_batch_undo::follow_moves(&moved);
    let target = target.to_string_lossy().into_owned();
    sync_album_path_changes(&app_handle, None, None, Some((&path, &target)));
    Ok(target)
}

#[tauri::command]
pub async fn copy_folder(
    path: String,
    destination: String,
    app_handle: AppHandle,
) -> Result<String, String> {
    let source = PathBuf::from(&path);
    ensure_card_writable(Path::new(&destination))?;
    let name = source
        .file_name()
        .ok_or_else(|| "Could not determine the folder name.".to_string())?;
    let target = Path::new(&destination).join(name);
    if target.starts_with(&source) {
        return Err("A folder cannot be copied into itself.".to_string());
    }
    if target.exists() {
        return Err("A folder with that name already exists.".to_string());
    }
    tauri::async_runtime::spawn_blocking(move || {
        let _card_use = crate::library::rapidroom_eject::CardUse::hold(
            [&source, &target].map(|p| p.to_string_lossy()),
        );
        let _action = crate::library::rapidroom_file_actions::begin(&[&source, &target])?;
        copy_tree(&app_handle, &source, &target)?;
        Ok(target.to_string_lossy().into_owned())
    })
    .await
    .map_err(|e| e.to_string())?
}

fn copy_tree(app_handle: &AppHandle, source: &Path, target: &Path) -> Result<(), String> {
    fs::create_dir(target).map_err(|e| e.to_string())?;
    let mut created = vec![(target.to_path_buf(), true)];
    let copied = walkdir::WalkDir::new(source)
        .min_depth(1)
        .into_iter()
        .try_for_each(|entry| {
            let entry = entry.map_err(|e| e.to_string())?;
            let relative = entry
                .path()
                .strip_prefix(source)
                .map_err(|e| e.to_string())?;
            let dest = target.join(relative);
            if entry.file_type().is_dir() {
                fs::create_dir(&dest).map_err(|e| e.to_string())?;
                created.push((dest, true));
            } else if entry.file_type().is_file()
                || (entry.path_is_symlink() && entry.path().is_file())
            {
                created.push((dest.clone(), false));
                copy_entry(app_handle, entry.path(), &dest)
                    .map_err(|e| format!("Copy failed for {}: {}", entry.path().display(), e))?;
            }
            Ok(())
        });
    if copied.is_ok() {
        crate::library::rapidroom_copy_undo::note_folder_copy(target, &created);
    } else {
        for (path, is_dir) in created.iter().rev() {
            let removed = if *is_dir {
                fs::remove_dir(path)
            } else {
                fs::remove_file(path)
            };
            if let Err(err) = removed
                && err.kind() != std::io::ErrorKind::NotFound
            {
                log::warn!(
                    "Could not remove {} from the partial copy: {}",
                    path.display(),
                    err
                );
            }
        }
    }
    copied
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
#[tauri::command(async)]
pub fn delete_folder_permanently(path: String, app_handle: AppHandle) -> Result<(), String> {
    ensure_card_tree_writable(Path::new(&path))?;
    let _action = crate::library::rapidroom_file_actions::begin(&[&path])?;
    fs::remove_dir_all(&path).map_err(|e| e.to_string())?;

    crate::catalog::index::note_paths_deleted(&[PathBuf::from(&path)]);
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
