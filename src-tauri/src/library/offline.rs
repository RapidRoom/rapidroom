//! Read-only browsing of folders whose drive or share is unavailable.
//!
//! Upstream's catalog covers a library folder whose root is unavailable: its rows, tree and
//! thumbnail keys come from the index, and the root's state feeds the write guard below. This
//! file adds what the catalog does not have: folders outside the library, and folders on another
//! drive or share, with what it takes to recognise them again.
//!
//! For those, a live listing leaves a bounded snapshot of its rows in the app cache. When a later listing
//! fails because the volume is gone (or the share's bare mountpoint is all that is left), the
//! snapshot is shown instead and file-writing commands under that folder are refused.
//! Nothing here writes beside the photos.

use crate::app::settings::AppSettings;
use crate::catalog::index::roots;
use crate::library::linux_mounts::{
    MountEntry, find_mount_for, is_remote_mount_entry, is_unmounted_mountpoint, read_mount_table,
    resolve_existing, resolve_outside_shares, volume_id,
};
use crate::library::listing::ImageFile;
use crate::library::path_probe::{Question, ask_all};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tauri::{AppHandle, Manager};

const SNAPSHOT_VERSION: u32 = 2;
const SNAPSHOT_DIR: &str = "folder-snapshots";
const KEYS_DIR: &str = "thumbnail-keys";
const MAX_FOLDER_IMAGES: usize = 5_000;
const MAX_FOLDER_BYTES: u64 = 8 * 1024 * 1024;
const MAX_SNAPSHOT_FILES: usize = 128;
const MAX_TOTAL_BYTES: u64 = 64 * 1024 * 1024;
const MAX_KEY_FILES: usize = 1_024;
const MAX_KEY_BYTES: u64 = 32 * 1024 * 1024;
const MAX_EXIF_VALUE_CHARS: usize = 512;
const FLUSH_DELAY: Duration = Duration::from_secs(2);
const EXIF_FIELDS: &[&str] = &[
    "DateTimeOriginal",
    "SubSecTimeOriginal",
    "PhotographicSensitivity",
    "ISOSpeedRatings",
    "ExposureTime",
    "FNumber",
    "FocalLength",
    "Make",
    "Model",
    "Lens",
    "LensMake",
    "LensModel",
];
pub(crate) const OFFLINE_REASON: &str =
    "This folder is offline. Reconnect it to edit, export, or change files.";

/// Commands that write to photo folders (or start work on their files). They are refused when
/// any path in their arguments lies under a folder that is being shown from a snapshot.
const BLOCKED_COMMANDS: &[&str] = &[
    "add_keywords_for_paths",
    "add_tag_for_paths",
    "apply_adjustments_to_paths",
    "apply_auto_adjustments_to_paths",
    "apply_auto_lens_correction_to_paths",
    "apply_auto_straighten_to_paths",
    "apply_denoising",
    "apply_photo_stacks",
    "batch_denoise_images",
    "copy_files",
    "copy_folder",
    "create_denoise_job",
    "create_folder",
    "create_mcp_virtual_copy",
    "create_virtual_copy",
    "cull_images",
    "delete_files_by_choice",
    "delete_files_from_disk",
    "delete_files_permanently",
    "delete_files_with_associated",
    "delete_folder",
    "delete_folder_permanently",
    "duplicate_file",
    "edit_in_app",
    "edit_photo_stack",
    "export_image_versions",
    "export_images",
    "heal_dust_in_paths",
    "history_clear",
    "import_files",
    "import_matching_xmp_sidecars_in_folder",
    "import_xmp_adjustments_for_image",
    "merge_hdr_in_background",
    "move_files",
    "move_folder",
    "move_photos_to_date_folders",
    "place_photos",
    "queue_ai_jobs",
    "remove_empty_folders",
    "remove_keywords_for_paths",
    "remove_tag_for_paths",
    "rename_files",
    "rename_folder",
    "reset_adjustments_for_paths",
    "restore_capture_times",
    "restore_locations",
    "restore_photo_stacks",
    "run_denoise_queue",
    "save_applied_preset",
    "save_collage",
    "save_denoised_image",
    "save_instagram_framing",
    "save_merge",
    "save_metadata_and_edit_history",
    "save_metadata_and_update_thumbnail",
    "set_capture_time_override",
    "set_color_label_for_paths",
    "set_denoise_mark",
    "set_flag_for_paths",
    "set_location_for_paths",
    "set_mcp_image_metadata",
    "set_meta_for_paths",
    "set_rating_for_paths",
    "snapshot_create",
    "snapshot_delete",
    "snapshot_from_step",
    "snapshot_put_back",
    "snapshot_rename",
    "snapshot_to_virtual_copy",
    "snapshot_update",
    "start_background_indexing",
    "take_back_rename",
    "tether_capture",
    "undo_copied_files",
    "undo_copied_folder",
    "undo_jpeg_metadata_write",
    "undo_merged_moves",
    "update_exif_fields",
    "video_export",
    "video_export_frame",
    "video_rename_project",
    "video_save_project",
    "video_write_subtitles",
    "write_batch_style_photos",
    "write_jpeg_metadata_for_paths",
];

/// Blocked commands that copy, move or remove the whole folder named by their `path`.
const WHOLE_FOLDER_COMMANDS: &[&str] = &[
    "copy_folder",
    "delete_folder",
    "delete_folder_permanently",
    "move_folder",
    "rename_folder",
    "undo_copied_folder",
];

static SNAPSHOT_WRITES: Mutex<()> = Mutex::new(());
static ENABLED: AtomicBool = AtomicBool::new(false);
static ANY_OFFLINE: AtomicBool = AtomicBool::new(false);
static OFFLINE_FOLDERS: Mutex<Vec<OfflineFolder>> = Mutex::new(Vec::new());
static PENDING: LazyLock<Mutex<Pending>> = LazyLock::new(Default::default);

#[derive(Clone)]
struct OfflineFolder {
    path: PathBuf,
    /// A few of the photos it showed, to recognise it by.
    files: Vec<KnownFile>,
}

