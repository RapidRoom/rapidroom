use crate::decode::formats::{is_video_file, is_video_project_file};
use crate::library::albums::add_paths;
use crate::library::batch_rename::{RenameOptions, RenameOutcome, RenamePreview, UndoInfo};
use crate::library::rapidroom_import_bytes::{ImportBytes, copy_counted};
use crate::library::sidecars::parse_virtual_path;
#[cfg(target_os = "android")]
use crate::platform::android::*;
use anyhow::Result;
use memmap2::MmapOptions;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::io::Write;
use std::path::{Path, PathBuf};
#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
use std::process::Command;
use std::{fmt, fs};
use tauri::{AppHandle, Emitter, Manager};
use tempfile::NamedTempFile;

use crate::library::rapidroom_delete::DeleteOutcome;
use crate::library::rapidroom_eject::CardUse;
use crate::library::rapidroom_file_ops;

#[cfg(test)]
pub use crate::library::rapidroom_file_ops::copy_files_blocking;
#[cfg(test)]
pub(crate) use crate::library::rapidroom_file_ops::duplicate_file_on_disk;
pub use crate::library::rapidroom_file_ops::{
    __cmd__delete_files_by_choice, __cmd__delete_files_permanently, __cmd__instagram_export_folder,
    __cmd__open_export_folder, __cmd__paths_on_network_share, __cmd__plan_delete_choices,
    __tauri_command_name_delete_files_by_choice, __tauri_command_name_delete_files_permanently,
    __tauri_command_name_instagram_export_folder, __tauri_command_name_open_export_folder,
    __tauri_command_name_paths_on_network_share, __tauri_command_name_plan_delete_choices,
    SourceBytes, XmpNames, advise_random_access, delete_files_by_choice, delete_files_permanently,
    instagram_export_folder, new_output_tempfile, on_network_share, open_export_folder,
    paths_on_network_share, persist_unique_output, plan_delete_choices, read_source_bytes,
    write_file_atomic_unmerged,
};
use crate::library::rapidroom_file_ops::{associated_files, trash_planned_files};
pub(crate) use crate::library::rapidroom_file_ops::{
    find_files_owned_by_photo, find_files_owned_by_photo_in, list_files_in,
};
#[cfg(test)]
pub(crate) use rapidroom_file_ops::card_mode_test_support;
pub(crate) use rapidroom_file_ops::copied_sidecar_without_stack;
pub use rapidroom_file_ops::{
    CARD_READ_ONLY_ERROR, ensure_card_tree_writable, ensure_card_writable,
    ensure_card_writable_for_paths, generate_filename_for_sidecar, is_card_read_only_path,
};

#[tauri::command]
pub fn set_card_browse_root(path: Option<String>) -> Result<(), String> {
    rapidroom_file_ops::set_card_browse_root(path)
}

#[tauri::command(async)]
pub fn preview_rename_files(
    paths: Vec<String>,
    name_template: String,
    options: Option<RenameOptions>,
) -> Result<RenamePreview, String> {
    rapidroom_file_ops::preview_rename_files(paths, name_template, options)
}

#[tauri::command(async)]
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

#[tauri::command(async)]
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

pub(super) fn is_exclusive_rename_unsupported(error: &std::io::Error) -> bool {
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

pub(super) fn sync_file(file: &fs::File) -> std::io::Result<()> {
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

pub(crate) fn copy_entry(app_handle: &AppHandle, source: &Path, dest: &Path) -> Result<(), String> {
    if is_video_project_file(source) {
        return crate::video::project_files::copy_project(app_handle, source, dest);
    }
    fs::copy(source, dest).map(drop).map_err(|e| e.to_string())
}

#[tauri::command(async)]
pub fn duplicate_file(
    path: String,
    target_album_id: Option<String>,
    app_handle: AppHandle,
) -> Result<String, String> {
    let dest_path_str = rapidroom_file_ops::duplicate_file_on_disk_with(&path, Some(&app_handle))?;

    if let Some(album_id) = target_album_id {
        let _ = add_paths(&album_id, vec![dest_path_str.clone()], &app_handle);
    }

    Ok(dest_path_str)
}

const VIDEO_COMPANION_SUFFIXES: [&str; 5] = [".LRF", ".GL.LRV", ".LRV", ".THM", "M01.XML"];

fn strip_suffix_ignore_case<'a>(name: &'a str, suffix: &str) -> Option<&'a str> {
    let cut = name
        .len()
        .checked_sub(suffix.len())
        .filter(|&cut| cut > 0)?;
    name.get(cut..)?
        .eq_ignore_ascii_case(suffix)
        .then(|| &name[..cut])
}

pub fn video_companion_stem(name: &str) -> Option<&str> {
    VIDEO_COMPANION_SUFFIXES
        .iter()
        .find_map(|suffix| strip_suffix_ignore_case(name, suffix))
}

pub fn is_video_companion_of(source: &Path, name: &str) -> bool {
    if !is_video_file(source) {
        return false;
    }
    let Some(stem) = source.file_stem().and_then(|stem| stem.to_str()) else {
        return false;
    };
    if video_companion_stem(name).is_some_and(|owner| owner.eq_ignore_ascii_case(stem)) {
        return true;
    }
    stem.get(..2).is_some_and(|prefix| {
        prefix.eq_ignore_ascii_case("GX") || prefix.eq_ignore_ascii_case("GH")
    }) && stem.get(2..).is_some_and(|number| {
        number.len() == 6
            && number.bytes().all(|byte| byte.is_ascii_digit())
            && name.eq_ignore_ascii_case(&format!("GL{number}.LRV"))
    })
}

pub(crate) fn find_all_associated_files(source_image_path: &Path) -> Result<Vec<PathBuf>, String> {
    associated_files(source_image_path, false, None)
}

