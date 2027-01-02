//! Where an import keeps its copy of a catalog while it reads it (#1251): in the app's own cache
//! folder. `/tmp` is in memory on many systems, and catalogs of several GB are common.

use std::ffi::OsStr;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use tauri::Manager;

const FOLDER: &str = "catalog-copies";
const COPY_PREFIX: &str = "copy-";
const FILE_PREFIX: &str = "source";
/// Every copy holds a shared lock on it, so another RapidRoom does not take the copy for a leftover.
const LOCK: &str = "in-use";
/// Stays free, for the edits saved meanwhile.
const TO_SPARE: u64 = 200_000_000;

/// The folder goes when this is dropped, and only then the lock.
#[derive(Debug)]
pub(crate) struct CatalogCopy {
    dir: tempfile::TempDir,
    _in_use: Option<File>,
}

fn folder() -> PathBuf {
    crate::catalog::app()
        .and_then(|app| app.path().app_cache_dir().ok())
        .unwrap_or_else(std::env::temp_dir)
        .join(FOLDER)
}

/// Copies `source` and its files with one of the `suffixes`, as far as they exist.
pub(crate) fn copy(sources: &[&Path], suffixes: &[&str]) -> Result<CatalogCopy, String> {
    copy_to(&folder(), sources, suffixes, free_space)
}

fn copy_to(
    folder: &Path,
    sources: &[&Path],
    suffixes: &[&str],
    free_space: impl Fn(&Path) -> Option<u64>,
) -> Result<CatalogCopy, String> {
    let no_folder = |e| format!("Could not create a folder in {}: {}", folder.display(), e);
    fs::create_dir_all(folder).map_err(no_folder)?;
    let in_use = open_lock(folder, true)
        .and_then(|file| file.lock_shared().map(|()| file))
        .inspect_err(|e| log::warn!("Could not lock {}: {}", folder.display(), e))
        .ok();
    let mut files = Vec::new();
    for (index, source) in sources.iter().enumerate() {
        let name = copy_name(index, source);
        files.push((source.to_path_buf(), name.clone()));
        for suffix in suffixes {
            let beside = super::sibling_with_suffix(source, suffix);
            if beside.is_file() {
                files.push((beside, format!("{name}{suffix}")));
            }
        }
    }
    let needed = files
        .iter()
        .filter_map(|(source, _)| fs::metadata(source).ok())
        .map(|meta| meta.len())
        .sum::<u64>()
        + TO_SPARE;
    if let Some(free) = free_space(folder).filter(|free| *free < needed) {
        return Err(format!(
            "No space left for a copy of {}. The import needs {} free in {}, and only {} are free.",
            sources[0].display(),
            size_text(needed, f64::ceil),
            folder.display(),
            size_text(free, f64::floor),
        ));
    }
    let dir = tempfile::Builder::new()
        .prefix(COPY_PREFIX)
        .tempdir_in(folder)
        .map_err(no_folder)?;
    for (source, name) in files {
        fs::copy(&source, dir.path().join(name))
            .map_err(|e| format!("Could not copy {}: {}", source.display(), e))?;
    }
    Ok(CatalogCopy {
        dir,
        _in_use: in_use,
    })
}

/// On NFS a shared lock needs a file open for reading, and an exclusive one a file open for writing.
fn open_lock(folder: &Path, create: bool) -> std::io::Result<File> {
    File::options()
        .read(true)
        .write(true)
        .create(create)
        .truncate(false)
        .open(folder.join(LOCK))
}

fn copy_name(index: usize, source: &Path) -> String {
    let extension = source.extension().and_then(OsStr::to_str).unwrap_or("db");
    format!("{FILE_PREFIX}{index}.{extension}")
}

impl CatalogCopy {
    pub(crate) fn file(&self, index: usize, source: &Path) -> PathBuf {
        self.dir.path().join(copy_name(index, source))
    }
}

fn size_text(bytes: u64, round: fn(f64) -> f64) -> String {
    format!("{:.1} GB", round(bytes as f64 / 1e8) / 10.0)
}

#[cfg(unix)]
fn free_space(folder: &Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(folder.as_os_str().as_bytes()).ok()?;
    let mut stats = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: the path ends in a zero and `stats` is only read after success.
    let stats = unsafe {
        if libc::statvfs(path.as_ptr(), stats.as_mut_ptr()) != 0 {
            return None;
        }
        stats.assume_init()
    };
    // The widths of these fields depend on the system.
    #[allow(clippy::unnecessary_cast)]
    Some((stats.f_bavail as u64).saturating_mul(stats.f_frsize as u64))
}

#[cfg(windows)]
fn free_space(folder: &Path) -> Option<u64> {
    use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    use windows::core::HSTRING;
    let mut free = 0u64;
    // SAFETY: `free` outlives the call.
    unsafe { GetDiskFreeSpaceExW(&HSTRING::from(folder), Some(&mut free), None, None) }.ok()?;
    Some(free)
}

/// Removes what an import left behind when the app ended in the middle of it.
pub(super) fn remove_leftovers() {
    remove_leftovers_in(&folder());
}

fn remove_leftovers_in(folder: &Path) {
    let Ok(lock) = open_lock(folder, false) else {
        return;
    };
    if lock.try_lock().is_err() {
        return;
    }
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        let is_copy = entry.file_type().is_ok_and(|kind| kind.is_dir())
            && starts_with(&entry.file_name(), COPY_PREFIX);
        if is_copy && let Err(e) = remove_copy(&entry.path()) {
            log::warn!("Could not remove {}: {}", entry.path().display(), e);
        }
    }
    let _ = lock.unlock();
}

/// Anything the import did not put there stays, and with it the folder.
fn remove_copy(copy: &Path) -> std::io::Result<()> {
    for entry in fs::read_dir(copy)?.flatten() {
        if entry.file_type()?.is_file() && starts_with(&entry.file_name(), FILE_PREFIX) {
            fs::remove_file(entry.path())?;
        }
    }
    fs::remove_dir(copy)
}

fn starts_with(name: &OsStr, prefix: &str) -> bool {
    name.to_string_lossy().starts_with(prefix)
}

#[cfg(test)]
#[path = "rapidroom_catalog_copy_tests.rs"]
mod tests;