#[derive(Clone)]
struct KnownFile {
    path: PathBuf,
    size: u64,
    modified: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct FolderSnapshot {
    version: u32,
    pub path: String,
    pub recursive: bool,
    pub captured_at: u64,
    pub(crate) network: bool,
    /// Mount point of the volume that held the folder, unless that was the root filesystem.
    #[serde(default)]
    mount_point: Option<String>,
    /// `linux_mounts::volume_id` of that volume. Snapshots saved by 2.6.0 don't have it.
    #[serde(default)]
    volume_id: Option<String>,
    #[serde(default)]
    truncated: bool,
    pub images: Vec<ImageFile>,
    /// When a live listing last matched this snapshot (the file's mtime). Not stored.
    #[serde(skip)]
    seen_at: u64,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FolderListing {
    pub images: Vec<ImageFile>,
    pub offline: bool,
    pub snapshot_at: Option<u64>,
    pub truncated: bool,
}

impl FolderListing {
    pub(crate) fn live(images: Vec<ImageFile>) -> Self {
        Self {
            images,
            offline: false,
            snapshot_at: None,
            truncated: false,
        }
    }
}

#[derive(Serialize, Deserialize, Default)]
struct ThumbnailKeys {
    dir: String,
    keys: BTreeMap<String, String>,
}

#[derive(Default)]
struct Pending {
    directory: Option<PathBuf>,
    exif: HashMap<(String, bool), HashMap<String, HashMap<String, String>>>,
    keys: HashMap<String, String>,
    scheduled: bool,
}

fn secs(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn snapshot_dir(app_handle: &AppHandle) -> Result<PathBuf, String> {
    Ok(app_handle
        .path()
        .app_cache_dir()
        .map_err(|error| error.to_string())?
        .join(SNAPSHOT_DIR))
}

fn snapshot_file(directory: &Path, path: &str, recursive: bool) -> PathBuf {
    let mode = if recursive { "recursive" } else { "flat" };
    directory.join(format!(
        "{}-{mode}.json",
        blake3::hash(path.as_bytes()).to_hex()
    ))
}

fn keys_file(directory: &Path, folder: &Path) -> PathBuf {
    directory.join(KEYS_DIR).join(format!(
        "{}.json",
        blake3::hash(folder.to_string_lossy().as_bytes()).to_hex()
    ))
}

/// Reads a JSON cache file. A missing, unreadable or corrupt file counts as absent, so a torn
/// write or an old format is replaced by the next live listing instead of blocking it.
fn read_json<T: for<'de> Deserialize<'de>>(file: &Path) -> Option<(T, u64)> {
    let bytes = match fs::read(file) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return None,
        Err(error) => {
            log::warn!("Could not read offline cache {}: {error}", file.display());
            return None;
        }
    };
    let seen = fs::metadata(file)
        .and_then(|metadata| metadata.modified())
        .map_or(0, secs);
    match serde_json::from_slice(&bytes) {
        Ok(value) => Some((value, seen)),
        Err(error) => {
            log::warn!(
                "Ignoring unreadable offline cache {}: {error}",
                file.display()
            );
            None
        }
    }
}

fn read_snapshot(directory: &Path, path: &str, recursive: bool) -> Option<FolderSnapshot> {
    let (mut snapshot, seen): (FolderSnapshot, u64) =
        read_json(&snapshot_file(directory, path, recursive))?;
    if snapshot.version != SNAPSHOT_VERSION
        || snapshot.path != path
        || snapshot.recursive != recursive
    {
        return None;
    }
    crate::library::listing::rapidroom_pending::fill_from_tags(&mut snapshot.images);
    snapshot.seen_at = seen.max(snapshot.captured_at);
    Some(snapshot)
}

fn exif_summary(exif: &HashMap<String, String>) -> HashMap<String, String> {
    EXIF_FIELDS
        .iter()
        .filter_map(|key| {
            let value = exif.get(*key)?;
            let value = value.chars().take(MAX_EXIF_VALUE_CHARS).collect::<String>();
            (!value.is_empty()).then(|| ((*key).to_string(), value))
        })
        .collect()
}

/// Keeps the saved values of photos not read yet, and EXIF read earlier for files whose size
/// and modification time haven't changed.
fn merge_previous_exif(images: &mut [ImageFile], previous: Option<&FolderSnapshot>) {
    crate::library::listing::rapidroom_pending::settle_for_snapshot(
        images,
        previous.map_or(&[][..], |previous| &previous.images),
    );
    let Some(previous) = previous else {
        return;
    };
    let old = previous
        .images
        .iter()
        .filter_map(|image| {
            let exif = image.exif.as_ref()?;
            Some(((image.path.as_str(), image.modified, image.size), exif))
        })
        .collect::<HashMap<_, _>>();
    for image in images {
        if image.exif.is_none()
            && let Some(exif) = old.get(&(image.path.as_str(), image.modified, image.size))
        {
            image.exif = Some((*exif).clone());
        }
    }
}

fn bounded_bytes(
    snapshot: &mut FolderSnapshot,
    max_images: usize,
    max_bytes: u64,
) -> Result<Vec<u8>, String> {
    snapshot
        .images
        .sort_by(|left, right| left.path.cmp(&right.path));
    if snapshot.images.len() > max_images {
        snapshot.images.truncate(max_images);
        snapshot.truncated = true;
    }
    for image in &mut snapshot.images {
        if let Some(exif) = image.exif.take() {
            let summary = exif_summary(&exif);
            image.exif = (!summary.is_empty()).then_some(summary);
        }
    }

    let mut bytes = serde_json::to_vec(snapshot).map_err(|error| error.to_string())?;
    while bytes.len() as u64 > max_bytes && !snapshot.images.is_empty() {
        let allowed = ((snapshot.images.len() as u64 * max_bytes) / bytes.len() as u64)
            .max(1)
            .min(snapshot.images.len() as u64 - 1) as usize;
        snapshot.images.truncate(allowed);
        snapshot.truncated = true;
        bytes = serde_json::to_vec(snapshot).map_err(|error| error.to_string())?;
    }
    if bytes.len() as u64 > max_bytes {
        return Err("A folder snapshot row exceeds the per-folder cache bound".to_string());
    }
    Ok(bytes)
}

fn publish(file: &Path, bytes: &[u8], now: SystemTime) -> Result<(), String> {
    let directory = file.parent().ok_or("Snapshot file has no parent")?;
    fs::create_dir_all(directory).map_err(|error| error.to_string())?;
    let mut temp = tempfile::NamedTempFile::new_in(directory).map_err(|error| error.to_string())?;
    temp.write_all(bytes).map_err(|error| error.to_string())?;
    temp.as_file()
        .sync_all()
        .map_err(|error| error.to_string())?;
    let persisted = temp
        .persist(file)
        .map_err(|error| error.error.to_string())?;
    let _ = persisted.set_modified(now);
    Ok(())
}

fn touch(file: &Path, now: SystemTime) {
    let _ = fs::File::options()
        .write(true)
        .open(file)
        .and_then(|file| file.set_modified(now));
}

/// Removes the least recently seen cache files (by mtime) until both bounds hold.
/// Only `*.json` files in `directory` are considered, never `current`.
fn enforce_limits(
    directory: &Path,
    current: &Path,
    max_files: usize,
    max_bytes: u64,
) -> Result<(), String> {
    let read_dir = match fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.to_string()),
    };
    let mut entries = read_dir
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let file = entry.path();
            if file.extension().and_then(|value| value.to_str()) != Some("json") {
                return None;
            }
            let metadata = entry.metadata().ok()?;
            metadata
                .is_file()
                .then(|| (metadata.modified().map_or(0, secs), metadata.len(), file))
        })
        .collect::<Vec<_>>();
    entries.sort();
    let mut total = entries.iter().map(|(_, bytes, _)| bytes).sum::<u64>();
    let mut count = entries.len();
    for (_, bytes, file) in entries {
        if count <= max_files && total <= max_bytes {
            break;
        }
        if file == current {
            continue;
        }
        fs::remove_file(&file).map_err(|error| error.to_string())?;
        count -= 1;
        total = total.saturating_sub(bytes);
    }
    Ok(())
}

struct Volume {
    network: bool,
    mount_point: Option<String>,
    id: Option<String>,
}

fn volume_of(path: &str, mounts: &[MountEntry]) -> Volume {
    match find_mount_for(mounts, &resolve_existing(Path::new(path))) {
        Some(mount) => Volume {
            network: is_remote_mount_entry(mount),
            mount_point: (mount.mount_point != Path::new("/"))
                .then(|| mount.mount_point.to_string_lossy().into_owned()),
            id: volume_id(mount),
        },
        None => Volume {
            network: false,
            mount_point: None,
            id: None,
        },
    }
}

/// Whether the catalog alone can show `folder` offline: a library folder on the system's own
/// filesystem. A library folder on another volume keeps its snapshot, which the write guard needs
/// to recognise the volume when it returns.
fn catalog_covers(folder: &Path, volume: &Volume) -> bool {
    !volume.network && volume.mount_point.is_none() && in_library(folder)
}

#[cfg(test)]
pub(crate) fn catalog_covers_with(folder: &Path, mountinfo: &str) -> bool {
    let volume = volume_of(
        &folder.to_string_lossy(),
        &crate::library::linux_mounts::parse_mountinfo(mountinfo),
    );
    catalog_covers(folder, &volume)
}

fn in_library(path: &Path) -> bool {
    roots::library_roots()
        .iter()
        .any(|root| roots::rel_under(&root.mount, path).is_some())
}

fn save_snapshot_at(
    directory: &Path,
    path: &str,
    recursive: bool,
    volume: Volume,
    mut images: Vec<ImageFile>,
    now: SystemTime,
) -> Result<(), String> {
    let _guard = SNAPSHOT_WRITES
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let file = snapshot_file(directory, path, recursive);
    let previous = read_snapshot(directory, path, recursive);
    merge_previous_exif(&mut images, previous.as_ref());
    let mut snapshot = FolderSnapshot {
        version: SNAPSHOT_VERSION,
        path: path.to_string(),
        recursive,
        captured_at: secs(now),
        network: volume.network,
        mount_point: volume.mount_point,
        volume_id: volume.id,
        truncated: false,
        images,
        seen_at: 0,
    };
    let bytes = bounded_bytes(&mut snapshot, MAX_FOLDER_IMAGES, MAX_FOLDER_BYTES)?;
    if let Some(previous) = previous
        && previous.network == snapshot.network
        && previous.mount_point == snapshot.mount_point
        && previous.volume_id == snapshot.volume_id
        && previous.truncated == snapshot.truncated
        && serde_json::to_vec(&previous.images).ok() == serde_json::to_vec(&snapshot.images).ok()
    {
        // Unchanged: only record that the folder was seen now.
        touch(&file, now);
        return Ok(());
    }
    publish(&file, &bytes, now)?;
    enforce_limits(directory, &file, MAX_SNAPSHOT_FILES, MAX_TOTAL_BYTES)
}

/// Saves the snapshot of a successful live listing on a background thread, so the grid
/// never waits for it.
pub(crate) fn record_snapshot(
    app_handle: &AppHandle,
    path: &str,
    recursive: bool,
    images: &[ImageFile],
) {
    let Ok(directory) = snapshot_dir(app_handle) else {
        return;
    };
    let path = path.to_string();
    let images = images.to_vec();
    std::thread::spawn(move || {
        let volume = volume_of(&path, &read_mount_table());
        if catalog_covers(Path::new(&path), &volume) {
            return;
        }
        if let Err(error) = save_snapshot_at(
            &directory,
            &path,
            recursive,
            volume,
            images,
            SystemTime::now(),
        ) {
            log::warn!("Could not save offline folder snapshot: {error}");
        }
    });
}

