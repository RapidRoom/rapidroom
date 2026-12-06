//! Finds files that hold exactly the same bytes, so the duplicate finder can mark the extra
//! copies as rejected. Nothing here writes, moves or deletes a file.
//!
//! Files are grouped by size first, so a file whose size no other file has is never opened.
//! Same-size files are then split by a blake3 of their first 64 KiB, and only files that still
//! collide are read in full. Reads are sequential so a network share is not flooded.
//!
//! The idea of a duplicate finder with keep rules comes from Lap (julyx10/lap, GPL-3.0-or-later).

use crate::app::state::{AiTaskGuard, AppState};
use crate::decode::formats::{is_supported_image_file, is_video_file};
use crate::library::file_ops::{
    advise_random_access, find_files_owned_by_photo_in, is_cloud_placeholder, list_files_in,
};
use rayon::prelude::*;
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;
use tauri::{AppHandle, Emitter};

const TASK_ID: &str = "duplicates";
const HEAD_BYTES: u64 = 64 * 1024;
const STAT_CHUNK: usize = 64;

#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DuplicateFile {
    pub path: String,
    pub size: u64,
    /// Modification time in seconds since the epoch, 0 when unknown.
    pub modified: u64,
    /// Bytes of the sidecars that would go to the trash with this file.
    pub sidecar_bytes: u64,
}

#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DuplicateGroup {
    pub hash: String,
    pub size: u64,
    /// Sorted by path.
    pub files: Vec<DuplicateFile>,
}

#[derive(Serialize, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DuplicateScan {
    pub groups: Vec<DuplicateGroup>,
    /// Files looked at (after skipping placeholders, sidecars and virtual copies).
    pub scanned: usize,
    /// Files that could not be read.
    pub failed: Vec<String>,
}

#[derive(Serialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum ScanStage {
    Size,
    Head,
    Full,
    Sidecars,
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct ScanProgress {
    stage: ScanStage,
    current: usize,
    total: usize,
}

struct Entry {
    path: PathBuf,
    size: u64,
    modified: u64,
}

fn is_candidate(path: &str) -> bool {
    !path.contains("?vc=") && (is_supported_image_file(path) || is_video_file(path))
}

#[cfg(unix)]
fn file_identity(metadata: &fs::Metadata) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    Some((metadata.dev(), metadata.ino()))
}

#[cfg(not(unix))]
fn file_identity(_metadata: &fs::Metadata) -> Option<(u64, u64)> {
    None
}

fn head_hash(path: &Path) -> io::Result<blake3::Hash> {
    let mut head = Vec::with_capacity(HEAD_BYTES as usize);
    let file = fs::File::open(path)?;
    // Only the start is read; without this a share's read-ahead fetches megabytes more per file.
    advise_random_access(&file);
    file.take(HEAD_BYTES).read_to_end(&mut head)?;
    Ok(blake3::hash(&head))
}

fn full_hash(path: &Path) -> io::Result<blake3::Hash> {
    let mut hasher = blake3::Hasher::new();
    hasher.update_reader(fs::File::open(path)?)?;
    Ok(hasher.finalize())
}

/// `folders` holds each folder's file list, read once however many duplicates it has.
fn sidecar_bytes(path: &Path, folders: &mut HashMap<PathBuf, Vec<PathBuf>>) -> u64 {
    let Some(folder) = path.parent() else {
        return 0;
    };
    let listing = folders
        .entry(folder.to_path_buf())
        .or_insert_with(|| list_files_in(folder));
    find_files_owned_by_photo_in(path, listing)
        .unwrap_or_default()
        .iter()
        .filter(|owned| owned.as_path() != path)
        .filter_map(|owned| fs::metadata(owned).ok())
        .map(|metadata| metadata.len())
        .sum()
}

/// Splits each bucket by `key`, dropping files whose key fails to compute (recorded in `failed`)
/// and sub-buckets left with a single file.
fn split<K: std::hash::Hash + Eq>(
    buckets: Vec<Vec<Entry>>,
    stage: ScanStage,
    key: impl Fn(&Path) -> io::Result<K>,
    failed: &mut Vec<String>,
    cancelled: &dyn Fn() -> bool,
    progress: &mut dyn FnMut(ScanStage, usize, usize),
) -> Result<Vec<(K, Vec<Entry>)>, String> {
    let total = buckets.iter().map(Vec::len).sum();
    if total == 0 {
        return Ok(Vec::new());
    }
    let mut done = 0;
    progress(stage, 0, total);
    let mut out = Vec::new();
    for bucket in buckets {
        let mut by_key: HashMap<K, Vec<Entry>> = HashMap::new();
        for entry in bucket {
            if cancelled() {
                return Err("Duplicate scan cancelled".to_string());
            }
            match key(&entry.path) {
                Ok(k) => by_key.entry(k).or_default().push(entry),
                Err(e) => {
                    log::warn!(
                        "Duplicate scan could not read {}: {}",
                        entry.path.display(),
                        e
                    );
                    failed.push(entry.path.to_string_lossy().into_owned());
                }
            }
            done += 1;
            progress(stage, done, total);
        }
        out.extend(by_key.into_iter().filter(|(_, group)| group.len() > 1));
    }
    Ok(out)
}

