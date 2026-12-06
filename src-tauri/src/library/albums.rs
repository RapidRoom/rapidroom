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

const OPENED_ALBUM_ID: &str = "opened-files";
const ALBUMS_CONFLICT_PREFIX: &str = "ALBUMS_CONFLICT:";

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

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AlbumsSnapshot {
    pub tree: Vec<AlbumItem>,
    pub revision: u64,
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

#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AlbumFile {
    tree: Vec<AlbumItem>,
    last_rename: Option<uuid::Uuid>,
    #[serde(skip)]
    draft_envelope: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoredAlbumEntry<T> {
    #[serde(flatten)]
    item: T,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_rename: Option<uuid::Uuid>,
}

fn empty_album_receipt(path: &Path) -> PathBuf {
    path.with_extension("empty-rename-receipt")
}

fn read_album_file(path: &Path) -> Result<AlbumFile, String> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum StoredAlbums {
        Entries(Vec<StoredAlbumEntry<AlbumItem>>),
        DraftEnvelope(AlbumFile),
    }

    let content = match fs::read_to_string(path) {
        Ok(content) => content,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(AlbumFile::default()),
        Err(err) => return Err(err.to_string()),
    };
    let mut file = match serde_json::from_str(&content).map_err(|e| e.to_string())? {
        StoredAlbums::Entries(entries) => {
            let last_rename = if entries.is_empty() {
                match fs::read_to_string(empty_album_receipt(path)) {
                    Ok(id) => Some(id.parse::<uuid::Uuid>().map_err(|e| e.to_string())?),
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
                    Err(e) => return Err(e.to_string()),
                }
            } else {
                entries[0].last_rename
            };
            AlbumFile {
                tree: entries.into_iter().map(|entry| entry.item).collect(),
                last_rename,
                draft_envelope: false,
            }
        }
        StoredAlbums::DraftEnvelope(mut file) => {
            file.draft_envelope = true;
            file
        }
    };
    sort_album_tree(&mut file.tree);
    Ok(file)
}

fn read_albums_at_path(path: &Path) -> Result<Vec<AlbumItem>, String> {
    Ok(read_album_file(path)?.tree)
}

fn write_album_file(path: &Path, file: &mut AlbumFile) -> Result<(), String> {
    sort_album_tree(&mut file.tree);
    // An empty array has no entry to carry the receipt. Publish it first:
    // until the array is emptied, readers still use the receipt in its entry.
    if file.tree.is_empty()
        && let Some(id) = file.last_rename
    {
        write_file_atomic(&empty_album_receipt(path), id.to_string().as_bytes())
            .map_err(|e| e.to_string())?;
        sync_album_directory(path)?;
    }
    let entries: Vec<_> = file
        .tree
        .iter()
        .enumerate()
        .map(|(index, item)| StoredAlbumEntry {
            item,
            last_rename: if index == 0 { file.last_rename } else { None },
        })
        .collect();
    let json = serde_json::to_vec_pretty(&entries).map_err(|e| e.to_string())?;
    write_file_atomic(path, &json).map_err(|e| e.to_string())
}

static ALBUMS_STATE: Mutex<u64> = Mutex::new(0);

fn lock_albums() -> MutexGuard<'static, u64> {
    ALBUMS_STATE.lock().unwrap_or_else(PoisonError::into_inner)
}

fn save_albums_locked(
    path: &Path,
    tree: Vec<AlbumItem>,
    expected_revision: u64,
    revision: &mut u64,
) -> Result<AlbumsSnapshot, String> {
    if expected_revision != *revision {
        return Err(format!(
            "{} Albums changed on disk (expected revision {}, current {}).",
            ALBUMS_CONFLICT_PREFIX, expected_revision, *revision
        ));
    }
    let mut file = read_album_file(path)?;
    file.tree = tree;
    write_album_file(path, &mut file)?;
    *revision += 1;
    Ok(AlbumsSnapshot {
        tree: file.tree,
        revision: *revision,
    })
}

fn update_albums_locked<F, T>(
    path: &Path,
    revision: &mut u64,
    mutate: F,
) -> Result<(T, bool), String>
where
    F: FnOnce(&mut Vec<AlbumItem>) -> (T, bool),
{
    update_album_file_locked(path, revision, |file| mutate(&mut file.tree))
}

