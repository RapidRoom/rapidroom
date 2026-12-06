use crate::decode::formats::is_video_project_file;
use crate::library::albums::{add_to_album, sync_album_path_changes};
use crate::library::batch_rename::{RenameOptions, RenameOutcome, RenamePreview, UndoInfo};
use crate::library::sidecars::{is_virtual_copy_id, parse_sidecar_name, parse_virtual_path};
#[cfg(target_os = "android")]
use crate::platform::android::*;
use anyhow::Result;
use memmap2::{Mmap, MmapOptions};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::io::Write;
use std::path::{Path, PathBuf};
#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
use std::process::Command;
use std::{fmt, fs};
use tauri::{AppHandle, Emitter, Manager};
use tempfile::NamedTempFile;

use crate::library::rapidroom_delete::{self, DeleteOutcome};
use crate::library::rapidroom_file_ops;
use crate::library::rapidroom_file_ops::card_read_only_io_error;

#[cfg(test)]
pub(crate) use rapidroom_file_ops::card_mode_test_support;
pub(crate) use rapidroom_file_ops::copied_sidecar_without_stack;
pub use rapidroom_file_ops::{
    CARD_READ_ONLY_ERROR, ensure_card_tree_writable, ensure_card_writable,
    ensure_card_writable_for_paths, generate_filename_from_template, is_card_read_only_path,
};

#[tauri::command]
pub fn set_card_browse_root(path: Option<String>) -> Result<(), String> {
    rapidroom_file_ops::set_card_browse_root(path)
}

#[tauri::command]
pub fn preview_rename_files(
    paths: Vec<String>,
    name_template: String,
    options: Option<RenameOptions>,
) -> Result<RenamePreview, String> {
    rapidroom_file_ops::preview_rename_files(paths, name_template, options)
}

#[tauri::command]
pub fn rename_files(
    paths: Vec<String>,
    name_template: String,
    options: Option<RenameOptions>,
    app_handle: AppHandle,
) -> Result<RenameOutcome, String> {
    rapidroom_file_ops::rename_files(paths, name_template, options, app_handle)
}

#[tauri::command]
pub fn get_last_rename(app_handle: AppHandle) -> Option<UndoInfo> {
    rapidroom_file_ops::get_last_rename(app_handle)
}

#[tauri::command]
pub fn undo_last_rename(app_handle: AppHandle) -> Result<RenameOutcome, String> {
    rapidroom_file_ops::undo_last_rename(app_handle)
}

#[tauri::command]
pub async fn save_temp_file(bytes: Vec<u8>) -> Result<String, String> {
    let mut temp_file = NamedTempFile::new().map_err(|e| e.to_string())?;
    temp_file.write_all(&bytes).map_err(|e| e.to_string())?;
    let (_file, path) = temp_file.keep().map_err(|e| e.to_string())?;
    Ok(path.to_string_lossy().to_string())
}

#[derive(Debug)]
pub enum ReadFileError {
    Io(std::io::Error),
    Locked,
    Empty,
    NotFound,
    Invalid,
}

impl fmt::Display for ReadFileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ReadFileError::Io(err) => write!(f, "IO error: {}", err),
            ReadFileError::Locked => write!(f, "File is locked"),
            ReadFileError::Empty => write!(f, "File is empty"),
            ReadFileError::NotFound => write!(f, "File not found"),
            ReadFileError::Invalid => write!(f, "Invalid file"),
        }
    }
}

#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct ImportSettings {
    pub filename_template: String,
    pub organize_by_date: bool,
    pub date_folder_format: String,
    pub delete_after_import: bool,
}

#[cfg(target_os = "macos")]
pub fn is_cloud_placeholder(path: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    const SF_DATALESS: u32 = 0x4000_0000;

    if crate::integrations::immich::is_placeholder(path) {
        return true;
    }

    let c_path = match std::ffi::CString::new(path.as_os_str().as_bytes()) {
        Ok(p) => p,
        Err(_) => return false,
    };
    let mut stat_buf: libc::stat = unsafe { std::mem::zeroed() };
    let ret = unsafe { libc::lstat(c_path.as_ptr(), &mut stat_buf) };
    ret == 0 && (stat_buf.st_flags & SF_DATALESS) != 0
}

#[cfg(not(target_os = "macos"))]
pub fn is_cloud_placeholder(path: &Path) -> bool {
    crate::integrations::immich::is_placeholder(path)
}

