use super::*;

pub const MAX_CACHED_ENTRIES: usize = 5_000;

pub const IDLE_EVICT_AFTER: Duration = Duration::from_secs(300);

pub const FLUSH_POLL_INTERVAL: Duration = Duration::from_secs(1);

pub const FLUSH_QUIET_PERIOD: Duration = Duration::from_secs(3);

pub const FLUSH_MAX_DELAY: Duration = Duration::from_secs(30);

pub const PRUNE_MIN_BULK_ENTRIES: usize = 4;

pub type FolderExifMap = HashMap<String, CachedExifEntry>;

pub struct CachedFolder {
    pub(super) entries: Arc<FolderExifMap>,
    pub(super) last_access: Instant,
    pub(super) access_seq: u64,
}

impl CachedFolder {
    pub(super) fn weight(&self) -> usize {
        self.entries.len().max(1)
    }
}

#[derive(Clone, Copy)]
pub struct DirtyMeta {
    pub(super) first_dirty: Instant,
    pub(super) last_dirty: Instant,
}

pub enum PendingWriteAction {
    Save(PathBuf, Arc<FolderExifMap>),
    Remove(PathBuf),
}

pub struct PendingWrite {
    pub(super) folder: PathBuf,
    pub(super) action: PendingWriteAction,
}

pub fn write_pending(pending: &[PendingWrite]) -> usize {
    let mut written = 0;
    for item in pending {
        match &item.action {
            PendingWriteAction::Save(path, map) => {
                if let Ok(json) = serde_json::to_vec(map.as_ref())
                    && file_ops::write_file_atomic(path, &json).is_ok()
                {
                    written += 1;
                }
            }
            PendingWriteAction::Remove(path) => {
                if fs::remove_file(path).is_ok() {
                    written += 1;
                }
            }
        }
    }
    written
}

pub fn load_and_prune_folder_file(
    folder: &Path,
    cache_path: &Path,
    prune_deleted: bool,
) -> (FolderExifMap, bool) {
    let mut loaded_map = if let Ok(content) = fs::read_to_string(cache_path) {
        serde_json::from_str::<FolderExifMap>(&content).unwrap_or_default()
    } else {
        HashMap::new()
    };
    if !prune_deleted || loaded_map.is_empty() {
        return (loaded_map, false);
    }
    let Ok(read_dir) = fs::read_dir(folder) else {
        return (loaded_map, false);
    };
    let mut existing = HashSet::new();
    for entry in read_dir {
        let Ok(entry) = entry else {
            // Abort pruning on any partial directory-listing error (e.g. flaky NAS mount).
            return (loaded_map, false);
        };
        existing.insert(entry.file_name().to_string_lossy().into_owned());
    }
    // Never wipe a populated cache when a directory lists empty or suddenly loses
    // most of its files (such as an unmounted or flaky network share).
    if existing.is_empty() {
        return (loaded_map, false);
    }
    let before = loaded_map.len();
    let retained = loaded_map
        .keys()
        .filter(|name| existing.contains(*name))
        .count();
    if retained == before {
        return (loaded_map, false);
    }
    if retained == 0 || (before >= PRUNE_MIN_BULK_ENTRIES && retained * 2 < before) {
        return (loaded_map, false);
    }
    loaded_map.retain(|name, _| existing.contains(name));
    (loaded_map, true)
}

pub static EXIF_CACHE: OnceLock<Mutex<ExifCacheState>> = OnceLock::new();

pub fn flush_caches(force: bool) {
    let Some(cache) = EXIF_CACHE.get() else {
        return;
    };
    let now = Instant::now();
    let pending = {
        let mut state = match cache.lock() {
            Ok(s) => s,
            Err(_) => return,
        };
        state.take_pending_writes(now, force)
    };
    write_pending(&pending);
    let written_folders: Vec<PathBuf> = pending.into_iter().map(|item| item.folder).collect();
    if let Ok(mut state) = cache.lock() {
        state.finish_pending_writes(&written_folders);
        state.evict_clean_folders(Instant::now(), MAX_CACHED_ENTRIES, IDLE_EVICT_AFTER);
    }
}

pub fn flush_due_caches() {
    flush_caches(false);
}

/// Removes an entry whose path may now refer to a different image.
pub fn invalidate_cached_exif(path: &Path) {
    let (Some(folder), Some(name)) = (path.parent(), path.file_name()) else {
        return;
    };
    load_rrcache_for_folder(folder, true);
    let now = Instant::now();
    let Ok(mut state) = get_exif_cache().lock() else {
        return;
    };
    state.touch_folder(folder, now);
    if state
        .cache
        .get_mut(folder)
        .and_then(|cached| {
            Arc::make_mut(&mut cached.entries).remove(name.to_string_lossy().as_ref())
        })
        .is_some()
    {
        state.mark_dirty(folder, now);
    }
}

// Query variants deliberately do not heal primary metadata, migrate legacy
// files, invalidate dirty cache entries or initialize a cache-writer thread.
pub fn query_cache_file(image_path: &Path, cache_path: &Path) -> Option<HashMap<String, String>> {
    let (mtime, size) = get_file_stamp(image_path)?;
    let cache: HashMap<String, CachedExifEntry> =
        serde_json::from_slice(&fs::read(cache_path).ok()?).ok()?;
    cache
        .get(image_path.file_name()?.to_str()?)
        .filter(|entry| entry.mtime_ns == mtime && entry.size == size)
        .map(|entry| entry.data.clone())
}

pub fn query_cached_exif(image_path: &Path) -> Option<HashMap<String, String>> {
    let folder = image_path.parent()?;
    let (mtime, size) = get_file_stamp(image_path)?;
    let state = EXIF_CACHE.get()?.lock().ok()?;
    if let Some(cached) = state.cache.get(folder) {
        return cached
            .entries
            .get(image_path.file_name()?.to_str()?)
            .filter(|entry| entry.mtime_ns == mtime && entry.size == size)
            .map(|entry| entry.data.clone());
    }
    let cache_path = state.get_cache_file_path(folder)?;
    drop(state);
    query_cache_file(image_path, &cache_path)
}

/// The folder cache entry for a photo, for read-only readers: the folder file is loaded into
/// memory once (reading only), and a stale entry is left in place, not removed or marked dirty.
/// Nothing is written, now or by the background flush.
pub fn read_cached_exif_read_only(image_path: &Path) -> Option<HashMap<String, String>> {
    let folder = image_path.parent()?;
    let (mtime, size) = get_file_stamp(image_path)?;
    load_rrcache_for_folder(folder, false);
    let mut state = get_exif_cache().lock().ok()?;
    state.touch_folder(folder, Instant::now());
    state
        .cache
        .get(folder)?
        .entries
        .get(image_path.file_name()?.to_str()?)
        .filter(|entry| entry.mtime_ns == mtime && entry.size == size)
        .map(|entry| entry.data.clone())
}

#[cfg(test)]
pub fn folder_cache_is_dirty(folder: &Path) -> bool {
    get_exif_cache()
        .lock()
        .is_ok_and(|state| state.dirty.contains_key(folder))
}
