//! "Already imported" detection for card imports.
//!
//! Adapted from RapidReady's `import_index.rs`, `hasher.rs` and `scanner.rs` by Ole N
//! (from on370/rapidready@013c5bfcb19d210d413a531bd241aac64afdafbf, MIT).
//! RapidRoom changes: a size + 64 KiB head match is only a candidate. A photo counts as imported
//! only when its full blake3 equals the one recorded when the copy was verified, and that archived
//! copy is still there with the same size; or, for photos imported before the index existed, when
//! a same-size file in the archive folder holds exactly the same bytes.
//!
//! The index lives in `import_index.db` in the app data folder. It is filled after every verified
//! import and lazily from the archive folder during a check: only files whose byte size matches a
//! card photo are read.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use rusqlite::{Connection, params};
use serde::Serialize;

use crate::library::file_transfer::{hash_file, hash_file_until, identical_hash_until};
use crate::library::rapidroom_import_batch::WatchedFolder;

/// Checks up to this id were stopped. Ids only grow, so a stop that overtakes its check works.
static STOPPED_CHECKS: AtomicU64 = AtomicU64::new(0);

pub(crate) const HEAD_BYTES: u64 = 64 * 1024;

/// blake3 of the first 64 KiB.
pub(crate) fn head_hash(path: &Path) -> io::Result<blake3::Hash> {
    let mut head = Vec::with_capacity(HEAD_BYTES as usize);
    fs::File::open(path)?
        .take(HEAD_BYTES)
        .read_to_end(&mut head)?;
    Ok(blake3::hash(&head))
}

pub(crate) struct ImportIndex {
    conn: Connection,
}

impl ImportIndex {
    pub(crate) fn open(db_path: &Path) -> Result<Self, String> {
        if let Some(dir) = db_path.parent() {
            fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        let conn = Connection::open(db_path).map_err(|e| e.to_string())?;
        conn.busy_timeout(std::time::Duration::from_secs(5))
            .map_err(|e| e.to_string())?;
        let version: u32 = conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .map_err(|e| e.to_string())?;
        if version == 0 {
            conn.execute_batch(
                "CREATE TABLE IF NOT EXISTS imported_files (
                    size INTEGER NOT NULL,
                    head_hash TEXT NOT NULL,
                    full_hash TEXT NOT NULL,
                    original_name TEXT NOT NULL,
                    target_path TEXT NOT NULL,
                    imported_at INTEGER NOT NULL DEFAULT (unixepoch()),
                    UNIQUE (full_hash, target_path)
                 );
                 CREATE INDEX IF NOT EXISTS idx_size_head ON imported_files (size, head_hash);
                 PRAGMA user_version = 1;",
            )
            .map_err(|e| e.to_string())?;
        }
        Ok(Self { conn })
    }

    pub(crate) fn for_app(app_handle: &tauri::AppHandle) -> Result<Self, String> {
        use tauri::Manager;
        let dir = app_handle
            .path()
            .app_data_dir()
            .map_err(|e| e.to_string())?;
        Self::open(&dir.join("import_index.db"))
    }