/// Header parsers jump around a file. Without this hint the kernel reads ahead
/// of each small read, and on a network share later reads of other parts of
/// the file trigger read-ahead of megabytes of raw data.
pub fn advise_random_access(file: &fs::File) {
    #[cfg(target_os = "linux")]
    unsafe {
        use std::os::fd::AsRawFd;
        libc::posix_fadvise(file.as_raw_fd(), 0, 0, libc::POSIX_FADV_RANDOM);
    }
    #[cfg(not(target_os = "linux"))]
    let _ = file;
}

/// True when `path`'s folder is on a network share. Remembered per folder,
/// since the check resolves the path and reads the mount table.
pub fn on_network_share(path: &Path) -> bool {
    use std::collections::HashMap;
    use std::sync::{LazyLock, Mutex, PoisonError};
    static FOLDERS: LazyLock<Mutex<HashMap<PathBuf, bool>>> = LazyLock::new(Default::default);
    let Some(folder) = path.parent() else {
        return false;
    };
    let cached = FOLDERS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(folder)
        .copied();
    cached.unwrap_or_else(|| {
        let network = crate::library::linux_mounts::is_network_path(folder);
        let mut folders = FOLDERS.lock().unwrap_or_else(PoisonError::into_inner);
        if folders.len() >= 256 {
            folders.clear();
        }
        folders.insert(folder.to_path_buf(), network);
        network
    })
}

/// A whole file: mapped on a local disk, or read into memory on a network
/// share, where a mapped page the share fails to deliver (a timeout on a soft
/// mount, a file truncated by another client) kills the app with SIGBUS.
pub enum SourceBytes {
    Mapped(Mmap),
    Read(Vec<u8>),
}

impl std::ops::Deref for SourceBytes {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        match self {
            Self::Mapped(mmap) => mmap,
            Self::Read(bytes) => bytes,
        }
    }
}

impl AsRef<[u8]> for SourceBytes {
    fn as_ref(&self) -> &[u8] {
        self
    }
}

/// The whole file, falling back to a plain read when it cannot be mapped.
pub fn read_source_bytes(path: &Path) -> std::io::Result<SourceBytes> {
    match read_file_mapped(path) {
        Ok(bytes) => Ok(bytes),
        Err(e) => {
            log::warn!("Fallback read for {}: {}", path.display(), e);
            fs::read(path).map(SourceBytes::Read)
        }
    }
}

/// The whole file. Local files are memory-mapped; files on a network share are
/// read into memory, so no caller holds a mapping a share can pull away.
/// Header readers should use `RawFile`, which reads only what they look at.
pub fn read_file_mapped(path: &Path) -> Result<SourceBytes, ReadFileError> {
    if !path.is_file() {
        return Err(ReadFileError::Invalid);
    }
    if !path.exists() {
        return Err(ReadFileError::NotFound);
    }
    if path.metadata().map_err(ReadFileError::Io)?.len() == 0 {
        return Err(ReadFileError::Empty);
    }
    let file = fs::File::open(path).map_err(ReadFileError::Io)?;
    // Filesystems that cannot lock, such as the Flatpak document portal, are mapped unlocked.
    if let Err(fs::TryLockError::WouldBlock) = file.try_lock_shared() {
        return Err(ReadFileError::Locked);
    }
    if on_network_share(path) {
        let len = file.metadata().map_err(ReadFileError::Io)?.len();
        let mut bytes = Vec::with_capacity(usize::try_from(len).unwrap_or(0));
        std::io::Read::read_to_end(&mut &file, &mut bytes).map_err(ReadFileError::Io)?;
        return Ok(SourceBytes::Read(bytes));
    }
    let mmap = unsafe {
        MmapOptions::new()
            .len(file.metadata().map_err(ReadFileError::Io)?.len() as usize)
            .map(&file)
            .map_err(ReadFileError::Io)?
    };
    Ok(SourceBytes::Mapped(mmap))
}

pub fn write_unique_output(
    dir: &Path,
    stem: &str,
    extension: &str,
    contents: &[u8],
) -> std::io::Result<PathBuf> {
    use std::io::Write;

    let mut temporary = new_output_tempfile(dir, ".rr-output-", ".tmp")?;
    temporary.write_all(contents)?;
    sync_file(temporary.as_file())?;
    persist_unique_output(temporary, dir, stem, extension)
}