pub(crate) fn find_duplicates(
    paths: &[String],
    cancelled: &dyn Fn() -> bool,
    progress: &mut dyn FnMut(ScanStage, usize, usize),
) -> Result<DuplicateScan, String> {
    let mut scan = DuplicateScan::default();
    let mut seen_paths = HashSet::new();
    let mut seen_files = HashSet::new();
    let mut by_size: HashMap<u64, Vec<Entry>> = HashMap::new();

    let candidates: Vec<&String> = paths
        .iter()
        .filter(|raw| is_candidate(raw) && seen_paths.insert(raw.as_str()))
        .collect();
    let total = candidates.len();
    progress(ScanStage::Size, 0, total);
    // A stat costs a network round trip on a share, so stats run in parallel in small chunks
    // (progress and cancel between chunks). File contents are still read one file at a time.
    let mut stats = Vec::with_capacity(total);
    for chunk in candidates.chunks(STAT_CHUNK) {
        if cancelled() {
            return Err("Duplicate scan cancelled".to_string());
        }
        stats.par_extend(chunk.par_iter().map(|raw| {
            let path = PathBuf::from(raw.as_str());
            let metadata = fs::metadata(&path);
            let placeholder = matches!(&metadata, Ok(m) if m.is_file() && m.len() > 0)
                && is_cloud_placeholder(&path);
            (path, metadata, placeholder)
        }));
        progress(ScanStage::Size, stats.len(), total);
    }
    for (path, metadata, placeholder) in stats {
        let metadata = match metadata {
            Ok(metadata) if metadata.is_file() => metadata,
            Ok(_) => continue,
            Err(e) => {
                log::warn!("Duplicate scan could not stat {}: {}", path.display(), e);
                scan.failed.push(path.to_string_lossy().into_owned());
                continue;
            }
        };
        if metadata.len() == 0 || placeholder {
            continue;
        }
        // A hard link or a symlink to a file already listed is the same file, not a copy.
        if let Some(identity) = file_identity(&metadata)
            && !seen_files.insert(identity)
        {
            continue;
        }
        scan.scanned += 1;
        let modified = metadata
            .modified()
            .ok()
            .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |duration| duration.as_secs());
        by_size.entry(metadata.len()).or_default().push(Entry {
            path,
            size: metadata.len(),
            modified,
        });
    }

    let same_size: Vec<Vec<Entry>> = by_size
        .into_values()
        .filter(|bucket| bucket.len() > 1)
        .collect();
    let same_head = split(
        same_size,
        ScanStage::Head,
        head_hash,
        &mut scan.failed,
        cancelled,
        progress,
    )?;
    // Files no longer than the head were hashed whole already.
    let (whole, partial): (Vec<_>, Vec<_>) = same_head
        .into_iter()
        .partition(|(_, bucket)| bucket[0].size <= HEAD_BYTES);
    let mut confirmed = split(
        partial.into_iter().map(|(_, bucket)| bucket).collect(),
        ScanStage::Full,
        full_hash,
        &mut scan.failed,
        cancelled,
        progress,
    )?;
    confirmed.extend(whole);

    // Each folder is listed once, however many duplicates it holds; on a share a listing is the
    // expensive part.
    let total = confirmed.iter().map(|(_, bucket)| bucket.len()).sum();
    let mut done = 0;
    let mut folders = HashMap::new();
    for (hash, bucket) in confirmed {
        let mut files = Vec::with_capacity(bucket.len());
        for entry in bucket {
            if cancelled() {
                return Err("Duplicate scan cancelled".to_string());
            }
            files.push(DuplicateFile {
                sidecar_bytes: sidecar_bytes(&entry.path, &mut folders),
                path: entry.path.to_string_lossy().into_owned(),
                size: entry.size,
                modified: entry.modified,
            });
            done += 1;
            progress(ScanStage::Sidecars, done, total);
        }
        files.sort_by(|a, b| a.path.cmp(&b.path));
        scan.groups.push(DuplicateGroup {
            hash: hash.to_hex().to_string(),
            size: files[0].size,
            files,
        });
    }
    scan.groups.sort_by(|a, b| {
        b.size
            .cmp(&a.size)
            .then_with(|| a.files[0].path.cmp(&b.files[0].path))
    });
    scan.failed.sort();
    Ok(scan)
}