    pub(crate) fn record(
        &self,
        size: u64,
        head: &blake3::Hash,
        full: &blake3::Hash,
        original_name: &str,
        target: &Path,
    ) -> Result<(), String> {
        self.conn
            .execute(
                "INSERT OR IGNORE INTO imported_files
                    (size, head_hash, full_hash, original_name, target_path)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    size as i64,
                    head.to_hex().as_str(),
                    full.to_hex().as_str(),
                    original_name,
                    target.to_string_lossy()
                ],
            )
            .map(|_| ())
            .map_err(|e| e.to_string())
    }

    /// An index that also knows when its files were read in full (`note_read`).
    pub(crate) fn open_with_reads(db_path: &Path) -> Result<Self, String> {
        let index = Self::open(db_path)?;
        index
            .conn
            .execute_batch(
                "CREATE TABLE IF NOT EXISTS read_files (
                    path TEXT PRIMARY KEY,
                    full_hash TEXT NOT NULL,
                    modified INTEGER NOT NULL
                 );",
            )
            .map_err(|e| e.to_string())?;
        Ok(index)
    }

    /// Notes that all of this file was read and had this checksum.
    pub(crate) fn note_read(&self, path: &Path, full: &blake3::Hash) {
        let Some(modified) = modified_second(path) else {
            return;
        };
        let noted = self.conn.execute(
            "INSERT OR REPLACE INTO read_files (path, full_hash, modified) VALUES (?1, ?2, ?3)",
            params![path.to_string_lossy(), full.to_hex().as_str(), modified],
        );
        if let Err(error) = noted {
            log::warn!("Could not note {}: {error}", path.display());
        }
    }

    /// The checksum this file had when it was last read, if its date is still the same.
    pub(crate) fn hash_when_read(&self, path: &Path) -> Option<blake3::Hash> {
        let (full, modified): (String, i64) = self
            .conn
            .query_row(
                "SELECT full_hash, modified FROM read_files WHERE path = ?1",
                [path.to_string_lossy()],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .ok()?;
        // FAT keeps every other second.
        (modified_second(path)?.abs_diff(modified) < 2)
            .then(|| blake3::Hash::from_hex(full).ok())
            .flatten()
    }

    fn sizes(&self) -> Result<HashSet<u64>, String> {
        let mut stmt = self
            .conn
            .prepare("SELECT DISTINCT size FROM imported_files")
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |row| row.get::<_, i64>(0))
            .map_err(|e| e.to_string())?;
        Ok(rows.flatten().map(|s| s as u64).collect())
    }

    /// The full hash recorded for an archived file.
    pub(crate) fn hash_of(&self, target: &Path) -> Option<String> {
        self.conn
            .query_row(
                "SELECT full_hash FROM imported_files WHERE target_path = ?1
                 ORDER BY imported_at DESC, rowid DESC LIMIT 1",
                [target.to_string_lossy()],
                |row| row.get(0),
            )
            .ok()
    }

    /// (full hash, archived path) of every import with this size and head.
    pub(crate) fn candidates(
        &self,
        size: u64,
        head: &blake3::Hash,
    ) -> Result<Vec<(String, PathBuf)>, String> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT full_hash, target_path FROM imported_files
                 WHERE size = ?1 AND head_hash = ?2",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map(params![size as i64, head.to_hex().as_str()], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    PathBuf::from(row.get::<_, String>(1)?),
                ))
            })
            .map_err(|e| e.to_string())?;
        Ok(rows.flatten().collect())
    }
}

#[derive(Debug, Serialize, Clone, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ImportCheck {
    pub path: String,
    /// Where the same bytes already are, when the photo was imported before.
    pub archived_as: Option<String>,
}

fn modified_second(path: &Path) -> Option<i64> {
    let modified = fs::metadata(path).and_then(|meta| meta.modified()).ok()?;
    Some(chrono::DateTime::<chrono::Utc>::from(modified).timestamp())
}

pub(crate) fn file_size(path: &Path) -> Option<u64> {
    fs::metadata(path)
        .ok()
        .filter(|m| m.is_file())
        .map(|m| m.len())
}

/// Hidden entries (our own `.tmp` staging files, `.Trash-1000`) and NAS system folders
/// (`#recycle`, `#snapshot`, `@eaDir`, `@Recycle`, `$RECYCLE.BIN`) hold bytes that are not an
/// imported photo: a deleted copy waiting to be purged must never make a card photo look safe.
fn outside_archive(entry: &walkdir::DirEntry) -> bool {
    let name = entry.file_name().to_string_lossy();
    entry.depth() > 0
        && (name.starts_with('.')
            || name.starts_with('#')
            || name.starts_with('@')
            || name.eq_ignore_ascii_case("$RECYCLE.BIN"))
}

