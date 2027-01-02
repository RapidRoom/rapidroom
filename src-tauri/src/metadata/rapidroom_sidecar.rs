//! RapidRoom's sidecar write backend: cross-process write locks, owned-field preservation,
//! lenient parsing that never overwrites an unreadable sidecar, and the locked updaters.
//! `metadata::sidecar` re-exports all of it, so callers keep using `sidecar::*`.

use crate::library::file_ops;
use crate::metadata::exif_cache::save_exif_to_rrcache;
use crate::metadata::exif_processing::{read_rrexif_sidecar, truncate_large_exif};
use crate::metadata::rapidroom_edit_of;
use crate::metadata::sidecar::{ImageFlag, ImageMetadata, remove_legacy_rating};
use rayon::prelude::*;
use serde::Deserialize;
use serde_json::Value;
use std::collections::HashMap;
use std::fs;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

// A malformed stack must not make the whole sidecar unreadable.
pub(crate) fn deserialize_stack<'de, D>(
    deserializer: D,
) -> Result<Option<crate::library::photo_stacks::StackMember>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(serde_json::from_value(Value::deserialize(deserializer)?).unwrap_or(None))
}

pub fn apply_user_rating(metadata: &mut ImageMetadata, rating: u8) {
    metadata.rating = rating;
    metadata.rating_is_explicit = true;
    if rating > 0 && metadata.flag == Some(ImageFlag::Reject) {
        apply_user_flag(metadata, None);
    }
}

/// Like `rating_is_explicit`: a flag set or removed in RapidRoom wins over a
/// reject in the .xmp, so a removed reject doesn't come back from XMP sync.
pub fn apply_user_flag(metadata: &mut ImageMetadata, flag: Option<ImageFlag>) {
    metadata.flag = flag;
    metadata.flag_is_explicit = true;
}

pub const SIDECAR_OWNED_FIELDS: [&str; 6] = [
    "denoise",
    "appliedPreset",
    "exportFraming",
    "stack",
    "capture_time_override",
    crate::library::rapidroom_copy_numbers::COPY_NUMBER_KEY,
];

pub fn preserve_sidecar_owned_fields(
    current: &Value,
    incoming: &mut serde_json::Map<String, Value>,
) {
    for key in SIDECAR_OWNED_FIELDS {
        if let Some(value) = current.get(key) {
            incoming.insert(key.into(), value.clone());
        }
    }
}

const WRITE_LOCKS: usize = 1024;

/// One lock for each photo, in effect: photos wait for each other only if they happen to share one,
/// so the drive gets the syncs of many photos at once (#957).
///
/// The order that rules out a deadlock: a thread takes the locks of all the sidecars it needs in one
/// step, lowest first, then their lock files in path order, then the lock of an `.xmp`. While it
/// holds a sidecar it never asks for another one.
static SIDECAR_WRITE_LOCKS: [Mutex<()>; WRITE_LOCKS] = [const { Mutex::new(()) }; WRITE_LOCKS];

fn write_lock_index(target: &Path) -> usize {
    let mut hasher = DefaultHasher::new();
    // On a file system that ignores case, two spellings can be one file.
    target.to_string_lossy().to_lowercase().hash(&mut hasher);
    hasher.finish() as usize % WRITE_LOCKS
}

#[cfg(test)]
fn write_lock_of(sidecar: &Path) -> &'static Mutex<()> {
    &SIDECAR_WRITE_LOCKS[write_lock_index(&lock_target(sidecar).unwrap())]
}

pub static SIDECAR_LAYOUT_LOCK: Mutex<()> = Mutex::new(());

pub struct SidecarWriteGuard {
    _files: Vec<SidecarFileLock>,
    _mutexes: Vec<MutexGuard<'static, ()>>,
    targets: Vec<PathBuf>,
}

thread_local! {
    /// Lock targets this thread holds, so a nested writer can tell whether it
    /// already owns a sidecar's lock (the write locks are not re-entrant).
    static HELD: std::cell::RefCell<Vec<PathBuf>> = const { std::cell::RefCell::new(Vec::new()) };
}

impl Drop for SidecarWriteGuard {
    fn drop(&mut self) {
        HELD.with(|held| {
            let mut held = held.borrow_mut();
            for target in &self.targets {
                if let Some(index) = held.iter().position(|t| t == target) {
                    held.remove(index);
                }
            }
        });
    }
}

fn lock_target(path: &Path) -> std::io::Result<PathBuf> {
    Ok(if path.is_symlink() {
        fs::canonicalize(path)?
    } else {
        path.parent()
            .and_then(|p| p.canonicalize().ok())
            .map(|p| p.join(path.file_name().unwrap_or_default()))
            .unwrap_or_else(|| path.to_path_buf())
    })
}

/// Runs `f` holding `path`'s write lock: the caller's, when this thread already
/// holds it, or a new one. `None` when this thread holds only other sidecars'
/// locks (taking another here would deadlock) or the lock cannot be taken.
/// No XMP writer holds another photo's lock today; a new one that does would
/// skip recording the XMP sync base (main's behaviour, never a lost edit).
pub fn with_sidecar_lock<R>(path: &Path, f: impl FnOnce() -> R) -> Option<R> {
    let target = lock_target(path).ok()?;
    let (holds_this, holds_any) =
        HELD.with(|held| (held.borrow().contains(&target), !held.borrow().is_empty()));
    if holds_this {
        Some(f())
    } else if holds_any {
        None
    } else {
        let _guard = lock_sidecar(path).ok()?;
        Some(f())
    }
}

// All ordinary and dedicated writers acquire in this order. The file guard also
// coordinates the headless CLI with a GUI running in another process.
pub fn lock_sidecar(path: &Path) -> std::io::Result<SidecarWriteGuard> {
    lock_sidecars(&[path.to_path_buf()])
}

// Stack batches keep every destination stable through preflight, publication
// and rollback. Sort physical identities so another process takes OS locks in
// the same order, including paths reached through symlinks.
pub fn lock_sidecars(paths: &[PathBuf]) -> std::io::Result<SidecarWriteGuard> {
    debug_assert!(
        HELD.with(|held| held.borrow().is_empty()),
        "a thread that holds a sidecar asks for another one, which can deadlock"
    );
    let mut targets = Vec::with_capacity(paths.len());
    for path in paths {
        if file_ops::is_card_read_only_path(path) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                file_ops::CARD_READ_ONLY_ERROR,
            ));
        }
        // Every first edit of a photo comes through here, and its lock lies in the photo's folder.
        if let Some(source) = rapidroom_source_path(path) {
            crate::integrations::immich::make_folder(&source);
        }
        targets.push(lock_target(path)?);
    }
    targets.sort();
    targets.dedup();
    let mut locks: Vec<_> = targets.iter().map(|t| write_lock_index(t)).collect();
    locks.sort();
    locks.dedup();
    // The mutexes guard no data, so a writer that panicked leaves nothing to repair.
    let mutexes = locks
        .into_iter()
        .map(|lock| {
            SIDECAR_WRITE_LOCKS[lock]
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
        })
        .collect();
    let files = targets
        .iter()
        .map(|p| lock_sidecar_file(p))
        .collect::<std::io::Result<Vec<_>>>()?;
    HELD.with(|held| held.borrow_mut().extend(targets.iter().cloned()));
    Ok(SidecarWriteGuard {
        _files: files,
        _mutexes: mutexes,
        targets,
    })
}

/// Suffix of the hidden per-sidecar lock file: `.NAME.rrdata.rapidroom-lock`.
const LOCK_FILE_SUFFIX: &str = ".rrdata.rapidroom-lock";

/// How often a lock attempt starts over because the holder before us deleted the lock file (or
/// the name could not be opened). Real contention clears within a couple of rounds; past the cap
/// the attempt fails, so a broken lock path cannot spin forever holding a write lock.
const MAX_LOCK_FILE_RETRIES: usize = 16;

/// True for the exact names `lock_sidecar` creates: `.` + a sidecar name + `.rapidroom-lock`.
pub fn is_lock_file_name(name: &str) -> bool {
    name.len() > 1 + LOCK_FILE_SUFFIX.len()
        && name.starts_with('.')
        && name.ends_with(LOCK_FILE_SUFFIX)
}

/// An exclusive OS lock on a sidecar's hidden lock file. The file exists only while the lock is
/// held: dropping the guard (also on an error or a panic) deletes it, then releases the lock.
pub struct SidecarFileLock {
    file: fs::File,
    path: PathBuf,
    remove_on_drop: bool,
}

impl std::ops::Deref for SidecarFileLock {
    type Target = fs::File;
    fn deref(&self) -> &fs::File {
        &self.file
    }
}

impl Drop for SidecarFileLock {
    fn drop(&mut self) {
        // Delete while the lock is still held. A process already waiting on this file then gets
        // the lock on a file that is gone, sees that in `lock_sidecar_file`, and starts over.
        if self.remove_on_drop {
            let _ = fs::remove_file(&self.path);
        }
    }
}

/// Whether `path` still names the file `file` has open. The answer must not come from a cache:
/// a stale answer lets two writers each think they hold the lock.
fn names_open_file(file: &fs::File, path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
        let (Ok(open), Ok(named)) = (file.metadata(), fs::symlink_metadata(path)) else {
            return false;
        };
        // No links left means the holder before us deleted it. `lstat` alone can be answered from
        // a network file system's attribute cache, so also open the name again. SMB and NFSv4
        // resolve the name on the server at open. NFSv3 re-checks only the cached file, so there
        // a holder's silly-renamed lock file can still pass until that holder's last close.
        if open.nlink() == 0 || open.dev() != named.dev() || open.ino() != named.ino() {
            return false;
        }
        fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)
            .and_then(|fresh| fresh.metadata())
            .is_ok_and(|fresh| fresh.dev() == open.dev() && fresh.ino() == open.ino())
    }
    #[cfg(windows)]
    {
        use crate::library::rapidroom_file_ops::receipt_file_id;
        use std::os::windows::fs::OpenOptionsExt;
        // Creation times are not unique (NTFS tunneling hands a recreated name the old one), so
        // compare the volume serial and file index. Access mode 0 reads attributes only, and the
        // flag opens a link itself instead of what it points at.
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        let Ok(named) = fs::OpenOptions::new()
            .access_mode(0)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)
        else {
            return false;
        };
        matches!((receipt_file_id(file), receipt_file_id(&named)), (Ok(a), Ok(b)) if a == b)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (file, path);
        true
    }
}

