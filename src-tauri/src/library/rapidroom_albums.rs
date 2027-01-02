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
fn collect_ids(items: &[AlbumItem], ids: &mut HashSet<String>) {
    for item in items {
        ids.insert(item.id().to_string());
        if let AlbumItem::Group { children, .. } = item {
            collect_ids(children, ids);
        }
    }
}
/// `item` without what is in the album list again (`ids`): that is newer and stays as it is.
/// The other albums of a group that is left out are kept.
fn missing_items(mut item: AlbumItem, ids: &mut HashSet<String>) -> Vec<AlbumItem> {
    let is_missing = ids.insert(item.id().to_string());
    if let AlbumItem::Group { children, .. } = &mut item {
        let missing = std::mem::take(children)
            .into_iter()
            .flat_map(|child| missing_items(child, ids))
            .collect();
        if !is_missing {
            return missing;
        }
        *children = missing;
    }
    is_missing.then_some(item).into_iter().collect()
}
pub(super) fn restore_albums(
    tree: &mut Vec<AlbumItem>,
    items: Vec<RemovedAlbum>,
) -> Result<(), String> {
    let mut ids = HashSet::new();
    collect_ids(tree, &mut ids);
    for RemovedAlbum { parent, item } in items.into_iter().rev() {
        if item.id() == QUICK {
            if let (AlbumItem::Album { images: saved, .. }, Ok(images)) =
                (item, editable_images(tree, QUICK))
            {
                *images = saved;
            }
            continue;
        }
        let parent = parent.filter(|parent| find_item(tree, parent).is_some());
        for item in missing_items(item, &mut ids) {
            insert_item(tree, parent.as_deref(), item)?;
        }
    }
    Ok(())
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
    notify_albums_changed(app_handle);
    Ok(())
}
/// The folder that a saved search belongs to follows a rename or move of it, or of one above it.
fn follow_scope(rules: &mut serde_json::Value, folder_rename: Option<(&str, &str)>) -> bool {
    if rules["version"] != 1 {
        return false;
    }
    let Some(serde_json::Value::String(path)) = rules.pointer_mut("/scope/path") else {
        return false;
    };
    let Some(moved) = moved_path(path, None, folder_rename) else {
        return false;
    };
    *path = moved;
    true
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
                    *changed |= follow_paths(images, renames, deletions, folder_rename);
                }
                AlbumItem::Group { children, .. } => {
                    process_nodes(children, renames, deletions, folder_rename, changed);
                }
                AlbumItem::Smart { rules, .. } => {
                    *changed |= follow_scope(rules, folder_rename);
                }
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
        notify_albums_changed(app_handle);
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
/// For a rename whose albums follow it late, which were changed since. An old name still means the
/// renamed photo only if no photo has it now; the others stay. False when an album lists one of those.
pub(crate) fn follow_late_rename_locked(
    path: &Path,
    revision: &mut u64,
    operation: uuid::Uuid,
    mut renames: HashMap<String, String>,
) -> Result<bool, String> {
    // The app can have been closed between this and the end of the record.
    if read_album_file(path)?.last_rename == Some(operation) {
        return Ok(true);
    }
    let given: HashSet<String> = renames.values().cloned().collect();
    let mut unclear = HashSet::new();
    renames.retain(|from, _| {
        let photo = crate::library::sidecars::parse_virtual_path(from).0;
        let is_clear = !given.contains(from) && fs::symlink_metadata(photo).is_err();
        if !is_clear {
            unclear.insert(from.clone());
        }
        is_clear
    });
    finalize_rename_albums_locked(path, revision, operation, &renames)?;
    Ok(!lists_any(&read_albums_at_path(path)?, &unclear))
}
fn lists_any(items: &[AlbumItem], paths: &HashSet<String>) -> bool {
    items.iter().any(|item| match item {
        AlbumItem::Album { images, .. } => images.iter().any(|image| paths.contains(image)),
        AlbumItem::Group { children, .. } => lists_any(children, paths),
        AlbumItem::Smart { .. } => false,
    })
}
pub(crate) fn albums_changed_at(app_handle: &AppHandle) -> Option<std::time::SystemTime> {
    let path = get_albums_path(app_handle).ok()?;
    fs::metadata(path).ok()?.modified().ok()
}
/// `is_current`: the albums were not changed since the rename, so all names in them are the old ones.
pub(crate) fn finalize_rename_albums(
    app_handle: &AppHandle,
    record: &crate::library::two_phase_rename::RenameFinalization,
    is_current: bool,
) -> Result<bool, String> {
    let path = get_albums_path(app_handle)?;
    let (operation, renames) = (record.operation, record.outcome.image_map());
    let is_followed = {
        let revision = &mut lock_albums();
        if is_current {
            finalize_rename_albums_locked(&path, revision, operation, &renames).map(|()| true)
        } else {
            follow_late_rename_locked(&path, revision, operation, renames)
        }
    }?;
    notify_albums_changed(app_handle);
    Ok(is_followed)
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