/// Same-size archive files, by size, for the sizes on the card only.
pub(crate) fn archive_files_by_size(
    archive: &Path,
    wanted: &HashSet<u64>,
    stopped: &dyn Fn() -> bool,
) -> HashMap<u64, Vec<PathBuf>> {
    let mut by_size: HashMap<u64, Vec<PathBuf>> = HashMap::new();
    for entry in walkdir::WalkDir::new(archive)
        .into_iter()
        .filter_entry(|e| !outside_archive(e))
        .filter_map(Result::ok)
        .take_while(|_| !stopped())
        .filter(|e| e.file_type().is_file())
    {
        if let Ok(meta) = entry.metadata()
            && wanted.contains(&meta.len())
        {
            by_size
                .entry(meta.len())
                .or_default()
                .push(entry.into_path());
        }
    }
    by_size
}

#[cfg(test)]
pub(crate) fn check_already_imported_in(
    index: &ImportIndex,
    sources: &[PathBuf],
    archive: Option<&Path>,
) -> Vec<ImportCheck> {
    check_sources(index, sources, archive, &|| false, &mut |_| {}).unwrap()
}

/// Finds which `sources` were imported before. `archive` is searched for photos imported before
/// the index existed (or by another tool); matches found there are added to the index.
/// `checked` hears how many photos are done. A check that is stopped, or whose card goes away,
/// returns no list at all, so it can't mark or untick anything.
pub(crate) fn check_sources(
    index: &ImportIndex,
    sources: &[PathBuf],
    archive: Option<&Path>,
    stopped: &dyn Fn() -> bool,
    checked: &mut dyn FnMut(usize),
) -> Result<Vec<ImportCheck>, String> {
    let folder = sources.first().and_then(|source| source.parent());
    let card = folder.map(WatchedFolder::watch);
    let interrupted = || {
        if stopped() {
            Err("The check was stopped".to_string())
        } else if card.as_ref().is_some_and(WatchedFolder::gone) {
            Err("The card was removed".to_string())
        } else {
            Ok(())
        }
    };
    let indexed_sizes = index.sizes().unwrap_or_default();
    let card_sizes: HashSet<u64> = sources.iter().filter_map(|p| file_size(p)).collect();
    let archive_by_size = archive
        .filter(|a| a.is_dir())
        .map(|a| archive_files_by_size(a, &card_sizes, stopped))
        .unwrap_or_default();
    let mut archive_heads: HashMap<PathBuf, Option<blake3::Hash>> = HashMap::new();
    // A card photo is never proof for another card photo (a duplicate on the card, or a card
    // folder chosen inside the destination).
    let on_card: HashSet<&Path> = sources.iter().map(PathBuf::as_path).collect();

    let mut checks = Vec::with_capacity(sources.len());
    for source in sources {
        checked(checks.len());
        interrupted()?;
        let archived_as = find_import(
            index,
            source,
            &indexed_sizes,
            &archive_by_size,
            &mut archive_heads,
            &on_card,
            stopped,
        );
        checks.push(ImportCheck {
            path: source.to_string_lossy().into_owned(),
            archived_as: archived_as.map(|p| p.to_string_lossy().into_owned()),
        });
    }
    interrupted()?;
    checked(checks.len());
    Ok(checks)
}