fn schedule_flush(directory: PathBuf, add: impl FnOnce(&mut Pending)) {
    let mut pending = PENDING.lock().unwrap_or_else(|error| error.into_inner());
    pending.directory = Some(directory);
    add(&mut pending);
    if !pending.scheduled {
        pending.scheduled = true;
        std::thread::spawn(|| {
            std::thread::sleep(FLUSH_DELAY);
            flush_pending();
        });
    }
}

fn flush_pending() {
    let (directory, exif, keys) = {
        let mut pending = PENDING.lock().unwrap_or_else(|error| error.into_inner());
        pending.scheduled = false;
        (
            pending.directory.clone(),
            std::mem::take(&mut pending.exif),
            std::mem::take(&mut pending.keys),
        )
    };
    let Some(directory) = directory else {
        return;
    };
    for ((folder, recursive), updates) in exif {
        if let Err(error) = apply_exif_updates(&directory, &folder, recursive, &updates) {
            log::warn!("Could not update offline folder EXIF: {error}");
        }
    }
    let keys = keys_outside_catalog(keys, &read_mount_table());
    if let Err(error) = write_thumbnail_keys(&directory, keys, SystemTime::now()) {
        log::warn!("Could not record offline thumbnail keys: {error}");
    }
}

/// Queues EXIF read for a listed folder. All chunks of one folder land in one write.
pub(crate) fn queue_snapshot_exif(
    app_handle: &AppHandle,
    folder: &str,
    recursive: bool,
    updates: &HashMap<String, HashMap<String, String>>,
) {
    if updates.is_empty() || !ENABLED.load(Ordering::Relaxed) {
        return;
    }
    let Ok(directory) = snapshot_dir(app_handle) else {
        return;
    };
    schedule_flush(directory, |pending| {
        let entry = pending
            .exif
            .entry((folder.to_string(), recursive))
            .or_default();
        for (path, exif) in updates {
            entry.insert(path.clone(), exif_summary(exif));
        }
    });
}

fn apply_exif_updates(
    directory: &Path,
    path: &str,
    recursive: bool,
    updates: &HashMap<String, HashMap<String, String>>,
) -> Result<(), String> {
    let _guard = SNAPSHOT_WRITES
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let Some(mut snapshot) = read_snapshot(directory, path, recursive) else {
        return Ok(());
    };
    let mut changed = false;
    for image in &mut snapshot.images {
        let Some(update) = updates.get(&image.path) else {
            continue;
        };
        let summary = (!update.is_empty()).then(|| update.clone());
        if image.exif != summary {
            image.exif = summary;
            changed = true;
        }
    }
    if !changed {
        return Ok(());
    }
    let bytes = bounded_bytes(&mut snapshot, MAX_FOLDER_IMAGES, MAX_FOLDER_BYTES)?;
    publish(
        &snapshot_file(directory, path, recursive),
        &bytes,
        SystemTime::now(),
    )
}

/// Called whenever the thumbnail pipeline produces or finds a thumbnail, so offline browsing
/// can find it again later without touching the original or its sidecar. Recorded even when
/// folder snapshots are turned off. Photos the catalog covers are left out when it is written.
pub(crate) fn note_thumbnail(app_handle: &AppHandle, path: &str, small_thumbnail_path: &str) {
    let Some(key) = Path::new(small_thumbnail_path)
        .file_name()
        .and_then(|name| name.to_str())
        .and_then(|name| name.strip_suffix("_small.jpg"))
    else {
        return;
    };
    let Ok(directory) = snapshot_dir(app_handle) else {
        return;
    };
    let (path, key) = (path.to_string(), key.to_string());
    schedule_flush(directory, |pending| {
        pending.keys.insert(path, key);
    });
}

fn source_folder(path: &str) -> PathBuf {
    let (source, _) = crate::library::sidecars::parse_virtual_path(path);
    source.parent().map(Path::to_path_buf).unwrap_or_default()
}

fn keys_outside_catalog(
    mut keys: HashMap<String, String>,
    mounts: &[MountEntry],
) -> HashMap<String, String> {
    let mut covered: HashMap<PathBuf, bool> = HashMap::new();
    keys.retain(|path, _| {
        let folder = source_folder(path);
        !*covered.entry(folder).or_insert_with_key(|folder| {
            catalog_covers(folder, &volume_of(&folder.to_string_lossy(), mounts))
        })
    });
    keys
}

fn write_thumbnail_keys(
    directory: &Path,
    keys: HashMap<String, String>,
    now: SystemTime,
) -> Result<(), String> {
    if keys.is_empty() {
        return Ok(());
    }
    let mut by_folder: HashMap<PathBuf, Vec<(String, String)>> = HashMap::new();
    for (path, key) in keys {
        by_folder
            .entry(source_folder(&path))
            .or_default()
            .push((path, key));
    }
    let _guard = SNAPSHOT_WRITES
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let mut last = None;
    for (folder, entries) in by_folder {
        let file = keys_file(directory, &folder);
        let mut stored = read_json::<ThumbnailKeys>(&file)
            .map(|(stored, _)| stored)
            .filter(|stored| Path::new(&stored.dir) == folder)
            .unwrap_or_else(|| ThumbnailKeys {
                dir: folder.to_string_lossy().into_owned(),
                keys: BTreeMap::new(),
            });
        let mut changed = false;
        for (path, key) in entries {
            changed |= stored.keys.insert(path, key.clone()).as_ref() != Some(&key);
        }
        if changed {
            let bytes = serde_json::to_vec(&stored).map_err(|error| error.to_string())?;
            publish(&file, &bytes, now)?;
        } else {
            touch(&file, now);
        }
        last = Some(file);
    }
    if let Some(last) = last {
        enforce_limits(
            &directory.join(KEYS_DIR),
            &last,
            MAX_KEY_FILES,
            MAX_KEY_BYTES,
        )?;
    }
    Ok(())
}

#[derive(Serialize, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CachedThumbnail {
    path: String,
    thumbnail_path: String,
    preview_path: String,
}

/// Thumbnail keys of library photos, from the catalog. Outside the library, locating a photo's
/// catalog root would probe its volume.
fn catalog_keys(paths: &[String]) -> HashMap<String, String> {
    let paths: Vec<&String> = paths
        .iter()
        .filter(|path| in_library(&crate::library::sidecars::parse_virtual_path(path).0))
        .collect();
    let Some(index) = crate::catalog::index::get().filter(|_| !paths.is_empty()) else {
        return HashMap::new();
    };
    index
        .read(|conn| {
            let mut keys = HashMap::new();
            for path in paths {
                if let Some((key, ..)) = crate::catalog::query::stored_thumbnail(conn, path)? {
                    keys.insert(path.clone(), key);
                }
            }
            Ok(keys)
        })
        .unwrap_or_default()
}

fn cached_thumbnails_in(
    directory: &Path,
    thumbnail_dir: &Path,
    catalog: &HashMap<String, String>,
    paths: Vec<String>,
) -> Vec<CachedThumbnail> {
    let mut folders: HashMap<PathBuf, Option<ThumbnailKeys>> = HashMap::new();
    let mut found = Vec::new();
    for path in paths {
        let folder = source_folder(&path);
        let stored = folders.entry(folder.clone()).or_insert_with(|| {
            read_json::<ThumbnailKeys>(&keys_file(directory, &folder))
                .map(|(stored, _)| stored)
                .filter(|stored| Path::new(&stored.dir) == folder)
        });
        // The recorded key also serves catalog rows that were stored before they had one.
        let recorded = stored.as_ref().and_then(|stored| stored.keys.get(&path));
        let cached = catalog
            .get(&path)
            .into_iter()
            .chain(recorded)
            .find_map(|key| {
                let small = thumbnail_dir.join(format!("{key}_small.jpg"));
                let medium = thumbnail_dir.join(format!("{key}_medium.jpg"));
                let has_small = crate::library::rapidroom_thumbnails::cached_thumbnail(&small);
                let has_medium = crate::library::rapidroom_thumbnails::cached_thumbnail(&medium);
                (has_small || has_medium).then_some((small, medium, has_small, has_medium))
            });
        let Some((small, medium, has_small, has_medium)) = cached else {
            continue;
        };
        let thumbnail = if has_small { &small } else { &medium };
        let preview = if has_medium { &medium } else { &small };
        found.push(CachedThumbnail {
            path,
            thumbnail_path: thumbnail.to_string_lossy().into_owned(),
            preview_path: preview.to_string_lossy().into_owned(),
        });
    }
    found
}