/// A hidden temporary file in `dir` for a new output; the umask decides its final mode.
pub fn new_output_tempfile(
    dir: &Path,
    prefix: &str,
    suffix: &str,
) -> std::io::Result<tempfile::NamedTempFile> {
    let mut builder = tempfile::Builder::new();
    builder.prefix(prefix).suffix(suffix);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(fs::Permissions::from_mode(0o666));
    }
    builder.tempfile_in(dir)
}

/// Moves `temporary` to the first free `<stem>.<ext>`, `<stem>_1.<ext>`, ... in `dir`. Never
/// replaces a file, and skips a name that already has a `.rrdata` or `.rrexif` sidecar, so a
/// new file never picks up another photo's edits.
pub fn persist_unique_output(
    mut temporary: tempfile::NamedTempFile,
    dir: &Path,
    stem: &str,
    extension: &str,
) -> std::io::Result<PathBuf> {
    use std::io;

    let mut sidecar_sources = HashSet::new();
    for entry in fs::read_dir(dir)? {
        let name = entry?.file_name();
        if let Some(name) = name.to_str() {
            let name = name.to_lowercase();
            let source = parse_sidecar_name(&name)
                .map(|(source, _)| source)
                .or_else(|| name.strip_suffix(".rrexif"));
            if let Some(source) = source {
                sidecar_sources.insert(source.to_owned());
            }
        }
    }

    let mut counter = 0_u64;
    loop {
        let name = if counter == 0 {
            format!("{stem}.{extension}")
        } else {
            format!("{stem}_{counter}.{extension}")
        };
        let path = dir.join(&name);
        let mut has_sidecar = sidecar_sources.contains(&name.to_lowercase());
        for suffix in [".rrdata", ".rrexif"] {
            if has_sidecar {
                break;
            }
            let mut sidecar = path.as_os_str().to_owned();
            sidecar.push(suffix);
            has_sidecar = Path::new(&sidecar).try_exists()?;
        }
        if !has_sidecar {
            crate::integrations::edit_in::record_app_output(&path);
            match temporary.persist_noclobber(&path) {
                Ok(_) => return Ok(path),
                Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => {
                    temporary = error.file;
                }
                Err(error) if is_exclusive_rename_unsupported(&error.error) => {
                    temporary = error.file;
                    match fs::OpenOptions::new()
                        .write(true)
                        .create_new(true)
                        .open(&path)
                    {
                        Ok(_) => {
                            if let Err(error) = temporary.persist(&path) {
                                let _ = fs::remove_file(&path);
                                return Err(error.error);
                            }
                            return Ok(path);
                        }
                        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                        Err(error) => return Err(error),
                    }
                }
                Err(error) => return Err(error.error),
            }
        }
        counter = counter
            .checked_add(1)
            .ok_or_else(|| io::Error::other("No available output filename"))?;
    }
}

fn is_exclusive_rename_unsupported(error: &std::io::Error) -> bool {
    match error.kind() {
        std::io::ErrorKind::Unsupported | std::io::ErrorKind::PermissionDenied => true,
        #[cfg(unix)]
        _ => matches!(
            error.raw_os_error(),
            Some(code) if code == libc::ENOTSUP || code == libc::EOPNOTSUPP
        ),
        #[cfg(not(unix))]
        _ => false,
    }
}

/// Replaces `path` so that a crash, power loss, or full disk leaves either the
/// previous file or the new one, never a truncated edit. The replacement keeps
/// the existing file's permissions, and a symlink is written through.
/// Refuses any path on a card opened in Card mode.
/// Writes `contents` atomically to `path` using upstream's temp-file + sync + retry
/// core, enforcing RapidRoom's Card-mode, symlink/permission, and `.rrdata` guards.
pub fn write_file_atomic(path: &Path, contents: &[u8]) -> std::io::Result<()> {
    if !path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("rrdata"))
    {
        return write_file_atomic_unmerged(path, contents);
    }
    let _guard = crate::metadata::sidecar::lock_sidecar(path)?;
    crate::metadata::sidecar::write_sidecar_locked(path, contents)
}