fn lock_sidecar_file(path: &Path) -> std::io::Result<SidecarFileLock> {
    let target = if path.is_symlink() {
        fs::canonicalize(path)?
    } else {
        path.to_path_buf()
    };
    let name = target
        .file_name()
        .ok_or_else(|| std::io::Error::other("Missing filename"))?
        .to_string_lossy();
    let lock_path = target.with_file_name(format!(".{name}.rapidroom-lock"));
    lock_file_at(&lock_path, MAX_LOCK_FILE_RETRIES, &|| {})
}

/// `after_lock` runs once the OS lock is held, before the identity check (a test hook).
fn lock_file_at(
    lock_path: &Path,
    max_retries: usize,
    after_lock: &dyn Fn(),
) -> std::io::Result<SidecarFileLock> {
    let mut options = fs::OpenOptions::new();
    options.read(true).write(true);
    let mut attempt = 0;
    loop {
        attempt += 1;
        // `create_new` tells us whether this call made the file, so a failed lock can clean up.
        let (file, created) = match options.clone().create_new(true).open(lock_path) {
            Ok(file) => (file, true),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                match options.open(lock_path) {
                    Ok(file) => (file, false),
                    // Deleted since `create_new` looked, or a dangling link: `create_new` never
                    // follows a link, the plain open does and finds nothing.
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                        if attempt >= max_retries {
                            return Err(error);
                        }
                        continue;
                    }
                    Err(error) => return Err(error),
                }
            }
            // On SMB a name the holder before us deleted stays "delete pending" until every handle
            // on it closes, and creating it fails with ENOENT until then. Try again, bounded.
            Err(error) if error.kind() == std::io::ErrorKind::NotFound && attempt < max_retries => {
                std::thread::sleep(std::time::Duration::from_millis(5));
                continue;
            }
            Err(error) => return Err(error),
        };
        if let Err(error) = file.lock() {
            if created {
                let _ = fs::remove_file(lock_path);
            }
            return Err(error);
        }
        after_lock();
        // The previous holder deletes the file before releasing it. If the file we waited on is
        // not the one at the path any more, our lock protects nothing: start over.
        if names_open_file(&file, lock_path) {
            return Ok(SidecarFileLock {
                file,
                path: lock_path.to_path_buf(),
                remove_on_drop: true,
            });
        }
        if attempt >= max_retries {
            // A lock on a file nobody else looks at would exclude nobody.
            return Err(std::io::Error::other(
                "sidecar lock file kept being replaced",
            ));
        }
    }
}

/// TODO(sunset): most lock files are from versions up to 2.5.x. After a few releases only the
/// unfinished files need this.
///
/// Deletes lock files that an older version, or a crashed run, left next to photos, and the
/// unfinished files of a crashed run. Takes the candidates a folder scan already saw, so a listing
/// makes no extra directory read.
///
/// Conservative on purpose: a candidate goes only if its name matches `is_lock_file_name`, it is
/// a regular file (no symlink) of zero bytes (the lock files are never written to), the folder is
/// not the read-only card, and its lock is free right now. A lock held by a live writer, in this
/// or another process, stays. Returns how many files were removed.
pub fn remove_stale_lock_files(candidates: &[PathBuf]) -> usize {
    candidates
        .iter()
        .filter(|path| remove_stale_lock_file(path) || remove_stale_temporary(path))
        .count()
}

/// How long after its last change an unfinished file counts as left by a crash: a write takes
/// moments, but another computer's clock may differ.
const TEMPORARY_LEFT_AFTER: Duration = Duration::from_secs(24 * 60 * 60);

/// Whether `write_file_atomic` names its temporary files like this: `.rr-Ab12Cd.tmp`.
pub fn is_temporary_name(name: &str) -> bool {
    name.strip_prefix(".rr-")
        .and_then(|name| name.strip_suffix(".tmp"))
        .is_some_and(|id| id.len() == 6 && id.bytes().all(|byte| byte.is_ascii_alphanumeric()))
}

fn remove_stale_temporary(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(is_temporary_name)
        && !file_ops::is_card_read_only_path(path)
        // A running copy may already have the date of its photo.
        && !crate::library::rapidroom_unfinished_copies::is_unfinished(path)
        && fs::symlink_metadata(path).is_ok_and(|meta| {
            let age = meta.modified().ok().and_then(|at| at.elapsed().ok());
            meta.is_file() && age.is_some_and(|age| age > TEMPORARY_LEFT_AFTER)
        })
        && fs::remove_file(path).is_ok()
}

fn remove_stale_lock_file(path: &Path) -> bool {
    if !path
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(is_lock_file_name)
        || file_ops::is_card_read_only_path(path)
    {
        return false;
    }
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() && meta.len() == 0 => {}
        _ => return false,
    }
    let Ok(file) = fs::OpenOptions::new().read(true).write(true).open(path) else {
        return false;
    };
    // Same order as a writer releasing: delete while holding the lock. The checks on the opened
    // handle matter more than the ones on the path above, which a swap could have outdated.
    file.try_lock().is_ok()
        && names_open_file(&file, path)
        && file
            .metadata()
            .is_ok_and(|meta| meta.is_file() && meta.len() == 0)
        && fs::remove_file(path).is_ok()
}

type FileStamp = (u128, u64);
type UnwrittenRefreshes = HashMap<PathBuf, (FileStamp, HashMap<String, String>)>;

/// Keeps the memo of unwritten refreshes bounded.
const MAX_UNWRITTEN_REFRESHES: usize = 1024;

/// File EXIF of photos whose refreshed snapshot could not be saved (read-only mount, lost
/// permission), keyed by path with the file stamp it was read at. Without it, every read of such
/// a photo would map and parse the whole file again. In memory only: a restart tries again.
static UNWRITTEN_REFRESHES: std::sync::LazyLock<Mutex<UnwrittenRefreshes>> =
    std::sync::LazyLock::new(Default::default);

pub(crate) fn unwritten_refresh(
    image_path: &Path,
    stamp: FileStamp,
) -> Option<HashMap<String, String>> {
    let memo = UNWRITTEN_REFRESHES.lock().ok()?;
    let (remembered, fresh) = memo.get(image_path)?;
    (*remembered == stamp).then(|| fresh.clone())
}

fn insert_unwritten_refresh(
    memo: &mut UnwrittenRefreshes,
    image_path: &Path,
    stamp: FileStamp,
    fresh: HashMap<String, String>,
) {
    if memo.len() >= MAX_UNWRITTEN_REFRESHES && !memo.contains_key(image_path) {
        // Drop one entry, any one: emptying the memo would make a big read-only folder
        // parse nearly every photo again on each pass.
        if let Some(victim) = memo.keys().next().cloned() {
            memo.remove(&victim);
        }
    }
    memo.insert(image_path.to_path_buf(), (stamp, fresh));
}

pub(crate) fn remember_unwritten_refresh(
    image_path: &Path,
    stamp: FileStamp,
    fresh: HashMap<String, String>,
) {
    if let Ok(mut memo) = UNWRITTEN_REFRESHES.lock() {
        insert_unwritten_refresh(&mut memo, image_path, stamp, fresh);
    }
}

pub(crate) fn forget_unwritten_refresh(image_path: &Path) {
    if let Ok(mut memo) = UNWRITTEN_REFRESHES.lock() {
        memo.remove(image_path);
    }
}

#[cfg(test)]
mod unwritten_refresh_tests {
    use super::*;

    fn exif(make: &str) -> HashMap<String, String> {
        HashMap::from([("Make".to_string(), make.to_string())])
    }

    #[test]
    fn an_entry_is_served_only_for_the_stamp_it_was_read_at() {
        let path = PathBuf::from("/unwritten-refresh-test/stamp.tif");
        remember_unwritten_refresh(&path, (10, 20), exif("Nikon"));
        assert_eq!(unwritten_refresh(&path, (10, 20)).unwrap()["Make"], "Nikon");
        assert!(unwritten_refresh(&path, (11, 20)).is_none());
        assert!(unwritten_refresh(&path, (10, 21)).is_none());
        remember_unwritten_refresh(&path, (11, 20), exif("Leica"));
        assert_eq!(unwritten_refresh(&path, (11, 20)).unwrap()["Make"], "Leica");
        assert!(unwritten_refresh(&path, (10, 20)).is_none());
        forget_unwritten_refresh(&path);
        assert!(unwritten_refresh(&path, (11, 20)).is_none());
    }

    #[test]
    fn a_full_memo_drops_one_entry_not_all_of_them() {
        let dir = PathBuf::from("/unwritten-refresh-test/full");
        let paths: Vec<PathBuf> = (0..MAX_UNWRITTEN_REFRESHES + 50)
            .map(|n| dir.join(format!("{n}.tif")))
            .collect();
        let mut memo = UnwrittenRefreshes::default();
        for path in &paths {
            insert_unwritten_refresh(&mut memo, path, (1, 2), exif("Canon"));
        }
        let kept = paths
            .iter()
            .filter(|path| memo.get(*path).is_some_and(|(stamp, _)| *stamp == (1, 2)))
            .count();
        assert_eq!(memo.len(), MAX_UNWRITTEN_REFRESHES);
        assert_eq!(kept, MAX_UNWRITTEN_REFRESHES);
        assert!(memo.contains_key(paths.last().unwrap()));
    }
}