/// Finds byte-identical copies among `paths`. Read-only; cancel with `cancel_ai_task("duplicates")`.
#[tauri::command]
pub async fn find_duplicate_files(
    paths: Vec<String>,
    state: tauri::State<'_, AppState>,
    app_handle: AppHandle,
) -> Result<DuplicateScan, String> {
    let guard = AiTaskGuard::new(&state.active_ai_tasks, TASK_ID.to_string());
    let token = guard.token.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let mut last = (ScanStage::Size, usize::MAX);
        find_duplicates(
            &paths,
            &|| token.is_cancelled(),
            &mut |stage, current, total| {
                // One event per file is plenty; skip repeats of the same count.
                if last != (stage, current) {
                    last = (stage, current);
                    let _ = app_handle.emit(
                        "duplicate-scan-progress",
                        ScanProgress {
                            stage,
                            current,
                            total,
                        },
                    );
                }
            },
        )
    })
    .await
    .map_err(|e| e.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(dir: &Path, name: &str, bytes: &[u8]) -> String {
        let path = dir.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, bytes).unwrap();
        path.to_string_lossy().into_owned()
    }

    fn scan(paths: &[String]) -> DuplicateScan {
        find_duplicates(paths, &|| false, &mut |_, _, _| {}).unwrap()
    }

    fn group_paths(scan: &DuplicateScan) -> Vec<Vec<String>> {
        scan.groups
            .iter()
            .map(|g| g.files.iter().map(|f| f.path.clone()).collect())
            .collect()
    }

    fn photo(len: usize, seed: u8) -> Vec<u8> {
        (0..len)
            .map(|i| (i as u8).wrapping_mul(31).wrapping_add(seed))
            .collect()
    }

    #[test]
    fn identical_copies_in_two_folders_match() {
        let dir = tempfile::tempdir().unwrap();
        let bytes = photo(200_000, 1);
        let a = write(dir.path(), "a/IMG_1.jpg", &bytes);
        let b = write(dir.path(), "b/IMG_1 copy.jpg", &bytes);
        let other = write(dir.path(), "a/IMG_2.jpg", &photo(150_000, 2));
        let result = scan(&[a.clone(), b.clone(), other]);
        assert_eq!(group_paths(&result), vec![vec![a, b]]);
        assert_eq!(result.groups[0].size, 200_000);
        assert_eq!(
            result.groups[0].hash,
            blake3::hash(&bytes).to_hex().to_string()
        );
        assert_eq!(result.scanned, 3);
    }

    #[test]
    fn same_size_different_content_is_not_a_match() {
        let dir = tempfile::tempdir().unwrap();
        let a = write(dir.path(), "a.jpg", &photo(100_000, 1));
        let b = write(dir.path(), "b.jpg", &photo(100_000, 2));
        assert!(scan(&[a, b]).groups.is_empty());
    }

    #[test]
    fn same_head_different_tail_is_not_a_match() {
        let dir = tempfile::tempdir().unwrap();
        let bytes = photo(300_000, 3);
        let mut changed = bytes.clone();
        *changed.last_mut().unwrap() ^= 0xff;
        let a = write(dir.path(), "a.jpg", &bytes);
        let b = write(dir.path(), "b.jpg", &changed);
        assert!(scan(&[a, b]).groups.is_empty());
    }

    #[test]
    fn truncated_copy_is_not_a_match() {
        let dir = tempfile::tempdir().unwrap();
        let bytes = photo(300_000, 4);
        let a = write(dir.path(), "a.jpg", &bytes);
        let b = write(dir.path(), "b.jpg", &bytes[..200_000]);
        assert!(scan(&[a, b]).groups.is_empty());
    }

    #[test]
    fn small_identical_files_match_without_a_second_read() {
        let dir = tempfile::tempdir().unwrap();
        let bytes = photo(1_000, 5);
        let a = write(dir.path(), "a.png", &bytes);
        let b = write(dir.path(), "b.png", &bytes);
        let mut stages = Vec::new();
        let result = find_duplicates(&[a.clone(), b.clone()], &|| false, &mut |stage, _, _| {
            stages.push(stage)
        })
        .unwrap();
        assert_eq!(group_paths(&result), vec![vec![a, b]]);
        assert!(stages.iter().all(|stage| *stage != ScanStage::Full));
    }

    #[test]
    fn files_with_unique_sizes_are_never_opened() {
        let dir = tempfile::tempdir().unwrap();
        let paths: Vec<String> = (0..200)
            .map(|i| write(dir.path(), &format!("IMG_{i}.jpg"), &photo(1_000 + i, 1)))
            .collect();
        let mut stages = Vec::new();
        let result =
            find_duplicates(&paths, &|| false, &mut |stage, _, _| stages.push(stage)).unwrap();
        assert!(result.groups.is_empty());
        assert_eq!(result.scanned, 200);
        assert!(stages.iter().all(|stage| *stage == ScanStage::Size));
    }

    #[test]
    fn cancel_stops_the_sidecar_step() {
        let dir = tempfile::tempdir().unwrap();
        let bytes = photo(2_000, 13);
        let paths: Vec<String> = ["a/1.jpg", "b/1.jpg", "c/1.jpg"]
            .iter()
            .map(|name| write(dir.path(), name, &bytes))
            .collect();
        let reached = std::cell::Cell::new(false);
        let result = find_duplicates(&paths, &|| reached.get(), &mut |stage, _, _| {
            if stage == ScanStage::Sidecars {
                reached.set(true);
            }
        });
        assert!(result.is_err());
    }

    #[cfg(unix)]
    #[test]
    fn folder_listing_keeps_files_and_file_links_only() {
        let dir = tempfile::tempdir().unwrap();
        let file = write(dir.path(), "a.jpg", b"x");
        fs::create_dir(dir.path().join("sub")).unwrap();
        std::os::unix::fs::symlink(&file, dir.path().join("link.jpg")).unwrap();
        std::os::unix::fs::symlink(dir.path().join("sub"), dir.path().join("dirlink")).unwrap();
        let mut names: Vec<String> = list_files_in(dir.path())
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(names, vec!["a.jpg", "link.jpg"]);
    }

    #[test]
    fn raw_and_its_jpeg_are_not_matched() {
        let dir = tempfile::tempdir().unwrap();
        let raw = write(dir.path(), "DSC0001.ARW", &photo(120_000, 6));
        let jpg = write(dir.path(), "DSC0001.JPG", &photo(120_000, 7));
        assert!(scan(&[raw, jpg]).groups.is_empty());
    }

    #[test]
    fn sidecars_virtual_copies_and_repeats_are_skipped() {
        let dir = tempfile::tempdir().unwrap();
        let bytes = photo(5_000, 8);
        let a = write(dir.path(), "a.jpg", &bytes);
        let sidecar = write(dir.path(), "a.jpg.rrdata", &bytes);
        let sidecar2 = write(dir.path(), "b.jpg.rrdata", &bytes);
        let virtual_copy = format!("{a}?vc=abc123");
        let result = scan(&[a.clone(), a.clone(), sidecar, sidecar2, virtual_copy]);
        assert!(result.groups.is_empty());
        assert_eq!(result.scanned, 1);
    }

    #[cfg(unix)]
    #[test]
    fn hard_links_and_symlinks_are_the_same_file() {
        let dir = tempfile::tempdir().unwrap();
        let a = write(dir.path(), "a.jpg", &photo(70_000, 9));
        let hard = dir.path().join("hard.jpg");
        let soft = dir.path().join("soft.jpg");
        fs::hard_link(&a, &hard).unwrap();
        std::os::unix::fs::symlink(&a, &soft).unwrap();
        let result = scan(&[
            a,
            hard.to_string_lossy().into_owned(),
            soft.to_string_lossy().into_owned(),
        ]);
        assert!(result.groups.is_empty());
        assert_eq!(result.scanned, 1);
    }

    #[test]
    fn sidecar_bytes_count_what_goes_with_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let bytes = photo(10_000, 10);
        let a = write(dir.path(), "a/IMG.jpg", &bytes);
        let b = write(dir.path(), "b/IMG.jpg", &bytes);
        write(dir.path(), "b/IMG.jpg.rrdata", &[0u8; 300]);
        write(dir.path(), "b/IMG.xmp", &[0u8; 40]);
        let result = scan(&[a, b]);
        let sidecars: Vec<u64> = result.groups[0]
            .files
            .iter()
            .map(|f| f.sidecar_bytes)
            .collect();
        assert_eq!(sidecars, vec![0, 340]);
    }

    #[test]
    fn unreadable_files_are_reported_and_cancel_stops() {
        let dir = tempfile::tempdir().unwrap();
        let a = write(dir.path(), "a.jpg", &photo(1_000, 11));
        let missing = dir.path().join("gone.jpg").to_string_lossy().into_owned();
        let result = scan(&[a.clone(), missing.clone()]);
        assert_eq!(result.failed, vec![missing]);
        assert!(find_duplicates(&[a], &|| true, &mut |_, _, _| {}).is_err());
    }

    #[test]
    fn scan_never_changes_the_files() {
        let dir = tempfile::tempdir().unwrap();
        let bytes = photo(90_000, 12);
        let a = write(dir.path(), "a.jpg", &bytes);
        let b = write(dir.path(), "b.jpg", &bytes);
        let before = fs::read_dir(dir.path()).unwrap().count();
        scan(&[a.clone(), b.clone()]);
        assert_eq!(fs::read(&a).unwrap(), bytes);
        assert_eq!(fs::read(&b).unwrap(), bytes);
        let after = fs::read_dir(dir.path()).unwrap().count();
        assert_eq!(before, after);
    }
}
