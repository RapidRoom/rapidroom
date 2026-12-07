use crate::library::file_ops;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

const MAX_CACHED_ENTRIES: usize = 5_000;
const IDLE_EVICT_AFTER: Duration = Duration::from_secs(300);
const FLUSH_POLL_INTERVAL: Duration = Duration::from_secs(1);
const FLUSH_QUIET_PERIOD: Duration = Duration::from_secs(3);
const FLUSH_MAX_DELAY: Duration = Duration::from_secs(30);
const PRUNE_MIN_BULK_ENTRIES: usize = 4;

type FolderExifMap = HashMap<String, CachedExifEntry>;

#[derive(Serialize, Deserialize, Clone)]
struct CachedExifEntry {
    mtime_ns: u128,
    size: u64,
    data: HashMap<String, String>,
}

struct CachedFolder {
    entries: Arc<FolderExifMap>,
    last_access: Instant,
    access_seq: u64,
}

impl CachedFolder {
    fn weight(&self) -> usize {
        self.entries.len().max(1)
    }
}

#[derive(Clone, Copy)]
struct DirtyMeta {
    first_dirty: Instant,
    last_dirty: Instant,
}

enum PendingWriteAction {
    Save(PathBuf, Arc<FolderExifMap>),
    Remove(PathBuf),
}

struct PendingWrite {
    folder: PathBuf,
    action: PendingWriteAction,
}

struct ExifCacheState {
    cache: HashMap<PathBuf, CachedFolder>,
    dirty: HashMap<PathBuf, DirtyMeta>,
    in_flight: HashMap<PathBuf, usize>,
    cache_dir: Option<PathBuf>,
    next_access_seq: u64,
}

impl ExifCacheState {
    fn new(cache_dir: Option<PathBuf>) -> Self {
        Self {
            cache: HashMap::new(),
            dirty: HashMap::new(),
            in_flight: HashMap::new(),
            cache_dir,
            next_access_seq: 0,
        }
    }

    fn next_seq(&mut self) -> u64 {
        self.next_access_seq = self.next_access_seq.wrapping_add(1);
        self.next_access_seq
    }

    fn get_cache_file_path(&self, folder: &Path) -> Option<PathBuf> {
        let base_dir = self.cache_dir.as_ref()?;
        let hash = blake3::hash(folder.to_string_lossy().as_bytes())
            .to_hex()
            .to_string();
        Some(base_dir.join(format!("{}.json", hash)))
    }

    fn mark_dirty(&mut self, folder: &Path, now: Instant) {
        self.dirty
            .entry(folder.to_path_buf())
            .and_modify(|meta| meta.last_dirty = now)
            .or_insert(DirtyMeta {
                first_dirty: now,
                last_dirty: now,
            });
    }

    fn touch_folder(&mut self, folder: &Path, now: Instant) {
        let seq = self.next_seq();
        if let Some(cached) = self.cache.get_mut(folder) {
            cached.last_access = now;
            cached.access_seq = seq;
        }
    }

    fn is_pinned(&self, folder: &Path) -> bool {
        self.dirty.contains_key(folder) || self.in_flight.contains_key(folder)
    }

    fn total_weight(&self) -> usize {
        self.cache.values().map(CachedFolder::weight).sum()
    }

    fn insert_loaded_folder(
        &mut self,
        folder: &Path,
        loaded_map: FolderExifMap,
        pruned: bool,
        now: Instant,
    ) {
        let seq = self.next_seq();
        let inserted = !self.cache.contains_key(folder);
        self.cache
            .entry(folder.to_path_buf())
            .or_insert_with(|| CachedFolder {
                entries: Arc::new(loaded_map),
                last_access: now,
                access_seq: seq,
            });
        if inserted && pruned {
            self.mark_dirty(folder, now);
        }
        self.evict_clean_folders(now, MAX_CACHED_ENTRIES, IDLE_EVICT_AFTER);
    }