/// Cache-only thumbnail lookup for offline rows. Never opens, generates or queues an original.
#[tauri::command]
pub async fn get_cached_thumbnails(
    paths: Vec<String>,
    app_handle: AppHandle,
) -> Result<Vec<CachedThumbnail>, String> {
    let directory = snapshot_dir(&app_handle)?;
    let thumbnail_dir = crate::library::thumbnails::resolve_thumbnail_cache_dir(&app_handle)?;
    tauri::async_runtime::spawn_blocking(move || {
        let catalog = catalog_keys(&paths);
        cached_thumbnails_in(&directory, &thumbnail_dir, &catalog, paths)
    })
    .await
    .map_err(|error| error.to_string())
}

fn configured_root(path: &str, settings: &AppSettings) -> bool {
    fn normalize(value: &str) -> &str {
        value.trim_end_matches(['/', '\\'])
    }
    let path = normalize(path);
    settings
        .root_folders
        .iter()
        .chain(settings.pinned_folders.iter())
        .chain(settings.last_root_path.iter())
        .any(|root| normalize(root) == path)
}

fn on_network(path: &str, mounts: &[MountEntry]) -> bool {
    find_mount_for(mounts, &resolve_existing(Path::new(path))).is_some_and(is_remote_mount_entry)
}

/// The volume the snapshot came from is no longer mounted.
fn volume_unmounted(snapshot: &FolderSnapshot, mounts: &[MountEntry]) -> bool {
    snapshot.mount_point.as_deref().is_some_and(|mount_point| {
        !mounts.is_empty()
            && !mounts
                .iter()
                .any(|mount| mount.mount_point == Path::new(mount_point))
    })
}

fn is_offline_error(
    path: &str,
    error: &std::io::Error,
    snapshot: &FolderSnapshot,
    settings: &AppSettings,
    mounts: &[MountEntry],
) -> bool {
    if snapshot.network || on_network(path, mounts) || volume_unmounted(snapshot, mounts) {
        return true;
    }
    if error.kind() != std::io::ErrorKind::NotFound {
        return true;
    }
    if configured_root(path, settings) {
        return true;
    }
    Path::new(path)
        .parent()
        .is_none_or(|parent| !parent.is_dir() || fs::read_dir(parent).is_err())
}

/// An empty listing of a folder whose share or drive was mounted there: only the bare
/// mountpoint directory is left, so the old rows must not be replaced by an empty list.
fn is_bare_mountpoint(path: &str, snapshot: &FolderSnapshot, mounts: &[MountEntry]) -> bool {
    !snapshot.images.is_empty()
        && (volume_unmounted(snapshot, mounts) || (snapshot.network && !on_network(path, mounts)))
}

pub(crate) enum Resolved {
    Live(Vec<ImageFile>),
    Offline(FolderListing),
    Failed(String),
}

/// Decides what a listing shows: the live rows, the snapshot (offline) or the error.
fn resolve_listing_in(
    directory: &Path,
    path: &str,
    recursive: bool,
    live: std::io::Result<Vec<ImageFile>>,
    settings: &AppSettings,
    mounts: impl FnOnce() -> Vec<MountEntry>,
) -> Resolved {
    let offline = |snapshot: FolderSnapshot| {
        Resolved::Offline(FolderListing {
            snapshot_at: Some(snapshot.seen_at),
            truncated: snapshot.truncated,
            images: snapshot.images,
            offline: true,
        })
    };
    match live {
        Ok(images) if images.is_empty() => {
            if let Some(snapshot) = read_snapshot(directory, path, recursive)
                && is_bare_mountpoint(path, &snapshot, &mounts())
            {
                return offline(snapshot);
            }
            Resolved::Live(images)
        }
        Ok(images) => Resolved::Live(images),
        Err(error) => match read_snapshot(directory, path, recursive) {
            Some(snapshot) if is_offline_error(path, &error, &snapshot, settings, &mounts()) => {
                offline(snapshot)
            }
            _ => Resolved::Failed(error.to_string()),
        },
    }
}

/// Turns a live listing result into what the library shows, recording or using the snapshot.
pub(crate) fn resolve_listing(
    app_handle: &AppHandle,
    path: &str,
    recursive: bool,
    live: std::io::Result<Vec<ImageFile>>,
    settings: &AppSettings,
) -> Result<FolderListing, String> {
    let enabled = settings.enable_offline_browsing.unwrap_or(true);
    ENABLED.store(enabled, Ordering::Relaxed);
    let directory = match snapshot_dir(app_handle) {
        Ok(directory) if enabled => directory,
        directory => {
            if let Ok(images) = &live {
                note_live_listing(directory.ok().as_deref(), path, images, read_mount_table);
            }
            return live.map(FolderListing::live).map_err(|e| e.to_string());
        }
    };
    match resolve_listing_in(
        &directory,
        path,
        recursive,
        live,
        settings,
        read_mount_table,
    ) {
        Resolved::Live(images) => {
            mark_online(path, &images);
            record_snapshot(app_handle, path, recursive, &images);
            Ok(FolderListing::live(images))
        }
        Resolved::Offline(listing) => {
            mark_offline(path, &listing.images);
            Ok(listing)
        }
        Resolved::Failed(error) => Err(error),
    }
}

/// Lifts the write guard of a folder that lists live while snapshots are turned off. The bare
/// mountpoint of a share that is gone also lists, as empty, and stays guarded.
fn note_live_listing(
    directory: Option<&Path>,
    path: &str,
    images: &[ImageFile],
    mounts: impl FnOnce() -> Vec<MountEntry>,
) {
    let bare = images.is_empty()
        && directory
            .and_then(|directory| any_snapshot(directory, path))
            .is_some_and(|snapshot| is_bare_mountpoint(path, &snapshot, &mounts()));
    if !bare {
        mark_online(path, images);
    }
}

fn any_snapshot(directory: &Path, path: &str) -> Option<FolderSnapshot> {
    read_snapshot(directory, path, false).or_else(|| read_snapshot(directory, path, true))
}

/// For the folder tree: the snapshot's row count when `path` should show as an offline folder,
/// either because reading it failed or because it is an empty, bare mountpoint.
pub(crate) fn offline_folder_rows(
    app_handle: &AppHandle,
    path: &str,
    listing_failed: bool,
) -> Option<usize> {
    let rows = unreachable_rows(app_handle, path, listing_failed);
    if rows.is_some() {
        // The backend guard must refuse writes there too (e.g. Import or New folder from the
        // tree onto a bare mountpoint), even when snapshots are turned off.
        mark_offline(path, &[]);
    } else if !listing_failed {
        mark_online(path, &[]);
    }
    rows.filter(|_| {
        crate::app::settings::load_settings(app_handle.clone())
            .is_ok_and(|settings| settings.enable_offline_browsing.unwrap_or(true))
    })
}

fn unreachable_rows(app_handle: &AppHandle, path: &str, listing_failed: bool) -> Option<usize> {
    if !listing_failed && !fs::read_dir(path).is_ok_and(|mut entries| entries.next().is_none()) {
        return None;
    }
    let snapshot = any_snapshot(&snapshot_dir(app_handle).ok()?, path)?;
    (listing_failed || is_bare_mountpoint(path, &snapshot, &read_mount_table()))
        .then_some(snapshot.images.len())
}

/// `images` are the rows shown for it, if there are any at hand.
pub(crate) fn mark_offline(path: &str, images: &[ImageFile]) {
    let mut folders = OFFLINE_FOLDERS
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let path = PathBuf::from(path);
    let files = known_files(images);
    match folders.iter_mut().find(|folder| folder.path == path) {
        Some(folder) if !files.is_empty() => folder.files = files,
        Some(_) => {}
        None => folders.push(OfflineFolder { path, files }),
    }
    ANY_OFFLINE.store(true, Ordering::Relaxed);
}

/// A live listing of `path` means it, the folders above it and the folders holding its rows
/// are reachable again. Other folders below it stay offline: a share or drive mounted below a
/// local folder can still be gone (a recursive walk skips what it can't read).
pub(crate) fn mark_online(path: &str, images: &[ImageFile]) {
    if !ANY_OFFLINE.load(Ordering::Relaxed) {
        return;
    }
    let mut folders = OFFLINE_FOLDERS
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let path = Path::new(path);
    folders.retain(|folder| {
        !path.starts_with(&folder.path)
            && !images
                .iter()
                .any(|image| Path::new(&image.path).starts_with(&folder.path))
    });
    ANY_OFFLINE.store(!folders.is_empty(), Ordering::Relaxed);
}

/// Whether `folder`, on the mount `volume`, is or lies in a mount folder (such as `/mnt/<name>`)
/// with nothing mounted.
fn unmounted_above(folder: &Path, volume: Option<&Path>, mounts: &[MountEntry]) -> bool {
    is_unmounted_mountpoint(folder, mounts)
        || folder
            .ancestors()
            .take_while(|above| Some(*above) != volume)
            .any(|above| is_unmounted_mountpoint(above, mounts))
}