fn find_import(
    index: &ImportIndex,
    source: &Path,
    indexed_sizes: &HashSet<u64>,
    archive_by_size: &HashMap<u64, Vec<PathBuf>>,
    archive_heads: &mut HashMap<PathBuf, Option<blake3::Hash>>,
    on_card: &HashSet<&Path>,
    stopped: &dyn Fn() -> bool,
) -> Option<PathBuf> {
    let size = file_size(source).filter(|&s| s > 0)?;
    let in_archive = archive_by_size.get(&size);
    if !indexed_sizes.contains(&size) && in_archive.is_none() {
        return None;
    }
    let head = head_hash(source).ok()?;
    if let Some(target) = find_indexed(index, source, size, &head, None, stopped) {
        return Some(target);
    }

    for candidate in in_archive.into_iter().flatten() {
        if on_card.contains(candidate.as_path()) {
            continue;
        }
        let candidate_head = *archive_heads
            .entry(candidate.clone())
            .or_insert_with(|| head_hash(candidate).ok());
        if candidate_head != Some(head) {
            continue;
        }
        // One read of each file: the shared hash is what the index records.
        let Ok(Some(hash)) = identical_hash_until(source, candidate, stopped) else {
            continue;
        };
        let name = source.file_name().unwrap_or_default().to_string_lossy();
        if let Err(error) = index.record(size, &head, &hash, &name, candidate) {
            log::warn!(
                "Could not add {} to the import index: {error}",
                candidate.display()
            );
        }
        return Some(candidate.clone());
    }
    None
}

/// The archived copy the index knows for `source`, only below `folder` when one is given.
fn find_indexed(
    index: &ImportIndex,
    source: &Path,
    size: u64,
    head: &blake3::Hash,
    folder: Option<&Path>,
    stopped: &dyn Fn() -> bool,
) -> Option<PathBuf> {
    let mut full: Option<blake3::Hash> = None;
    for (full_hex, target) in index.candidates(size, head).unwrap_or_default() {
        // Same size is not enough: a different frame saved later under that name (uncompressed
        // raws all have one size) must not stand in for this one.
        if folder.is_some_and(|folder| !target.starts_with(folder))
            || file_size(&target) != Some(size)
            || head_hash(&target).ok() != Some(*head)
        {
            continue;
        }
        if full.is_none() {
            // A clip can take minutes to read: a stop doesn't wait for its end.
            full = Some(hash_file_until(source, stopped).ok()?);
        }
        if full.is_some_and(|h| h.to_hex().as_str() == full_hex) {
            return Some(target);
        }
    }
    None
}

/// Every copy of `source` the index knows below `folder`. `full` is its checksum, when that is known.
pub(crate) fn copies_below(
    index: &ImportIndex,
    source: &Path,
    full: Option<blake3::Hash>,
    folder: &Path,
) -> Vec<PathBuf> {
    let Some((size, head)) = file_size(source)
        .filter(|&size| size > 0)
        .zip(head_hash(source).ok())
    else {
        return Vec::new();
    };
    let mut found = index.candidates(size, &head).unwrap_or_default();
    found.retain(|(_, at)| at.starts_with(folder) && looks_like(at, size, &head));
    if found.is_empty() {
        return Vec::new();
    }
    let Some(full) = full.or_else(|| hash_file(source).ok()) else {
        return Vec::new();
    };
    found.retain(|(known, _)| known == full.to_hex().as_str());
    found.into_iter().map(|(_, at)| at).collect()
}

/// Whether a file has this size and this start.
pub(crate) fn looks_like(file: &Path, size: u64, head: &blake3::Hash) -> bool {
    file_size(file) == Some(size) && head_hash(file).ok() == Some(*head)
}

/// The verified copy of `source` that an earlier import left below `folder`, under any name.
pub(crate) fn imported_into(index: &ImportIndex, source: &Path, folder: &Path) -> Option<PathBuf> {
    let size = file_size(source).filter(|&s| s > 0)?;
    let head = head_hash(source).ok()?;
    find_indexed(index, source, size, &head, Some(folder), &|| false)
}

#[derive(Debug, Serialize, Clone, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CardPhoto {
    pub path: String,
    pub size: u64,
    pub kind: CardFileKind,
}

#[derive(Debug, Serialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum CardFileKind {
    Raw,
    Image,
    Video,
}

impl CardFileKind {
    pub(crate) fn of(path: &Path) -> Option<Self> {
        use crate::decode::formats::{is_raw_file, is_supported_image_file, is_video_file};
        if is_supported_image_file(path) {
            Some(if is_raw_file(path) {
                Self::Raw
            } else {
                Self::Image
            })
        } else {
            is_video_file(path).then_some(Self::Video)
        }
    }
}

