
use super::*;

fn sample_entry(camera: &str, path: &Path) -> CachedExifEntry {
    let (mtime_ns, size) = get_file_stamp(path).unwrap();
    let mut data = HashMap::new();
    data.insert("Make".to_string(), camera.to_string());
    CachedExifEntry {
        mtime_ns,
        size,
        data,
    }
}

fn insert_entry(state: &mut ExifCacheState, image_path: &Path, camera: &str, now: Instant) {
    let folder = image_path.parent().unwrap();
    let filename = image_path
        .file_name()
        .unwrap()
        .to_string_lossy()
        .to_string();
    let entry = sample_entry(camera, image_path);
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
    Arc::make_mut(&mut cached.entries).insert(filename, entry);
    state.mark_dirty(folder, now);
}

#[test]
fn clean_folders_evict_by_entry_budget_after_flush_and_reload_from_disk() {
    let cache_dir = tempfile::tempdir().unwrap();
    let photo_root = tempfile::tempdir().unwrap();
    let mut state = ExifCacheState::new(Some(cache_dir.path().to_path_buf()));
    let t0 = Instant::now();

    // 12 small folders with 2 entries each (24 entries total) all fit inside an entry
    // budget of 24 without thrashing, whereas an 8-folder cap would evict 4 of them.
    let mut files = Vec::new();
    for i in 0..12 {
        let folder = photo_root.path().join(format!("folder_{i}"));
        fs::create_dir_all(&folder).unwrap();
        for j in 0..2 {
            let file = folder.join(format!("shot_{j}.arw"));
            fs::write(&file, format!("raw-{i}-{j}")).unwrap();
            insert_entry(
                &mut state,
                &file,
                &format!("Cam-{i}"),
                t0 + Duration::from_millis((i * 2 + j) as u64),
            );
            if j == 0 {
                files.push(file);
            }
        }
    }

    // Before flushing, all folders are dirty so none may be evicted even under a tight budget.
    state.evict_clean_folders(t0 + Duration::from_secs(600), 10, IDLE_EVICT_AFTER);
    assert_eq!(state.cache.len(), 12);

    // Flush all 12 folders; once complete, all 12 stay resident when budget >= total entries (24).
    let flush_time = t0 + FLUSH_QUIET_PERIOD + Duration::from_secs(1);
    let pending = state.take_pending_writes(flush_time, false);
    assert_eq!(write_pending(&pending), 12);
    let folders: Vec<PathBuf> = pending.into_iter().map(|p| p.folder).collect();
    state.finish_pending_writes(&folders);
    state.evict_clean_folders(flush_time, 24, IDLE_EVICT_AFTER);
    assert_eq!(state.cache.len(), 12);

    // Tightening the entry budget to 20 evicts the 2 oldest clean folders (4 entries).
    state.evict_clean_folders(flush_time, 20, IDLE_EVICT_AFTER);
    assert_eq!(state.cache.len(), 10);
    assert!(state.total_weight() <= 20);
    let oldest_folder = files[0].parent().unwrap();
    assert!(!state.cache.contains_key(oldest_folder));

    // Reloading the evicted folder from disk returns its persisted entry.
    let cache_path = state.get_cache_file_path(oldest_folder).unwrap();
    let (reloaded, pruned) = load_and_prune_folder_file(oldest_folder, &cache_path, true);
    assert!(!pruned);
    assert_eq!(
        reloaded
            .get("shot_0.arw")
            .and_then(|e| e.data.get("Make"))
            .map(String::as_str),
        Some("Cam-0")
    );
}

#[test]
fn folder_with_inflight_write_is_not_evicted_until_write_finishes() {
    let cache_dir = tempfile::tempdir().unwrap();
    let photo_root = tempfile::tempdir().unwrap();
    let folder = photo_root.path().join("inflight");
    fs::create_dir_all(&folder).unwrap();
    let file = folder.join("shot.arw");
    fs::write(&file, "raw").unwrap();

    let mut state = ExifCacheState::new(Some(cache_dir.path().to_path_buf()));
    let t0 = Instant::now();
    insert_entry(&mut state, &file, "Sony", t0);

    // Take pending writes (clears dirty, marks in-flight).
    let flush_time = t0 + FLUSH_QUIET_PERIOD + Duration::from_secs(1);
    let pending = state.take_pending_writes(flush_time, false);
    assert_eq!(pending.len(), 1);
    assert!(!state.dirty.contains_key(&folder));

    // While the write is in flight, neither entry-budget pressure nor idle timeout may evict it.
    state.evict_clean_folders(flush_time + IDLE_EVICT_AFTER, 0, IDLE_EVICT_AFTER);
    assert!(
        state.cache.contains_key(&folder),
        "folder with an in-flight write must not be evicted before write finishes"
    );

    assert_eq!(write_pending(&pending), 1);
    let written: Vec<PathBuf> = pending.into_iter().map(|p| p.folder).collect();
    state.finish_pending_writes(&written);

    // Once the write finishes, clean eviction removes it normally.
    state.evict_clean_folders(flush_time + IDLE_EVICT_AFTER, 0, IDLE_EVICT_AFTER);
    assert!(!state.cache.contains_key(&folder));
}