/// Up to eight photos spread over a folder.
fn known_files(images: &[ImageFile]) -> Vec<KnownFile> {
    const FILES: usize = 8;
    images
        .iter()
        .step_by(images.len().div_ceil(FILES).max(1))
        .map(|image| KnownFile {
            path: crate::library::sidecars::parse_virtual_path(&image.path).0,
            size: image.size,
            modified: image.modified,
        })
        .collect()
}

/// Whether at least half of `files` are still there. Cameras reuse names, so size and time have
/// to match as well. FAT stores times in steps of two seconds.
fn has_known_files(files: &[KnownFile]) -> bool {
    let found = files.iter().filter(|file| {
        fs::metadata(&file.path).is_ok_and(|metadata| {
            (file.size == 0 || metadata.len() == file.size)
                && crate::library::listing::modified_secs(Ok(metadata), &file.path)
                    .abs_diff(file.modified)
                    <= 2
        })
    });
    !files.is_empty() && found.count() * 2 >= files.len()
}

#[derive(Debug, PartialEq)]
enum MountedVolume {
    /// Nothing is mounted there, or something else is.
    Missing,
    Same,
    /// Nothing says which volume it is.
    Unknown,
}

/// What the mount table says about the volume of a write-protected folder. Doesn't touch the
/// folder: that could start an automount, or hang on a share that doesn't answer.
fn mounted_volume(
    folder: &Path,
    snapshot: Option<&FolderSnapshot>,
    mounts: &[MountEntry],
) -> MountedVolume {
    if mounts.is_empty() {
        return MountedVolume::Unknown;
    }
    let folder = resolve_outside_shares(folder, mounts);
    let mount = find_mount_for(mounts, &folder);
    if unmounted_above(&folder, mount.map(|m| m.mount_point.as_path()), mounts) {
        return MountedVolume::Missing;
    }
    let Some(snapshot) = snapshot else {
        return MountedVolume::Unknown;
    };
    if volume_unmounted(snapshot, mounts)
        || (snapshot.network && !mount.is_some_and(is_remote_mount_entry))
    {
        return MountedVolume::Missing;
    }
    match (&snapshot.volume_id, mount.and_then(volume_id)) {
        (Some(before), Some(now)) if *before == now => MountedVolume::Same,
        (Some(_), Some(_)) => MountedVolume::Missing,
        _ => MountedVolume::Unknown,
    }
}

/// How to find out whether a write-protected folder's drive or share is back, or `None` when the
/// mount table already says it isn't. An empty folder never counts: it is all that an unmounted
/// share leaves behind.
fn return_check(
    folder: &OfflineFolder,
    directory: Option<&Path>,
    mounts: &[MountEntry],
) -> Option<Question> {
    if in_unavailable_library(&folder.path) {
        return None;
    }
    let snapshot =
        directory.and_then(|directory| any_snapshot(directory, &folder.path.to_string_lossy()));
    match mounted_volume(&folder.path, snapshot.as_ref(), mounts) {
        MountedVolume::Missing => None,
        MountedVolume::Same => {
            let path = folder.path.clone();
            Some(Box::new(move || {
                fs::read_dir(path)
                    .is_ok_and(|mut entries| entries.next().is_some_and(|e| e.is_ok()))
            }))
        }
        MountedVolume::Unknown => {
            let files = match snapshot {
                Some(snapshot) if folder.files.is_empty() => known_files(&snapshot.images),
                _ => folder.files.clone(),
            };
            Some(Box::new(move || has_known_files(&files)))
        }
    }
}

fn lift_returned_in(
    directory: Option<&Path>,
    mounts: impl FnOnce() -> Vec<MountEntry>,
    ask: impl FnOnce(Vec<(PathBuf, Question)>) -> Vec<bool>,
) -> bool {
    if !ANY_OFFLINE.load(Ordering::Relaxed) {
        return false;
    }
    // The answers can take a while, so the list isn't locked meanwhile.
    let marked = OFFLINE_FOLDERS
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .clone();
    let mounts = mounts();
    let (paths, questions): (Vec<PathBuf>, Vec<_>) = marked
        .iter()
        .filter_map(|folder| {
            let question = return_check(folder, directory, &mounts)?;
            Some((folder.path.clone(), (folder.path.clone(), question)))
        })
        .unzip();
    let returned: Vec<PathBuf> = paths
        .into_iter()
        .zip(ask(questions))
        .filter_map(|(path, returned)| returned.then_some(path))
        .collect();
    if returned.is_empty() {
        return false;
    }
    let mut folders = OFFLINE_FOLDERS
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    folders.retain(|folder| !returned.contains(&folder.path));
    ANY_OFFLINE.store(!folders.is_empty(), Ordering::Relaxed);
    true
}

/// Lifts the write guard of folders whose drive or share is back, without waiting for somebody
/// to open them again. Returns whether any was lifted.
pub(crate) fn lift_returned_folders() -> bool {
    let directory = crate::catalog::app().and_then(|app| snapshot_dir(app).ok());
    lift_returned_in(directory.as_deref(), read_mount_table, ask_all)
}

/// A catalog root whose drive or share is gone. The innermost root decides, as in the catalog.
fn in_unavailable_library(path: &Path) -> bool {
    roots::library_roots()
        .iter()
        .find(|root| roots::rel_under(&root.mount, path).is_some())
        .is_some_and(|root| root.is_unavailable())
}

/// Whether `path` lies in a folder that is shown offline. Never touches the disk.
pub(crate) fn is_offline_path(path: &Path) -> bool {
    in_unavailable_library(path)
        || (ANY_OFFLINE.load(Ordering::Relaxed)
            && OFFLINE_FOLDERS
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .iter()
                .any(|folder| path.starts_with(&folder.path)))
}

/// A library folder that is not there now. What goes over all library folders (clearing keywords or
/// edits) skips it, so those commands are not in `BLOCKED_COMMANDS`.
pub(crate) fn is_away(root: &str) -> bool {
    let root = Path::new(root);
    is_offline_path(root) || !root.exists()
}

fn contains_offline_folder(path: &Path) -> bool {
    roots::library_roots()
        .iter()
        .any(|root| root.is_unavailable() && roots::rel_under(path, &root.mount).is_some())
        || OFFLINE_FOLDERS
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .iter()
            .any(|folder| folder.path.starts_with(path))
}

fn collect_strings<'a>(value: &'a serde_json::Value, out: &mut Vec<&'a str>) {
    match value {
        serde_json::Value::String(text) => out.push(text),
        serde_json::Value::Array(items) => items.iter().for_each(|item| collect_strings(item, out)),
        serde_json::Value::Object(map) => map.values().for_each(|item| collect_strings(item, out)),
        _ => {}
    }
}

/// The backend guard: refuses a file-writing command whose arguments name a path inside an
/// offline folder, whether or not that folder was opened and whatever the snapshot setting is.
/// Copying, moving or removing a folder that contains an offline one is refused as well.
pub(crate) fn offline_refusal(command: &str, args: &serde_json::Value) -> Option<&'static str> {
    if !BLOCKED_COMMANDS.contains(&command) {
        return None;
    }
    let mut strings = Vec::new();
    collect_strings(args, &mut strings);
    let takes_offline_child = WHOLE_FOLDER_COMMANDS.contains(&command)
        && args
            .get("path")
            .and_then(|path| path.as_str())
            .is_some_and(|path| contains_offline_folder(Path::new(path)));
    (takes_offline_child
        || strings
            .iter()
            .any(|text| is_offline_path(&crate::library::sidecars::parse_virtual_path(text).0)))
    .then_some(OFFLINE_REASON)
}

/// The last check before a sidecar is written, for writes that name no path in a command: a
/// keyword rename, a catalog import or a background job over many photos.
pub(crate) fn refuse_offline_write(path: &Path) -> std::io::Result<()> {
    if is_offline_path(path) {
        return Err(std::io::Error::other(OFFLINE_REASON));
    }
    Ok(())
}

pub(crate) fn refuse_offline_invoke<R: tauri::Runtime>(
    message: &tauri::ipc::InvokeMessage<R>,
) -> Option<&'static str> {
    match message.payload() {
        tauri::ipc::InvokeBody::Json(args) => offline_refusal(message.command(), args),
        _ => None,
    }
}