    fn take_pending_writes(&mut self, now: Instant, force: bool) -> Vec<PendingWrite> {
        let due_folders: Vec<PathBuf> = self
            .dirty
            .iter()
            .filter(|(_, meta)| {
                force
                    || now.saturating_duration_since(meta.last_dirty) >= FLUSH_QUIET_PERIOD
                    || now.saturating_duration_since(meta.first_dirty) >= FLUSH_MAX_DELAY
            })
            .map(|(folder, _)| folder.clone())
            .collect();

        let mut pending = Vec::with_capacity(due_folders.len());
        for folder in due_folders {
            self.dirty.remove(&folder);
            let Some(cache_path) = self.get_cache_file_path(&folder) else {
                continue;
            };
            if let Some(cached) = self.cache.get(&folder) {
                let action = if cached.entries.is_empty() {
                    PendingWriteAction::Remove(cache_path)
                } else {
                    PendingWriteAction::Save(cache_path, Arc::clone(&cached.entries))
                };
                *self.in_flight.entry(folder.clone()).or_insert(0) += 1;
                pending.push(PendingWrite { folder, action });
            }
        }
        pending
    }

    fn finish_pending_writes(&mut self, folders: &[PathBuf]) {
        for folder in folders {
            if let Some(count) = self.in_flight.get_mut(folder) {
                *count -= 1;
                if *count == 0 {
                    self.in_flight.remove(folder);
                }
            }
        }
    }

    fn evict_clean_folders(&mut self, now: Instant, max_entries: usize, idle_after: Duration) {
        let expired: Vec<PathBuf> = self
            .cache
            .iter()
            .filter(|(folder, cached)| {
                !self.is_pinned(folder)
                    && now.saturating_duration_since(cached.last_access) >= idle_after
            })
            .map(|(folder, _)| folder.clone())
            .collect();
        for folder in expired {
            self.cache.remove(&folder);
        }

        let mut total_entries = self.total_weight();
        if total_entries <= max_entries {
            return;
        }
        let mut clean: Vec<(PathBuf, Instant, u64, usize)> = self
            .cache
            .iter()
            .filter(|(folder, _)| !self.is_pinned(folder))
            .map(|(folder, cached)| {
                (
                    folder.clone(),
                    cached.last_access,
                    cached.access_seq,
                    cached.weight(),
                )
            })
            .collect();
        clean.sort_by_key(|(_, last_access, seq, _)| (*last_access, *seq));
        for (folder, _, _, weight) in clean {
            if total_entries <= max_entries {
                break;
            }
            if self.cache.remove(&folder).is_some() {
                total_entries = total_entries.saturating_sub(weight);
            }
        }
    }
}