fn update_album_file_locked<T>(
    path: &Path,
    revision: &mut u64,
    mutate: impl FnOnce(&mut AlbumFile) -> (T, bool),
) -> Result<(T, bool), String> {
    let mut file = read_album_file(path)?;
    let (value, changed) = mutate(&mut file);
    if changed {
        write_album_file(path, &mut file)?;
        *revision += 1;
    }
    Ok((value, changed))
}

#[tauri::command]
pub fn get_albums(app_handle: AppHandle) -> Result<Vec<AlbumItem>, String> {
    let _rev = lock_albums();
    let path = get_albums_path(&app_handle)?;
    read_albums_at_path(&path)
}

#[tauri::command]
pub fn get_albums_snapshot(app_handle: AppHandle) -> Result<AlbumsSnapshot, String> {
    let rev = lock_albums();
    let path = get_albums_path(&app_handle)?;
    let tree = read_albums_at_path(&path)?;
    Ok(AlbumsSnapshot {
        tree,
        revision: *rev,
    })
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

/// Runs `mutate` against the latest album tree under `ALBUMS_STATE`, writes back
/// and bumps the revision, then notifies frontend listeners.
pub fn update_albums(
    app_handle: &AppHandle,
    mutate: impl FnOnce(&mut Vec<AlbumItem>),
) -> Result<(), String> {
    let path = get_albums_path(app_handle)?;
    update_albums_locked(&path, &mut lock_albums(), |tree| {
        mutate(tree);
        ((), true)
    })?;
    let _ = app_handle.emit("albums-changed", ());
    Ok(())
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

fn apply_path_changes_to_tree(
    nodes: &mut [AlbumItem],
    renames: Option<&HashMap<String, String>>,
    deletions: Option<&HashSet<String>>,
    folder_rename: Option<(&str, &str)>,
) -> bool {
    let mut changed = false;
    fn process_nodes(
        nodes: &mut [AlbumItem],
        renames: Option<&HashMap<String, String>>,
        deletions: Option<&HashSet<String>>,
        folder_rename: Option<(&str, &str)>,
        changed: &mut bool,
    ) {
        for node in nodes.iter_mut() {
            match node {
                AlbumItem::Album { images, .. } => {
                    let mut new_images = Vec::new();

                    for img in images.drain(..) {
                        let mut current_img = img;

                        if let Some((old_folder, new_folder)) = folder_rename {
                            let img_path = Path::new(&current_img);
                            let old_path = Path::new(old_folder);
                            if let Ok(stripped) = img_path.strip_prefix(old_path) {
                                let new_img_path = Path::new(new_folder).join(stripped);
                                current_img = new_img_path.to_string_lossy().into_owned();
                                *changed = true;
                            }
                        }

                        if let Some(r) = renames {
                            if let Some(new_path) = r.get(&current_img) {
                                current_img = new_path.clone();
                                *changed = true;
                            } else if let Some((base_path, vc_id)) = current_img.rsplit_once("?vc=")
                                && let Some(new_base) = r.get(base_path)
                            {
                                current_img = format!("{}?vc={}", new_base, vc_id);
                                *changed = true;
                            }
                        }

                        let mut is_deleted = false;
                        if let Some(d) = deletions {
                            if d.contains(&current_img) {
                                is_deleted = true;
                            } else {
                                let img_path = Path::new(&current_img);
                                for del_path_str in d {
                                    let del_path = Path::new(del_path_str);
                                    if img_path.starts_with(del_path) {
                                        is_deleted = true;
                                        break;
                                    }

                                    if let Some((base_path, _)) = current_img.rsplit_once("?vc=")
                                        && base_path == del_path_str
                                    {
                                        is_deleted = true;
                                        break;
                                    }
                                }
                            }
                        }

                        if !is_deleted {
                            new_images.push(current_img);
                        } else {
                            *changed = true;
                        }
                    }
                    *images = new_images;
                }
                AlbumItem::Group { children, .. } => {
                    process_nodes(children, renames, deletions, folder_rename, changed);
                }
                AlbumItem::Smart { .. } => {}
            }
        }
    }

    process_nodes(nodes, renames, deletions, folder_rename, &mut changed);
    changed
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

pub(crate) fn sync_album_path_changes_checked(
    app_handle: &AppHandle,
    renames: Option<&HashMap<String, String>>,
    deletions: Option<&HashSet<String>>,
    folder_rename: Option<(&str, &str)>,
) -> Result<(), String> {
    crate::video::project_files::follow_moved_projects(app_handle, renames, folder_rename);
    let path = get_albums_path(app_handle)?;
    let (_, changed) = update_albums_locked(&path, &mut lock_albums(), |tree| {
        (
            (),
            apply_path_changes_to_tree(tree, renames, deletions, folder_rename),
        )
    })?;
    if changed {
        let _ = app_handle.emit("albums-changed", ());
    }
    Ok(())
}

fn sync_album_directory(path: &Path) -> Result<(), String> {
    #[cfg(unix)]
    if let Some(dir) = path.parent() {
        fs::File::open(dir)
            .and_then(|dir| dir.sync_all())
            .map_err(|e| format!("Could not sync album directory {}: {e}", dir.display()))?;
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

pub(crate) fn finalize_rename_albums_locked(
    path: &Path,
    revision: &mut u64,
    operation: uuid::Uuid,
    renames: &HashMap<String, String>,
) -> Result<(), String> {
    update_album_file_locked(path, revision, |file| {
        let pending = file.last_rename != Some(operation);
        if pending {
            apply_path_changes_to_tree(&mut file.tree, Some(renames), None, None);
            // Publish the receipt and edited paths together. Replaying a swap
            // after a crash would otherwise put the old paths back.
            file.last_rename = Some(operation);
        }
        ((), pending || file.draft_envelope)
    })?;
    sync_album_directory(path)
}

pub(crate) fn finalize_rename_albums(
    app_handle: &AppHandle,
    operation: uuid::Uuid,
    renames: &HashMap<String, String>,
) -> Result<(), String> {
    let path = get_albums_path(app_handle)?;
    finalize_rename_albums_locked(&path, &mut lock_albums(), operation, renames)?;
    let _ = app_handle.emit("albums-changed", ());
    Ok(())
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

fn validate_smart_album_scope_with_mounts(
    path: &str,
    mounts: Option<&[crate::library::linux_mounts::MountEntry]>,
) -> Result<(), String> {
    let path = Path::new(path);
    if !path.is_dir() {
        return Err("Smart album folder is not available".to_string());
    }
    let is_empty = fs::read_dir(path).is_ok_and(|mut entries| entries.next().is_none());
    if is_empty
        && mounts.is_some_and(|mounts| {
            let resolved = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
            crate::library::linux_mounts::is_unmounted_mountpoint(&resolved, mounts)
        })
    {
        return Err("Smart album folder is not available".to_string());
    }
    Ok(())
}

fn validate_smart_album_scope(path: &str) -> Result<(), String> {
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let mounts = crate::library::linux_mounts::current_mounts();
        validate_smart_album_scope_with_mounts(path, mounts.as_deref())
    }
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    {
        validate_smart_album_scope_with_mounts(path, None)
    }
}

#[tauri::command]
pub async fn list_smart_album_images(
    path: String,
    recursive: Option<bool>,
    app_handle: AppHandle,
) -> Result<Vec<ImageFile>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        validate_smart_album_scope(&path)?;
        if recursive.unwrap_or(true) {
            crate::library::listing::list_images_recursive_blocking(path, app_handle)
        } else {
            crate::library::listing::list_images_in_dir_blocking(path, app_handle)
        }
    })
    .await
    .map_err(|e| format!("Task failed: {}", e))?
}

#[cfg(test)]
mod tests {
    use super::*;

    fn album(id: &str, name: &str, images: &[&str]) -> AlbumItem {
        AlbumItem::Album {
            id: id.to_string(),
            name: name.to_string(),
            icon: None,
            images: images.iter().map(|s| (*s).to_string()).collect(),
        }
    }

    #[test]
    fn save_albums_rejects_stale_revision_after_path_sync() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("albums.json");
        let mut rev = 0u64;

        let initial = save_albums_locked(
            &path,
            vec![album("a1", "Best", &["/p/IMG_1.ARW"])],
            0,
            &mut rev,
        )
        .unwrap();
        assert_eq!(initial.revision, 1);

        // A concurrent rename updates disk under the lock and advances the revision.
        let mut renames = HashMap::new();
        renames.insert("/p/IMG_1.ARW".to_string(), "/p/trip_1.ARW".to_string());
        let (_, changed) = update_albums_locked(&path, &mut rev, |tree| {
            let c = apply_path_changes_to_tree(tree, Some(&renames), None, None);
            ((), c)
        })
        .unwrap();
        assert!(changed);
        assert_eq!(rev, 2);

        // An in-flight client save carrying revision 1 is rejected and disk keeps the new path.
        let stale_err = save_albums_locked(
            &path,
            vec![album("a1", "Favorites", &["/p/IMG_1.ARW"])],
            1,
            &mut rev,
        )
        .unwrap_err();
        assert!(
            stale_err.starts_with(ALBUMS_CONFLICT_PREFIX),
            "unexpected error: {stale_err}"
        );
        assert_eq!(
            read_albums_at_path(&path).unwrap(),
            vec![album("a1", "Best", &["/p/trip_1.ARW"])]
        );

        // Retrying against revision 2 preserves the renamed path and applies the album rename.
        let retried = save_albums_locked(
            &path,
            vec![album("a1", "Favorites", &["/p/trip_1.ARW"])],
            2,
            &mut rev,
        )
        .unwrap();
        assert_eq!(retried.revision, 3);
        assert_eq!(
            read_albums_at_path(&path).unwrap(),
            vec![album("a1", "Favorites", &["/p/trip_1.ARW"])]
        );
    }

    #[test]
    fn locked_update_merges_without_dropping_concurrent_path_changes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("albums.json");
        let mut rev = 0u64;

        save_albums_locked(
            &path,
            vec![album("a1", "Best", &["/p/IMG_1.ARW"])],
            0,
            &mut rev,
        )
        .unwrap();

        // While an import worker processes an external catalog, a move updates albums.json.
        let mut renames = HashMap::new();
        renames.insert("/p/IMG_1.ARW".to_string(), "/dst/IMG_1.ARW".to_string());
        update_albums_locked(&path, &mut rev, |tree| {
            let c = apply_path_changes_to_tree(tree, Some(&renames), None, None);
            ((), c)
        })
        .unwrap();

        // Merging the imported group under the lock preserves the moved path in unrelated albums.
        let imported_group = AlbumItem::Group {
            id: "lightroom-import:cat".to_string(),
            name: "Lightroom".to_string(),
            icon: None,
            children: vec![album("lr1", "Imported", &["/lr/A.ARW"])],
        };
        update_albums_locked(&path, &mut rev, |tree| {
            tree.push(imported_group);
            ((), true)
        })
        .unwrap();

        let final_tree = read_albums_at_path(&path).unwrap();
        assert_eq!(final_tree.len(), 2);
        assert!(final_tree.contains(&album("a1", "Best", &["/dst/IMG_1.ARW"])));
    }

    #[test]
    fn album_save_preserves_a_pending_rename_receipt() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("albums.json");
        let mut revision = 0;
        save_albums_locked(
            &path,
            vec![album("best", "Best", &["a.jpg"])],
            0,
            &mut revision,
        )
        .unwrap();
        let operation = uuid::Uuid::new_v4();
        let swap = HashMap::from([
            ("a.jpg".into(), "b.jpg".into()),
            ("b.jpg".into(), "a.jpg".into()),
        ]);
        finalize_rename_albums_locked(&path, &mut revision, operation, &swap).unwrap();
        // RapidRoom 2.5.0 deserializes the file directly as a plain array.
        let legacy: Vec<AlbumItem> = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(legacy, vec![album("best", "Best", &["b.jpg"])]);
        assert!(save_albums_locked(&path, vec![], 1, &mut revision).is_err());
        save_albums_locked(&path, vec![], 2, &mut revision).unwrap();
        assert!(
            serde_json::from_slice::<Vec<AlbumItem>>(&fs::read(&path).unwrap())
                .unwrap()
                .is_empty()
        );
        let updated = vec![album("best", "Favorites", &["b.jpg"])];
        save_albums_locked(&path, updated.clone(), 3, &mut revision).unwrap();
        finalize_rename_albums_locked(&path, &mut revision, operation, &swap).unwrap();
        assert_eq!(revision, 4);
        assert_eq!(read_albums_at_path(&path).unwrap(), updated);
    }

    #[test]
    fn missing_smart_album_scope_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        assert!(validate_smart_album_scope(dir.path().to_str().unwrap()).is_ok());
        let missing = dir.path().join("offline");
        assert!(validate_smart_album_scope(missing.to_str().unwrap()).is_err());
    }

    #[test]
    fn empty_smart_album_mountpoint_is_unavailable_only_when_its_volume_is_gone() {
        use crate::library::linux_mounts::MountEntry;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_str().unwrap();
        let mount = |fs_type: &str| MountEntry {
            mount_point: dir.path().to_path_buf(),
            fs_type: fs_type.to_string(),
            source: "test".to_string(),
        };

        assert!(validate_smart_album_scope_with_mounts(path, Some(&[mount("autofs")])).is_err());
        assert!(validate_smart_album_scope_with_mounts(path, Some(&[mount("cifs")])).is_ok());
        assert!(validate_smart_album_scope_with_mounts(path, None).is_ok());

        fs::write(dir.path().join("photo.raw"), b"not empty").unwrap();
        assert!(validate_smart_album_scope_with_mounts(path, Some(&[mount("autofs")])).is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn smart_album_mountpoint_detection_resolves_scope_symlinks() {
        use crate::library::linux_mounts::MountEntry;

        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target");
        let link = dir.path().join("link");
        fs::create_dir(&target).unwrap();
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let mounts = [MountEntry {
            mount_point: target,
            fs_type: "autofs".to_string(),
            source: "test".to_string(),
        }];

        assert!(
            validate_smart_album_scope_with_mounts(link.to_str().unwrap(), Some(&mounts)).is_err()
        );
    }

    #[test]
    fn smart_album_rules_survive_storage_formats_and_photo_path_sync() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("albums.json");
        let smart = AlbumItem::Smart {
            id: "smart-1".to_string(),
            name: "High ISO".to_string(),
            icon: None,
            rules: serde_json::json!({
                "version": 1,
                "scope": { "type": "folder", "path": "/photos/trip", "recursive": false },
                "filter": { "colors": [], "rating": 0, "rawStatus": "all" },
                "search": { "tags": ["iso>=1600"], "text": "", "mode": "AND" },
                "sort": { "key": "name", "order": "asc" },
                "grouping": "off",
                "futureRule": { "enabled": true }
            }),
        };
        let tree = vec![AlbumItem::Group {
            id: "group-1".to_string(),
            name: "Automatic".to_string(),
            icon: None,
            children: vec![smart.clone()],
        }];

        fs::write(&path, serde_json::to_vec(&tree).unwrap()).unwrap();
        assert_eq!(read_albums_at_path(&path).unwrap(), tree);
        let legacy: Vec<AlbumItem> = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(legacy, tree);

        let envelope = AlbumFile {
            tree: tree.clone(),
            last_rename: None,
            draft_envelope: false,
        };
        fs::write(&path, serde_json::to_vec(&envelope).unwrap()).unwrap();
        assert_eq!(read_albums_at_path(&path).unwrap(), tree);

        let renames = HashMap::from([("/photos/trip".to_string(), "/elsewhere".to_string())]);
        let deletions = HashSet::from(["/photos/trip/a.raw".to_string()]);
        let changed = apply_path_changes_to_tree(
            &mut tree.clone(),
            Some(&renames),
            Some(&deletions),
            Some(("/photos/trip", "/elsewhere")),
        );
        assert!(!changed);

        let mut rev = 0;
        save_albums_locked(&path, tree.clone(), 0, &mut rev).unwrap();
        let saved: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(
            saved[0]["children"][0]["rules"]["futureRule"]["enabled"],
            true
        );
        assert_eq!(
            saved[0]["children"][0]["rules"]["scope"]["path"],
            "/photos/trip"
        );
        assert_eq!(
            saved[0]["children"][0]["rules"]["scope"]["recursive"],
            false
        );
    }
}
