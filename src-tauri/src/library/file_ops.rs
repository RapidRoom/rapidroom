use crate::decode::formats::is_video_project_file;
use crate::library::albums::{add_to_album, sync_album_path_changes};
use crate::library::batch_rename::{RenameOptions, RenameOutcome, RenamePreview, UndoInfo};
use crate::library::sidecars::{is_virtual_copy_id, parse_sidecar_name, parse_virtual_path};
#[cfg(target_os = "android")]
use crate::platform::android::*;
use anyhow::Result;
use memmap2::{Mmap, MmapOptions};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};
#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
use std::process::Command;
use std::{fmt, fs};
use tauri::{AppHandle, Emitter, Manager};
use tempfile::NamedTempFile;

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

pub fn read_file_mapped(path: &Path) -> Result<Mmap, ReadFileError> {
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
    let mmap = unsafe {
        MmapOptions::new()
            .len(file.metadata().map_err(ReadFileError::Io)?.len() as usize)
            .map(&file)
            .map_err(ReadFileError::Io)?
    };
    Ok(mmap)
}

pub fn write_unique_output(
    dir: &Path,
    stem: &str,
    extension: &str,
    contents: &[u8],
) -> std::io::Result<PathBuf> {
    use std::io::{self, Write};

    let mut builder = tempfile::Builder::new();
    builder.prefix(".rr-output-").suffix(".tmp");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(fs::Permissions::from_mode(0o666));
    }
    let mut temporary = builder.tempfile_in(dir)?;
    temporary.write_all(contents)?;
    sync_file(temporary.as_file())?;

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
pub fn write_file_atomically(
    path: impl AsRef<Path>,
    contents: impl AsRef<[u8]>,
) -> std::io::Result<()> {
    let path = path.as_ref();
    if !path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("rrdata"))
    {
        return write_file_atomically_with_backend(
            path,
            contents.as_ref(),
            &mut TempfileAtomicWriteBackend,
        );
    }
    let _guard = crate::metadata::sidecar::lock_sidecar(path)?;
    crate::metadata::sidecar::write_sidecar_locked(path, contents)
}

// Only call while holding crate::metadata::sidecar::lock_sidecar, or for a non-sidecar target.
pub fn write_file_atomically_unmerged(
    path: impl AsRef<Path>,
    contents: impl AsRef<[u8]>,
) -> std::io::Result<()> {
    write_file_atomically_with_backend(
        path.as_ref(),
        contents.as_ref(),
        &mut TempfileAtomicWriteBackend,
    )
}

trait AtomicWriteTemp: std::io::Write {
    fn path(&self) -> &Path;
    fn sync_all(&mut self) -> std::io::Result<()>;
    fn persist(self, target: &Path) -> std::io::Result<()>
    where
        Self: Sized;
}

trait AtomicWriteBackend {
    type Temp: AtomicWriteTemp;

    fn create_temp(&mut self, parent: &Path) -> std::io::Result<Self::Temp>;
}

struct TempfileAtomicWriteBackend;

impl AtomicWriteBackend for TempfileAtomicWriteBackend {
    type Temp = tempfile::NamedTempFile;

    fn create_temp(&mut self, parent: &Path) -> std::io::Result<Self::Temp> {
        tempfile::Builder::new()
            .prefix(".rapidraw-")
            .suffix(".tmp")
            .tempfile_in(parent)
    }
}

impl AtomicWriteTemp for tempfile::NamedTempFile {
    fn path(&self) -> &Path {
        tempfile::NamedTempFile::path(self)
    }

    fn sync_all(&mut self) -> std::io::Result<()> {
        sync_file(self.as_file())
    }

    fn persist(self, target: &Path) -> std::io::Result<()> {
        tempfile::NamedTempFile::persist(self, target)
            .map(|_| ())
            .map_err(|error| error.error)
    }
}

fn write_file_atomically_with_backend<B: AtomicWriteBackend>(
    path: &Path,
    contents: &[u8],
    backend: &mut B,
) -> std::io::Result<()> {
    use std::io::Write;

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
    let parent = target
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut temp = backend.create_temp(parent)?;
    temp.write_all(contents.as_ref())?;
    match fs::metadata(&target) {
        Ok(existing) => fs::set_permissions(temp.path(), existing.permissions())?,
        #[cfg(unix)]
        Err(_) => {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(temp.path(), fs::Permissions::from_mode(0o644))?;
        }
        #[cfg(not(unix))]
        Err(_) => {}
    }
    temp.sync_all()?;
    temp.persist(&target)?;
    Ok(())
}