/// Marks which of `paths` were imported before, for the card import list.
#[tauri::command]
pub async fn check_already_imported(
    paths: Vec<String>,
    archive_folder: Option<String>,
    check_id: u64,
    app_handle: tauri::AppHandle,
) -> Result<Vec<ImportCheck>, String> {
    use tauri::Emitter;

    tauri::async_runtime::spawn_blocking(move || {
        let index = ImportIndex::for_app(&app_handle)?;
        let total = paths.len();
        let sources: Vec<PathBuf> = paths.iter().map(PathBuf::from).collect();
        // The dialog redraws its whole list for each count, so not one per photo.
        let mut told: Option<std::time::Instant> = None;
        check_sources(
            &index,
            &sources,
            archive_folder.as_deref().map(Path::new),
            &|| is_check_stopped(check_id),
            &mut |current| {
                if current < total && told.is_some_and(|at| at.elapsed().as_millis() < 100) {
                    return;
                }
                told = Some(std::time::Instant::now());
                let _ = app_handle.emit(
                    "import-check-progress",
                    serde_json::json!({ "checkId": check_id, "current": current, "total": total }),
                );
            },
        )
    })
    .await
    .map_err(|e| e.to_string())?
}

pub(crate) fn is_check_stopped(check_id: u64) -> bool {
    STOPPED_CHECKS.load(Ordering::Relaxed) >= check_id
}

