//! Immich exports that were rendered but could not be uploaded. They stay in
//! `immich-exports/<batch>/` of the app cache so the user can recover them.
//!
//! Each kept export is written to a record (`immich-exports-kept.json` in the
//! cache) with its file identity and the time it was kept. The storage panel
//! shows the size of the recorded exports and can clear them, and the startup
//! sweep removes those kept more than 30 days ago. Only recorded files whose
//! identity still matches are removed, through folders opened without
//! following links. Anything else in the folder, such as exports from before
//! the record existed, is left alone.

use serde::{Deserialize, Serialize};
use std::ffi::OsStr;
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tauri::{AppHandle, Manager};

use dir::Dir;

pub(super) const FOLDER: &str = "immich-exports";
const RECORD: &str = "immich-exports-kept.json";
const MAX_AGE: Duration = Duration::from_secs(30 * 24 * 60 * 60);

static RECORD_LOCK: Mutex<()> = Mutex::new(());

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Identity {
    size: u64,
    modified_secs: i64,
    modified_nanos: u32,
    #[serde(default)]
    device: u64,
    #[serde(default)]
    inode: u64,
    #[serde(default)]
    created: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Kept {
    batch: String,
    name: String,
    kept_at: u64,
    identity: Identity,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Record {
    exports: Vec<Kept>,
}

fn exports_dir(cache_dir: &Path) -> PathBuf {
    cache_dir.join(FOLDER)
}

fn lock() -> MutexGuard<'static, ()> {
    RECORD_LOCK.lock().unwrap_or_else(PoisonError::into_inner)
}

fn single_name(name: &str) -> bool {
    let mut components = Path::new(name).components();
    matches!(components.next(), Some(Component::Normal(part)) if part == OsStr::new(name))
        && components.next().is_none()
}

fn load(cache_dir: &Path) -> io::Result<Vec<Kept>> {
    // Starting over only forgets exports; it never removes anything.
    let record: Record = crate::library::rapidroom_own_files::read(&cache_dir.join(RECORD))?;
    Ok(record
        .exports
        .into_iter()
        .filter(|kept| single_name(&kept.batch) && single_name(&kept.name))
        .collect())
}

fn save(cache_dir: &Path, exports: Vec<Kept>) -> io::Result<()> {
    let path = cache_dir.join(RECORD);
    if exports.is_empty() {
        return match fs::remove_file(&path) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        };
    }
    let json = serde_json::to_vec(&Record { exports }).map_err(io::Error::other)?;
    crate::library::file_ops::write_file_atomic(&path, &json)
}

