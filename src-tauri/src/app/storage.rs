use serde::Serialize;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tauri::{AppHandle, Manager};
use walkdir::WalkDir;

use crate::app::settings::{
    AppSettings, default_ai_cache_limit_gb, default_ai_maps_cache_limit_gb,
    default_ai_shake_reduction_cache_limit_gb, default_ai_upscale_cache_limit_gb,
    default_thumbnail_cache_limit_gb, default_video_cache_limit_gb,
};
use crate::app::state::AppState;

type Prune = fn(&Path, u64, SystemTime) -> u64;

struct DiskBudget {
    dir: Mutex<Option<PathBuf>>,
    session_start: SystemTime,
    limit: AtomicU64,
    estimated: AtomicU64,
    written_since_prune: AtomicU64,
    pruning: AtomicBool,
    prune_requested: AtomicBool,
    prune: Prune,
}

static THUMBNAIL_CACHE: LazyLock<DiskBudget> = LazyLock::new(|| DiskBudget::new(prune_thumbnails));
static VIDEO_CACHE: LazyLock<DiskBudget> =
    LazyLock::new(|| DiskBudget::new(crate::video::proxy::prune_cache));

fn mark_used_interval() -> Duration {
    Duration::from_secs(10 * 60)
}

impl DiskBudget {
    fn new(prune: Prune) -> Self {
        Self {
            dir: Mutex::new(None),
            session_start: SystemTime::now() - mark_used_interval(),
            limit: AtomicU64::new(u64::MAX),
            estimated: AtomicU64::new(0),
            written_since_prune: AtomicU64::new(0),
            pruning: AtomicBool::new(false),
            prune_requested: AtomicBool::new(false),
            prune,
        }
    }

    fn initialize(&'static self, dir: PathBuf) {
        *self.dir.lock().unwrap_or_else(|e| e.into_inner()) = Some(dir);
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(60));
            self.prune_in_background();
        });
    }

    fn reset_estimate(&self) {
        self.estimated.store(0, Ordering::Relaxed);
        self.written_since_prune.store(0, Ordering::Relaxed);
    }

    fn set_limit_gb(&'static self, limit_gb: u32) {
        let limit = u64::from(limit_gb.max(1)) * 1024 * 1024 * 1024;
        if self.limit.swap(limit, Ordering::Relaxed) > limit
            && self.estimated.load(Ordering::Relaxed) > limit
        {
            self.prune_in_background();
        }
    }

    fn record_write(&'static self, bytes: u64) {
        let estimated = self.estimated.fetch_add(bytes, Ordering::Relaxed) + bytes;
        let written = self.written_since_prune.fetch_add(bytes, Ordering::Relaxed) + bytes;
        if estimated > self.limit.load(Ordering::Relaxed) && written >= 64 * 1024 * 1024 {
            self.prune_in_background();
        }
    }

    fn prune_in_background(&'static self) {
        self.prune_requested.store(true, Ordering::Release);
        if self.pruning.swap(true, Ordering::AcqRel) {
            return;
        }
        std::thread::spawn(move || {
            loop {
                while self.prune_requested.swap(false, Ordering::AcqRel) {
                    self.written_since_prune.store(0, Ordering::Relaxed);
                    let dir = self.dir.lock().unwrap_or_else(|e| e.into_inner()).clone();
                    if let Some(dir) = dir {
                        let before = self.estimated.load(Ordering::Relaxed);
                        let remaining = (self.prune)(
                            &dir,
                            self.limit.load(Ordering::Relaxed),
                            self.session_start,
                        );
                        let written_during = self
                            .estimated
                            .load(Ordering::Relaxed)
                            .saturating_sub(before);
                        self.estimated
                            .store(remaining + written_during, Ordering::Relaxed);
                    }
                }
                self.pruning.store(false, Ordering::Release);
                if !self.prune_requested.load(Ordering::Acquire)
                    || self.pruning.swap(true, Ordering::AcqRel)
                {
                    break;
                }
            }
        });
    }
}