#[cfg(test)]
mod lock_file_tests {
    use super::*;
    use crate::library::rapidroom_file_ops::card_mode_test_support::CardMode;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, mpsc};
    use std::thread;

    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    fn lock_name(sidecar: &str) -> String {
        format!(".{sidecar}.rapidroom-lock")
    }

    #[test]
    fn a_write_leaves_no_lock_file_behind() {
        let _card = CardMode::off();
        let dir = tempfile::tempdir().unwrap();
        let sidecar = dir.path().join("a.jpg.rrdata");

        {
            let _guard = lock_sidecar(&sidecar).unwrap();
            assert!(dir.path().join(lock_name("a.jpg.rrdata")).exists());
        }
        assert!(names(dir.path()).is_empty());

        file_ops::write_file_atomic(&sidecar, br#"{"version":1}"#).unwrap();
        assert_eq!(names(dir.path()), ["a.jpg.rrdata"]);
    }

    #[test]
    fn a_failed_write_leaves_no_lock_file_behind() {
        let _card = CardMode::off();
        let dir = tempfile::tempdir().unwrap();
        // A directory where the sidecar should be makes the write fail under the lock.
        let sidecar = dir.path().join("a.jpg.rrdata");
        fs::create_dir(&sidecar).unwrap();
        assert!(file_ops::write_file_atomic(&sidecar, b"{}").is_err());
        assert_eq!(names(dir.path()), ["a.jpg.rrdata"]);
    }

    #[test]
    fn a_panic_under_the_lock_leaves_no_lock_file_behind() {
        let _card = CardMode::off();
        let dir = tempfile::tempdir().unwrap();
        let sidecar = dir.path().join("a.jpg.rrdata");
        let result = std::panic::catch_unwind(|| {
            let _guard = lock_sidecar(&sidecar).unwrap();
            panic!("writer died");
        });
        assert!(result.is_err());
        assert!(names(dir.path()).is_empty());
        // The lock is free again.
        drop(lock_sidecar(&sidecar).unwrap());
        assert!(names(dir.path()).is_empty());
    }

    #[test]
    fn concurrent_writes_to_one_sidecar_are_serialized() {
        let _card = CardMode::off();
        let dir = tempfile::tempdir().unwrap();
        let sidecar = Arc::new(dir.path().join("a.jpg.rrdata"));
        fs::write(&*sidecar, "0").unwrap();
        let inside = Arc::new(AtomicBool::new(false));
        let writers: Vec<_> = (0..8)
            .map(|_| {
                let (sidecar, inside) = (sidecar.clone(), inside.clone());
                thread::spawn(move || {
                    for _ in 0..5 {
                        let _guard = lock_sidecar(&sidecar).unwrap();
                        assert!(!inside.swap(true, Ordering::SeqCst), "two writers at once");
                        let count: u32 = fs::read_to_string(&*sidecar).unwrap().parse().unwrap();
                        thread::sleep(Duration::from_millis(2));
                        fs::write(&*sidecar, (count + 1).to_string()).unwrap();
                        inside.store(false, Ordering::SeqCst);
                    }
                })
            })
            .collect();
        for writer in writers {
            writer.join().unwrap();
        }
        assert_eq!(fs::read_to_string(&*sidecar).unwrap(), "40");
        assert_eq!(names(dir.path()), ["a.jpg.rrdata"]);
    }

    #[test]
    fn a_photo_is_written_while_another_one_is_locked() {
        let _card = CardMode::off();
        let dir = tempfile::tempdir().unwrap();
        let sidecar = |i: usize| dir.path().join(format!("{i}.jpg.rrdata"));
        let lock_of = |i| write_lock_of(&sidecar(i));
        let other = (1..)
            .find(|i| !std::ptr::eq(lock_of(*i), lock_of(0)))
            .unwrap();
        let _locked = lock_sidecar(&sidecar(0)).unwrap();
        let (tx, rx) = mpsc::channel();
        let other = sidecar(other);
        thread::spawn(move || tx.send(file_ops::write_file_atomic(&other, b"{}").is_ok()));
        assert_eq!(rx.recv_timeout(Duration::from_secs(20)), Ok(true));
    }

    #[test]
    fn writers_of_many_photos_at_once_do_not_wait_for_each_other_forever() {
        let _card = CardMode::off();
        let dir = tempfile::tempdir().unwrap();
        let sidecars: Arc<Vec<PathBuf>> = Arc::new(
            (0..24)
                .map(|i| dir.path().join(format!("{i}.jpg.rrdata")))
                .collect(),
        );
        let (tx, rx) = mpsc::channel();
        for writer in 0..8 {
            let (sidecars, tx) = (sidecars.clone(), tx.clone());
            thread::spawn(move || {
                for round in 0..30 {
                    // Groups that overlap, each writer from another end: stacks, moves, imports.
                    let mut group: Vec<_> = sidecars.iter().skip(round % 5).cloned().collect();
                    group.rotate_left((writer * 3 + round) % 19);
                    group.truncate(1 + (writer + round) % 12);
                    let _guard = lock_sidecars(&group).unwrap();
                    for sidecar in &group {
                        let count = fs::read_to_string(sidecar).map_or(0, |c| c.parse().unwrap());
                        fs::write(sidecar, (count + 1usize).to_string()).unwrap();
                    }
                    tx.send(group.len()).unwrap();
                }
            });
        }
        drop(tx);
        let mut written = 0;
        for _ in 0..8 * 30 {
            written += rx.recv_timeout(Duration::from_secs(60)).expect("deadlock");
        }
        let counted: usize = sidecars
            .iter()
            .map(|sidecar| fs::read_to_string(sidecar).map_or(0, |c| c.parse().unwrap()))
            .sum();
        assert_eq!(counted, written);
    }

    #[test]
    fn a_waiting_writer_takes_a_fresh_lock_after_the_holder_deletes_the_file() {
        let _card = CardMode::off();
        let dir = tempfile::tempdir().unwrap();
        let sidecar = dir.path().join("a.jpg.rrdata");
        let lock_path = dir.path().join(lock_name("a.jpg.rrdata"));
        // Another process holds the lock while this one starts waiting for it.
        let other_process = lock_sidecar_file(&sidecar).unwrap();
        let (locked_tx, locked_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let waiter = {
            let sidecar = sidecar.clone();
            thread::spawn(move || {
                let _guard = lock_sidecar(&sidecar).unwrap();
                locked_tx.send(()).unwrap();
                release_rx.recv().unwrap();
            })
        };
        thread::sleep(Duration::from_millis(200));
        assert!(locked_rx.try_recv().is_err(), "waiter ignored the lock");
        drop(other_process);
        locked_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        // The waiter now holds the lock file that is on disk, not the deleted one.
        let competing = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&lock_path)
            .unwrap();
        assert!(matches!(
            competing.try_lock(),
            Err(fs::TryLockError::WouldBlock)
        ));
        drop(competing);
        release_tx.send(()).unwrap();
        waiter.join().unwrap();
        assert!(names(dir.path()).is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn a_dangling_symlink_at_the_lock_path_fails_instead_of_spinning() {
        let _card = CardMode::off();
        let dir = tempfile::tempdir().unwrap();
        let sidecar = dir.path().join("a.jpg.rrdata");
        std::os::unix::fs::symlink(
            dir.path().join("missing"),
            dir.path().join(lock_name("a.jpg.rrdata")),
        )
        .unwrap();
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            for _ in 0..2 {
                tx.send(lock_sidecar(&sidecar).map(|_| ())).unwrap();
            }
        });
        // The write lock is released with the error, so the second attempt ends too.
        for _ in 0..2 {
            let result = rx
                .recv_timeout(Duration::from_secs(5))
                .expect("lock_sidecar kept spinning on a dangling lock link");
            assert!(result.is_err());
        }
    }

    #[test]
    fn names_open_file_follows_the_file_not_the_name() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(lock_name("a.jpg.rrdata"));
        let open = || {
            fs::OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .open(&path)
                .unwrap()
        };
        let file = open();
        assert!(names_open_file(&file, &path));

        // The same name now belongs to a new file.
        fs::remove_file(&path).unwrap();
        assert!(!names_open_file(&file, &path));
        let replacement = open();
        assert!(!names_open_file(&file, &path));
        assert!(names_open_file(&replacement, &path));

        // A link to the file is not the file.
        let link = dir.path().join("link");
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&path, &link).unwrap();
            assert!(!names_open_file(&replacement, &link));
        }
        #[cfg(not(unix))]
        let _ = link;
    }

    #[test]
    fn a_lock_file_that_keeps_being_replaced_is_an_error_not_a_dead_lock() {
        let dir = tempfile::tempdir().unwrap();
        let lock_path = dir.path().join(lock_name("a.jpg.rrdata"));
        let rounds = std::cell::Cell::new(0);
        // Every round, the file we locked is swapped for a new one before we check it.
        let replace = || {
            rounds.set(rounds.get() + 1);
            fs::remove_file(&lock_path).unwrap();
            fs::write(&lock_path, "").unwrap();
        };
        let error = lock_file_at(&lock_path, 3, &replace)
            .err()
            .expect("must fail");
        assert!(error.to_string().contains("kept being replaced"), "{error}");
        assert_eq!(rounds.get(), 3);
    }

    #[test]
    fn cleanup_removes_the_unfinished_files_of_a_crash_but_not_a_write_in_progress() {
        let _card = CardMode::off();
        let dir = tempfile::tempdir().unwrap();
        let sidecar = dir.path().join("a.jpg.rrdata");
        let mut temporary = Vec::new();
        thread::scope(|scope| {
            let writer = scope.spawn(|| {
                (0..200).for_each(|_| file_ops::write_file_atomic(&sidecar, b"{}").unwrap())
            });
            while !writer.is_finished() {
                let found = names(dir.path())
                    .into_iter()
                    .filter(|n| n.ends_with(".tmp"));
                temporary.extend(found);
            }
        });
        assert!(!temporary.is_empty() && temporary.iter().all(|name| is_temporary_name(name)));

        let old = std::time::SystemTime::now() - 2 * TEMPORARY_LEFT_AFTER;
        let file = |name: &str, is_old: bool| {
            let path = dir.path().join(name);
            let file = fs::File::create(&path).unwrap();
            if is_old {
                file.set_modified(old).unwrap();
            }
            path
        };
        let candidates = [
            file(".rr-Ab12Cd.tmp", true),
            file(".rr-Ab12Ce.tmp", false),
            file(".rr-output-Ab12Cd.tmp", true),
            file("rr-Ab12Cd.tmp", true),
        ];
        assert_eq!(remove_stale_lock_files(&candidates), 1);
        assert!(!candidates[0].exists() && candidates[1..].iter().all(|path| path.exists()));
    }

    #[test]
    fn cleanup_removes_only_stale_lock_files() {
        let _card = CardMode::off();
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let stale = [
            ".a.jpg.rrdata.rapidroom-lock",
            ".b.ARW.rrdata.rapidroom-lock",
        ];
        let kept_files = [
            ("a.jpg", "photo"),
            ("a.jpg.rrdata", "{}"),
            // Not the exact pattern.
            ("a.jpg.rrdata.rapidroom-lock", ""),
            (".a.jpg.rapidroom-lock", ""),
            (".rrdata.rapidroom-lock", ""),
            (".notes.rrdata.rapidroom-lock.txt", ""),
            // Matches the pattern but holds data.
            (".full.jpg.rrdata.rapidroom-lock", "not a lock file"),
        ];
        for name in stale {
            fs::write(root.join(name), "").unwrap();
        }
        for (name, contents) in kept_files {
            fs::write(root.join(name), contents).unwrap();
        }
        // A directory and a symlink with a matching name.
        fs::create_dir(root.join(".dir.jpg.rrdata.rapidroom-lock")).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("a.jpg", root.join(".link.jpg.rrdata.rapidroom-lock")).unwrap();
        // A live writer's lock.
        let held = lock_sidecar_file(&root.join("held.jpg.rrdata")).unwrap();

        let candidates: Vec<PathBuf> = names(root).iter().map(|n| root.join(n)).collect();
        assert_eq!(remove_stale_lock_files(&candidates), stale.len());

        let left = names(root);
        for name in stale {
            assert!(!left.contains(&name.to_string()), "{name} should be gone");
        }
        for (name, _) in kept_files {
            assert!(left.contains(&name.to_string()), "{name} should stay");
        }
        for name in [
            ".dir.jpg.rrdata.rapidroom-lock",
            &lock_name("held.jpg.rrdata"),
        ] {
            assert!(left.contains(&name.to_string()), "{name} should stay");
        }
        #[cfg(unix)]
        assert!(left.contains(&".link.jpg.rrdata.rapidroom-lock".to_string()));
        drop(held);
        assert!(!root.join(lock_name("held.jpg.rrdata")).exists());
    }
}