#[tauri::command]
pub fn cancel_import_check(check_id: u64) {
    STOPPED_CHECKS.fetch_max(check_id, Ordering::Relaxed);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::file_transfer::hash_file;

    struct Setup {
        _root: tempfile::TempDir,
        card: PathBuf,
        archive: PathBuf,
        index: ImportIndex,
    }

    fn setup() -> Setup {
        let root = tempfile::tempdir().unwrap();
        let card = root.path().join("card/DCIM/100MSDCF");
        let archive = root.path().join("archive");
        fs::create_dir_all(&card).unwrap();
        fs::create_dir_all(&archive).unwrap();
        let index = ImportIndex::open(&root.path().join("app/import_index.db")).unwrap();
        Setup {
            card,
            archive,
            index,
            _root: root,
        }
    }

    fn put(path: &Path, bytes: &[u8]) -> PathBuf {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
        path.to_path_buf()
    }

    fn record_import(s: &Setup, source: &Path, target: &Path) {
        fs::copy(source, target).unwrap();
        let size = fs::metadata(source).unwrap().len();
        s.index
            .record(
                size,
                &head_hash(source).unwrap(),
                &hash_file(source).unwrap(),
                "x",
                target,
            )
            .unwrap();
    }

    fn archived(checks: &[ImportCheck]) -> Vec<Option<&str>> {
        checks.iter().map(|c| c.archived_as.as_deref()).collect()
    }

    /// Same size and same first 64 KiB, different tail: the shape of two frames whose
    /// headers and embedded preview start alike.
    fn same_head_different_tail() -> (Vec<u8>, Vec<u8>) {
        let mut a = vec![7u8; 200 * 1024];
        let mut b = a.clone();
        a[150 * 1024] = 1;
        b[150 * 1024] = 2;
        (a, b)
    }

    #[test]
    fn imported_photo_is_found_by_the_index_even_after_a_rename() {
        let s = setup();
        let photo = put(&s.card.join("DSC00001.ARW"), &[1; 70_000]);
        let target = s.archive.join("2026-05-01_0001.ARW");
        record_import(&s, &photo, &target);

        let checks = check_already_imported_in(&s.index, std::slice::from_ref(&photo), None);
        assert_eq!(archived(&checks), [Some(target.to_str().unwrap())]);
    }

    #[test]
    fn head_match_alone_is_not_enough_to_skip() {
        // RapidReady would mark this as imported (size + 64 KiB head); RapidRoom must not.
        let s = setup();
        let (first, second) = same_head_different_tail();
        let imported = put(&s.card.join("DSC00001.ARW"), &first);
        record_import(&s, &imported, &s.archive.join("DSC00001.ARW"));
        let new_photo = put(&s.card.join("DSC00002.ARW"), &second);

        let checks = check_already_imported_in(&s.index, &[new_photo], Some(&s.archive));
        assert_eq!(archived(&checks), [None]);
    }

    #[test]
    fn a_missing_archived_copy_means_not_imported() {
        // If the archived copy is gone, importing again is the safe default.
        let s = setup();
        let photo = put(&s.card.join("DSC00001.ARW"), &[3; 1000]);
        let target = s.archive.join("DSC00001.ARW");
        record_import(&s, &photo, &target);
        fs::remove_file(&target).unwrap();

        let checks = check_already_imported_in(&s.index, &[photo], None);
        assert_eq!(archived(&checks), [None]);
    }

    #[test]
    fn archive_backfill_finds_earlier_imports_and_records_them() {
        let s = setup();
        let (first, second) = same_head_different_tail();
        let imported = put(&s.card.join("DSC00001.ARW"), &first);
        let lookalike = put(&s.card.join("DSC00002.ARW"), &second);
        let new_size = put(&s.card.join("DSC00003.ARW"), &[9; 10]);
        let old_copy = put(&s.archive.join("2025/older-name.ARW"), &first);

        let checks = check_already_imported_in(
            &s.index,
            &[imported.clone(), lookalike, new_size],
            Some(&s.archive),
        );
        assert_eq!(
            archived(&checks),
            [Some(old_copy.to_str().unwrap()), None, None]
        );
        // Recorded, so the next check needs no archive walk.
        let checks = check_already_imported_in(&s.index, &[imported], None);
        assert_eq!(archived(&checks), [Some(old_copy.to_str().unwrap())]);
    }

    #[test]
    fn deleted_or_staged_copies_in_the_archive_do_not_count() {
        // A NAS recycle bin is emptied after a few days; a crash can leave a full `.tmp` copy.
        let s = setup();
        let photos = [
            put(&s.card.join("DSC00001.ARW"), &[1; 90_000]),
            put(&s.card.join("DSC00002.ARW"), &[2; 91_000]),
            put(&s.card.join("DSC00003.ARW"), &[3; 92_000]),
            put(&s.card.join("DSC00004.ARW"), &[4; 93_000]),
        ];
        put(&s.archive.join("#recycle/2026/DSC00001.ARW"), &[1; 90_000]);
        put(&s.archive.join("2026/.tmpAbC123"), &[2; 91_000]);
        put(
            &s.archive.join(".Trash-1000/files/DSC00003.ARW"),
            &[3; 92_000],
        );
        put(&s.archive.join("@eaDir/DSC00004.ARW"), &[4; 93_000]);

        let checks = check_already_imported_in(&s.index, &photos, Some(&s.archive));
        assert_eq!(archived(&checks), [None, None, None, None]);
    }

    #[test]
    fn a_different_same_size_file_at_the_archived_path_does_not_count() {
        let s = setup();
        let photo = put(&s.card.join("DSC00001.ARW"), &[4; 80_000]);
        let target = s.archive.join("DSC00001.ARW");
        record_import(&s, &photo, &target);
        fs::write(&target, [5; 80_000]).unwrap();

        let checks = check_already_imported_in(&s.index, &[photo], None);
        assert_eq!(archived(&checks), [None]);
    }

    #[test]
    fn identical_photos_on_the_card_do_not_vouch_for_each_other() {
        let s = setup();
        let a = put(&s.card.join("DSC00001.JPG"), &[6; 70_000]);
        let b = put(
            &s.card.parent().unwrap().join("101MSDCF/DSC00001.JPG"),
            &[6; 70_000],
        );
        let card_root = s.card.parent().unwrap().parent().unwrap();

        let checks = check_already_imported_in(&s.index, &[a, b], Some(card_root));
        assert_eq!(archived(&checks), [None, None]);
    }

    /// Three photos, all imported before, and a check that `interrupt`s after the first.
    fn interrupted_check(interrupt: impl Fn(&Setup)) -> (Result<Vec<ImportCheck>, String>, usize) {
        let s = setup();
        let photos: Vec<PathBuf> = (1..=3)
            .map(|n| {
                let photo = put(&s.card.join(format!("DSC0000{n}.ARW")), &[n; 70_000]);
                record_import(&s, &photo, &s.archive.join(format!("DSC0000{n}.ARW")));
                photo
            })
            .collect();
        let stop = std::cell::Cell::new(false);
        let mut done = 0;
        let result = check_sources(&s.index, &photos, None, &|| stop.get(), &mut |current| {
            done = current;
            if current == 1 {
                interrupt(&s);
                if s.card.is_dir() {
                    stop.set(true);
                }
            }
        });
        (result, done)
    }

    #[test]
    fn a_stopped_check_reads_no_further_and_marks_nothing() {
        let (result, done) = interrupted_check(|_| {});
        assert_eq!(result, Err("The check was stopped".into()));
        assert_eq!(done, 1);
    }

    #[test]
    fn a_card_pulled_during_the_check_fails_it() {
        let (result, done) = interrupted_check(|s| {
            fs::rename(&s.card, s.card.with_extension("pulled")).unwrap();
        });
        assert_eq!(result, Err("The card was removed".into()));
        assert_eq!(done, 1);
    }

    #[cfg(unix)]
    #[test]
    fn one_unreadable_photo_stays_unmarked_and_the_check_goes_on() {
        use std::os::unix::fs::PermissionsExt;
        let s = setup();
        let photos: Vec<PathBuf> = (1..=3)
            .map(|n| {
                let photo = put(&s.card.join(format!("DSC0000{n}.ARW")), &[n; 70_000]);
                record_import(&s, &photo, &s.archive.join(format!("DSC0000{n}.ARW")));
                photo
            })
            .collect();
        fs::set_permissions(&photos[1], fs::Permissions::from_mode(0o000)).unwrap();

        let mut done = Vec::new();
        let checks = check_sources(&s.index, &photos, None, &|| false, &mut |n| done.push(n));
        let marked: Vec<bool> = checks
            .unwrap()
            .iter()
            .map(|c| c.archived_as.is_some())
            .collect();
        assert_eq!(marked, [true, false, true]);
        assert_eq!(done, [0, 1, 2, 3]);
    }

    #[test]
    fn empty_files_are_never_already_imported() {
        let s = setup();
        let empty = put(&s.card.join("EMPTY.JPG"), b"");
        put(&s.archive.join("OTHER.JPG"), b"");
        let checks = check_already_imported_in(&s.index, &[empty], Some(&s.archive));
        assert_eq!(archived(&checks), [None]);
    }

    #[test]
    fn card_listing_takes_photos_under_dcim_and_skips_hidden_folders_and_sidecars() {
        let s = setup();
        let card_root = s.card.parent().unwrap().parent().unwrap();
        put(&s.card.join("DSC00002.ARW"), b"raw");
        put(&s.card.join("DSC00001.JPG"), b"jpg");
        put(&s.card.join("DSC00001.xmp"), b"xmp");
        put(&card_root.join("DCIM/.Trashes/DSC00009.JPG"), b"old");
        put(
            &card_root.join("PRIVATE/M4ROOT/THMBNL/C0001T01.JPG"),
            b"thumb",
        );

        let names: Vec<_> = crate::library::rapidroom_card_files::read_card(card_root)
            .photos
            .into_iter()
            .map(|p| {
                Path::new(&p.path)
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        assert_eq!(names, ["DSC00001.JPG", "DSC00002.ARW"]);
    }
}