// Only call while holding crate::metadata::sidecar::lock_sidecar, or for a non-sidecar target.
pub fn write_file_atomic_unmerged(path: &Path, contents: &[u8]) -> std::io::Result<()> {
    if is_card_read_only_path(path) {
        return Err(card_read_only_io_error());
    }
    if path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("rrdata"))
    {
        crate::metadata::sidecar::refuse_unreadable_overwrite(path)?;
    }
    let target = match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => fs::canonicalize(path)?,
        _ => path.to_path_buf(),
    };
    if is_card_read_only_path(&target) {
        return Err(card_read_only_io_error());
    }
    let dir = target
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut tmp = tempfile::Builder::new()
        .prefix(".rr-")
        .suffix(".tmp")
        .tempfile_in(dir)?;
    tmp.write_all(contents)?;
    match fs::metadata(&target) {
        Ok(existing) => fs::set_permissions(tmp.path(), existing.permissions())?,
        #[cfg(unix)]
        Err(_) => {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(tmp.path(), fs::Permissions::from_mode(0o644))?;
        }
        #[cfg(not(unix))]
        Err(_) => {}
    }
    sync_file(tmp.as_file())?;

    let mut tmp = tmp.into_temp_path();
    let mut attempt = 0;
    loop {
        match tmp.persist(&target) {
            Ok(()) => return Ok(()),
            Err(e) if attempt < 5 && e.error.kind() == std::io::ErrorKind::PermissionDenied => {
                tmp = e.path;
                attempt += 1;
                std::thread::sleep(std::time::Duration::from_millis(20 << attempt));
            }
            Err(e) => return Err(e.error),
        }
    }
}

fn sync_file(file: &fs::File) -> std::io::Result<()> {
    match file.sync_all() {
        #[cfg(unix)]
        Err(e) if is_sync_unsupported(&e) => {
            #[cfg(target_vendor = "apple")]
            {
                use std::os::fd::AsRawFd;
                if unsafe { libc::fsync(file.as_raw_fd()) } != 0 {
                    let e = std::io::Error::last_os_error();
                    if !is_sync_unsupported(&e) {
                        return Err(e);
                    }
                }
            }
            Ok(())
        }
        result => result,
    }
}

#[cfg(unix)]
fn is_sync_unsupported(e: &std::io::Error) -> bool {
    matches!(e.raw_os_error(), Some(code) if code == libc::ENOTSUP || code == libc::EOPNOTSUPP)
}

#[tauri::command]
pub fn duplicate_file(
    path: String,
    target_album_id: Option<String>,
    app_handle: AppHandle,
) -> Result<String, String> {
    let dest_path_str = rapidroom_file_ops::duplicate_file_on_disk_with(&path, Some(&app_handle))?;

    if let Some(album_id) = target_album_id {
        let _ = add_to_album(album_id, vec![dest_path_str.clone()], app_handle);
    }

    Ok(dest_path_str)
}

#[cfg(test)]
pub(crate) fn duplicate_file_on_disk(path: &str) -> Result<String, String> {
    rapidroom_file_ops::duplicate_file_on_disk_with(path, None)
}

pub(crate) fn find_all_associated_files(source_image_path: &Path) -> Result<Vec<PathBuf>, String> {
    associated_files(source_image_path, false, None)
}

/// The files that move or are deleted with a photo. In a RAW+JPEG pair the
/// raw owns `IMG.xmp` (the JPEG uses `IMG.JPG.xmp`), so the JPEG leaves it
/// behind and only the raw takes it along.
pub(crate) fn find_files_owned_by_photo(source_image_path: &Path) -> Result<Vec<PathBuf>, String> {
    associated_files(source_image_path, true, None)
}

/// Like `find_files_owned_by_photo`, for a caller that already listed the photo's folder with
/// `list_files_in`. Looking up many photos of one folder then costs one directory read, not one each.
pub(crate) fn find_files_owned_by_photo_in(
    source_image_path: &Path,
    folder_files: &[PathBuf],
) -> Result<Vec<PathBuf>, String> {
    associated_files(source_image_path, true, Some(folder_files))
}

/// The regular files directly inside `dir`, including symlinks to files. The entry type comes from
/// the directory listing itself, so only symlinks (and entries whose type the listing lacks) cost a
/// `stat`; on a network share that is one round trip per entry saved.
pub(crate) fn list_files_in(dir: &Path) -> Vec<PathBuf> {
    fs::read_dir(dir)
        .map(|entries| {
            entries
                .filter_map(Result::ok)
                .filter(|entry| match entry.file_type() {
                    Ok(kind) if kind.is_file() => true,
                    Ok(kind) if kind.is_dir() => false,
                    _ => entry.path().is_file(),
                })
                .map(|entry| entry.path())
                .collect()
        })
        .unwrap_or_default()
}