#[tauri::command]
pub async fn clear_offline_snapshots(app_handle: AppHandle) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        let _guard = SNAPSHOT_WRITES
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let directory = snapshot_dir(&app_handle)?;
        match fs::remove_dir_all(directory) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error.to_string()),
        }
    })
    .await
    .map_err(|error| error.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::linux_mounts::parse_mountinfo;

    const ROOT_ONLY: &str = "22 1 259:2 / / rw,relatime shared:1 - btrfs /dev/nvme0n1p3 rw\n";

    fn mounts_with_share(share: &Path) -> Vec<MountEntry> {
        parse_mountinfo(&format!(
            "{ROOT_ONLY}40 22 0:36 / {} rw,relatime shared:80 - cifs //nas/photos rw\n",
            share.display()
        ))
    }

    fn image(path: &str, rating: u8) -> ImageFile {
        let mut image = ImageFile::placeholder(path.to_string(), 123);
        image.size = 456;
        image.rating = rating;
        image
    }

    fn at(seconds: u64) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(seconds)
    }

    fn share_volume(share: &Path) -> Volume {
        Volume {
            network: true,
            mount_point: Some(share.to_string_lossy().into_owned()),
            id: Some("share://nas/photos".into()),
        }
    }

    fn local() -> Volume {
        Volume {
            network: false,
            mount_point: None,
            id: None,
        }
    }

    fn ask_here(questions: Vec<(PathBuf, Question)>) -> Vec<bool> {
        questions.into_iter().map(|(_, ask)| ask()).collect()
    }

    /// `lift_returned_in` looks at the folders of every test, each with a snapshot folder of its
    /// own, so tests that call it take turns.
    fn lifting() -> std::sync::MutexGuard<'static, ()> {
        static LIFTING: Mutex<()> = Mutex::new(());
        LIFTING.lock().unwrap_or_else(|error| error.into_inner())
    }

    /// A photo as `image` describes it.
    fn write_photo(path: &str) {
        let file = fs::File::create(path).unwrap();
        file.set_len(456).unwrap();
        file.set_modified(at(123)).unwrap();
    }

    fn not_found() -> std::io::Error {
        std::io::Error::new(std::io::ErrorKind::NotFound, "missing")
    }

    #[test]
    fn unmounted_share_mountpoint_lists_offline_and_keeps_its_snapshot() {
        let cache = tempfile::tempdir().unwrap();
        let share = tempfile::tempdir().unwrap();
        let path = share.path().to_string_lossy().into_owned();
        let rows = vec![image(&format!("{path}/a.arw"), 4)];
        save_snapshot_at(
            cache.path(),
            &path,
            false,
            share_volume(share.path()),
            rows,
            at(10),
        )
        .unwrap();
        let file = snapshot_file(cache.path(), &path, false);
        let before = fs::read(&file).unwrap();

        // The share is gone: the directory is the bare, empty mountpoint.
        assert_eq!(fs::read_dir(&path).unwrap().count(), 0);
        let resolved = resolve_listing_in(
            cache.path(),
            &path,
            false,
            Ok(Vec::new()),
            &AppSettings::default(),
            || parse_mountinfo(ROOT_ONLY),
        );
        let Resolved::Offline(listing) = resolved else {
            panic!("an unmounted share must list offline, not live and empty");
        };
        assert_eq!(listing.images.len(), 1);
        assert_eq!(listing.images[0].rating, 4);
        assert_eq!(fs::read(&file).unwrap(), before);

        // Still mounted and really empty: live, so the empty list replaces the old one.
        let resolved = resolve_listing_in(
            cache.path(),
            &path,
            false,
            Ok(Vec::new()),
            &AppSettings::default(),
            || mounts_with_share(share.path()),
        );
        assert!(matches!(resolved, Resolved::Live(images) if images.is_empty()));
    }

    #[test]
    fn deleted_folder_is_an_error_but_unplugged_volumes_are_offline() {
        let cache = tempfile::tempdir().unwrap();
        let parent = tempfile::tempdir().unwrap();
        let deleted = parent.path().join("deleted").to_string_lossy().into_owned();
        save_snapshot_at(
            cache.path(),
            &deleted,
            false,
            local(),
            vec![image(&format!("{deleted}/a.jpg"), 0)],
            at(1),
        )
        .unwrap();
        let resolve = |settings: &AppSettings, error: std::io::Error| {
            resolve_listing_in(cache.path(), &deleted, false, Err(error), settings, || {
                parse_mountinfo(ROOT_ONLY)
            })
        };
        assert!(matches!(
            resolve(&AppSettings::default(), not_found()),
            Resolved::Failed(_)
        ));
        let root_settings = AppSettings {
            root_folders: vec![deleted.clone()],
            ..AppSettings::default()
        };
        assert!(matches!(
            resolve(&root_settings, not_found()),
            Resolved::Offline(_)
        ));
        assert!(matches!(
            resolve(
                &AppSettings::default(),
                std::io::Error::new(std::io::ErrorKind::PermissionDenied, "unreadable")
            ),
            Resolved::Offline(_)
        ));

        // A USB drive: its mount point vanished, but the parent is readable.
        let drive = parent.path().join("EXT");
        let photos = drive.join("photos").to_string_lossy().into_owned();
        save_snapshot_at(
            cache.path(),
            &photos,
            false,
            Volume {
                network: false,
                mount_point: Some(drive.to_string_lossy().into_owned()),
                id: None,
            },
            vec![image(&format!("{photos}/a.jpg"), 0)],
            at(1),
        )
        .unwrap();
        assert!(matches!(
            resolve_listing_in(
                cache.path(),
                &photos,
                false,
                Err(not_found()),
                &AppSettings::default(),
                || parse_mountinfo(ROOT_ONLY)
            ),
            Resolved::Offline(_)
        ));
    }

    #[test]
    fn corrupt_snapshot_is_replaced_not_a_blocker() {
        let cache = tempfile::tempdir().unwrap();
        let path = "/mnt/share/photos";
        let file = snapshot_file(cache.path(), path, false);
        fs::create_dir_all(cache.path()).unwrap();
        fs::write(&file, b"{\"version\":2,\"path\":\"/mnt/sh").unwrap();
        assert!(read_snapshot(cache.path(), path, false).is_none());

        save_snapshot_at(
            cache.path(),
            path,
            false,
            local(),
            vec![image("/mnt/share/photos/a.jpg", 3)],
            at(5),
        )
        .unwrap();
        let stored = read_snapshot(cache.path(), path, false).unwrap();
        assert_eq!(stored.images[0].rating, 3);
    }

    #[test]
    fn unchanged_listing_updates_last_seen_and_keeps_exif() {
        let cache = tempfile::tempdir().unwrap();
        let path = "/mnt/share/exif";
        let mut first = image("/mnt/share/exif/a.jpg", 1);
        first.exif = Some(HashMap::from([
            (
                "DateTimeOriginal".to_string(),
                "2026:12:05 10:00:00".to_string(),
            ),
            ("GPSLatitude".to_string(), "private".to_string()),
        ]));
        save_snapshot_at(cache.path(), path, false, local(), vec![first], at(10)).unwrap();
        // A relisting carries no EXIF yet; the stored EXIF stays because size and mtime match.
        save_snapshot_at(
            cache.path(),
            path,
            false,
            local(),
            vec![image("/mnt/share/exif/a.jpg", 1)],
            at(500),
        )
        .unwrap();
        let stored = read_snapshot(cache.path(), path, false).unwrap();
        assert_eq!(stored.captured_at, 10);
        assert_eq!(stored.seen_at, 500);
        let exif = stored.images[0].exif.as_ref().unwrap();
        assert_eq!(exif["DateTimeOriginal"], "2026:12:05 10:00:00");
        assert!(!exif.contains_key("GPSLatitude"));

        // A replaced file (new size) drops the stale EXIF.
        let mut replaced = image("/mnt/share/exif/a.jpg", 1);
        replaced.size = 999;
        save_snapshot_at(cache.path(), path, false, local(), vec![replaced], at(600)).unwrap();
        assert!(
            read_snapshot(cache.path(), path, false).unwrap().images[0]
                .exif
                .is_none()
        );
    }

    #[test]
    fn big_folders_are_marked_truncated_and_eviction_uses_last_seen() {
        let mut bounded = FolderSnapshot {
            version: SNAPSHOT_VERSION,
            path: "/bounded".to_string(),
            recursive: false,
            captured_at: 1,
            network: false,
            mount_point: None,
            volume_id: None,
            truncated: false,
            images: vec![
                image("/bounded/c.jpg", 0),
                image("/bounded/a.jpg", 0),
                image("/bounded/b.jpg", 0),
            ],
            seen_at: 0,
        };
        bounded_bytes(&mut bounded, 2, MAX_FOLDER_BYTES).unwrap();
        assert!(bounded.truncated);
        assert_eq!(bounded.images.len(), 2);

        let cache = tempfile::tempdir().unwrap();
        for (index, name) in ["old", "middle", "new"].iter().enumerate() {
            let path = format!("/{name}");
            let rows = vec![image(&format!("{path}/a.jpg"), 0)];
            save_snapshot_at(
                cache.path(),
                &path,
                false,
                local(),
                rows,
                at(index as u64 + 1),
            )
            .unwrap();
        }
        // "old" was seen again most recently, so "middle" is the least recently seen.
        save_snapshot_at(
            cache.path(),
            "/old",
            false,
            local(),
            vec![image("/old/a.jpg", 0)],
            at(10),
        )
        .unwrap();
        let current = snapshot_file(cache.path(), "/new", false);
        enforce_limits(cache.path(), &current, 2, MAX_TOTAL_BYTES).unwrap();
        assert!(read_snapshot(cache.path(), "/middle", false).is_none());
        assert!(read_snapshot(cache.path(), "/old", false).is_some());
        assert!(read_snapshot(cache.path(), "/new", false).is_some());
    }

    #[test]
    fn exif_chunks_merge_into_one_snapshot() {
        let cache = tempfile::tempdir().unwrap();
        let path = "/mnt/share/chunks";
        let rows = vec![
            image("/mnt/share/chunks/a.jpg", 0),
            image("/mnt/share/chunks/b.jpg", 0),
        ];
        save_snapshot_at(cache.path(), path, false, local(), rows, at(1)).unwrap();
        let updates = HashMap::from([
            (
                "/mnt/share/chunks/a.jpg".to_string(),
                HashMap::from([("Model".to_string(), "ILCE-7CM2".to_string())]),
            ),
            (
                "/mnt/share/chunks/b.jpg".to_string(),
                HashMap::from([("Model".to_string(), "DSC-RX100M7".to_string())]),
            ),
        ]);
        apply_exif_updates(cache.path(), path, false, &updates).unwrap();
        let stored = read_snapshot(cache.path(), path, false).unwrap();
        assert_eq!(
            stored.images[0].exif.as_ref().unwrap()["Model"],
            "ILCE-7CM2"
        );
        assert_eq!(
            stored.images[1].exif.as_ref().unwrap()["Model"],
            "DSC-RX100M7"
        );
    }

    #[test]
    fn thumbnail_keys_find_only_existing_cache_files() {
        let cache = tempfile::tempdir().unwrap();
        let thumbs = tempfile::tempdir().unwrap();
        fs::write(
            thumbs.path().join("k1_small.jpg"),
            [0xFF, 0xD8, 0, 0, 0xFF, 0xD9],
        )
        .unwrap();
        fs::write(
            thumbs.path().join("k1_medium.jpg"),
            [0xFF, 0xD8, 0, 0, 0xFF, 0xD9],
        )
        .unwrap();
        write_thumbnail_keys(
            cache.path(),
            HashMap::from([
                ("/mnt/share/k/a.arw".to_string(), "k1".to_string()),
                ("/mnt/share/k/b.arw".to_string(), "k2".to_string()),
                ("/mnt/share/k/a.arw?vc=1".to_string(), "k1".to_string()),
            ]),
            at(1),
        )
        .unwrap();
        let found = cached_thumbnails_in(
            cache.path(),
            thumbs.path(),
            &HashMap::new(),
            vec![
                "/mnt/share/k/a.arw".to_string(),
                "/mnt/share/k/b.arw".to_string(),
                "/mnt/share/k/a.arw?vc=1".to_string(),
                "/mnt/share/other/c.arw".to_string(),
            ],
        );
        let paths = found
            .iter()
            .map(|item| item.path.as_str())
            .collect::<Vec<_>>();
        assert_eq!(paths, ["/mnt/share/k/a.arw", "/mnt/share/k/a.arw?vc=1"]);
        assert!(found[0].preview_path.ends_with("k1_medium.jpg"));
    }

    #[test]
    fn a_catalog_key_wins_unless_its_thumbnail_is_gone() {
        let cache = tempfile::tempdir().unwrap();
        let thumbs = tempfile::tempdir().unwrap();
        for name in ["recorded_small.jpg", "catalog_small.jpg"] {
            fs::write(thumbs.path().join(name), [0xFF, 0xD8, 0, 0, 0xFF, 0xD9]).unwrap();
        }
        let path = "/mnt/share/k/a.arw".to_string();
        write_thumbnail_keys(
            cache.path(),
            HashMap::from([(path.clone(), "recorded".to_string())]),
            at(1),
        )
        .unwrap();
        let shown = |key: &str| {
            cached_thumbnails_in(
                cache.path(),
                thumbs.path(),
                &HashMap::from([(path.clone(), key.to_string())]),
                vec![path.clone()],
            )
            .remove(0)
            .preview_path
        };
        assert!(shown("catalog").ends_with("catalog_small.jpg"));
        assert!(shown("evicted").ends_with("recorded_small.jpg"));
    }

    #[test]
    fn backend_guard_refuses_writes_inside_offline_folders_only() {
        let folder = "/mnt/build/tmp/747/guard-test/offline";
        let file = format!("{folder}/a.arw");
        let rating = serde_json::json!({ "paths": [file], "rating": 3 });
        assert_eq!(offline_refusal("set_rating_for_paths", &rating), None);

        mark_offline(folder, &[]);
        assert_eq!(
            offline_refusal("set_rating_for_paths", &rating),
            Some(OFFLINE_REASON)
        );
        let import = serde_json::json!({ "sourcePaths": ["/home/u/card/b.arw"], "destinationFolder": folder });
        assert_eq!(
            offline_refusal("import_files", &import),
            Some(OFFLINE_REASON)
        );
        let virtual_copy = serde_json::json!({ "sourceVirtualPath": format!("{file}?vc=2") });
        assert_eq!(
            offline_refusal("create_virtual_copy", &virtual_copy),
            Some(OFFLINE_REASON)
        );
        // Reads, and writes elsewhere, still go through.
        assert_eq!(offline_refusal("load_metadata", &rating), None);
        let sibling =
            serde_json::json!({ "paths": ["/mnt/build/tmp/747/guard-test/offline2/a.arw"] });
        assert_eq!(offline_refusal("set_rating_for_paths", &sibling), None);

        // A live listing of the parent (a local folder above a mountpoint) proves nothing...
        mark_online("/mnt/build/tmp/747/guard-test", &[]);
        assert_eq!(
            offline_refusal("set_rating_for_paths", &rating),
            Some(OFFLINE_REASON)
        );
        // ...unless its recursive rows reach into the folder.
        mark_online("/mnt/build/tmp/747/guard-test", &[image(&file, 0)]);
        assert_eq!(offline_refusal("set_rating_for_paths", &rating), None);
        // A live listing of the folder itself, or of one inside it, also means it is back.
        mark_offline(folder, &[]);
        mark_online(&format!("{folder}/sub"), &[]);
        assert_eq!(offline_refusal("set_rating_for_paths", &rating), None);
    }

    #[test]
    fn a_returned_drive_lifts_the_guard_without_opening_the_folder() {
        let _turn = lifting();
        let cache = tempfile::tempdir().unwrap();
        let share = tempfile::tempdir().unwrap();
        let folder = share.path().join("2024");
        let path = folder.to_string_lossy().into_owned();
        let file = format!("{path}/a.arw");
        save_snapshot_at(
            cache.path(),
            &path,
            false,
            share_volume(share.path()),
            vec![image(&file, 0)],
            at(1),
        )
        .unwrap();
        // Other tests mark folders of their own, so only this one's state counts.
        let refused = || is_offline_path(Path::new(&file));
        let check = |mounts: Vec<MountEntry>| {
            lift_returned_in(Some(cache.path()), || mounts, ask_here);
            refused()
        };
        mark_offline(&path, &[]);

        // Still away: no folder, then only the empty one an unmounted share leaves.
        assert!(check(parse_mountinfo(ROOT_ONLY)));
        fs::create_dir(&folder).unwrap();
        assert!(check(parse_mountinfo(ROOT_ONLY)));
        // Something wrote into the mountpoint while the share was away.
        fs::write(&file, b"stray").unwrap();
        assert!(check(parse_mountinfo(ROOT_ONLY)));

        // Mounted, but not showing its files yet.
        fs::remove_file(&file).unwrap();
        assert!(check(mounts_with_share(share.path())));
        fs::write(&file, b"photo").unwrap();
        assert!(!check(mounts_with_share(share.path())));
    }

    #[test]
    fn a_mount_folder_without_its_drive_never_counts_as_returned() {
        // No snapshot is needed to tell.
        let away = parse_mountinfo(ROOT_ONLY);
        let nested = mounts_with_share(Path::new("/mnt/rapidroom-test/photos"));
        for (folder, gone, mounted_below) in [
            ("/mnt/rapidroom-test", true, true),
            ("/mnt/rapidroom-test/photos/2024", true, false),
            ("/home/a/photos", false, false),
        ] {
            let rule = |mounts: &[MountEntry]| {
                let folder = Path::new(folder);
                let volume = find_mount_for(mounts, folder).map(|m| m.mount_point.as_path());
                unmounted_above(folder, volume, mounts)
            };
            assert_eq!(rule(&away), gone, "{folder}");
            assert_eq!(rule(&nested), mounted_below, "{folder}");
        }
    }

    #[test]
    fn a_folder_is_not_touched_before_its_share_is_mounted() {
        let _turn = lifting();
        let share = tempfile::tempdir().unwrap();
        let path = share.path().to_string_lossy().into_owned();
        write_photo(&format!("{path}/a.arw"));
        mark_offline(&path, &[image(&format!("{path}/a.arw"), 0)]);
        let asked = |mounts: Vec<MountEntry>| {
            let mut asked = false;
            lift_returned_in(
                None,
                || mounts,
                |questions| {
                    asked = questions.iter().any(|(folder, _)| folder == share.path());
                    vec![false; questions.len()]
                },
            );
            asked
        };
        // systemd's automount: listed as autofs until something looks inside.
        let automount = format!(
            "{ROOT_ONLY}39 22 0:35 / {path} rw,relatime shared:79 - autofs systemd-1 rw,fd=52\n"
        );
        assert!(!asked(parse_mountinfo(&automount)));
        let mounted = format!(
            "{automount}40 39 0:36 / {path} rw,relatime shared:80 - cifs //nas/photos rw\n"
        );
        assert!(asked(parse_mountinfo(&mounted)));
        mark_online(&path, &[]);
    }

    #[test]
    fn another_volume_at_the_same_place_does_not_lift_the_guard() {
        let _turn = lifting();
        let cache = tempfile::tempdir().unwrap();
        let share = tempfile::tempdir().unwrap();
        let path = share.path().to_string_lossy().into_owned();
        let file = format!("{path}/IMG_0001.CR3");
        // A backup has the same files, so only the address tells them apart.
        write_photo(&file);
        let rows = vec![image(&file, 0)];
        let volume = share_volume(share.path());
        save_snapshot_at(cache.path(), &path, false, volume, rows.clone(), at(1)).unwrap();
        mark_offline(&path, &rows);
        let refused = |source: &str| {
            let mounts = parse_mountinfo(&format!(
                "{ROOT_ONLY}40 22 0:36 / {path} rw,relatime shared:80 - cifs {source} rw\n"
            ));
            lift_returned_in(Some(cache.path()), || mounts, ask_here);
            is_offline_path(Path::new(&file))
        };
        assert!(refused("//nas/backup"));
        assert!(refused("//other/photos"));
        assert!(!refused("//nas/photos/"));
    }

    #[test]
    fn a_volume_without_a_known_identity_has_to_hold_the_known_photos() {
        let _turn = lifting();
        let cache = tempfile::tempdir().unwrap();
        let share = tempfile::tempdir().unwrap();
        let path = share.path().to_string_lossy().into_owned();
        let files: Vec<String> = (1..=4).map(|n| format!("{path}/IMG_000{n}.CR3")).collect();
        let rows: Vec<ImageFile> = files.iter().map(|file| image(file, 0)).collect();
        let volume = share_volume(share.path());
        save_snapshot_at(cache.path(), &path, false, volume, rows, at(1)).unwrap();
        // 2.6.0 didn't record which volume it was.
        let snapshot = snapshot_file(cache.path(), &path, false);
        let mut json: serde_json::Value =
            serde_json::from_slice(&fs::read(&snapshot).unwrap()).unwrap();
        assert!(json.as_object_mut().unwrap().remove("volumeId").is_some());
        fs::write(&snapshot, json.to_string()).unwrap();
        mark_offline(&path, &[]);
        let refused = || {
            let mounts = mounts_with_share(share.path());
            lift_returned_in(Some(cache.path()), || mounts, ask_here);
            is_offline_path(Path::new(&files[0]))
        };
        // Another card: the camera used the same names again.
        for file in &files {
            fs::write(file, b"another photo").unwrap();
        }
        assert!(refused());
        write_photo(&files[0]);
        assert!(refused());
        // Some photos may have been moved or edited elsewhere meanwhile.
        write_photo(&files[1]);
        assert!(!refused());
    }

    #[test]
    fn a_snapshot_written_by_2_6_0_is_still_read() {
        // The bytes 2.6.0 writes, with only the path, rating and tags changed.
        let old = r#"{"version":2,"path":"/mnt/photos","recursive":true,"capturedAt":1798061534,"network":false,"mountPoint":"/mnt","truncated":false,"images":[{"path":"/mnt/photos/a.dng","modified":1798060167,"size":24524288,"is_edited":true,"rating":4,"flag":null,"tags":["color:red","user:Hawaii"],"exif":null,"is_virtual_copy":false,"is_cloud_placeholder":false,"is_raw":true,"is_video":false,"is_video_project":false,"group_id":null,"stack":null,"needs_ai":false,"capture_time_override":null}]}"#;
        let cache = tempfile::tempdir().unwrap();
        fs::write(snapshot_file(cache.path(), "/mnt/photos", true), old).unwrap();
        let snapshot = read_snapshot(cache.path(), "/mnt/photos", true).unwrap();
        assert_eq!(snapshot.images.len(), 1);
        assert_eq!(snapshot.images[0].rating, 4);
        let image = serde_json::to_value(&snapshot.images[0]).unwrap();
        assert_eq!(image["label"], "red");
        assert_eq!(image["keywords"], serde_json::json!([["Hawaii"]]));
        assert_eq!(image["from_ai"], serde_json::json!([]));
    }

    #[test]
    fn guards_survive_live_listings_elsewhere_while_snapshots_are_off() {
        let cache = tempfile::tempdir().unwrap();
        let share = tempfile::tempdir().unwrap();
        let path = share.path().to_string_lossy().into_owned();
        let file = format!("{path}/a.arw");
        save_snapshot_at(
            cache.path(),
            &path,
            false,
            share_volume(share.path()),
            vec![image(&file, 0)],
            at(1),
        )
        .unwrap();
        mark_offline(&path, &[]);
        let refused = || offline_refusal("move_files", &serde_json::json!({ "paths": [file] }));
        let listed = |path: &str, images: &[ImageFile], mounts: Vec<MountEntry>| {
            note_live_listing(Some(cache.path()), path, images, || mounts)
        };

        listed(
            "/home/u/Pictures",
            &[image("/home/u/Pictures/b.jpg", 0)],
            Vec::new(),
        );
        assert_eq!(refused(), Some(OFFLINE_REASON));
        // The bare mountpoint lists empty while the share is gone.
        listed(&path, &[], parse_mountinfo(ROOT_ONLY));
        assert_eq!(refused(), Some(OFFLINE_REASON));
        listed(&path, &[], mounts_with_share(share.path()));
        assert_eq!(refused(), None);
    }

    /// Listing cost on a local folder of 2,000 photos:
    /// `cargo test --lib offline::tests::listing_overhead -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn listing_overhead() {
        let folder = std::env::var("RR_BENCH_DIR").map_or_else(
            |_| std::env::temp_dir().join("rr-offline-bench"),
            PathBuf::from,
        );
        fs::create_dir_all(&folder).unwrap();
        for index in 0..2_000 {
            let file = folder.join(format!("IMG_{index:04}.ARW"));
            if !file.exists() {
                fs::write(&file, [0u8; 1024]).unwrap();
            }
        }
        let path = folder.to_string_lossy().into_owned();
        let scan = || {
            fs::read_dir(&folder)
                .unwrap()
                .filter_map(Result::ok)
                .map(|entry| {
                    let metadata = entry.metadata().unwrap();
                    let mut image = image(&entry.path().to_string_lossy(), 0);
                    image.size = metadata.len();
                    image
                })
                .collect::<Vec<_>>()
        };
        fn time(label: &str, runs: u32, mut work: impl FnMut()) {
            let start = std::time::Instant::now();
            for _ in 0..runs {
                work();
            }
            println!("{label}: {:?} per run", start.elapsed() / runs);
        }
        time("read_dir + stat of 2,000 files", 20, || drop(scan()));
        let rows = scan();
        let cache = tempfile::tempdir().unwrap();
        time(
            "on the listing path: resolve + clone for the background save",
            20,
            || {
                let Resolved::Live(rows) = resolve_listing_in(
                    cache.path(),
                    &path,
                    false,
                    Ok(rows.clone()),
                    &AppSettings::default(),
                    Vec::new,
                ) else {
                    panic!()
                };
                drop(rows.to_vec());
            },
        );
        time("clone alone (baseline for the line above)", 20, || {
            drop(rows.clone())
        });
        let mut at_secs = 1;
        time("background snapshot save, unchanged", 20, || {
            at_secs += 1;
            save_snapshot_at(
                cache.path(),
                &path,
                false,
                local(),
                rows.clone(),
                at(at_secs),
            )
            .unwrap();
        });
        let mut rating = 0;
        time("background snapshot save, changed", 5, || {
            rating = (rating + 1) % 5;
            let mut changed = rows.clone();
            changed[0].rating = rating;
            save_snapshot_at(cache.path(), &path, false, local(), changed, at(1_000)).unwrap();
        });
    }
}
