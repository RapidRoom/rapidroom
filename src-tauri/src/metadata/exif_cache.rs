use crate::library::file_ops;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::Duration;

#[derive(Serialize, Deserialize, Clone)]
struct CachedExifEntry {
    mtime_ns: u128,
    size: u64,
    data: HashMap<String, String>,
}

struct ExifCacheState {
    cache: HashMap<PathBuf, HashMap<String, CachedExifEntry>>,
    dirty: HashSet<PathBuf>,
    cache_dir: Option<PathBuf>,
}

impl ExifCacheState {
    fn get_cache_file_path(&self, folder: &Path) -> Option<PathBuf> {
        let base_dir = self.cache_dir.as_ref()?;
        let hash = blake3::hash(folder.to_string_lossy().as_bytes())
            .to_hex()
            .to_string();
        Some(base_dir.join(format!("{}.json", hash)))
    }
}

static EXIF_CACHE: OnceLock<Mutex<ExifCacheState>> = OnceLock::new();

fn get_exif_cache() -> &'static Mutex<ExifCacheState> {
    EXIF_CACHE.get_or_init(|| {
        std::thread::spawn(|| {
            loop {
                std::thread::sleep(Duration::from_secs(3));
                flush_all_dirty_caches();
            }
        });

        Mutex::new(ExifCacheState {
            cache: HashMap::new(),
            dirty: HashSet::new(),
            cache_dir: None,
        })
    })
}

pub fn initialize_cache_dir(cache_dir: PathBuf) {
    let dir = cache_dir.join("exif");
    let _ = std::fs::create_dir_all(&dir);
    if let Ok(mut state) = get_exif_cache().lock() {
        state.cache_dir = Some(dir);
    }
}