fn associated_files(
    source_image_path: &Path,
    raw_owns_pair_xmp: bool,
    folder_files: Option<&[PathBuf]>,
) -> Result<Vec<PathBuf>, String> {
    let mut associated_files = vec![source_image_path.to_path_buf()];
    if is_video_project_file(source_image_path) {
        return Ok(associated_files);
    }

    let mut rrexif_name = source_image_path
        .file_name()
        .unwrap_or_default()
        .to_os_string();
    rrexif_name.push(".rrexif");
    let rrexif_path = source_image_path.with_file_name(rrexif_name);

    if rrexif_path.exists() {
        associated_files.push(rrexif_path);
    }

    let parent_dir = source_image_path
        .parent()
        .ok_or("Could not determine parent directory")?;
    let source_os_filename = source_image_path
        .file_name()
        .ok_or("Could not get source filename")?;
    let source_filename = source_os_filename.to_string_lossy();
    let source_stem = source_image_path.file_stem();

    let mut stem_xmps = Vec::new();
    let mut raw_pair_member = false;
    let listed;
    let folder_files = match folder_files {
        Some(files) => files,
        None => {
            listed = list_files_in(parent_dir);
            &listed
        }
    };
    for entry_path in folder_files.iter().cloned() {
        let entry_os_filename = entry_path.file_name().unwrap_or_default().to_os_string();
        let entry_filename = entry_os_filename.to_string_lossy();

        // `<name>.rrdata` or `<name>.<virtual copy id>.rrdata`, never another
        // image's edits such as `IMG.CR2.jpg.rrdata`.
        let is_sidecar = entry_filename
            .strip_prefix(&*source_filename)
            .and_then(|rest| {
                rest.strip_suffix(".rrdata")
                    .or_else(|| rest.strip_suffix(".rrhistory"))
            })
            .is_some_and(|rest| {
                rest.is_empty() || rest.strip_prefix('.').is_some_and(is_virtual_copy_id)
            });
        // `<stem>.xmp`/`.XMP` or `<name>.xmp`/`.XMP` sidecars.
        let is_xmp = crate::metadata::xmp::is_xmp_sidecar_path(&entry_path)
            && (entry_path.file_stem() == Some(source_os_filename)
                || (source_stem.is_some() && entry_path.file_stem() == source_stem));
        if raw_owns_pair_xmp
            && entry_path != source_image_path
            && source_stem.is_some()
            && entry_path.file_stem() == source_stem
            && crate::decode::formats::is_raw_file(&entry_path)
        {
            raw_pair_member = true;
        }
        if is_xmp && entry_path.file_stem() != Some(source_os_filename) {
            stem_xmps.push(entry_path);
        } else if is_sidecar || is_xmp {
            associated_files.push(entry_path);
        }
    }
    let source_is_pair_jpeg = raw_pair_member
        && source_stem != Some(source_os_filename)
        && !crate::decode::formats::is_raw_file(source_image_path);
    if !source_is_pair_jpeg {
        associated_files.extend(stem_xmps);
    }

    Ok(associated_files)
}

#[tauri::command]
pub async fn copy_files(
    source_paths: Vec<String>,
    destination_folder: String,
    app_handle: AppHandle,
) -> Result<crate::library::file_transfer::TransferSummary, String> {
    // Immich placeholders are downloaded before they are copied (upstream).
    let sources: HashSet<PathBuf> = source_paths
        .iter()
        .map(|p| parse_virtual_path(p).0)
        .collect();
    for source in &sources {
        crate::integrations::immich::ensure_local(&app_handle, source).await?;
    }
    let app = app_handle.clone();
    tauri::async_runtime::spawn_blocking(move || {
        rapidroom_file_ops::copy_files_with_app(source_paths, destination_folder, Some(&app))
    })
    .await
    .map_err(|e| format!("Task failed: {}", e))?
}

#[cfg(test)]
pub fn copy_files_blocking(
    source_paths: Vec<String>,
    destination_folder: String,
) -> Result<crate::library::file_transfer::TransferSummary, String> {
    rapidroom_file_ops::copy_files_with_app(source_paths, destination_folder, None)
}