pub fn apply_cache_limits(settings: &AppSettings) {
    THUMBNAIL_CACHE.set_limit_gb(
        settings
            .thumbnail_cache_limit_gb
            .unwrap_or_else(default_thumbnail_cache_limit_gb),
    );
    VIDEO_CACHE.set_limit_gb(
        settings
            .video_cache_limit_gb
            .unwrap_or_else(default_video_cache_limit_gb),
    );
    crate::ai::denoise::set_disk_cache_limit_gb(
        settings
            .ai_cache_limit_gb
            .unwrap_or_else(default_ai_cache_limit_gb),
    );
    crate::ai::upscale::set_disk_cache_limit_gb(
        settings
            .ai_upscale_cache_limit_gb
            .unwrap_or_else(default_ai_upscale_cache_limit_gb),
    );
    crate::ai::shake_reduction::set_disk_cache_limit_gb(
        settings
            .ai_shake_reduction_cache_limit_gb
            .unwrap_or_else(default_ai_shake_reduction_cache_limit_gb),
    );
    crate::effects::maps::set_disk_cache_limit_gb(
        settings
            .ai_maps_cache_limit_gb
            .unwrap_or_else(default_ai_maps_cache_limit_gb),
    );
}

pub fn mark_used(path: &Path) {
    let stale = fs::metadata(path)
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|modified| modified.elapsed().ok())
        .is_some_and(|age| age > mark_used_interval());
    if stale {
        let _ = filetime::set_file_mtime(path, filetime::FileTime::now());
    }
}

pub struct CacheEntry {
    files: Vec<(PathBuf, u64)>,
    last_used: SystemTime,
}

impl CacheEntry {
    pub fn files(&self) -> impl Iterator<Item = &Path> {
        self.files.iter().map(|(path, _)| path.as_path())
    }

    pub fn last_used(&self) -> SystemTime {
        self.last_used
    }
}

#[derive(Default)]
pub struct CacheEntries {
    entries: HashMap<String, CacheEntry>,
    total: u64,
}

impl CacheEntries {
    pub fn add(&mut self, key: String, path: PathBuf, meta: &fs::Metadata) {
        let entry = self.entries.entry(key).or_insert(CacheEntry {
            files: Vec::new(),
            last_used: UNIX_EPOCH,
        });
        entry.files.push((path, meta.len()));
        entry.last_used = entry.last_used.max(meta.modified().unwrap_or(UNIX_EPOCH));
        self.total += meta.len();
    }

    pub fn evict(self, limit: u64, target: u64, keep: impl Fn(&CacheEntry) -> bool) -> u64 {
        let mut total = self.total;
        if total <= limit {
            return total;
        }
        let mut entries: Vec<CacheEntry> = self.entries.into_values().collect();
        entries.sort_by_key(|entry| entry.last_used);
        for entry in entries {
            if total <= target {
                break;
            }
            if keep(&entry) {
                continue;
            }
            for (path, len) in &entry.files {
                if fs::remove_file(path).is_ok() {
                    total = total.saturating_sub(*len);
                }
            }
        }
        total
    }
}

fn dir_files(dir: &Path) -> impl Iterator<Item = (PathBuf, fs::Metadata)> {
    fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(|entry| entry.ok())
        .filter_map(|entry| Some((entry.path(), entry.metadata().ok()?)))
        .filter(|(_, meta)| meta.is_file())
}

pub fn evict_oldest(dir: &Path, extension: &str, limit: u64, keep: impl Fn(&Path) -> bool) {
    let mut entries = CacheEntries::default();
    for (path, meta) in
        dir_files(dir).filter(|(path, _)| path.extension().is_some_and(|ext| ext == extension))
    {
        entries.add(path.to_string_lossy().into_owned(), path, &meta);
    }
    entries.evict(limit, limit, |entry| entry.files().any(&keep));
}