pub fn flush_all_dirty_caches() {
    let mut state = match get_exif_cache().lock() {
        Ok(s) => s,
        Err(_) => return,
    };

    let dirty_folders: Vec<PathBuf> = state.dirty.drain().collect();
    let mut to_write = Vec::new();

    for folder in &dirty_folders {
        if let Some(folder_map) = state.cache.get(folder)
            && !folder_map.is_empty()
            && let Some(cache_path) = state.get_cache_file_path(folder)
        {
            to_write.push((cache_path, folder_map.clone()));
        }
    }

    drop(state);

    for (path, map) in to_write {
        if let Ok(json) = serde_json::to_string(&map) {
            let _ = file_ops::write_file_atomic(&path, json.as_bytes());
        }
    }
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

fn load_rrcache_for_folder(folder: &Path) {
    let mut cache_path = None;

    if let Ok(state) = get_exif_cache().lock() {
        if state.cache.contains_key(folder) {
            return;
        }
        cache_path = state.get_cache_file_path(folder);
    }

    let Some(path) = cache_path else {
        return;
    };

    let loaded_map = if let Ok(content) = std::fs::read_to_string(&path) {
        serde_json::from_str::<HashMap<String, CachedExifEntry>>(&content).unwrap_or_default()
    } else {
        HashMap::new()
    };

    if let Ok(mut state) = get_exif_cache().lock() {
        state
            .cache
            .entry(folder.to_path_buf())
            .or_insert(loaded_map);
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

    load_rrcache_for_folder(folder);

    let mut state = get_exif_cache().lock().ok()?;
    let folder_map = state.cache.get_mut(folder)?;

    if let Some(entry) = folder_map.get(&filename) {
        if entry.mtime_ns == current_mtime && entry.size == current_size {
            return Some(entry.data.clone());
        }

        folder_map.remove(&filename);
        state.dirty.insert(folder.to_path_buf());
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

    load_rrcache_for_folder(folder);

    let mut state = match get_exif_cache().lock() {
        Ok(s) => s,
        Err(_) => return,
    };
    let folder_map = state.cache.entry(folder.to_path_buf()).or_default();
    folder_map.insert(
        filename.to_string_lossy().to_string(),
        CachedExifEntry {
            mtime_ns,
            size,
            data: exif,
        },
    );
    state.dirty.insert(folder.to_path_buf());
}

/// Keeps the cached EXIF of a renamed file, so it is not read again.
pub fn rename_cached_exif(old_path: &Path, new_path: &Path) {
    let (Some(old_folder), Some(old_name), Some(new_folder), Some(new_name)) = (
        old_path.parent(),
        old_path.file_name(),
        new_path.parent(),
        new_path.file_name(),
    ) else {
        return;
    };
    load_rrcache_for_folder(old_folder);
    load_rrcache_for_folder(new_folder);
    let Ok(mut state) = get_exif_cache().lock() else {
        return;
    };
    let Some(entry) = state
        .cache
        .get_mut(old_folder)
        .and_then(|folder| folder.remove(old_name.to_string_lossy().as_ref()))
    else {
        return;
    };
    state.dirty.insert(old_folder.to_path_buf());
    state
        .cache
        .entry(new_folder.to_path_buf())
        .or_default()
        .insert(new_name.to_string_lossy().into_owned(), entry);
    state.dirty.insert(new_folder.to_path_buf());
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
    if let Some(entries) = state.cache.get(folder) {
        return entries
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
pub(crate) fn read_cached_exif_read_only(image_path: &Path) -> Option<HashMap<String, String>> {
    let folder = image_path.parent()?;
    let (mtime, size) = get_file_stamp(image_path)?;
    load_rrcache_for_folder(folder);
    let state = get_exif_cache().lock().ok()?;
    state
        .cache
        .get(folder)?
        .get(image_path.file_name()?.to_str()?)
        .filter(|entry| entry.mtime_ns == mtime && entry.size == size)
        .map(|entry| entry.data.clone())
}

#[cfg(test)]
pub(crate) fn folder_cache_is_dirty(folder: &Path) -> bool {
    get_exif_cache()
        .lock()
        .is_ok_and(|state| state.dirty.contains(folder))
}

#[cfg(test)]
mod read_only_cache_tests {
    use super::*;

    fn exif(make: &str) -> HashMap<String, String> {
        HashMap::from([("Make".to_string(), make.to_string())])
    }

    #[test]
    fn read_only_lookup_loads_the_folder_file_once_and_keeps_stale_entries() {
        let photos = tempfile::tempdir().unwrap();
        let cache_dir = tempfile::tempdir().unwrap();
        let folder = photos.path();
        let current = folder.join("current.jpg");
        let stale = folder.join("stale.jpg");
        let other = folder.join("other.jpg");
        for path in [&current, &stale, &other] {
            fs::write(path, b"jpeg").unwrap();
        }
        let (mtime, size) = get_file_stamp(&current).unwrap();
        let entry = |mtime_ns: u128, make: &str| CachedExifEntry {
            mtime_ns,
            size,
            data: exif(make),
        };
        let on_disk: HashMap<String, CachedExifEntry> = HashMap::from([
            ("current.jpg".to_string(), entry(mtime, "Canon")),
            ("stale.jpg".to_string(), entry(mtime - 1, "Old")),
        ]);

        // Point the cache at a temp dir for this test only, with the folder not loaded.
        let cache_file = {
            let mut state = get_exif_cache().lock().unwrap();
            state.cache_dir = Some(cache_dir.path().to_path_buf());
            state.cache.remove(folder);
            state.dirty.remove(folder);
            state.get_cache_file_path(folder).unwrap()
        };
        fs::write(&cache_file, serde_json::to_vec(&on_disk).unwrap()).unwrap();

        assert_eq!(
            read_cached_exif_read_only(&current).unwrap()["Make"],
            "Canon"
        );
        // The folder file was parsed once: removing it changes nothing for the next photos.
        fs::remove_file(&cache_file).unwrap();
        assert_eq!(
            read_cached_exif_read_only(&current).unwrap()["Make"],
            "Canon"
        );
        assert!(read_cached_exif_read_only(&stale).is_none());
        assert!(read_cached_exif_read_only(&other).is_none());
        assert!(!folder_cache_is_dirty(folder));

        // The stale entry is still there, so a normal reader decides what to do with it.
        let kept = get_exif_cache().lock().unwrap().cache[folder].contains_key("stale.jpg");
        let mut state = get_exif_cache().lock().unwrap();
        state.cache.remove(folder);
        state.dirty.remove(folder);
        state.cache_dir = None;
        drop(state);
        assert!(kept);
    }
}