#[tauri::command]
pub async fn move_files(
    source_paths: Vec<String>,
    destination_folder: String,
    app_handle: AppHandle,
) -> Result<rapidroom_file_ops::MoveOutcome, String> {
    // Immich placeholders are downloaded before they are moved (upstream).
    let sources: HashSet<PathBuf> = source_paths
        .iter()
        .map(|p| parse_virtual_path(p).0)
        .collect();
    for source in &sources {
        crate::integrations::immich::ensure_local(&app_handle, source).await?;
    }
    let receipts = app_handle
        .path()
        .app_data_dir()
        .map_err(|e| e.to_string())?
        .join("move-receipts");
    tauri::async_runtime::spawn_blocking(move || {
        rapidroom_file_ops::move_files_and_update_references(
            &source_paths,
            &destination_folder,
            &receipts,
            |renames| {
                crate::library::albums::sync_album_path_changes_checked(
                    &app_handle,
                    Some(renames),
                    None,
                    None,
                )
            },
        )
    })
    .await
    .map_err(|e| format!("Task failed: {e}"))?
}

#[tauri::command]
pub fn instagram_export_folder(
    folder: Option<String>,
    create: bool,
    app_handle: AppHandle,
) -> Result<String, String> {
    let path = if let Some(folder) = folder.filter(|s| !s.trim().is_empty()) {
        PathBuf::from(folder)
    } else {
        app_handle
            .path()
            .picture_dir()
            .map_err(|e| e.to_string())?
            .join("Instagram")
            .join(chrono::Local::now().format("%Y-%m-%d").to_string())
    };
    if !path.is_absolute() {
        return Err("Export folder must be an absolute path".into());
    }
    if create {
        ensure_card_writable(&path)?;
        fs::create_dir_all(&path).map_err(|e| format!("Could not create export folder: {e}"))?;
    }
    Ok(path.to_string_lossy().into_owned())
}

#[tauri::command]
pub fn open_export_folder(path: String) -> Result<(), String> {
    let path = Path::new(&path);
    if !path.is_dir() {
        return Err("Export folder no longer exists".into());
    }
    #[cfg(target_os = "linux")]
    let mut command = Command::new("xdg-open");
    #[cfg(target_os = "macos")]
    let mut command = Command::new("open");
    #[cfg(target_os = "windows")]
    let mut command = Command::new("explorer");
    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    {
        command.arg(path).spawn().map_err(|e| e.to_string())?;
        Ok(())
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        Err("Opening an export folder is unavailable on this platform".into())
    }
}

#[tauri::command]
pub fn show_in_finder(path: String) -> Result<(), String> {
    let (source_path, _) = parse_virtual_path(&path);

    #[cfg(target_os = "windows")]
    {
        let source_path_str = source_path.to_string_lossy().to_string();
        Command::new("explorer")
            .args(["/select,", &source_path_str])
            .spawn()
            .map_err(|e| e.to_string())?;
    }

    #[cfg(target_os = "macos")]
    {
        let source_path_str = source_path.to_string_lossy().to_string();
        Command::new("open")
            .args(["-R", &source_path_str])
            .spawn()
            .map_err(|e| e.to_string())?;
    }

    #[cfg(target_os = "linux")]
    {
        if let Some(parent) = source_path.parent() {
            Command::new("xdg-open")
                .arg(parent)
                .spawn()
                .map_err(|e| e.to_string())?;
        } else {
            return Err("Could not get parent directory".into());
        }
    }

    #[cfg(target_os = "android")]
    {
        let _ = source_path;
        Err("Show in File Manager is not natively supported via CLI on Android.".into())
    }

    #[cfg(target_os = "ios")]
    {
        let _ = source_path;
        Err("Show in File Manager is not supported on iOS.".into())
    }

    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    {
        Ok(())
    }
}