pub fn initialize_caches(cache_dir: PathBuf) {
    VIDEO_CACHE.initialize(crate::video::proxy::cache_root_in(&cache_dir));
    THUMBNAIL_CACHE.initialize(cache_dir.join("thumbnails"));
    std::thread::spawn(move || {
        crate::integrations::immich::prune_old_exports(&cache_dir);
        prune_search_index_stores(&cache_dir);
    });
}

pub fn reset_thumbnail_estimate() {
    THUMBNAIL_CACHE.reset_estimate();
}

pub fn record_thumbnail_write(bytes: u64) {
    THUMBNAIL_CACHE.record_write(bytes);
}

pub fn record_video_cache_write(bytes: u64) {
    VIDEO_CACHE.record_write(bytes);
}

pub fn prune_video_cache() {
    VIDEO_CACHE.prune_in_background();
}

fn prune_thumbnails(dir: &Path, limit_bytes: u64, session_start: SystemTime) -> u64 {
    let mut entries = CacheEntries::default();
    for (path, meta) in dir_files(dir) {
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        let key = stem
            .strip_suffix("_small")
            .or_else(|| stem.strip_suffix("_medium"))
            .unwrap_or(stem)
            .to_string();
        entries.add(key, path, &meta);
    }
    entries.evict(limit_bytes, limit_bytes / 10 * 9, |entry| {
        entry.last_used >= session_start
    })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StorageUsage {
    thumbnails: u64,
    ai_denoise: u64,
    ai_upscale: u64,
    ai_shake_reduction: u64,
    ai_maps: u64,
    search_index: u64,
    metadata: u64,
    immich: u64,
    immich_projects: u64,
    immich_exports: u64,
    models: u64,
    logs: u64,
    video_proxies: u64,
    video_reversed: u64,
    video_analysis: u64,
    video_timelapses: u64,
}

struct StorageDirs {
    cache: PathBuf,
    data: PathBuf,
    logs: PathBuf,
}

fn storage_dirs(app_handle: &AppHandle) -> Result<StorageDirs, String> {
    let path = app_handle.path();
    Ok(StorageDirs {
        cache: path.app_cache_dir().map_err(|e| e.to_string())?,
        data: path.app_data_dir().map_err(|e| e.to_string())?,
        logs: path.app_log_dir().map_err(|e| e.to_string())?,
    })
}

fn dir_size(path: &Path) -> u64 {
    WalkDir::new(path)
        .into_iter()
        .filter_map(|e| e.ok())
        .filter_map(|e| e.metadata().ok())
        .filter(|meta| meta.is_file())
        .map(|meta| meta.len())
        .sum()
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn pruning_mounts() -> Option<Vec<crate::library::linux_mounts::MountEntry>> {
    crate::library::linux_mounts::current_mounts()
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
fn pruning_mounts() -> Option<Vec<crate::library::linux_mounts::MountEntry>> {
    None
}

fn mount_allows_pruning(
    folder: &Path,
    parent: &Path,
    mounts: &[crate::library::linux_mounts::MountEntry],
) -> bool {
    use crate::library::linux_mounts::{find_mount_for, is_remote_mount_entry};

    let Some(mount) = find_mount_for(mounts, parent) else {
        return false;
    };
    if is_remote_mount_entry(mount) || mount.fs_type == "autofs" {
        return false;
    }

    ["/mnt", "/media", "/run/media"].iter().all(|root| {
        let root = Path::new(root);
        !folder.starts_with(root) || mount.mount_point.starts_with(root)
    })
}

fn prune_search_index_stores_with_mounts(
    cache_dir: &Path,
    mounts: Option<&[crate::library::linux_mounts::MountEntry]>,
) {
    use crate::library::tagging::embeddings;

    let Some(mounts) = mounts else {
        return;
    };
    for (path, _) in dir_files(&embeddings::stores_dir(cache_dir))
        .filter(|(path, _)| path.extension().is_some_and(|ext| ext == "bin"))
    {
        let Ok(bytes) = fs::read(&path) else {
            continue;
        };
        let Some(folder) = embeddings::stored_folder(&bytes) else {
            continue;
        };
        if !folder.is_absolute() || path != embeddings::store_path(cache_dir, &folder) {
            continue;
        }
        // `symlink_metadata`, not `try_exists`: a link to an unplugged drive is still there.
        match folder.symlink_metadata() {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            _ => continue,
        }
        // An empty parent may be the mount point of a share that isn't mounted right now.
        let Some(parent) = folder.parent().filter(|parent| {
            fs::read_dir(parent).is_ok_and(|mut entries| entries.next().is_some())
        }) else {
            continue;
        };
        let Ok(parent) = parent.canonicalize() else {
            continue;
        };
        if !mount_allows_pruning(&folder, &parent, mounts) {
            continue;
        }
        if let Err(e) = fs::remove_file(&path) {
            log::warn!("Could not prune search index store {}: {e}", path.display());
        }
    }
}

fn prune_search_index_stores(cache_dir: &Path) {
    let mounts = pruning_mounts();
    prune_search_index_stores_with_mounts(cache_dir, mounts.as_deref());
}

#[tauri::command]
pub async fn get_storage_usage(app_handle: AppHandle) -> Result<StorageUsage, String> {
    let dirs = storage_dirs(&app_handle)?;
    tauri::async_runtime::spawn_blocking(move || {
        let immich_projects = crate::integrations::immich::project_originals_size(&app_handle);
        let [
            video_proxies,
            video_reversed,
            video_analysis,
            video_timelapses,
        ] = crate::video::proxy::cache_usage(&dirs.cache.join("video-cache"));
        StorageUsage {
            thumbnails: dir_size(&dirs.cache.join("thumbnails")),
            ai_denoise: dir_size(&dirs.cache.join("ai_denoise")),
            ai_upscale: dir_size(&dirs.cache.join("ai_upscale")),
            ai_shake_reduction: dir_size(&dirs.cache.join("ai_shake_reduction")),
            ai_maps: dir_size(&dirs.cache.join("ai_maps")),
            search_index: dir_size(&crate::library::tagging::embeddings::stores_dir(
                &dirs.cache,
            )) + dir_size(&dirs.cache.join("focus-scores")),
            metadata: dir_size(&dirs.cache.join("exif")),
            immich: dir_size(&dirs.cache.join("immich")),
            immich_projects,
            immich_exports: crate::integrations::immich::exports_size(&dirs.cache),
            models: dir_size(&dirs.data.join("models")),
            logs: dir_size(&dirs.logs),
            video_proxies,
            video_reversed,
            video_analysis,
            video_timelapses,
        }
    })
    .await
    .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn clear_search_index(app_handle: AppHandle) -> Result<(), String> {
    let cache_dir = storage_dirs(&app_handle)?.cache;
    crate::library::tagging::search::SEARCH_INDEX.cancel();
    tauri::async_runtime::spawn_blocking(move || {
        crate::library::tagging::embeddings::clear(&cache_dir)?;
        crate::library::focus_score::clear_disk_cache(&cache_dir)
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn clear_ai_maps_cache() -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(crate::effects::maps::clear_disk_cache)
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn clear_metadata_cache() -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(crate::metadata::exif_cache::clear_disk_cache)
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn clear_immich_cache(app_handle: AppHandle) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        crate::integrations::immich::clear_cache(&app_handle)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn clear_ai_models(
    app_handle: AppHandle,
    state: tauri::State<'_, AppState>,
) -> Result<(), String> {
    let models_dir = storage_dirs(&app_handle)?.data.join("models");
    let _guard = state.ai_init_lock.lock().await;
    crate::ai::models::reset_ai_sessions(&state.ai_state);
    if models_dir.exists() {
        fs::remove_dir_all(&models_dir)
            .map_err(|e| format!("Failed to remove AI models: {}", e))?;
    }
    Ok(())
}

#[cfg(test)]
mod search_index_pruning_tests {
    use super::*;
    use crate::library::linux_mounts::MountEntry;
    use crate::library::tagging::embeddings::{self, FolderEmbeddings};

    fn mount(path: &Path, fs_type: &str) -> MountEntry {
        MountEntry {
            mount_point: path.to_path_buf(),
            fs_type: fs_type.to_string(),
            source: "test".to_string(),
        }
    }

    #[test]
    fn pruning_requires_a_missing_folder_with_an_accessible_local_parent() {
        let temp = tempfile::tempdir().unwrap();
        let cache = temp.path().join("cache");
        let library = temp.path().join("library");
        let present = library.join("present");
        let deleted = library.join("deleted");
        let missing_parent = temp.path().join("missing-parent").join("deleted");
        let remote = temp.path().join("remote");
        let remote_deleted = remote.join("deleted");
        fs::create_dir_all(&present).unwrap();
        fs::create_dir_all(&remote).unwrap();

        let store = FolderEmbeddings::default();
        for folder in [&present, &deleted, &missing_parent, &remote_deleted] {
            embeddings::save(&cache, folder, &store).unwrap();
        }
        let mounts = vec![mount(temp.path(), "ext4"), mount(&remote, "cifs")];

        prune_search_index_stores_with_mounts(&cache, None);
        assert!(embeddings::store_path(&cache, &deleted).exists());

        prune_search_index_stores_with_mounts(&cache, Some(&mounts));
        assert!(embeddings::store_path(&cache, &present).exists());
        assert!(!embeddings::store_path(&cache, &deleted).exists());
        assert!(embeddings::store_path(&cache, &missing_parent).exists());
        assert!(embeddings::store_path(&cache, &remote_deleted).exists());
    }

    #[cfg(unix)]
    #[test]
    fn pruning_keeps_stores_when_the_folder_may_only_be_unreachable() {
        let temp = tempfile::tempdir().unwrap();
        let cache = temp.path().join("cache");
        // A link to a drive that is unplugged: the link is there, its target is not.
        let library = temp.path().join("library");
        fs::create_dir_all(&library).unwrap();
        fs::create_dir_all(library.join("sibling")).unwrap();
        let dangling = library.join("external");
        std::os::unix::fs::symlink(temp.path().join("unplugged"), &dangling).unwrap();
        // A folder directly under a mount point that is not mounted: the parent is empty.
        let share = temp.path().join("share");
        let on_share = share.join("photos");
        fs::create_dir_all(&share).unwrap();

        let store = FolderEmbeddings::default();
        for folder in [&dangling, &on_share] {
            embeddings::save(&cache, folder, &store).unwrap();
        }
        let mounts = vec![mount(temp.path(), "ext4")];
        prune_search_index_stores_with_mounts(&cache, Some(&mounts));
        assert!(embeddings::store_path(&cache, &dangling).exists());
        assert!(embeddings::store_path(&cache, &on_share).exists());
    }

    #[test]
    fn absent_removable_and_unknown_mounts_are_not_prunable() {
        let root = vec![mount(Path::new("/"), "ext4")];
        assert!(!mount_allows_pruning(
            Path::new("/mnt/drive/photos"),
            Path::new("/mnt/drive"),
            &root,
        ));
        assert!(!mount_allows_pruning(
            Path::new("/home/user/photos"),
            Path::new("/home/user"),
            &[],
        ));

        let mounted = vec![
            mount(Path::new("/"), "ext4"),
            mount(Path::new("/mnt/drive"), "ext4"),
        ];
        assert!(mount_allows_pruning(
            Path::new("/mnt/drive/photos"),
            Path::new("/mnt/drive"),
            &mounted,
        ));

        let remote = vec![
            mount(Path::new("/"), "ext4"),
            mount(Path::new("/mnt/drive"), "nfs"),
        ];
        assert!(!mount_allows_pruning(
            Path::new("/mnt/drive/photos"),
            Path::new("/mnt/drive"),
            &remote,
        ));
    }
}