fn seconds(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

/// Records an export that stays in the cache because its upload failed.
pub(super) fn keep(app_handle: &AppHandle, output: &Path) {
    let kept = app_handle
        .path()
        .app_cache_dir()
        .map_err(io::Error::other)
        .and_then(|cache_dir| keep_in(&cache_dir, output, SystemTime::now()));
    if let Err(e) = kept {
        log::warn!(
            "Could not record the kept Immich export {}: {e}",
            output.display()
        );
    }
}

fn keep_in(cache_dir: &Path, output: &Path, now: SystemTime) -> io::Result<()> {
    let root = exports_dir(cache_dir);
    let parts: Vec<_> = match output.strip_prefix(&root) {
        Ok(relative) => relative.components().collect(),
        Err(_) => return Ok(()),
    };
    let [Component::Normal(batch), Component::Normal(name)] = parts[..] else {
        return Ok(());
    };
    let (Some(batch), Some(name)) = (batch.to_str(), name.to_str()) else {
        return Err(io::Error::other("the file name is not valid Unicode"));
    };
    let _guard = lock();
    let not_plain = || io::Error::other("not a regular file in a plain folder");
    let root = Dir::open(&root)?.ok_or_else(not_plain)?;
    let folder = root.child(OsStr::new(batch))?.ok_or_else(not_plain)?;
    let identity = folder.file(OsStr::new(name))?.ok_or_else(not_plain)?;
    let mut exports = load(cache_dir)?;
    exports.retain(|kept| kept.batch != batch || kept.name != name);
    exports.push(Kept {
        batch: batch.to_string(),
        name: name.to_string(),
        kept_at: seconds(now),
        identity,
    });
    save(cache_dir, exports)
}

/// What a sweep over the record found.
#[derive(Debug, Default)]
struct Sweep {
    /// Bytes of recorded exports that are still there and were not removed.
    bytes: u64,
    errors: Vec<String>,
}

/// Goes over the recorded exports of batches that are not running and whose
/// files still match their record. Those `expired` picks are removed, along
/// with batch folders left empty, when `remove` is set. Records of files that
/// are gone or were replaced are dropped; the files themselves are not touched.
fn sweep(
    cache_dir: &Path,
    running: &dyn Fn(&Path) -> bool,
    remove: Option<&dyn Fn(&Kept) -> bool>,
) -> Sweep {
    let mut result = Sweep::default();
    let _guard = lock();
    let mut exports = match load(cache_dir) {
        Ok(exports) => exports,
        Err(e) => {
            result
                .errors
                .push(format!("Could not read the Immich export record: {e}"));
            return result;
        }
    };
    if exports.is_empty() {
        return result;
    }
    let root_path = exports_dir(cache_dir);
    let root = match Dir::open(&root_path) {
        Ok(Some(root)) => root,
        Ok(None) => {
            result.errors.push(format!(
                "{} is not a plain folder, so it is left alone",
                root_path.display()
            ));
            return result;
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            if remove.is_some()
                && let Err(e) = save(cache_dir, Vec::new())
            {
                result
                    .errors
                    .push(format!("Could not update the Immich export record: {e}"));
            }
            return result;
        }
        Err(e) => {
            result
                .errors
                .push(format!("Could not open {}: {e}", root_path.display()));
            return result;
        }
    };

    exports.sort_unstable_by(|a, b| a.batch.cmp(&b.batch));
    let mut retained = Vec::new();
    for entries in exports.chunk_by(|a, b| a.batch == b.batch) {
        let batch = &entries[0].batch;
        let batch_path = root_path.join(batch);
        if running(&batch_path) {
            retained.extend_from_slice(entries);
            continue;
        }
        let folder = match root.child(OsStr::new(batch)) {
            Ok(Some(folder)) => folder,
            Ok(None) => {
                log::warn!(
                    "{} is not a plain folder; forgetting its kept Immich exports",
                    batch_path.display()
                );
                continue;
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => {
                result
                    .errors
                    .push(format!("Could not open {}: {e}", batch_path.display()));
                retained.extend_from_slice(entries);
                continue;
            }
        };
        let mut left = 0;
        for kept in entries {
            let path = batch_path.join(&kept.name);
            let name = OsStr::new(&kept.name);
            match folder.file(name) {
                Ok(Some(identity)) if identity == kept.identity => {}
                Ok(_) => {
                    if remove.is_some() {
                        log::warn!(
                            "{} changed since it was kept; leaving it alone",
                            path.display()
                        );
                    }
                    continue;
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => {
                    result
                        .errors
                        .push(format!("Could not read {}: {e}", path.display()));
                    retained.push(kept.clone());
                    left += 1;
                    continue;
                }
            }
            if remove.is_some_and(|expired| expired(kept)) {
                match folder.remove_file(name) {
                    Ok(()) => continue,
                    Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                    Err(e) => result
                        .errors
                        .push(format!("Could not remove {}: {e}", path.display())),
                }
            } else {
                result.bytes += kept.identity.size;
            }
            retained.push(kept.clone());
            left += 1;
        }
        drop(folder);
        if remove.is_some() && left == 0 {
            // Fails while the folder holds anything else, which is what we want.
            match root.remove_dir(OsStr::new(batch)) {
                Ok(()) => {}
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::NotFound | io::ErrorKind::DirectoryNotEmpty
                    ) => {}
                Err(e) => result
                    .errors
                    .push(format!("Could not remove {}: {e}", batch_path.display())),
            }
        }
    }
    if remove.is_some()
        && retained.len() != exports.len()
        && let Err(e) = save(cache_dir, retained)
    {
        result
            .errors
            .push(format!("Could not update the Immich export record: {e}"));
    }
    result
}

/// The size of the kept exports that clearing would remove.
pub fn exports_size(cache_dir: &Path) -> u64 {
    let found = sweep(cache_dir, &super::uploads::export_running, None);
    for error in &found.errors {
        log::warn!("Measuring kept Immich exports: {error}");
    }
    found.bytes
}

/// Removes every kept export except those of a batch that is still running.
pub fn clear_exports(cache_dir: &Path) -> Result<(), String> {
    clear_in(cache_dir, &super::uploads::export_running)
}

fn clear_in(cache_dir: &Path, running: &dyn Fn(&Path) -> bool) -> Result<(), String> {
    let found = sweep(cache_dir, running, Some(&|_| true));
    match found.errors.first() {
        Some(first) if found.errors.len() > 1 => {
            Err(format!("{first} (and {} more)", found.errors.len() - 1))
        }
        Some(first) => Err(first.clone()),
        None => Ok(()),
    }
}

fn prune_in(cache_dir: &Path, now: SystemTime, running: &dyn Fn(&Path) -> bool) {
    let now = seconds(now);
    let expired = |kept: &Kept| now.saturating_sub(kept.kept_at) > MAX_AGE.as_secs();
    for error in sweep(cache_dir, running, Some(&expired)).errors {
        log::warn!("Removing old Immich exports: {error}");
    }
}

/// Removes exports kept more than 30 days ago, and the batch folders left empty.
pub(super) fn prune_on_start(app_handle: &AppHandle) {
    match app_handle.path().app_cache_dir() {
        Ok(cache_dir) => {
            tauri::async_runtime::spawn_blocking(move || {
                prune_in(
                    &cache_dir,
                    SystemTime::now(),
                    &super::uploads::export_running,
                );
            });
        }
        Err(e) => log::warn!("Could not locate the Immich exports cache: {e}"),
    }
}

#[tauri::command]
pub async fn clear_immich_exports(app_handle: AppHandle) -> Result<(), String> {
    let cache_dir = app_handle
        .path()
        .app_cache_dir()
        .map_err(|e| e.to_string())?;
    tauri::async_runtime::spawn_blocking(move || clear_exports(&cache_dir))
        .await
        .map_err(|e| e.to_string())?
}

/// Folders opened without following links. On Unix everything below an opened
/// folder goes through its descriptor, so renaming or replacing the path after
/// the check cannot redirect a removal.
#[cfg(unix)]
mod dir {
    use super::Identity;
    use std::ffi::{CString, OsStr};
    use std::fs::OpenOptions;
    use std::io;
    use std::mem::MaybeUninit;
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::OpenOptionsExt;
    use std::path::Path;

    pub(super) struct Dir(OwnedFd);

    fn c_name(name: &OsStr) -> io::Result<CString> {
        CString::new(name.as_bytes()).map_err(io::Error::other)
    }

    /// A link or a non-folder where a folder was expected.
    fn not_plain(error: &io::Error) -> bool {
        matches!(error.raw_os_error(), Some(libc::ELOOP | libc::ENOTDIR))
    }

    fn opened(result: io::Result<OwnedFd>) -> io::Result<Option<Dir>> {
        match result {
            Ok(fd) => Ok(Some(Dir(fd))),
            Err(e) if not_plain(&e) => Ok(None),
            Err(e) => Err(e),
        }
    }

    impl Dir {
        /// `None` when `path` is a link or not a folder.
        pub(super) fn open(path: &Path) -> io::Result<Option<Self>> {
            opened(
                OpenOptions::new()
                    .read(true)
                    .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
                    .open(path)
                    .map(OwnedFd::from),
            )
        }

        /// `None` when `name` is a link or not a folder.
        pub(super) fn child(&self, name: &OsStr) -> io::Result<Option<Self>> {
            let name = c_name(name)?;
            let flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;
            // SAFETY: both the descriptor and the name stay valid for the call.
            let fd = unsafe { libc::openat(self.0.as_raw_fd(), name.as_ptr(), flags) };
            opened(if fd < 0 {
                Err(io::Error::last_os_error())
            } else {
                // SAFETY: `openat` returned a new descriptor that nothing else owns.
                Ok(unsafe { OwnedFd::from_raw_fd(fd) })
            })
        }

        /// The identity of a regular file, or `None` for a link or anything else.
        #[allow(clippy::unnecessary_cast)] // The field types differ between systems.
        pub(super) fn file(&self, name: &OsStr) -> io::Result<Option<Identity>> {
            let name = c_name(name)?;
            let mut stat = MaybeUninit::<libc::stat>::uninit();
            // SAFETY: `stat` is written by a successful call before it is read.
            let result = unsafe {
                libc::fstatat(
                    self.0.as_raw_fd(),
                    name.as_ptr(),
                    stat.as_mut_ptr(),
                    libc::AT_SYMLINK_NOFOLLOW,
                )
            };
            if result != 0 {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: `fstatat` succeeded.
            let stat = unsafe { stat.assume_init() };
            if stat.st_mode & libc::S_IFMT != libc::S_IFREG {
                return Ok(None);
            }
            Ok(Some(Identity {
                size: stat.st_size as u64,
                modified_secs: stat.st_mtime as i64,
                modified_nanos: stat.st_mtime_nsec as u32,
                device: stat.st_dev as u64,
                inode: stat.st_ino as u64,
                created: 0,
            }))
        }

        fn unlink(&self, name: &OsStr, flags: libc::c_int) -> io::Result<()> {
            let name = c_name(name)?;
            // SAFETY: both the descriptor and the name stay valid for the call.
            if unsafe { libc::unlinkat(self.0.as_raw_fd(), name.as_ptr(), flags) } == 0 {
                Ok(())
            } else {
                Err(io::Error::last_os_error())
            }
        }

        pub(super) fn remove_file(&self, name: &OsStr) -> io::Result<()> {
            self.unlink(name, 0)
        }

        /// Removes an empty folder; never removes contents.
        pub(super) fn remove_dir(&self, name: &OsStr) -> io::Result<()> {
            self.unlink(name, libc::AT_REMOVEDIR)
        }
    }
}

/// Folders opened without following reparse points. The open handle does not
/// share delete access, so the folder cannot be renamed or replaced while it
/// is in use, and every name below it is checked again before removal.
#[cfg(windows)]
mod dir {
    use super::Identity;
    use std::ffi::OsStr;
    use std::fs::{self, File, Metadata, OpenOptions};
    use std::io;
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    use std::path::{Path, PathBuf};

    const FILE_SHARE_READ: u32 = 0x1;
    const FILE_SHARE_WRITE: u32 = 0x2;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;

    pub(super) struct Dir {
        path: PathBuf,
        _handle: File,
    }

    fn plain(meta: &Metadata) -> bool {
        meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0
    }

    impl Dir {
        pub(super) fn open(path: &Path) -> io::Result<Option<Self>> {
            let handle = OpenOptions::new()
                .read(true)
                .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
                .open(path)?;
            let meta = handle.metadata()?;
            if !plain(&meta) || !meta.is_dir() {
                return Ok(None);
            }
            Ok(Some(Self {
                path: path.to_path_buf(),
                _handle: handle,
            }))
        }

        pub(super) fn child(&self, name: &OsStr) -> io::Result<Option<Self>> {
            Self::open(&self.path.join(name))
        }

        pub(super) fn file(&self, name: &OsStr) -> io::Result<Option<Identity>> {
            let meta = fs::symlink_metadata(self.path.join(name))?;
            if !plain(&meta) || !meta.is_file() {
                return Ok(None);
            }
            // 100 ns ticks since 1601; only compared, never shown.
            let ticks = meta.last_write_time();
            Ok(Some(Identity {
                size: meta.file_size(),
                modified_secs: (ticks / 10_000_000) as i64,
                modified_nanos: ((ticks % 10_000_000) * 100) as u32,
                device: 0,
                inode: 0,
                created: meta.creation_time(),
            }))
        }

        pub(super) fn remove_file(&self, name: &OsStr) -> io::Result<()> {
            match self.file(name)? {
                Some(_) => fs::remove_file(self.path.join(name)),
                None => Err(io::Error::other("not a regular file")),
            }
        }

        pub(super) fn remove_dir(&self, name: &OsStr) -> io::Result<()> {
            let path = self.path.join(name);
            if !plain(&fs::symlink_metadata(&path)?) {
                return Err(io::Error::other("not a plain folder"));
            }
            fs::remove_dir(path)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: Duration = Duration::from_secs(24 * 60 * 60);

    fn not_running(_: &Path) -> bool {
        false
    }

    /// Writes an export into a batch folder, with the modification time an
    /// export gets from the photo's capture date.
    fn exported(
        cache: &Path,
        batch: &str,
        name: &str,
        bytes: usize,
        mtime_age: Duration,
    ) -> PathBuf {
        let folder = exports_dir(cache).join(batch);
        fs::create_dir_all(&folder).unwrap();
        let path = folder.join(name);
        fs::write(&path, vec![0u8; bytes]).unwrap();
        let modified = SystemTime::now() - mtime_age;
        fs::set_times(&path, fs::FileTimes::new().set_modified(modified)).unwrap();
        path
    }

    fn kept(cache: &Path, batch: &str, name: &str, bytes: usize, kept_ago: Duration) -> PathBuf {
        let path = exported(cache, batch, name, bytes, Duration::ZERO);
        keep_in(cache, &path, SystemTime::now() - kept_ago).unwrap();
        path
    }

    fn size(cache: &Path) -> u64 {
        sweep(cache, &not_running, None).bytes
    }

    #[test]
    fn size_adds_up_the_kept_exports_and_skips_unrecorded_files() {
        let cache = tempfile::tempdir().unwrap();
        assert_eq!(size(cache.path()), 0);
        kept(cache.path(), "a", "one.jpg", 100, Duration::ZERO);
        kept(cache.path(), "a", "two.jpg", 50, Duration::ZERO);
        kept(cache.path(), "b", "three.mp4", 7, Duration::ZERO);
        exported(cache.path(), "b", "legacy.jpg", 1000, Duration::ZERO);
        assert_eq!(size(cache.path()), 157);
        // Keeping the same file again replaces its record.
        keep_in(
            cache.path(),
            &exports_dir(cache.path()).join("a/one.jpg"),
            SystemTime::now(),
        )
        .unwrap();
        assert_eq!(size(cache.path()), 157);
        // Paths outside the exports folder are never recorded.
        let outside = cache.path().join("elsewhere.jpg");
        fs::write(&outside, b"x").unwrap();
        keep_in(cache.path(), &outside, SystemTime::now()).unwrap();
        assert_eq!(load(cache.path()).unwrap().len(), 3);
    }

    #[test]
    fn clearing_keeps_running_batches_and_unrecorded_files() {
        let cache = tempfile::tempdir().unwrap();
        let done = kept(cache.path(), "failed", "one.jpg", 10, DAY);
        let running = kept(cache.path(), "running", "two.jpg", 10, Duration::ZERO);
        let running_folder = running.parent().unwrap().to_path_buf();
        assert_eq!(
            sweep(cache.path(), &|folder| folder == running_folder, None).bytes,
            10
        );
        clear_in(cache.path(), &|folder| folder == running_folder).unwrap();
        assert!(!done.exists());
        assert!(!done.parent().unwrap().exists());
        assert!(running.exists());

        let foreign = exported(cache.path(), "running", "foreign.jpg", 10, Duration::ZERO);
        clear_in(cache.path(), &not_running).unwrap();
        assert!(!running.exists());
        assert!(
            foreign.exists(),
            "an unrecorded file in a batch folder stays"
        );
        assert!(foreign.parent().unwrap().exists());
        assert_eq!(size(cache.path()), 0);
        assert!(!cache.path().join(RECORD).exists());
        // Nothing to clear is fine.
        clear_in(cache.path(), &not_running).unwrap();
        clear_in(&cache.path().join("missing"), &not_running).unwrap();
    }

    #[test]
    fn a_replaced_file_is_not_removed() {
        let cache = tempfile::tempdir().unwrap();
        let path = kept(cache.path(), "batch", "one.jpg", 10, DAY);
        fs::remove_file(&path).unwrap();
        fs::write(&path, b"someone else's photo").unwrap();
        assert_eq!(size(cache.path()), 0);
        clear_in(cache.path(), &not_running).unwrap();
        assert!(path.exists());
        assert!(load(cache.path()).unwrap().is_empty());
    }

    #[test]
    fn exports_kept_more_than_thirty_days_ago_go_and_newer_ones_stay() {
        let cache = tempfile::tempdir().unwrap();
        let old = kept(cache.path(), "mixed", "old.jpg", 10, 31 * DAY);
        let new = kept(cache.path(), "mixed", "new.jpg", 10, 29 * DAY);
        let all_old = kept(cache.path(), "stale", "old.jpg", 10, 90 * DAY);
        let running = kept(cache.path(), "running", "old.jpg", 10, 60 * DAY);
        let running_folder = running.parent().unwrap().to_path_buf();
        prune_in(cache.path(), SystemTime::now(), &|folder| {
            folder == running_folder
        });
        assert!(!old.exists());
        assert!(new.exists());
        assert!(!all_old.exists());
        assert!(!all_old.parent().unwrap().exists());
        assert!(running.exists());
        assert_eq!(load(cache.path()).unwrap().len(), 2);
    }

    #[test]
    fn a_fresh_export_of_an_old_photo_is_not_pruned() {
        let cache = tempfile::tempdir().unwrap();
        let path = exported(cache.path(), "batch", "1998.jpg", 10, 9000 * DAY);
        keep_in(cache.path(), &path, SystemTime::now()).unwrap();
        prune_in(cache.path(), SystemTime::now(), &not_running);
        assert!(path.exists());
        prune_in(cache.path(), SystemTime::now() + 31 * DAY, &not_running);
        assert!(!path.exists());
    }

    #[test]
    fn unrecorded_files_survive_pruning() {
        let cache = tempfile::tempdir().unwrap();
        let legacy = exported(cache.path(), "legacy", "old.jpg", 10, 400 * DAY);
        kept(cache.path(), "legacy", "kept.jpg", 10, 40 * DAY);
        prune_in(cache.path(), SystemTime::now(), &not_running);
        assert!(legacy.exists());
        assert!(!legacy.parent().unwrap().join("kept.jpg").exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_linked_exports_folder_is_left_alone() {
        let cache = tempfile::tempdir().unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        let path = kept(cache.path(), "batch", "one.jpg", 10, 40 * DAY);
        // Move the real folder away and link the exports folder to it.
        let moved = elsewhere.path().join("moved");
        fs::rename(exports_dir(cache.path()), &moved).unwrap();
        std::os::unix::fs::symlink(&moved, exports_dir(cache.path())).unwrap();
        assert!(path.exists());

        assert_eq!(size(cache.path()), 0);
        prune_in(cache.path(), SystemTime::now(), &not_running);
        assert!(clear_in(cache.path(), &not_running).is_err());
        assert!(moved.join("batch/one.jpg").exists());
        // A linked folder is not recorded either.
        assert!(keep_in(cache.path(), &path, SystemTime::now()).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn a_linked_batch_folder_is_left_alone() {
        let cache = tempfile::tempdir().unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        let path = kept(cache.path(), "batch", "one.jpg", 10, 40 * DAY);
        let moved = elsewhere.path().join("photos");
        fs::rename(path.parent().unwrap(), &moved).unwrap();
        std::os::unix::fs::symlink(&moved, path.parent().unwrap()).unwrap();

        assert_eq!(size(cache.path()), 0);
        clear_in(cache.path(), &not_running).unwrap();
        prune_in(cache.path(), SystemTime::now(), &not_running);
        assert!(moved.join("one.jpg").exists());
        assert!(fs::symlink_metadata(path.parent().unwrap()).is_ok());
        assert!(load(cache.path()).unwrap().is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn a_linked_file_is_not_followed() {
        let cache = tempfile::tempdir().unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        let target = elsewhere.path().join("photo.jpg");
        fs::write(&target, b"photo").unwrap();
        let folder = exports_dir(cache.path()).join("batch");
        fs::create_dir_all(&folder).unwrap();
        std::os::unix::fs::symlink(&target, folder.join("photo.jpg")).unwrap();
        assert!(keep_in(cache.path(), &folder.join("photo.jpg"), SystemTime::now()).is_err());
        assert!(load(cache.path()).unwrap().is_empty());
        assert!(target.exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_removal_is_reported_and_keeps_its_record() {
        use std::os::unix::fs::PermissionsExt;
        let cache = tempfile::tempdir().unwrap();
        let path = kept(cache.path(), "batch", "one.jpg", 10, DAY);
        let folder = path.parent().unwrap();
        fs::set_permissions(folder, fs::Permissions::from_mode(0o500)).unwrap();
        // Root can remove files from a read-only folder; nothing to check then.
        let probe = fs::write(folder.join("probe"), b"").is_ok();
        let result = clear_in(cache.path(), &not_running);
        fs::set_permissions(folder, fs::Permissions::from_mode(0o700)).unwrap();
        if probe {
            return;
        }
        let error = result.unwrap_err();
        assert!(error.contains("one.jpg"), "{error}");
        assert!(path.exists());
        assert_eq!(load(cache.path()).unwrap().len(), 1);
        clear_in(cache.path(), &not_running).unwrap();
        assert!(!path.exists());
    }

    #[test]
    fn a_damaged_record_forgets_exports_but_removes_nothing() {
        let cache = tempfile::tempdir().unwrap();
        let path = kept(cache.path(), "batch", "one.jpg", 10, 40 * DAY);
        fs::write(cache.path().join(RECORD), b"{not json").unwrap();
        clear_in(cache.path(), &not_running).unwrap();
        prune_in(cache.path(), SystemTime::now(), &not_running);
        assert!(path.exists());
        fs::write(cache.path().join(RECORD), b"not UTF-8: \xff").unwrap();
        clear_in(cache.path(), &not_running).unwrap();
        assert!(path.exists());
        // The next kept export starts a new record.
        let next = kept(cache.path(), "next", "two.jpg", 10, Duration::ZERO);
        assert_eq!(size(cache.path()), 10);
        clear_in(cache.path(), &not_running).unwrap();
        assert!(!next.exists());
        assert!(path.exists());
    }

    #[test]
    fn publishing_a_record_leaves_a_preexisting_temporary_path_untouched() {
        let cache = tempfile::tempdir().unwrap();
        let previous_temporary = cache.path().join(format!("{RECORD}.tmp"));
        fs::write(&previous_temporary, b"do not overwrite").unwrap();
        kept(cache.path(), "batch", "one.jpg", 10, DAY);
        assert_eq!(fs::read(previous_temporary).unwrap(), b"do not overwrite");
        assert_eq!(size(cache.path()), 10);
    }

    #[test]
    fn record_entries_cannot_name_paths_outside_their_batch() {
        let cache = tempfile::tempdir().unwrap();
        let path = kept(cache.path(), "batch", "one.jpg", 10, 40 * DAY);
        let identity = load(cache.path()).unwrap()[0].identity;
        let outside = cache.path().join("outside.jpg");
        fs::copy(&path, &outside).unwrap();
        let mut forged = load(cache.path()).unwrap();
        for (batch, name) in [("..", "outside.jpg"), ("batch", "../../outside.jpg")] {
            forged.push(Kept {
                batch: batch.into(),
                name: name.into(),
                kept_at: 0,
                identity,
            });
        }
        save(cache.path(), forged).unwrap();
        assert_eq!(load(cache.path()).unwrap().len(), 1);
        clear_in(cache.path(), &not_running).unwrap();
        assert!(outside.exists());
        assert!(!path.exists());
    }

    // #1433
    #[test]
    fn a_damaged_record_is_set_aside() {
        let cache = tempfile::tempdir().unwrap();
        fs::write(cache.path().join(RECORD), b"{not json").unwrap();
        kept(cache.path(), "batch", "one.jpg", 10, DAY);
        let notices = crate::library::rapidroom_own_files::take_notices_in(cache.path());
        let copy = notices[0].copy.as_ref().unwrap();
        assert_eq!(fs::read(copy).unwrap(), b"{not json");
        assert_eq!(load(cache.path()).unwrap().len(), 1);
    }
}