/// Trashes the planned files and syncs albums for what actually went. Files the trash refused stay
/// on disk; the frontend asks before calling `delete_files_permanently` for them.
fn trash_planned_files(
    app_handle: &AppHandle,
    files: Vec<PathBuf>,
    deletions: HashSet<String>,
) -> Result<DeleteOutcome, String> {
    if files.is_empty() {
        return Ok(DeleteOutcome::default());
    }
    let outcome =
        rapidroom_delete::trash_files(&files, &deletions, &rapidroom_delete::system_trash);
    let unfinished: HashSet<&String> = outcome.unfinished_requests.iter().collect();
    let finished: HashSet<String> = deletions
        .iter()
        .filter(|path| !unfinished.contains(path))
        .cloned()
        .collect();
    sync_album_path_changes(app_handle, None, Some(&finished), None);
    Ok(outcome)
}

#[tauri::command]
pub fn delete_files_from_disk(
    paths: Vec<String>,
    app_handle: AppHandle,
) -> Result<DeleteOutcome, String> {
    let paths = crate::integrations::immich::trash_remote(&app_handle, paths, false)?;
    let (files, deletions) = rapidroom_file_ops::plan_file_deletions(paths)?;
    trash_planned_files(&app_handle, files, deletions)
}

#[tauri::command]
pub fn delete_files_with_associated(
    paths: Vec<String>,
    app_handle: AppHandle,
) -> Result<DeleteOutcome, String> {
    let paths = crate::integrations::immich::trash_remote(&app_handle, paths, true)?;
    let (files, deletions) = rapidroom_file_ops::plan_associated_deletions(&paths)?;
    trash_planned_files(&app_handle, files, deletions)
}

/// Permanent delete for the files the trash refused, after the user said yes.
/// `requests` are the paths from `unfinished_requests`; their albums are synced afterwards.
#[tauri::command]
pub fn delete_files_permanently(
    files: Vec<String>,
    requests: Vec<String>,
    app_handle: AppHandle,
) -> Result<(), String> {
    let files: Vec<PathBuf> = files.into_iter().map(PathBuf::from).collect();
    for file in &files {
        if !rapidroom_delete::is_plain_absolute(file) {
            return Err(format!("Not a file path: {}", file.display()));
        }
        ensure_card_writable(file)?;
    }
    let failed = rapidroom_delete::delete_permanently(&files);
    let failed_paths: Vec<PathBuf> = failed.iter().map(|(path, _)| path.clone()).collect();
    let requests: HashSet<String> = requests.into_iter().collect();
    let unfinished: HashSet<String> =
        rapidroom_delete::unfinished_requests(&requests, &failed_paths)
            .into_iter()
            .collect();
    let finished: HashSet<String> = requests.difference(&unfinished).cloned().collect();
    sync_album_path_changes(&app_handle, None, Some(&finished), None);
    match failed.first() {
        None => Ok(()),
        Some((path, error)) => Err(format!(
            "Could not delete {} item(s); first: {}: {error}",
            failed.len(),
            path.display()
        )),
    }
}

/// Which of these paths are on a network share (the delete dialog says so before deleting).
#[tauri::command(async)]
pub fn paths_on_network_share(paths: Vec<String>) -> bool {
    let mut checked = HashSet::new();
    paths.iter().any(|path| {
        let physical = parse_virtual_path(path).0;
        let dir = physical.parent().unwrap_or(&physical).to_path_buf();
        checked.insert(dir.clone()) && crate::library::linux_mounts::is_network_path(&dir)
    })
}