/// Upstream's atomic writer name; RapidRoom's write_file_atomically does the work.
pub fn write_file_atomic(path: &Path, contents: &[u8]) -> std::io::Result<()> {
    write_file_atomically(path, contents)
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
    let source_filename = source_image_path
        .file_name()
        .ok_or("Could not get source filename")?
        .to_string_lossy();

    if let Ok(entries) = fs::read_dir(parent_dir) {
        for entry in entries.filter_map(Result::ok) {
            let entry_path = entry.path();
            if !entry_path.is_file() {
                continue;
            }

            let entry_os_filename = entry.file_name();
            let entry_filename = entry_os_filename.to_string_lossy();

            // `<name>.rrdata` or `<name>.<virtual copy id>.rrdata`, never another
            // image's edits such as `IMG.CR2.jpg.rrdata`.
            let is_sidecar = entry_filename
                .strip_prefix(&*source_filename)
                .and_then(|rest| rest.strip_suffix(".rrdata"))
                .is_some_and(|rest| {
                    rest.is_empty() || rest.strip_prefix('.').is_some_and(is_virtual_copy_id)
                });
            if is_sidecar {
                associated_files.push(entry_path);
            }
        }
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
) -> Result<HashMap<String, String>, String> {
    // Immich placeholders are downloaded before they are moved (upstream).
    let sources: HashSet<PathBuf> = source_paths
        .iter()
        .map(|p| parse_virtual_path(p).0)
        .collect();
    for source in &sources {
        crate::integrations::immich::ensure_local(&app_handle, source).await?;
    }
    let (renames, result) = tauri::async_runtime::spawn_blocking(move || {
        rapidroom_file_ops::move_files_on_disk_with_partial(&source_paths, &destination_folder)
    })
    .await
    .map_err(|e| format!("Task failed: {}", e))?;
    if !renames.is_empty() {
        sync_album_path_changes(&app_handle, Some(&renames), None, None);
    }
    result.map(|()| renames)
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

#[tauri::command]
pub fn delete_files_from_disk(paths: Vec<String>, app_handle: AppHandle) -> Result<(), String> {
    let paths = crate::integrations::immich::trash_remote(&app_handle, paths, false)?;
    let (final_paths_to_delete, deletions) = rapidroom_file_ops::plan_file_deletions(paths)?;
    if final_paths_to_delete.is_empty() {
        return Ok(());
    }

    #[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
    if let Err(trash_error) = trash::delete_all(&final_paths_to_delete) {
        log::warn!(
            "Failed to move files to trash: {}. Falling back to permanent delete.",
            trash_error
        );
        for path in final_paths_to_delete {
            if path.is_file() {
                if let Err(e) = fs::remove_file(&path) {
                    log::warn!("Failed to delete file {}: {}", path.display(), e);
                }
            } else if path.is_dir()
                && let Err(e) = fs::remove_dir_all(&path)
            {
                log::warn!("Failed to delete directory {}: {}", path.display(), e);
            }
        }
    }

    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
    for path in final_paths_to_delete {
        if path.is_file() {
            if let Err(e) = fs::remove_file(&path) {
                log::warn!("Failed to delete file {}: {}", path.display(), e);
            }
        } else if path.is_dir() {
            if let Err(e) = fs::remove_dir_all(&path) {
                log::warn!("Failed to delete directory {}: {}", path.display(), e);
            }
        }
    }

    sync_album_path_changes(&app_handle, None, Some(&deletions), None);

    Ok(())
}

#[tauri::command]
pub fn delete_files_with_associated(
    paths: Vec<String>,
    app_handle: AppHandle,
) -> Result<(), String> {
    let paths = crate::integrations::immich::trash_remote(&app_handle, paths, true)?;
    let (final_paths_to_delete, deletions) = rapidroom_file_ops::plan_associated_deletions(&paths)?;
    if final_paths_to_delete.is_empty() {
        return Ok(());
    }

    #[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
    if let Err(trash_error) = trash::delete_all(&final_paths_to_delete) {
        log::warn!(
            "Failed to move files to trash: {}. Falling back to permanent delete.",
            trash_error
        );
        for path in final_paths_to_delete {
            if path.is_file()
                && let Err(e) = fs::remove_file(&path)
            {
                log::warn!("Failed to delete file {}: {}", path.display(), e);
            }
        }
    }

    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
    for path in final_paths_to_delete {
        if path.is_file() {
            if let Err(e) = fs::remove_file(&path) {
                log::warn!("Failed to delete file {}: {}", path.display(), e);
            }
        }
    }

    sync_album_path_changes(&app_handle, None, Some(&deletions), None);

    Ok(())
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
        for (i, source_path_str) in source_paths.iter().enumerate() {
            let _ = app_handle.emit(
                "import-progress",
                serde_json::json!({ "current": i, "total": total_files, "path": source_path_str }),
            );

            let import_result = rapidroom_file_ops::import_source(
                source_path_str,
                i,
                total_files,
                &destination_folder,
                &settings,
            );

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
    use super::{
        AtomicWriteBackend, AtomicWriteTemp, write_file_atomically,
        write_file_atomically_with_backend,
    };
    use std::fs::{self, File, OpenOptions};
    use std::io::{self, Write};
    use std::path::{Path, PathBuf};

    #[derive(Clone, Copy)]
    enum InjectedFailure {
        DiskFullAfter(usize),
        Sync,
        Persist,
    }

    struct InjectedBackend {
        failure: InjectedFailure,
    }

    struct InjectedTemp {
        path: PathBuf,
        file: File,
        failure: InjectedFailure,
        written: usize,
    }

    impl Write for InjectedTemp {
        fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
            if let InjectedFailure::DiskFullAfter(limit) = self.failure {
                if self.written >= limit {
                    return Err(io::Error::new(
                        io::ErrorKind::StorageFull,
                        "injected disk full",
                    ));
                }
                let count = buffer.len().min(limit - self.written);
                let written = self.file.write(&buffer[..count])?;
                self.written += written;
                return Ok(written);
            }
            self.file.write(buffer)
        }

        fn flush(&mut self) -> io::Result<()> {
            self.file.flush()
        }
    }

    impl AtomicWriteTemp for InjectedTemp {
        fn path(&self) -> &Path {
            &self.path
        }

        fn sync_all(&mut self) -> io::Result<()> {
            if matches!(self.failure, InjectedFailure::Sync) {
                return Err(io::Error::other("injected interrupted finalization"));
            }
            self.file.sync_all()
        }

        fn persist(self, target: &Path) -> io::Result<()> {
            if matches!(self.failure, InjectedFailure::Persist) {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "injected final-name collision",
                ));
            }
            fs::rename(&self.path, target)
        }
    }

    impl Drop for InjectedTemp {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.path);
        }
    }

    impl AtomicWriteBackend for InjectedBackend {
        type Temp = InjectedTemp;

        fn create_temp(&mut self, parent: &Path) -> io::Result<Self::Temp> {
            let path = parent.join(".rapidraw-injected.tmp");
            let file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)?;
            Ok(InjectedTemp {
                path,
                file,
                failure: self.failure,
                written: 0,
            })
        }
    }

    fn leftover_temp_files(dir: &std::path::Path) -> usize {
        fs::read_dir(dir)
            .unwrap()
            .filter(|entry| {
                entry
                    .as_ref()
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".rapidraw-")
            })
            .count()
    }

    fn assert_injected_failure_preserves_existing_file(failure: InjectedFailure) -> io::Error {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("photo.cr3.rrdata");
        fs::write(&target, br#"{"rating":1}"#).unwrap();
        let error = write_file_atomically_with_backend(
            &target,
            br#"{"rating":2,"adjustments":{"exposure":1}}"#,
            &mut InjectedBackend { failure },
        )
        .unwrap_err();

        assert_eq!(fs::read(&target).unwrap(), br#"{"rating":1}"#);
        assert_eq!(leftover_temp_files(dir.path()), 0);
        error
    }

    #[test]
    fn replaces_contents_and_keeps_permissions() {
        let dir = tempfile::tempdir().unwrap();
        let sidecar = dir.path().join("photo.cr3.rrdata");
        write_file_atomically(&sidecar, "{\"rating\":1}").unwrap();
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
        write_file_atomically(&sidecar, "{\"rating\":5}").unwrap();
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

        write_file_atomically(&link, r#"{"rating":2}"#).unwrap();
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

        assert!(write_file_atomically(&occupied, "new").is_err());
        assert_eq!(fs::read_to_string(occupied.join("keep")).unwrap(), "kept");
        assert_eq!(leftover_temp_files(dir.path()), 0);
    }

    #[test]
    fn disk_full_during_a_partial_write_keeps_old_contents_and_cleans_temp() {
        let error =
            assert_injected_failure_preserves_existing_file(InjectedFailure::DiskFullAfter(4));
        assert_eq!(error.kind(), io::ErrorKind::StorageFull);
    }

    #[test]
    fn interrupted_sync_keeps_old_contents_and_cleans_temp() {
        let error = assert_injected_failure_preserves_existing_file(InjectedFailure::Sync);
        assert!(error.to_string().contains("interrupted finalization"));
    }

    #[test]
    fn final_name_collision_keeps_old_contents_and_cleans_temp() {
        let error = assert_injected_failure_preserves_existing_file(InjectedFailure::Persist);
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
    }
}