fn write_pending(pending: &[PendingWrite]) -> usize {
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

fn load_and_prune_folder_file(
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

static EXIF_CACHE: OnceLock<Mutex<ExifCacheState>> = OnceLock::new();

fn get_exif_cache() -> &'static Mutex<ExifCacheState> {
    EXIF_CACHE.get_or_init(|| {
        std::thread::spawn(|| {
            loop {
                std::thread::sleep(FLUSH_POLL_INTERVAL);
                flush_due_caches();
            }
        });

        Mutex::new(ExifCacheState::new(None))
    })
}

pub fn initialize_cache_dir(cache_dir: PathBuf) {
    let dir = cache_dir.join("exif");
    let _ = std::fs::create_dir_all(&dir);
    if let Ok(mut state) = get_exif_cache().lock() {
        state.cache_dir = Some(dir);
    }
}

fn flush_caches(force: bool) {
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

fn flush_due_caches() {
    flush_caches(false);
}

pub fn flush_all_dirty_caches() {
    flush_caches(true);
}

pub fn clear_disk_cache() -> Result<(), String> {
    let mut state = get_exif_cache()
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    state.cache.clear();
    state.dirty.clear();
    let Some(read_dir) = state
        .cache_dir
        .as_ref()
        .and_then(|dir| fs::read_dir(dir).ok())
    else {
        return Ok(());
    };
    for path in read_dir.filter_map(|e| e.ok()).map(|e| e.path()) {
        if path.is_file() {
            fs::remove_file(&path)
                .map_err(|e| format!("Failed to remove {}: {}", path.display(), e))?;
        }
    }
    Ok(())
}

fn load_rrcache_for_folder(folder: &Path, prune_deleted: bool) {
    let mut cache_path = None;

    if let Ok(mut state) = get_exif_cache().lock() {
        if state.cache.contains_key(folder) {
            state.touch_folder(folder, Instant::now());
            return;
        }
        cache_path = state.get_cache_file_path(folder);
    }

    let Some(path) = cache_path else {
        return;
    };

    let (loaded_map, pruned) = load_and_prune_folder_file(folder, &path, prune_deleted);

    if let Ok(mut state) = get_exif_cache().lock() {
        state.insert_loaded_folder(folder, loaded_map, pruned, Instant::now());
    }
}

pub(crate) fn get_file_stamp(path: &Path) -> Option<(u128, u64)> {
    let meta = fs::metadata(path).ok()?;
    let mtime_ns = meta
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_nanos();
    Some((mtime_ns, meta.len()))
}

pub fn get_exif_from_rrcache(image_path: &Path) -> Option<HashMap<String, String>> {
    let folder = image_path.parent()?;
    let filename = image_path.file_name()?.to_string_lossy().to_string();

    let (current_mtime, current_size) = get_file_stamp(image_path)?;

    load_rrcache_for_folder(folder, true);

    let now = Instant::now();
    let mut state = get_exif_cache().lock().ok()?;
    state.touch_folder(folder, now);
    let cached = state.cache.get_mut(folder)?;

    if let Some(entry) = cached.entries.get(&filename) {
        if entry.mtime_ns == current_mtime && entry.size == current_size {
            return Some(entry.data.clone());
        }

        Arc::make_mut(&mut cached.entries).remove(&filename);
        state.mark_dirty(folder, now);
    }

    None
}

pub fn save_exif_to_rrcache(image_path: &Path, exif: HashMap<String, String>) {
    let Some(folder) = image_path.parent() else {
        return;
    };
    let Some(filename) = image_path.file_name() else {
        return;
    };

    let Some((mtime_ns, size)) = get_file_stamp(image_path) else {
        return;
    };

    load_rrcache_for_folder(folder, true);

    let now = Instant::now();
    let mut state = match get_exif_cache().lock() {
        Ok(s) => s,
        Err(_) => return,
    };
    let seq = state.next_seq();
    let cached = state
        .cache
        .entry(folder.to_path_buf())
        .or_insert_with(|| CachedFolder {
            entries: Arc::new(HashMap::new()),
            last_access: now,
            access_seq: seq,
        });
    cached.last_access = now;
    cached.access_seq = seq;
    Arc::make_mut(&mut cached.entries).insert(
        filename.to_string_lossy().to_string(),
        CachedExifEntry {
            mtime_ns,
            size,
            data: exif,
        },
    );
    state.mark_dirty(folder, now);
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
pub(crate) fn query_cache_file(
    image_path: &Path,
    cache_path: &Path,
) -> Option<HashMap<String, String>> {
    let (mtime, size) = get_file_stamp(image_path)?;
    let cache: HashMap<String, CachedExifEntry> =
        serde_json::from_slice(&fs::read(cache_path).ok()?).ok()?;
    cache
        .get(image_path.file_name()?.to_str()?)
        .filter(|entry| entry.mtime_ns == mtime && entry.size == size)
        .map(|entry| entry.data.clone())
}

pub(crate) fn query_cached_exif(image_path: &Path) -> Option<HashMap<String, String>> {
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

#[cfg(test)]
#[path = "rapidroom_exif_cache_tests.rs"]
mod tests;

/// The folder cache entry for a photo, for read-only readers: the folder file is loaded into
/// memory once (reading only), and a stale entry is left in place, not removed or marked dirty.
/// Nothing is written, now or by the background flush.
pub(crate) fn read_cached_exif_read_only(image_path: &Path) -> Option<HashMap<String, String>> {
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
pub(crate) fn folder_cache_is_dirty(folder: &Path) -> bool {
    get_exif_cache()
        .lock()
        .is_ok_and(|state| state.dirty.contains_key(folder))
}

#[cfg(test)]
#[path = "rapidroom_exif_cache_read_only_cache_tests.rs"]
mod read_only_cache_tests;