#[tauri::command]
pub async fn import_files(
    source_paths: Vec<String>,
    destination_folder: String,
    settings: ImportSettings,
    app_handle: AppHandle,
) -> Result<(), String> {
    rapidroom_file_ops::ensure_import_writable(
        &source_paths,
        &destination_folder,
        settings.delete_after_import,
    )?;
    let total_files = source_paths.len();
    let _ = app_handle.emit("import-start", serde_json::json!({ "total": total_files }));

    tauri::async_runtime::spawn_blocking(move || {
        let mut summary = crate::library::file_transfer::TransferSummary::default();
        let index = crate::library::import_index::ImportIndex::for_app(&app_handle)
            .inspect_err(|e| log::warn!("Import index unavailable: {e}"))
            .ok();

        // Resolve every destination first so the batch can be planned as a whole: a RAW+JPEG
        // pair keeps one suffix and two card folders never fight over a name.
        let mut resolved = Vec::with_capacity(total_files);
        for (i, source_path_str) in source_paths.iter().enumerate() {
            #[cfg(target_os = "android")]
            if crate::platform::android::is_android_content_uri(source_path_str) {
                resolved.push(None);
                continue;
            }
            resolved.push(Some(rapidroom_file_ops::resolve_import_destination(
                source_path_str,
                i,
                total_files,
                &destination_folder,
                &settings,
            )));
        }
        let wanted: Vec<_> = resolved
            .iter()
            .flatten()
            .flatten()
            .map(|(source, dest, _)| (source.clone(), dest.clone()))
            .collect();
        let mut planned = match crate::library::import_plan::plan_destinations(&wanted) {
            Ok(plan) => plan.into_iter(),
            Err(e) => {
                log::warn!("Import planning failed, falling back to per-file names: {e}");
                wanted
                    .into_iter()
                    .map(|(_, dest)| dest)
                    .collect::<Vec<_>>()
                    .into_iter()
            }
        };

        for (i, (source_path_str, resolved)) in source_paths.iter().zip(resolved).enumerate() {
            let _ = app_handle.emit(
                "import-progress",
                serde_json::json!({ "current": i, "total": total_files, "path": source_path_str }),
            );

            let import_result = match resolved {
                None => rapidroom_file_ops::import_source(
                    source_path_str,
                    i,
                    total_files,
                    &destination_folder,
                    &settings,
                ),
                Some(Err(e)) => Err(e),
                Some(Ok((source, _, capture))) => {
                    let dest = planned.next().expect("one planned destination per source");
                    rapidroom_file_ops::import_to(
                        &source,
                        &dest,
                        capture,
                        &settings,
                        index.as_ref(),
                    )
                }
            };

            if let Err(e) = import_result {
                eprintln!("Failed to import {}: {}", source_path_str, e);
                let _ = app_handle.emit("import-error", e.clone());
                summary.record(Err(e));
            } else {
                summary.record(import_result);
            }
        }

        let _ = app_handle.emit(
            "import-progress",
            serde_json::json!({ "current": total_files, "total": total_files, "path": "" }),
        );
        let _ = app_handle.emit("import-complete", &summary);
    });

    Ok(())
}

#[cfg(test)]
mod atomic_write_tests {
    use super::write_file_atomic;
    use std::fs;

    fn leftover_temp_files(dir: &std::path::Path) -> usize {
        fs::read_dir(dir)
            .unwrap()
            .filter(|entry| {
                entry
                    .as_ref()
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".rr-")
            })
            .count()
    }

    #[test]
    fn replaces_contents_and_keeps_permissions() {
        let dir = tempfile::tempdir().unwrap();
        let sidecar = dir.path().join("photo.cr3.rrdata");
        write_file_atomic(&sidecar, b"{\"rating\":1}").unwrap();
        assert_eq!(fs::read_to_string(&sidecar).unwrap(), "{\"rating\":1}");

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&sidecar).unwrap().permissions().mode() & 0o777,
                0o644
            );
            fs::set_permissions(&sidecar, fs::Permissions::from_mode(0o664)).unwrap();
        }
        write_file_atomic(&sidecar, b"{\"rating\":5}").unwrap();
        assert_eq!(fs::read_to_string(&sidecar).unwrap(), "{\"rating\":5}");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&sidecar).unwrap().permissions().mode() & 0o777,
                0o664
            );
        }
        assert_eq!(leftover_temp_files(dir.path()), 0);
    }

    #[cfg(unix)]
    #[test]
    fn writes_through_a_symlinked_sidecar() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("shared.rrdata");
        let link = dir.path().join("photo.cr3.rrdata");
        fs::write(&target, r#"{"rating":1}"#).unwrap();
        std::os::unix::fs::symlink(&target, &link).unwrap();

        write_file_atomic(&link, br#"{"rating":2}"#).unwrap();
        assert!(
            fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(fs::read_to_string(&target).unwrap(), r#"{"rating":2}"#);
    }

    #[test]
    fn failed_replace_keeps_the_existing_entry() {
        let dir = tempfile::tempdir().unwrap();
        // A directory cannot be replaced by a file, so the final rename fails.
        let occupied = dir.path().join("photo.cr3.rrdata");
        fs::create_dir(&occupied).unwrap();
        fs::write(occupied.join("keep"), "kept").unwrap();

        assert!(write_file_atomic(&occupied, b"new").is_err());
        assert_eq!(fs::read_to_string(occupied.join("keep")).unwrap(), "kept");
        assert_eq!(leftover_temp_files(dir.path()), 0);
    }
}