#[cfg(test)]
pub fn lock_sidecar_as_external_writer(path: &Path) -> std::io::Result<SidecarFileLock> {
    // Simulate a different process: it has its own mutex but shares the OS lock.
    lock_sidecar_file(path)
}

/// The `.rrdata` half of [`file_ops::write_file_atomic`] for a caller that already holds
/// `lock_sidecar`/`lock_sidecars` for `path`: keeps the RapidRoom-owned fields.
pub fn write_sidecar_locked(path: &Path, contents: impl AsRef<[u8]>) -> std::io::Result<()> {
    let mut bytes = contents.as_ref().to_vec();
    if let Some(existing) = read_to_write(path)?
        && let Ok(current) = serde_json::from_slice::<Value>(&existing)
        && SIDECAR_OWNED_FIELDS
            .iter()
            .any(|key| current.get(key).is_some())
    {
        // Ordinary edit/EXIF/rating writers can hold stale snapshots. Each dedicated
        // transaction owns its destination field, including an explicit null clear.
        let mut incoming: Value = serde_json::from_slice(&bytes).map_err(std::io::Error::other)?;
        let object = incoming
            .as_object_mut()
            .ok_or_else(|| std::io::Error::other("Sidecar must be a JSON object"))?;
        preserve_sidecar_owned_fields(&current, object);
        bytes = serde_json::to_vec_pretty(&incoming).map_err(std::io::Error::other)?;
    }
    // Retain the exact-byte/non-JSON contract when there are no owned fields.
    file_ops::write_file_atomic_unmerged(path, &bytes)
}

/// What an edit makes of the photo's Style record (`appliedPreset`); `None` leaves it alone.
type StyleRecordEdit<'a> = &'a dyn Fn(&Value, &ImageMetadata) -> Option<Value>;

fn metadata_bytes_with_style_record(
    path: &Path,
    metadata: &ImageMetadata,
    edit_styles: StyleRecordEdit,
) -> std::io::Result<Vec<u8>> {
    let mut value = serde_json::to_value(metadata).map_err(std::io::Error::other)?;
    if let Some(bytes) = read_to_write(path)?
        && let Ok(current) = serde_json::from_slice::<Value>(&bytes)
    {
        preserve_sidecar_owned_fields(&current, value.as_object_mut().unwrap());
    }
    if let Some(record) = edit_styles(&value["appliedPreset"], metadata) {
        value["appliedPreset"] = record;
    }
    serde_json::to_vec_pretty(&value).map_err(std::io::Error::other)
}

pub fn metadata_bytes_preserving_owned(
    path: &Path,
    metadata: &ImageMetadata,
) -> std::io::Result<Vec<u8>> {
    metadata_bytes_with_style_record(path, metadata, &|_, _| None)
}

#[cfg(test)]
pub fn update_applied_preset(path: &Path, record: Value) -> Result<(), String> {
    update_applied_preset_with_adjustments(path, record, None).map(|_| ())
}

/// Returns a History warning when the Style's adjustments were saved but its step was not.
pub fn update_applied_preset_with_adjustments(
    path: &Path,
    record: Value,
    adjustments: Option<Value>,
) -> Result<Option<String>, String> {
    let label = format!(
        "Preset: {}",
        record
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("Styles")
    );
    write_style_sidecar(path, record, adjustments, &label, None)
}

/// Read just the sidecar. Missing sidecars are normal; malformed ones are errors.
pub(crate) fn read_style_sidecar(path: &Path) -> Result<Value, String> {
    let metadata = sidecar_document(path).map_err(|e| e.to_string())?;
    if !metadata.is_object() {
        return Err("Invalid photo metadata".into());
    }
    Ok(metadata)
}

pub(crate) struct StyleSidecarExpectation<'a> {
    pub adjustments: &'a Value,
    pub record: &'a Value,
    pub before_defaults: &'a Value,
    pub after_defaults: &'a Value,
}

pub(crate) fn write_style_sidecar(
    path: &Path,
    record: Value,
    adjustments: Option<Value>,
    label: &str,
    expected: Option<StyleSidecarExpectation<'_>>,
) -> Result<Option<String>, String> {
    let _guard = lock_sidecar(path).map_err(|e| e.to_string())?;
    let mut noted =
        crate::library::rapidroom_batch_undo::note_write(path).map_err(|e| e.to_string())?;
    let mut metadata = read_style_sidecar(path)?;
    let before = metadata["adjustments"].clone();
    if let Some(expected) = &expected
        && (&before != expected.adjustments || &metadata["appliedPreset"] != expected.record)
    {
        return Err("The photo edit changed while applying or undoing the Style.".into());
    }
    // Opening a photo must not leave a file next to it. A stored null counts: a denoised copy
    // without one takes the preset of its source.
    let is_stored = match metadata.get("appliedPreset") {
        Some(stored) => *stored == record,
        None => record.is_null() && !path.exists(),
    };
    if is_stored && adjustments.is_none() {
        return Ok(None);
    }
    metadata
        .as_object_mut()
        .ok_or("Invalid photo metadata")?
        .insert("appliedPreset".into(), record);
    let records_step = adjustments.is_some();
    if let Some(adjustments) = adjustments {
        metadata
            .as_object_mut()
            .ok_or("Invalid photo metadata")?
            .insert("adjustments".into(), adjustments);
    }
    let bytes = serde_json::to_vec_pretty(&metadata).map_err(|e| e.to_string())?;
    file_ops::write_file_atomic_unmerged(path, &bytes).map_err(|e| e.to_string())?;
    noted.wrote(&bytes);
    Ok(records_step
        .then(|| {
            use crate::library::rapidroom_history::{
                Actor, append_history_locked, append_style_history_locked,
            };
            let after = &metadata["adjustments"];
            if let Some(expected) = expected {
                let before = if before.is_object() {
                    &before
                } else {
                    expected.before_defaults
                };
                let after = if after.is_object() {
                    after
                } else {
                    expected.after_defaults
                };
                append_style_history_locked(path, before, after, label).err()
            } else {
                append_history_locked(path, &before, after, label, Actor::User).err()
            }
        })
        .flatten())
}

pub fn update_export_framing(
    path: &Path,
    update: impl FnOnce(&Value) -> Result<Value, String>,
) -> Result<(), String> {
    let _guard = lock_sidecar(path).map_err(|e| e.to_string())?;
    let mut metadata = sidecar_document(path).map_err(|e| e.to_string())?;
    let framing = update(&metadata)?;
    metadata
        .as_object_mut()
        .ok_or("Invalid photo metadata")?
        .insert("exportFraming".into(), framing);
    let bytes = serde_json::to_vec_pretty(&metadata).map_err(|e| e.to_string())?;
    file_ops::write_file_atomic_unmerged(path, &bytes).map_err(|e| e.to_string())
}

pub fn update_capture_time_override(
    sidecar_path: &Path,
    capture_time_override: Option<String>,
) -> Result<Option<String>, String> {
    update_capture_time_override_if(sidecar_path, capture_time_override, |_| true)
        .map(Option::unwrap_or_default)
}

/// Writes nothing and answers `None` if the date in the file is not the `expected` one.
pub(crate) fn update_capture_time_override_if(
    sidecar_path: &Path,
    capture_time_override: Option<String>,
    expected: impl FnOnce(Option<&str>) -> bool,
) -> Result<Option<Option<String>>, String> {
    let _guard = lock_sidecar(sidecar_path).map_err(|e| e.to_string())?;
    let mut metadata = metadata_to_update(sidecar_path).map_err(|e| e.to_string())?;
    if !expected(metadata.capture_time_override.as_deref()) {
        return Ok(None);
    }
    let before = std::mem::replace(
        &mut metadata.capture_time_override,
        capture_time_override.clone(),
    );
    let bytes =
        metadata_bytes_preserving_owned(sidecar_path, &metadata).map_err(|e| e.to_string())?;
    let mut value: Value = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
    let object = value.as_object_mut().ok_or("Invalid photo metadata")?;
    match capture_time_override {
        Some(value) => {
            object.insert("capture_time_override".into(), Value::String(value));
        }
        None => {
            object.remove("capture_time_override");
        }
    }
    let bytes = serde_json::to_vec_pretty(&value).map_err(|e| e.to_string())?;
    file_ops::write_file_atomic_unmerged(sidecar_path, &bytes).map_err(|e| e.to_string())?;
    note_rapidroom_sidecar_written(sidecar_path, &metadata);
    Ok(Some(before))
}

/// Whether an error says that there is no file. Every other error says nothing about the edits.
pub(crate) fn is_absent(error: &std::io::Error) -> bool {
    use std::io::ErrorKind::{InvalidFilename, NotADirectory, NotFound};
    // Windows: the share or its server was not found, which Rust calls `NotFound` too.
    const BAD_NETPATH: i32 = 53;
    const BAD_NET_NAME: i32 = 67;
    !matches!(error.raw_os_error(), Some(BAD_NETPATH | BAD_NET_NAME))
        && matches!(error.kind(), NotFound | NotADirectory | InvalidFilename)
}