#[test]
fn burst_of_inserts_backs_off_until_quiet_period_or_ceiling() {
    let cache_dir = tempfile::tempdir().unwrap();
    let photo_root = tempfile::tempdir().unwrap();
    let folder = photo_root.path().join("burst");
    fs::create_dir_all(&folder).unwrap();
    let mut state = ExifCacheState::new(Some(cache_dir.path().to_path_buf()));
    let t0 = Instant::now();

    for i in 0..5 {
        let file = folder.join(format!("img_{i}.arw"));
        fs::write(&file, format!("data-{i}")).unwrap();
        let now = t0 + Duration::from_secs(i);
        insert_entry(&mut state, &file, "Sony", now);
        let pending = state.take_pending_writes(now + Duration::from_secs(1), false);
        assert!(
            pending.is_empty(),
            "active burst must not flush on every tick (step {i})"
        );
    }

    // Once the quiet period passes with no new inserts, one write persists the whole batch.
    let settled = t0 + Duration::from_secs(4) + FLUSH_QUIET_PERIOD;
    let pending = state.take_pending_writes(settled, false);
    assert_eq!(write_pending(&pending), 1);
    let written: Vec<PathBuf> = pending.into_iter().map(|p| p.folder).collect();
    state.finish_pending_writes(&written);

    // Even under continuous inserts, the max-delay ceiling guarantees a flush.
    let t1 = settled + Duration::from_secs(1);
    let first = folder.join("stream_0.arw");
    fs::write(&first, "stream-0").unwrap();
    insert_entry(&mut state, &first, "Sony", t1);
    let later = t1 + FLUSH_MAX_DELAY;
    let second = folder.join("stream_1.arw");
    fs::write(&second, "stream-1").unwrap();
    insert_entry(&mut state, &second, "Sony", later);
    let pending = state.take_pending_writes(later, false);
    assert_eq!(write_pending(&pending), 1);
    let written: Vec<PathBuf> = pending.into_iter().map(|p| p.folder).collect();
    state.finish_pending_writes(&written);

    // Forced exit flush persists dirty folders immediately without waiting for the quiet period.
    let third = folder.join("exit_flush.arw");
    fs::write(&third, "exit").unwrap();
    insert_entry(
        &mut state,
        &third,
        "Sony",
        later + Duration::from_millis(10),
    );
    let forced = state.take_pending_writes(later + Duration::from_millis(10), true);
    assert_eq!(write_pending(&forced), 1);
}

#[test]
fn deleted_files_are_pruned_safely_without_wiping_unmounted_or_truncated_folders() {
    let cache_dir = tempfile::tempdir().unwrap();
    let photo_root = tempfile::tempdir().unwrap();
    let folder = photo_root.path().join("prune");
    fs::create_dir_all(&folder).unwrap();

    let mut state = ExifCacheState::new(Some(cache_dir.path().to_path_buf()));
    let t0 = Instant::now();
    let mut paths = Vec::new();
    for i in 0..6 {
        let file = folder.join(format!("photo_{i}.arw"));
        fs::write(&file, format!("img-{i}")).unwrap();
        insert_entry(&mut state, &file, "Sony", t0);
        paths.push(file);
    }
    let pending = state.take_pending_writes(t0, true);
    assert_eq!(write_pending(&pending), 1);
    let cache_path = state.get_cache_file_path(&folder).unwrap();

    // Deleting 1 of 6 files prunes that entry normally.
    fs::remove_file(&paths[0]).unwrap();
    let (reloaded, pruned) = load_and_prune_folder_file(&folder, &cache_path, true);
    assert!(pruned);
    assert_eq!(reloaded.len(), 5);
    assert!(!reloaded.contains_key("photo_0.arw"));

    // If a flaky NAS mount suddenly lists far fewer files than cached (1 of 6 remaining),
    // pruning is skipped so the cache file is preserved intact.
    for p in &paths[1..5] {
        fs::remove_file(p).unwrap();
    }
    let (reloaded, pruned) = load_and_prune_folder_file(&folder, &cache_path, true);
    assert!(
        !pruned,
        "sudden drop from 6 cached entries to 1 file must not trigger bulk pruning"
    );
    assert_eq!(reloaded.len(), 6);

    // If the folder lists completely empty (e.g. unmounted mountpoint), pruning is skipped.
    fs::remove_file(&paths[5]).unwrap();
    let (reloaded, pruned) = load_and_prune_folder_file(&folder, &cache_path, true);
    assert!(!pruned);
    assert_eq!(reloaded.len(), 6);

    // If the directory cannot be listed at all, pruning is skipped.
    let missing_dir = photo_root.path().join("unmounted");
    let (reloaded, pruned) = load_and_prune_folder_file(&missing_dir, &cache_path, true);
    assert!(!pruned);
    assert_eq!(reloaded.len(), 6);
}
