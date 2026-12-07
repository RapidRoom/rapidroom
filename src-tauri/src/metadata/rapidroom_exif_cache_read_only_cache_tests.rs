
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
    let kept = get_exif_cache().lock().unwrap().cache[folder]
        .entries
        .contains_key("stale.jpg");
    let mut state = get_exif_cache().lock().unwrap();
    state.cache.remove(folder);
    state.dirty.remove(folder);
    state.cache_dir = None;
    drop(state);
    assert!(kept);
}