/// The one way to read a `.rrdata` (#1193): its bytes, `None` when there is none yet, or an error.
/// An error is never "none yet": a network drive can fail for a moment, and a writer that then
/// started from defaults would replace the edits. An empty file, as a power cut can leave behind,
/// holds nothing and counts as missing.
pub(crate) fn read_stored_bytes(path: &Path) -> std::io::Result<Option<Vec<u8>>> {
    #[cfg(test)]
    if let Some(fault) = read_faults::next(path) {
        return fault;
    }
    match fs::read(path) {
        Ok(bytes) => Ok((!bytes.trim_ascii().is_empty()).then_some(bytes)),
        Err(error) if is_absent(&error) => Ok(None),
        Err(error) => Err(error),
    }
}

/// Lets a test fail the read number `n` of a `.rrdata` in this thread.
#[cfg(test)]
pub(crate) mod read_faults {
    use std::path::Path;

    thread_local! {
        static LEFT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        static IS_LOST: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }

    pub(crate) fn fail(n: usize) {
        LEFT.set(n);
        IS_LOST.set(false);
    }

    /// Read number `n` finds no file, as on a share that is gone for a moment.
    pub(crate) fn lose(n: usize) {
        LEFT.set(n);
        IS_LOST.set(true);
    }

    /// Whether the read to fail was not reached.
    pub(crate) fn is_waiting() -> bool {
        LEFT.get() > 0
    }

    pub(super) fn next(path: &Path) -> Option<std::io::Result<Option<Vec<u8>>>> {
        let left = LEFT.get();
        if left == 0 || path.extension().is_none_or(|ext| ext != "rrdata") {
            return None;
        }
        LEFT.set(left - 1);
        (left == 1).then(|| {
            if IS_LOST.get() {
                Ok(None)
            } else {
                Err(std::io::Error::other("the drive did not answer"))
            }
        })
    }
}

/// Whether a `.rrdata` holds something; an error when that can't be told.
pub(crate) fn try_has_sidecar(path: &Path) -> std::io::Result<bool> {
    match fs::metadata(path) {
        Ok(file) => Ok(file.len() > 0),
        Err(error) if is_absent(&error) => Ok(false),
        Err(error) => Err(error),
    }
}

/// True also when it can't be told: then the read that follows gives the error.
pub fn has_sidecar(path: &Path) -> bool {
    try_has_sidecar(path).unwrap_or(true)
}

fn is_missing(source: &Path) -> bool {
    crate::library::rapidroom_delete::is_gone(source)
        && source.parent().is_some_and(Path::is_dir)
        && !crate::integrations::immich::is_placeholder(source)
        && !file_ops::is_cloud_placeholder(source)
}

/// False for a photo or virtual copy that was deleted, renamed or moved.
pub(crate) fn is_still_there(path: &str) -> bool {
    let (source, sidecar) = crate::library::sidecars::parse_virtual_path(path);
    let is_copy_gone = path.contains("?vc=")
        && crate::library::rapidroom_delete::is_gone(&sidecar)
        && !file_ops::is_cloud_placeholder(&sidecar);
    !is_missing(&source) && !is_copy_gone
}

/// An undo also names photos deleted since: they are left out, so that the others get their values.
/// An error when none is left, because then nothing is saved.
pub(crate) fn still_there(paths: &[String]) -> Result<Vec<String>, String> {
    let there = paths.par_iter().filter(|path| is_still_there(path));
    let there: Vec<String> = there.cloned().collect();
    match paths.first() {
        Some(path) if there.is_empty() => Err(format!("{path} is no longer there")),
        _ => Ok(there),
    }
}

/// A first `.rrdata` for a photo that was renamed, moved or deleted would lie there alone, and keep the
/// name taken when the rename is undone (#980).
pub(crate) fn refuse_missing_photo(source: &Path) -> std::io::Result<()> {
    if is_missing(source) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!("{} is no longer there", source.display()),
        ));
    }
    // A share that is gone for a moment: its photos may have edits.
    let has_no_folder = source.parent().is_some_and(|folder| !folder.is_dir());
    if has_no_folder && !crate::integrations::immich::is_placeholder(source) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!("The folder of {} can't be read", source.display()),
        ));
    }
    Ok(())
}

/// A `.rrdata` that was not found a moment ago and is there now that its photo was seen: the drive
/// was away in between, and what was read is not the photo's edits.
fn refuse_returned_sidecar(path: &Path) -> std::io::Result<()> {
    if read_stored_bytes(path)?.is_some() {
        return Err(std::io::Error::other(format!(
            "{} could not be read for a moment. Try again",
            path.display()
        )));
    }
    Ok(())
}

/// `read_stored_bytes` for a writer that keeps something of what is stored.
pub(crate) fn read_to_write(path: &Path) -> std::io::Result<Option<Vec<u8>>> {
    let stored = read_stored_bytes(path)?;
    if stored.is_none() {
        refuse_returned_sidecar(path)?;
    }
    Ok(stored)
}

/// The photo is there and has no `.rrdata` yet: its first one may be written.
pub(crate) fn refuse_unless_first(source: &Path, path: &Path) -> std::io::Result<()> {
    refuse_missing_photo(source)?;
    refuse_returned_sidecar(path)
}

/// The stored metadata for a writer that saves all of it again.
pub(crate) fn load_to_write(path: &Path) -> std::io::Result<ImageMetadata> {
    let mut metadata = match read_stored(path)? {
        Some((metadata, _)) => metadata,
        None => {
            refuse_returned_sidecar(path)?;
            ImageMetadata::default()
        }
    };
    note_photo(path, &mut metadata);
    Ok(metadata)
}

/// What the editor opens. Its autosave writes over the file, so it has to be sure as well.
pub(crate) fn load_to_edit(source: &Path, path: &Path) -> std::io::Result<ImageMetadata> {
    let Some(stored) = read_stored(path)? else {
        refuse_unless_first(source, path)?;
        return Ok(ImageMetadata::default());
    };
    Ok(healed(path, stored))
}

/// What a photo's first `.rrdata` starts from. Listing a photo without one records its `.xmp`
/// as merged, so a first `.rrdata` that leaves out the values recorded there reads as "the user
/// cleared them", and the next sync erases them from the `.xmp` too (#866).
fn first_sidecar(path: &Path) -> std::io::Result<ImageMetadata> {
    let source = rapidroom_source_path(path);
    if let Some(source) = &source {
        refuse_unless_first(source, path)?;
    }
    match source {
        Some(source) if crate::metadata::xmp::updates_xmp() => {
            crate::metadata::xmp::try_load_shown(&source, path, false)
        }
        _ => Ok(ImageMetadata::default()),
    }
}

/// The first `.rrdata` for a copy of a photo that has none itself, if its `.xmp` holds values.
pub(crate) fn xmp_only_metadata(path: &Path) -> std::io::Result<Option<ImageMetadata>> {
    if try_has_sidecar(path)? {
        return Ok(None);
    }
    Ok(first_sidecar(path)
        .ok()
        .filter(|metadata| metadata.meta != Default::default()))
}

/// Never replaces a sidecar that already exists: those are edits the user made, and they stay.
pub(crate) fn write_new_sidecar(destination: &Path, contents: &[u8]) -> std::io::Result<()> {
    let _guard = lock_sidecar(destination)?;
    if destination.try_exists()? {
        return Err(std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            "the new file already has edits; keeping them",
        ));
    }
    write_sidecar_locked(destination, contents)
}

/// Gives a copy of a photo without a `.rrdata` the values of the photo's `.xmp`.
pub(crate) fn copy_xmp_only_values(source: &Path, destination: &Path) -> std::io::Result<()> {
    match xmp_only_metadata(source)? {
        Some(metadata) => write_new_sidecar(destination, &serde_json::to_vec_pretty(&metadata)?),
        None => Ok(()),
    }
}

/// The metadata a writer changes, for a caller that holds the sidecar lock: the stored one, or
/// `first_sidecar`. Every writer that can create a `.rrdata` starts from this or from
/// `sidecar_document`.
fn metadata_to_update(path: &Path) -> std::io::Result<ImageMetadata> {
    let mut metadata = match read_stored(path)? {
        Some((metadata, _)) => metadata,
        None => first_sidecar(path)?,
    };
    note_photo(path, &mut metadata);
    Ok(metadata)
}

fn note_photo(path: &Path, metadata: &mut ImageMetadata) {
    if let Some(photo) = rapidroom_source_path(path) {
        rapidroom_edit_of::note(&photo, metadata);
    }
}

/// What `From<StoredMetadata>` does for sidecars from before version 2: those edits keep the lens
/// framing they were made with, also when a writer puts them back into a newer file.
pub(crate) fn keep_old_lens_scale(document: &mut Value) {
    let Some(fields) = document.as_object_mut() else {
        return;
    };
    let version = fields.get("version").and_then(Value::as_u64).unwrap_or(0);
    if version < u64::from(crate::metadata::sidecar::SIDECAR_VERSION) {
        if let Some(adjustments) = fields.get_mut("adjustments") {
            crate::adjustments::lens_correction::keep_lens_scale(adjustments);
        }
        fields.insert(
            "version".into(),
            crate::metadata::sidecar::SIDECAR_VERSION.into(),
        );
    }
}

/// Whether the file still has the version from before the new lens framing.
pub(crate) fn is_before_lens_scale(path: &Path) -> std::io::Result<bool> {
    let document =
        read_stored_bytes(path)?.and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok());
    Ok(document.is_some_and(|document| {
        let version = document["version"].as_u64().unwrap_or(0);
        version < u64::from(crate::metadata::sidecar::SIDECAR_VERSION)
    }))
}

/// `metadata_to_update` for writers that change single fields of the stored JSON.
pub fn sidecar_document(path: &Path) -> std::io::Result<Value> {
    let mut document = match read_stored_bytes(path)? {
        Some(bytes) => serde_json::from_slice(&bytes)?,
        None => serde_json::to_value(first_sidecar(path)?)?,
    };
    keep_old_lens_scale(&mut document);
    if let Some(photo) = rapidroom_source_path(path) {
        rapidroom_edit_of::note_document(&photo, &mut document);
    }
    Ok(document)
}

fn warn_unreadable(path: &Path, reason: &str) {
    log::warn!(
        "Sidecar {} cannot be read ({reason}); it will not be overwritten",
        path.display()
    );
}

/// Called by every sidecar writer while it holds the sidecar lock.
pub fn refuse_unreadable_overwrite(path: &Path) -> std::io::Result<()> {
    let Some(bytes) = read_stored_bytes(path)? else {
        return Ok(());
    };
    if std::str::from_utf8(&bytes).is_ok_and(|text| parse_sidecar_metadata(text).is_some()) {
        return Ok(());
    }
    warn_unreadable(path, "write-time validation");
    Err(unreadable_edits(path))
}