#[tauri::command]
pub async fn copy_files(
    source_paths: Vec<String>,
    destination_folder: String,
    app_handle: AppHandle,
) -> Result<crate::library::file_transfer::TransferSummary, String> {
    let _card_use = CardUse::hold(source_paths.iter().chain([&destination_folder]));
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

#[tauri::command]
pub async fn move_files(
    source_paths: Vec<String>,
    destination_folder: String,
    app_handle: AppHandle,
) -> Result<rapidroom_file_ops::move_undo::MovedFiles, String> {
    let _card_use = CardUse::hold(source_paths.iter().chain([&destination_folder]));
    crate::video::project_files::settle_writes(&source_paths)?;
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
        let albums = crate::library::albums::stored_albums(&app_handle).unwrap_or_default();
        let move_with = || {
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
        };
        rapidroom_file_ops::move_undo::note_merged(
            &source_paths,
            &destination_folder,
            &albums.unwrap_or_default(),
            move_with,
        )
    })
    .await
    .map_err(|e| format!("Task failed: {e}"))?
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

#[tauri::command(async)]
pub fn delete_files_from_disk(
    paths: Vec<String>,
    app_handle: AppHandle,
) -> Result<DeleteOutcome, String> {
    crate::library::sidecars::ensure_online(&paths)?;
    let _action = crate::library::rapidroom_file_actions::begin_removal(&paths)?;
    let paths = crate::integrations::immich::trash_remote(&app_handle, paths, false)?;
    let (files, deletions) = rapidroom_file_ops::plan_file_deletions(paths)?;
    trash_planned_files(&app_handle, files, deletions)
}

#[tauri::command(async)]
pub fn delete_files_with_associated(
    paths: Vec<String>,
    app_handle: AppHandle,
) -> Result<DeleteOutcome, String> {
    crate::library::sidecars::ensure_online(&paths)?;
    let _action = crate::library::rapidroom_file_actions::begin_removal(&paths)?;
    let paths = crate::integrations::immich::trash_remote(&app_handle, paths, true)?;
    let (files, deletions) = rapidroom_file_ops::plan_associated_deletions(&paths)?;
    trash_planned_files(&app_handle, files, deletions)
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn import_files(
    source_paths: Vec<String>,
    destination_folder: String,
    settings: ImportSettings,
    card_folder: Option<String>,
    skip_imported: Option<bool>,
    eject_card: Option<bool>,
    second_copy: Option<crate::library::rapidroom_second_copy::SecondCopyRequest>,
    app_handle: AppHandle,
) -> Result<(), String> {
    rapidroom_file_ops::ensure_import_writable(
        &source_paths,
        &destination_folder,
        settings.delete_after_import,
    )?;
    if let Some(second) = &second_copy {
        ensure_card_writable(Path::new(&second.folder))?;
        crate::library::rapidroom_second_copy::ensure_right_place(
            &second.folder,
            &destination_folder,
            card_folder.as_deref(),
        )
        .await?;
    }
    let total_files = source_paths.len();
    let _ = app_handle.emit("import-start", serde_json::json!({ "total": total_files }));

    let running = crate::library::rapidroom_eject::RunningImport::start();
    tauri::async_runtime::spawn_blocking(move || {
        // Before the copying: afterwards, deleted originals say nothing about their drive.
        let eject = eject_card
            .unwrap_or(false)
            .then(|| crate::library::rapidroom_eject::EjectRequest::prepare(&source_paths))
            .flatten();
        let index = crate::library::import_index::ImportIndex::for_app(&app_handle)
            .inspect_err(|e| log::warn!("Import index unavailable: {e}"))
            .ok();
        let second_folder = second_copy.as_ref().map(|second| second.folder.clone());
        let second = second_copy.map(
            |request| crate::library::rapidroom_second_copy::SecondCopy {
                request,
                index: crate::library::rapidroom_second_copy::index_for_app(&app_handle)
                    .inspect_err(|e| log::warn!("Index of second copies unavailable: {e}"))
                    .ok(),
                copy: &copy_counted,
            },
        );
        let bytes = std::cell::RefCell::new(ImportBytes::of(&source_paths));
        let summary = crate::library::rapidroom_second_copy::run_import(
            &source_paths,
            &destination_folder,
            &settings,
            card_folder.as_deref().map(Path::new),
            skip_imported.unwrap_or(false),
            &mut crate::library::rapidroom_import_batch::ImportStep {
                index: index.as_ref(),
                copy: &mut |from, to| {
                    copy_counted(from, to, &mut |count| {
                        if let Some(state) =
                            bytes.borrow_mut().copied(count, std::time::Instant::now())
                        {
                            let _ = app_handle.emit("import-bytes", state);
                        }
                    })
                },
                trash: &mut crate::library::rapidroom_import_batch::trash_original,
                in_library: false,
            },
            &mut |event, payload| {
                if event == "import-progress"
                    && payload["secondCopy"].is_null()
                    && let Some(file) = payload["current"].as_u64()
                {
                    bytes.borrow_mut().start(file as usize);
                }
                let _ = app_handle.emit(event, payload);
            },
            second,
        );
        let _ = app_handle.emit(
            "import-progress",
            serde_json::json!({ "current": total_files, "total": total_files, "path": "" }),
        );
        let _ = app_handle.emit("import-complete", &summary);
        if let Some(eject) = eject {
            let report = eject.finish(
                &destination_folder,
                second_folder.as_deref(),
                &summary,
                total_files,
            );
            let _ = app_handle.emit("import-eject", &report);
        }
        drop(running);
    });

    Ok(())
}

#[cfg(test)]
#[path = "rapidroom_file_ops_atomic_write_tests.rs"]
mod atomic_write_tests;
