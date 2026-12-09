use super::*;

pub(super) const ALBUMS_CONFLICT_PREFIX: &str = "ALBUMS_CONFLICT:";
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AlbumsSnapshot {
    pub tree: Vec<AlbumItem>,
    pub revision: u64,
}
#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct AlbumFile {
    pub(super) tree: Vec<AlbumItem>,
    pub(super) last_rename: Option<uuid::Uuid>,
    #[serde(skip)]
    pub(super) draft_envelope: bool,
}
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct StoredAlbumEntry<T> {
    #[serde(flatten)]
    item: T,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_rename: Option<uuid::Uuid>,
}
pub(super) fn empty_album_receipt(path: &Path) -> PathBuf {
    path.with_extension("empty-rename-receipt")
}
pub(super) fn read_album_file(path: &Path) -> Result<AlbumFile, String> {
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
pub(super) fn read_albums_at_path(path: &Path) -> Result<Vec<AlbumItem>, String> {
    Ok(read_album_file(path)?.tree)
}
pub(super) fn write_album_file(path: &Path, file: &mut AlbumFile) -> Result<(), String> {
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
pub(super) static ALBUMS_STATE: Mutex<u64> = Mutex::new(0);
pub(super) fn save_albums_locked(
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
pub(super) fn update_albums_locked<F, T>(
    path: &Path,
    revision: &mut u64,
    mutate: F,
) -> Result<(T, bool), String>
where
    F: FnOnce(&mut Vec<AlbumItem>) -> (T, bool),
{
    update_album_file_locked(path, revision, |file| mutate(&mut file.tree))
}
pub(super) fn update_album_file_locked<T>(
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
pub fn get_albums_snapshot(app_handle: AppHandle) -> Result<AlbumsSnapshot, String> {
    let rev = lock_albums();
    let path = get_albums_path(&app_handle)?;
    let tree = read_albums_at_path(&path)?;
    Ok(AlbumsSnapshot {
        tree,
        revision: *rev,
    })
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
pub(super) fn apply_path_changes_to_tree(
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
pub(super) fn sync_album_directory(path: &Path) -> Result<(), String> {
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
pub(super) fn validate_smart_album_scope_with_mounts(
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
pub(super) fn validate_smart_album_scope(path: &str) -> Result<(), String> {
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