fn unreadable_edits(path: &Path) -> std::io::Error {
    std::io::Error::new(
        std::io::ErrorKind::InvalidData,
        format!(
            "The edits in {} could not be read, so they were not overwritten. Fix or move the file and try again.",
            path.display()
        ),
    )
}

/// Parse a sidecar the way the editor does. Older or hand-written files may lack
/// the bookkeeping fields (`version`, `rating`) that the next save fills in.
/// `None` means the bytes are not a usable sidecar.
pub fn parse_sidecar_metadata(content: &str) -> Option<ImageMetadata> {
    let mut value: serde_json::Value = serde_json::from_str(content).ok()?;
    let object = value.as_object_mut()?;
    object.entry("version").or_insert(serde_json::json!(1));
    object.entry("rating").or_insert(serde_json::json!(0));
    let mut metadata: ImageMetadata = serde_json::from_value(value).ok()?;
    adopt_rapidready_color_label(&mut metadata);
    Some(metadata)
}

/// RapidReady writes `.rrdata` directly. It keeps its colour label in a top-level `color` field,
/// and prefixes every other tag with `user:`, so our `color:<name>` tag comes back as
/// `user:color:<name>`. Read both as the label, with the top-level field (the newer write) first,
/// then `color:<name>`, then `user:color:<name>`, and leave one `color:<name>` tag and no
/// top-level field. The file changes on the next save, not on read.
pub(crate) fn adopt_rapidready_color_label(metadata: &mut ImageMetadata) {
    const NATIVE: &str = "color:";
    const PREFIXED: &str = "user:color:";
    let label_in = |tag: &str, prefix: &str| {
        let name = tag.trim().strip_prefix(prefix)?.trim();
        (!name.is_empty()).then(|| name.to_string())
    };

    let top_level = match metadata.extra.get("color") {
        Some(Value::String(name)) => Some(name.trim().to_string()),
        _ => None,
    };
    let tags = metadata.legacy_tags().unwrap_or_default();
    let has_prefixed = tags.iter().any(|tag| label_in(tag, PREFIXED).is_some());
    if top_level.is_none() && !has_prefixed {
        return;
    }

    let label = top_level
        .filter(|name| !name.is_empty())
        .or_else(|| tags.iter().find_map(|tag| label_in(tag, NATIVE)))
        .or_else(|| tags.iter().find_map(|tag| label_in(tag, PREFIXED)));
    let is_label_tag =
        |tag: &String| label_in(tag, NATIVE).is_some() || label_in(tag, PREFIXED).is_some();
    let first = tags.iter().position(is_label_tag).unwrap_or(0);
    let mut rebuilt: Vec<String> = tags.iter().filter(|t| !is_label_tag(t)).cloned().collect();
    if let Some(label) = label {
        rebuilt.insert(first.min(rebuilt.len()), format!("{NATIVE}{label}"));
    }
    if matches!(metadata.extra.get("color"), Some(Value::String(_))) {
        metadata.extra.remove("color");
    }
    metadata.set_legacy_tags(rebuilt);
}

/// What a `.rrdata` holds, and whether reading it changed something worth saving. `None` when there
/// is none yet, an error when the file can't be read now or is damaged.
pub(crate) fn read_stored(path: &Path) -> std::io::Result<Option<(ImageMetadata, bool)>> {
    let Some(bytes) = read_stored_bytes(path)? else {
        return Ok(None);
    };
    let Some(mut metadata) = std::str::from_utf8(&bytes)
        .ok()
        .and_then(parse_sidecar_metadata)
    else {
        warn_unreadable(path, "not UTF-8, or invalid or mistyped fields");
        return Err(unreadable_edits(path));
    };
    let mut healed = false;
    for value in metadata.exif.iter_mut().flat_map(HashMap::values_mut) {
        if value.len() > 500 {
            *value = truncate_large_exif(value);
            healed = true;
        }
    }
    healed |= remove_legacy_rating(&mut metadata);
    Ok(Some((metadata, healed)))
}

/// Like `load_sidecar`, but with an error when there are edits that can't be read. For everything
/// that saves, exports or sends what it read.
pub(crate) fn try_load_sidecar(sidecar_path: &Path) -> std::io::Result<ImageMetadata> {
    // Each sidecar is atomically replaced; readers see a complete old or new
    // document and need not serialize a whole folder behind metadata writes.
    Ok(
        read_stored(sidecar_path)?.map_or_else(ImageMetadata::default, |stored| {
            healed(sidecar_path, stored)
        }),
    )
}

fn healed(sidecar_path: &Path, (metadata, healed): (ImageMetadata, bool)) -> ImageMetadata {
    // Reload under the shared write guard before persisting normalization:
    // a read snapshot must not overwrite a concurrent edit.
    if healed && update_sidecar_file(sidecar_path, |_| {}).is_ok() {
        log::info!(
            "Auto-healed bloated sidecar for: {}",
            sidecar_path.display()
        );
    }
    metadata
}

fn or_defaults(sidecar_path: &Path, read: std::io::Result<ImageMetadata>) -> ImageMetadata {
    read.unwrap_or_else(|error| {
        log::warn!("Showing defaults for {}: {error}", sidecar_path.display());
        ImageMetadata::default()
    })
}

/// Only to show or compare values: edits that can't be read are defaults here (#1193).
pub fn load_sidecar(sidecar_path: &Path) -> ImageMetadata {
    or_defaults(sidecar_path, try_load_sidecar(sidecar_path))
}

/// `load_sidecar` that never writes, so it is safe inside a sidecar transaction too. A writer
/// starts from `metadata_to_update` or `sidecar_document` instead.
pub fn load_sidecar_unlocked(sidecar_path: &Path) -> ImageMetadata {
    or_defaults(
        sidecar_path,
        crate::metadata::sidecar::try_load(sidecar_path),
    )
}

/// Seed only an unedited image; existing sidecar framing stays in the original
/// full DefaultCrop coordinate system. Reading does not write a sidecar.
pub fn load_sidecar_with_camera_crop(sidecar_path: &Path, source_path: &Path) -> ImageMetadata {
    with_camera_crop(load_sidecar(sidecar_path), source_path)
}

pub fn with_camera_crop(mut meta: ImageMetadata, source_path: &Path) -> ImageMetadata {
    if meta.adjustments.is_null() {
        // With the crop alone the edit is no longer empty, and whoever asks for the other start
        // values later leaves them out (#1180).
        let start = crate::render::adjustment_utils::default_adjustments(source_path);
        if start.get("crop").is_some_and(|crop| !crop.is_null()) {
            meta.adjustments = start;
        }
    }
    meta
}

pub fn load_sidecar_with_exif(sidecar_path: &Path, source_path: &Path) -> ImageMetadata {
    with_exif(load_sidecar(sidecar_path), source_path)
}

pub(crate) fn with_exif(meta: ImageMetadata, source_path: &Path) -> ImageMetadata {
    let mut meta = with_camera_crop(meta, source_path);
    if meta.exif.is_none() {
        if let Some(cached_exif) = read_rrexif_sidecar(source_path) {
            meta.exif = Some(cached_exif);
        } else {
            let source_path_str = source_path.to_string_lossy();
            let extracted_exif = if let Ok(file) =
                crate::decode::rapidroom_image_loader::RawFile::open_or_read(source_path)
            {
                crate::metadata::sidecar::read_exif_data_from_file(&source_path_str, &file, false)
            } else {
                std::collections::HashMap::new()
            };

            if !extracted_exif.is_empty() {
                meta.exif = Some(extracted_exif);
            }
        }
    }

    meta
}

fn rapidroom_source_path(sidecar_path: &Path) -> Option<PathBuf> {
    let name = sidecar_path.file_name()?.to_str()?;
    let (source, _) = crate::library::sidecars::parse_sidecar_name(name)?;
    Some(sidecar_path.with_file_name(source))
}

pub fn note_rapidroom_sidecar_written(sidecar_path: &Path, metadata: &ImageMetadata) {
    let Some(source) = rapidroom_source_path(sidecar_path) else {
        return;
    };
    crate::catalog::index::note_sidecar_written(&source, sidecar_path, metadata);
    crate::catalog::lrbridge::record_change(&[source]);
}

pub fn note_rapidroom_sidecar_removed(sidecar_path: &Path) {
    let Some(source) = rapidroom_source_path(sidecar_path) else {
        return;
    };
    crate::catalog::index::note_sidecar_removed(&source, sidecar_path);
    crate::catalog::lrbridge::record_change(&[source]);
}

/// RapidRoom's locked, atomic sidecar updater.
/// RapidRoom never deletes a sidecar that holds only defaults: RapidRoom sidecars also carry
/// explicit unrated/unflagged choices, framing, denoise and stack membership.
pub fn update_sidecar_file(
    sidecar_path: &Path,
    update: impl FnOnce(&mut ImageMetadata),
) -> Result<ImageMetadata, String> {
    update_sidecar_file_with(sidecar_path, update, |_| ()).map(|(metadata, ())| metadata)
}

fn update_sidecar_file_inner<R>(
    sidecar_path: &Path,
    edit_styles: StyleRecordEdit,
    update: impl FnOnce(&mut ImageMetadata),
    after_write: impl FnOnce(&ImageMetadata) -> R,
) -> Result<(ImageMetadata, R), String> {
    let _guard = lock_sidecar(sidecar_path).map_err(|e| e.to_string())?;
    let failed = |error: std::io::Error| {
        format!(
            "Failed to save metadata to {}: {error}",
            sidecar_path.display()
        )
    };
    let mut noted =
        crate::library::rapidroom_batch_undo::note_write(sidecar_path).map_err(failed)?;
    let mut metadata = metadata_to_update(sidecar_path).map_err(failed)?;
    let before = metadata.meta.clone();
    update(&mut metadata);
    crate::metadata::xmp::mark_cleared(&before, &mut metadata.meta);
    let bytes =
        metadata_bytes_with_style_record(sidecar_path, &metadata, edit_styles).map_err(failed)?;
    file_ops::write_file_atomic_unmerged(sidecar_path, &bytes).map_err(failed)?;
    noted.wrote(&bytes);
    note_rapidroom_sidecar_written(sidecar_path, &metadata);
    let after = after_write(&metadata);
    Ok((metadata, after))
}

/// `update_sidecar_file`, then `after_write` while the sidecar lock is still held
/// (the History companion is written there, after the authoritative sidecar).
pub fn update_sidecar_file_with<R>(
    sidecar_path: &Path,
    update: impl FnOnce(&mut ImageMetadata),
    after_write: impl FnOnce(&ImageMetadata) -> R,
) -> Result<(ImageMetadata, R), String> {
    update_sidecar_file_inner(sidecar_path, &|_, _| None, update, after_write)
}

/// Like `update_sidecar_file_with`, but edits `appliedPreset` in the same locked sidecar
/// transaction (used by library reset so an error cannot be swallowed and an older reset
/// cannot later clear a newer Style).
pub fn update_sidecar_file_and_styles_with<R>(
    sidecar_path: &Path,
    edit_styles: impl Fn(&Value, &ImageMetadata) -> Option<Value>,
    update: impl FnOnce(&mut ImageMetadata),
    after_write: impl FnOnce(&ImageMetadata) -> R,
) -> Result<(ImageMetadata, R), String> {
    update_sidecar_file_inner(sidecar_path, &edit_styles, update, after_write)
}

/// The body of `sidecar::update_primary_metadata`: a locked, owned-field-preserving update.
pub fn update_primary_sidecar(
    primary: &Path,
    create: bool,
    update: impl FnOnce(&mut ImageMetadata),
) -> std::io::Result<bool> {
    if !create && !primary.exists() {
        return Ok(false);
    }
    let _guard = lock_sidecar(primary)?;
    if !create && !primary.exists() {
        return Ok(false);
    }
    let mut metadata = metadata_to_update(primary)?;
    update(&mut metadata);
    let bytes = metadata_bytes_preserving_owned(primary, &metadata)?;
    file_ops::write_file_atomic_unmerged(primary, &bytes)?;
    Ok(true)
}

/// The tail of `sidecar::persist_exif_if_missing`: fill a missing EXIF block in an existing
/// primary sidecar under the write lock, else cache it in the `.rrexif` sidecar.
pub fn persist_missing_exif(source_path: &Path, exif_map: HashMap<String, String>) {
    let primary = crate::metadata::sidecar::get_primary_sidecar_path(source_path);
    if has_sidecar(&primary) {
        let Ok(_guard) = lock_sidecar(&primary) else {
            return;
        };
        let mut metadata = match read_stored(&primary) {
            Ok(Some((mut metadata, _))) => {
                rapidroom_edit_of::note(source_path, &mut metadata);
                metadata
            }
            Ok(None) => {
                save_exif_to_rrcache(source_path, exif_map);
                return;
            }
            Err(error) => {
                log::warn!("No camera data saved in {}: {error}", primary.display());
                return;
            }
        };
        if metadata.exif.is_none() {
            metadata.exif = Some(exif_map);
            metadata.exif_stamp = crate::metadata::exif_cache::get_file_stamp(source_path);
            if let Ok(bytes) = metadata_bytes_preserving_owned(&primary, &metadata) {
                let _ = file_ops::write_file_atomic_unmerged(&primary, &bytes);
            }
        }
    } else {
        save_exif_to_rrcache(source_path, exif_map);
    }
}

#[cfg(test)]
mod card_mode_tests {
    use super::*;
    use crate::library::file_ops::card_mode_test_support::{CardMode, folders, snapshot};
    use crate::metadata::sidecar::update_primary_metadata;

    fn bloated_sidecar() -> String {
        format!(
            r#"{{"version":1,"rating":0,"adjustments":{{}},"exif":{{"MakerNote":"{}"}}}}"#,
            "x".repeat(2000)
        )
    }

    #[test]
    fn sidecar_auto_heal_refuses_the_card() {
        let f = folders();
        let card_sidecar = f.dcim.join("IMG_0001.jpg.rrdata");
        let library_sidecar = f.library.join("IMG_0001.jpg.rrdata");
        fs::write(&card_sidecar, bloated_sidecar()).unwrap();
        fs::write(&library_sidecar, bloated_sidecar()).unwrap();
        {
            let _mode = CardMode::on(&f.card);
            let before = snapshot(&f.card);
            let meta = load_sidecar(&card_sidecar);
            assert!(meta.exif.unwrap()["MakerNote"].len() < 500);
            assert_eq!(snapshot(&f.card), before);
        }
        let _mode = CardMode::off();
        load_sidecar(&library_sidecar);
        assert!(fs::read_to_string(&library_sidecar).unwrap().len() < 1000);
    }

    fn save_exif(image_path: &Path, metadata: &ImageMetadata) -> std::io::Result<bool> {
        update_primary_metadata(image_path, true, |current| {
            current.exif = metadata.exif.clone()
        })
    }

    #[test]
    fn exif_sidecar_save_refuses_the_card() {
        let f = folders();
        let metadata = ImageMetadata {
            exif: Some(HashMap::from([("Make".to_string(), "Canon".to_string())])),
            ..Default::default()
        };
        {
            let _mode = CardMode::on(&f.card);
            let before = snapshot(&f.card);
            assert!(save_exif(&f.dcim.join("IMG_0001.jpg"), &metadata).is_err());
            assert!(save_exif(&f.dcim.join("IMG_0002.jpg"), &metadata).is_err());
            assert_eq!(snapshot(&f.card), before);
        }
        let _mode = CardMode::off();
        save_exif(&f.library.join("IMG_0001.jpg"), &metadata).unwrap();
        assert!(
            fs::read_to_string(f.library.join("IMG_0001.jpg.rrdata"))
                .unwrap()
                .contains("Canon")
        );
    }
}

#[cfg(test)]
mod export_framing_sidecar_transactions {
    use super::*;
    use crate::library::sidecars::parse_virtual_path;
    use serde_json::json;

    #[test]
    fn framing_and_stale_edit_saves_preserve_each_others_owned_fields() {
        let dir = tempfile::tempdir().unwrap();
        let raw = dir.path().join("photo.jpg");
        let (_, primary) = parse_virtual_path(raw.to_str().unwrap());
        let (_, copy) = parse_virtual_path(&format!("{}?vc=1", raw.display()));
        let original = json!({"version":1,"adjustments":{"exposure":0,"crop":{"x":12,"y":8,"width":400,"height":300}},"rating":4,"flag":"pick","tags":["trip"],"unknown":{"preserve":true}});
        file_ops::write_file_atomic(&primary, &serde_json::to_vec(&original).unwrap()).unwrap();
        file_ops::write_file_atomic(&copy, &serde_json::to_vec(&original).unwrap()).unwrap();
        let mut old_editor_snapshot = original.clone();
        update_export_framing(&primary, |_| {
            Ok(json!({"instagram":{"version":1,"frame":{"x":0.2}}}))
        })
        .unwrap();
        let after_frame: Value = serde_json::from_slice(&fs::read(&primary).unwrap()).unwrap();
        let mut without_frame = after_frame.clone();
        without_frame
            .as_object_mut()
            .unwrap()
            .remove("exportFraming");
        let mut upgraded = original.clone();
        upgraded["version"] = json!(crate::metadata::sidecar::SIDECAR_VERSION);
        assert_eq!(without_frame, upgraded);
        old_editor_snapshot["adjustments"]["exposure"] = json!(1.2);
        // This save began before the framing transaction and finishes afterward.
        file_ops::write_file_atomic(&primary, &serde_json::to_vec(&old_editor_snapshot).unwrap())
            .unwrap();
        let saved: Value = serde_json::from_slice(&fs::read(&primary).unwrap()).unwrap();
        assert_eq!(saved["adjustments"], old_editor_snapshot["adjustments"]);
        assert_eq!(saved["exportFraming"], after_frame["exportFraming"]);
        assert_eq!(
            serde_json::from_slice::<Value>(&fs::read(&copy).unwrap()).unwrap(),
            original
        );
        update_export_framing(&primary, |_| {
            Ok(json!({"instagram":{"version":1,"frame":{"x":0.3}}}))
        })
        .unwrap();
        let saved: Value = serde_json::from_slice(&fs::read(&primary).unwrap()).unwrap();
        assert_eq!(saved["adjustments"], old_editor_snapshot["adjustments"]);
        assert_eq!(saved["rating"], original["rating"]);
        assert_eq!(saved["unknown"], original["unknown"]);
    }

    #[test]
    fn framing_refuses_to_replace_unreadable_metadata() {
        let dir = tempfile::tempdir().unwrap();
        let sidecar = dir.path().join("photo.jpg.rrdata");
        fs::write(&sidecar, b"{ broken sidecar").unwrap();
        assert!(update_export_framing(&sidecar, |_| Ok(json!({"instagram":null}))).is_err());
        assert_eq!(fs::read(sidecar).unwrap(), b"{ broken sidecar");
    }
}

#[cfg(test)]
mod unreadable_sidecar_tests {
    use super::*;
    use crate::library::sidecars::parse_virtual_path;

    fn photo(dir: &Path) -> (PathBuf, PathBuf) {
        let source = dir.join("photo.jpg");
        fs::write(&source, b"not a real image").unwrap();
        let (_, sidecar) = parse_virtual_path(source.to_str().unwrap());
        (source, sidecar)
    }

    /// #1180: the crop came alone, so the estimated export size left out the other start values.
    #[test]
    fn a_raw_cropped_in_the_camera_comes_with_all_its_start_values() {
        use crate::decode::raw_processing::CAMERA_CROP;
        let raw = Path::new("a.ARW");
        let load = || with_camera_crop(ImageMetadata::default(), raw).adjustments;
        crate::adjustments::develop_defaults::with_factory_settings(|| {
            assert!(load().is_null(), "no crop: still without edits");
            CAMERA_CROP.set(Some(crate::render::geometry::Crop {
                x: 392.0,
                y: 0.0,
                width: 6224.0,
                height: 4672.0,
            }));
            let (loaded, start) = (
                load(),
                crate::render::adjustment_utils::default_adjustments(raw),
            );
            CAMERA_CROP.set(None);
            assert_eq!(loaded["crop"]["width"], 6224.0);
            assert_eq!(loaded["cameraMatch"], true);
            assert_eq!(loaded, start);
        });
    }

    #[test]
    fn legacy_sidecar_without_version_or_rating_keeps_its_recipe_through_open_and_exif_refresh() {
        let dir = tempfile::tempdir().unwrap();
        let (source, sidecar) = photo(dir.path());
        fs::write(
            &sidecar,
            r#"{"adjustments":{"exposure":0.4,"contrast":12},"unknown":{"keep":true}}"#,
        )
        .unwrap();
        let before = fs::read(&sidecar).unwrap();
        let opened = load_sidecar_with_exif(&sidecar, &source);
        assert_eq!(opened.adjustments["exposure"], 0.4);
        assert_eq!(fs::read(&sidecar).unwrap(), before, "opening never writes");
        let exif = std::collections::HashMap::from([("Make".to_string(), "SONY".to_string())]);
        update_sidecar_file(&sidecar, |metadata| metadata.exif = Some(exif.clone())).unwrap();
        let saved: Value = serde_json::from_slice(&fs::read(&sidecar).unwrap()).unwrap();
        assert_eq!(saved["adjustments"]["exposure"], 0.4);
        assert_eq!(saved["adjustments"]["contrast"], 12);
        assert_eq!(saved["exif"]["Make"], "SONY");
        assert_eq!(saved["version"], crate::metadata::sidecar::SIDECAR_VERSION);
        assert_eq!(saved["rating"], 0);
        assert_eq!(saved["unknown"], serde_json::json!({"keep":true}));
    }

    #[test]
    fn write_before_first_read_preserves_unreadable_sidecars() {
        let dir = tempfile::tempdir().unwrap();
        for (index, bytes) in [
            br#"{"adjustments":{"exposure":1},"exif":{"Make":5}}"#.as_slice(),
            br#"{"adjustments": {"exposure": 1}, "#.as_slice(),
            b"[1,2,3]".as_slice(),
            &[0xff, 0xfe, 0x7b],
        ]
        .into_iter()
        .enumerate()
        {
            let sidecar = dir.path().join(format!("unopened-{index}.jpg.rrdata"));
            fs::write(&sidecar, bytes).unwrap();
            assert!(set_sidecar_flag_for_test(&sidecar).is_err());
            assert_eq!(fs::read(&sidecar).unwrap(), bytes);
        }
    }

    #[test]
    fn unreadable_sidecar_is_never_overwritten_until_its_bytes_change() {
        let dir = tempfile::tempdir().unwrap();
        let (source, sidecar) = photo(dir.path());
        for bytes in [
            br#"{"adjustments":{"exposure":1},"exif":{"Make":5}}"#.as_slice(),
            br#"{ "adjustments": {"exposure": 1}, "#.as_slice(),
            b"[1,2,3]".as_slice(),
            &[0xff, 0xfe, 0x7b],
        ] {
            fs::write(&sidecar, bytes).unwrap();
            let loaded = load_sidecar_with_exif(&sidecar, &source);
            assert!(loaded.adjustments.is_null(), "reads fall back to defaults");
            assert!(update_sidecar_file(&sidecar, |m| m.rating = 3).is_err());
            assert!(set_sidecar_flag_for_test(&sidecar).is_err());
            assert_eq!(fs::read(&sidecar).unwrap(), bytes, "original bytes kept");
            fs::write(
                &sidecar,
                r#"{"version":1,"rating":0,"adjustments":{"exposure":2}}"#,
            )
            .unwrap();
            assert!(update_sidecar_file(&sidecar, |m| m.rating = 3).is_ok());
            assert_eq!(load_sidecar(&sidecar).rating, 3);
        }
    }

    fn set_sidecar_flag_for_test(sidecar: &Path) -> std::io::Result<()> {
        let _guard = lock_sidecar(sidecar)?;
        file_ops::write_file_atomic_unmerged(sidecar, b"{}")
    }

    #[test]
    fn a_blank_sidecar_is_ordinary_defaults_and_stays_writable() {
        let dir = tempfile::tempdir().unwrap();
        let (_, sidecar) = photo(dir.path());
        fs::write(&sidecar, "  \n").unwrap();
        assert!(load_sidecar(&sidecar).adjustments.is_null());
        assert!(update_sidecar_file(&sidecar, |m| m.rating = 2).is_ok());
    }
}

#[cfg(test)]
mod poisoned_write_lock {
    use super::*;

    #[test]
    fn a_panicking_update_does_not_disable_later_sidecar_writes() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("photo.jpg"), b"photo").unwrap();
        let sidecar = dir.path().join("photo.jpg.rrdata");
        let panicked = std::thread::spawn({
            let sidecar = sidecar.clone();
            move || update_sidecar_file(&sidecar, |_| panic!("update closure panicked"))
        })
        .join();
        assert!(panicked.is_err());
        assert!(write_lock_of(&sidecar).is_poisoned());

        let saved = update_sidecar_file(&sidecar, |metadata| metadata.rating = 3).unwrap();
        assert_eq!(saved.rating, 3);
    }
}

/// Sidecars as RapidReady (`on370/rapidready` @ 013c5bfc, `write_sidecar_rrdata` in
/// `rapidready-core/src/culling.rs`) leaves them. It patches the existing file in place, so
/// RapidRoom's own fields stay. It rewrites `rating`, `flag`, `tags` and `color`, prefixes every
/// tag that lacks `user:`/`ai:` with `user:`, and never writes `rating_is_explicit`.
#[cfg(test)]
mod rapidready_color_label_tests {
    use super::*;

    // RapidRoom wrote `color:green` and `user:trip`. RapidReady read them back as the plain tags
    // `color:green` and `trip` (it strips `user:`), then saved with the label turned into a tag.
    const SAVED_OUR_LABEL: &str = r#"{
  "version": 1,
  "rating": 4,
  "rating_is_explicit": true,
  "adjustments": {"exposure": 0.7},
  "flag": null,
  "tags": ["user:color:green", "user:trip"]
}"#;

    // The user set the label inside RapidReady: its own `color` field, with the pick flag.
    const LABELLED_IN_RAPIDREADY: &str = r#"{
  "version": 1,
  "rating": 0,
  "adjustments": null,
  "flag": "pick",
  "tags": ["user:trip"],
  "color": "blue"
}"#;

    // RapidRoom's `color:red` tag survived as `user:color:red`, then the user chose green in RapidReady.
    const RELABELLED_IN_RAPIDREADY: &str = r#"{
  "version": 1,
  "rating": 2,
  "adjustments": null,
  "flag": null,
  "tags": ["user:color:red", "user:trip", "ai:dog"],
  "color": "green"
}"#;

    fn saved_after_rating(sidecar: &Path) -> Value {
        update_sidecar_file(sidecar, |m| m.rating = 5).unwrap();
        serde_json::from_slice(&fs::read(sidecar).unwrap()).unwrap()
    }

    fn tags(metadata: &ImageMetadata) -> Vec<String> {
        metadata.legacy_tags().unwrap_or_default()
    }

    #[test]
    fn prefixed_label_tag_is_read_as_the_label_and_fixed_on_the_next_save() {
        let dir = tempfile::tempdir().unwrap();
        let sidecar = dir.path().join("DSC00001.ARW.rrdata");
        fs::write(&sidecar, SAVED_OUR_LABEL).unwrap();

        let loaded = load_sidecar(&sidecar);
        assert_eq!(tags(&loaded), ["color:green", "user:trip"]);
        assert_eq!(
            fs::read_to_string(&sidecar).unwrap(),
            SAVED_OUR_LABEL,
            "reading never writes"
        );

        let saved = saved_after_rating(&sidecar);
        assert_eq!(
            saved["tags"],
            serde_json::json!(["color:green", "user:trip"])
        );
        assert_eq!(saved["adjustments"]["exposure"], 0.7);
        assert_eq!(saved["rating_is_explicit"], true);
    }

    #[test]
    fn top_level_color_field_is_read_as_the_label_and_moved_into_the_tags_on_the_next_save() {
        let dir = tempfile::tempdir().unwrap();
        let sidecar = dir.path().join("DSC00002.ARW.rrdata");
        fs::write(&sidecar, LABELLED_IN_RAPIDREADY).unwrap();

        let loaded = load_sidecar(&sidecar);
        assert_eq!(tags(&loaded), ["color:blue", "user:trip"]);
        assert_eq!(loaded.flag, Some(ImageFlag::Pick));
        assert!(!loaded.extra.contains_key("color"));

        let saved = saved_after_rating(&sidecar);
        assert_eq!(
            saved["tags"],
            serde_json::json!(["color:blue", "user:trip"])
        );
        assert!(saved.get("color").is_none(), "{saved}");
        assert_eq!(saved["flag"], "pick");
    }

    #[test]
    fn rapidreadys_own_label_wins_over_an_older_label_tag() {
        let dir = tempfile::tempdir().unwrap();
        let sidecar = dir.path().join("DSC00003.ARW.rrdata");
        fs::write(&sidecar, RELABELLED_IN_RAPIDREADY).unwrap();

        let loaded = load_sidecar(&sidecar);
        assert_eq!(tags(&loaded), ["color:green", "user:trip", "ai:dog"]);

        let saved = saved_after_rating(&sidecar);
        assert_eq!(
            saved["tags"],
            serde_json::json!(["color:green", "user:trip", "ai:dog"])
        );
        assert!(saved.get("color").is_none());
    }

    #[test]
    fn changing_the_label_in_rapidroom_is_not_undone_by_a_leftover_color_field() {
        let dir = tempfile::tempdir().unwrap();
        let sidecar = dir.path().join("DSC00004.ARW.rrdata");
        fs::write(&sidecar, LABELLED_IN_RAPIDREADY).unwrap();

        update_sidecar_file(&sidecar, |m| {
            m.label = Some("red".into());
        })
        .unwrap();

        assert_eq!(tags(&load_sidecar(&sidecar)), ["color:red", "user:trip"]);
    }

    #[test]
    fn native_label_tags_and_unrelated_color_fields_are_left_alone() {
        let plain = parse_sidecar_metadata(
            r#"{"version":1,"rating":1,"adjustments":null,"tags":["user:trip","color:red"]}"#,
        )
        .unwrap();
        assert_eq!(tags(&plain), ["color:red", "user:trip"]);

        let odd = parse_sidecar_metadata(
            r#"{"version":1,"rating":1,"adjustments":null,"color":{"space":"p3"},"tags":null}"#,
        )
        .unwrap();
        assert_eq!(odd.extra["color"], serde_json::json!({"space": "p3"}));
        assert!(odd.legacy_tags().is_none());
    }

    #[test]
    fn an_empty_or_cleared_color_field_does_not_invent_a_label() {
        let empty = parse_sidecar_metadata(
            r#"{"version":1,"rating":0,"adjustments":null,"color":"","tags":["user:trip"]}"#,
        )
        .unwrap();
        assert_eq!(tags(&empty), ["user:trip"]);
        assert!(!empty.extra.contains_key("color"));
    }
}

#[cfg(test)]
#[path = "rapidroom_sidecar_read_error_tests.rs"]
mod read_error_tests;
