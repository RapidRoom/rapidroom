use crate::app::settings::load_settings;
use crate::decode::formats::{is_supported_image_file, is_video_project_file};
use crate::library::albums::{add_to_album, sync_album_path_changes};
use crate::library::batch_rename::{
    RenameOptions, RenameOutcome, RenamePreview, UndoInfo, plan_rename,
};
use crate::library::sidecars::{is_virtual_copy_id, parse_sidecar_name, parse_virtual_path};
use crate::library::thumbnails::{migrate_thumbnail_cache, resolve_thumbnail_cache_dir};
use crate::metadata::exif_processing;
#[cfg(target_os = "android")]
use crate::platform::android::*;
use anyhow::Result;
use chrono::{DateTime, Utc};
use memmap2::{Mmap, MmapOptions};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};
#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
use std::process::Command;
use std::sync::{LazyLock, RwLock};
use std::{fmt, fs};
use tauri::{AppHandle, Emitter, Manager};
use tempfile::NamedTempFile;

pub const CARD_READ_ONLY_ERROR: &str =
    "Card mode is read-only: RapidRoom never writes to the card. Import the photos to keep edits.";

struct CardBrowseRoot {
    path: PathBuf,
    canonical: Option<PathBuf>,
}

static CARD_BROWSE_ROOT: LazyLock<RwLock<Option<CardBrowseRoot>>> =
    LazyLock::new(|| RwLock::new(None));

/// Resolves symlinks and `..` through the deepest ancestor that exists, so a
/// file that hasn't been created yet still maps onto its real folder.
fn resolve_existing_ancestor(path: &Path) -> Option<PathBuf> {
    let mut missing = Vec::new();
    let mut current = path;
    loop {
        if let Ok(canonical) = fs::canonicalize(current) {
            return Some(
                missing
                    .iter()
                    .rev()
                    .fold(canonical, |acc, part| acc.join(part)),
            );
        }
        missing.push(current.file_name()?.to_os_string());
        current = current.parent()?;
    }
}

fn with_card_root<T>(f: impl FnOnce(&CardBrowseRoot) -> T) -> Option<T> {
    CARD_BROWSE_ROOT.read().ok()?.as_ref().map(f)
}

pub fn is_card_read_only_path(path: &Path) -> bool {
    with_card_root(|root| {
        path.starts_with(&root.path)
            || root.canonical.as_ref().is_some_and(|canonical_root| {
                resolve_existing_ancestor(path).is_some_and(|p| p.starts_with(canonical_root))
            })
    })
    .unwrap_or(false)
}

/// True if `path` is on the card or contains it, e.g. deleting a parent folder.
pub fn touches_card_tree(path: &Path) -> bool {
    is_card_read_only_path(path)
        || with_card_root(|root| {
            root.path.starts_with(path)
                || root.canonical.as_ref().is_some_and(|canonical_root| {
                    resolve_existing_ancestor(path).is_some_and(|p| canonical_root.starts_with(p))
                })
        })
        .unwrap_or(false)
}

pub fn ensure_card_writable(path: &Path) -> Result<(), String> {
    if is_card_read_only_path(path) {
        Err(CARD_READ_ONLY_ERROR.to_string())
    } else {
        Ok(())
    }
}

/// Checks image paths (virtual copies included) and so the folders next to them.
pub fn ensure_card_writable_for_paths<S: AsRef<str>>(paths: &[S]) -> Result<(), String> {
    for path in paths {
        ensure_card_writable(&parse_virtual_path(path.as_ref()).0)?;
    }
    Ok(())
}

pub fn ensure_card_tree_writable(path: &Path) -> Result<(), String> {
    if touches_card_tree(path) {
        Err(CARD_READ_ONLY_ERROR.to_string())
    } else {
        Ok(())
    }
}

fn card_read_only_io_error() -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::PermissionDenied, CARD_READ_ONLY_ERROR)
}

#[tauri::command]
pub fn set_card_browse_root(path: Option<String>) -> Result<(), String> {
    let root = path.filter(|p| !p.is_empty()).map(|p| {
        let path = PathBuf::from(p);
        let canonical = fs::canonicalize(&path).ok();
        CardBrowseRoot { path, canonical }
    });
    let mut guard = CARD_BROWSE_ROOT
        .write()
        .map_err(|_| "Failed to update Card mode".to_string())?;
    *guard = root;
    Ok(())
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

fn copy_entry(app_handle: &AppHandle, source: &Path, dest: &Path) -> Result<(), String> {
    if is_video_project_file(source) {
        return crate::video::project_files::copy_project(app_handle, source, dest);
    }
    fs::copy(source, dest).map(drop).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn duplicate_file(
    path: String,
    target_album_id: Option<String>,
    app_handle: AppHandle,
) -> Result<String, String> {
    let dest_path_str = duplicate_file_on_disk_with(&path, Some(&app_handle))?;

    if let Some(album_id) = target_album_id {
        let _ = add_to_album(album_id, vec![dest_path_str.clone()], app_handle);
    }

    Ok(dest_path_str)
}

pub(crate) fn duplicate_file_on_disk(path: &str) -> Result<String, String> {
    duplicate_file_on_disk_with(path, None)
}

fn duplicate_file_on_disk_with(
    path: &str,
    app_handle: Option<&AppHandle>,
) -> Result<String, String> {
    let (source_path, source_sidecar_path) = parse_virtual_path(path);
    ensure_card_writable(&source_path)?;
    if !source_path.is_file() {
        return Err("Source path is not a file.".to_string());
    }

    let parent = source_path
        .parent()
        .ok_or("Could not get parent directory")?;
    let stem = source_path
        .file_stem()
        .and_then(|s| s.to_str())
        .ok_or("Could not get file stem")?;
    let extension = source_path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("");

    let mut counter = 1;
    let mut dest_path;
    loop {
        let new_stem = if counter == 1 {
            format!("{}_copy", stem)
        } else {
            format!("{}_copy_{}", stem, counter - 1)
        };
        dest_path = parent.join(format!("{}.{}", new_stem, extension));
        if !dest_path.exists() {
            break;
        }
        counter += 1;
    }

    if is_video_project_file(&source_path) {
        let app = app_handle.ok_or_else(|| {
            "Duplicating a video project needs the application".to_string()
        })?;
        copy_entry(app, &source_path, &dest_path)?;
        return Ok(dest_path.to_string_lossy().into_owned());
    }

    fs::copy(&source_path, &dest_path).map_err(|e| e.to_string())?;

    if source_sidecar_path.exists()
        && let Some(dest_str) = dest_path.to_str()
    {
        let (_, dest_sidecar_path) = parse_virtual_path(dest_str);
        let bytes =
            copied_sidecar_without_stack(&source_sidecar_path).map_err(|e| e.to_string())?;
        write_file_atomically(&dest_sidecar_path, bytes).map_err(|e| e.to_string())?;
    }

    let mut source_rrexif_name = source_path.file_name().unwrap().to_os_string();
    source_rrexif_name.push(".rrexif");
    let source_rrexif = source_path.with_file_name(source_rrexif_name);

    if source_rrexif.exists() {
        let mut dest_rrexif_name = dest_path.file_name().unwrap().to_os_string();
        dest_rrexif_name.push(".rrexif");
        let dest_rrexif = dest_path.with_file_name(dest_rrexif_name);
        let _ = fs::copy(&source_rrexif, &dest_rrexif);
    }

    Ok(dest_path.to_string_lossy().into_owned())
}

pub(crate) fn copied_sidecar_without_stack(source: &Path) -> std::io::Result<Vec<u8>> {
    let bytes = fs::read(source)?;
    match serde_json::from_slice::<Value>(&bytes) {
        Ok(Value::Object(mut metadata)) => {
            if metadata.remove("stack").is_some() {
                serde_json::to_vec_pretty(&metadata).map_err(std::io::Error::other)
            } else {
                Ok(bytes)
            }
        }
        _ => Ok(bytes),
    }
}

fn find_all_associated_files(source_image_path: &Path) -> Result<Vec<PathBuf>, String> {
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
        copy_files_with_app(source_paths, destination_folder, Some(&app))
    })
    .await
    .map_err(|e| format!("Task failed: {}", e))?
}

pub fn copy_files_blocking(
    source_paths: Vec<String>,
    destination_folder: String,
) -> Result<crate::library::file_transfer::TransferSummary, String> {
    copy_files_with_app(source_paths, destination_folder, None)
}

fn copy_files_with_app(
    source_paths: Vec<String>,
    destination_folder: String,
    app_handle: Option<&AppHandle>,
) -> Result<crate::library::file_transfer::TransferSummary, String> {
    let dest_path = Path::new(&destination_folder);
    ensure_card_writable(dest_path)?;
    if !dest_path.is_dir() {
        return Err(format!(
            "Destination is not a folder: {}",
            destination_folder
        ));
    }
    let mut seen = HashSet::new();
    let mut summary = crate::library::file_transfer::TransferSummary::default();
    for source in source_paths.iter().map(|p| parse_virtual_path(p).0) {
        if !seen.insert(source.clone()) {
            continue;
        }
        let result = (|| {
            let filename = source.file_name().ok_or("Source has no filename")?;
            if is_video_project_file(&source) {
                let app = app_handle.ok_or_else(|| {
                    "Copying a video project needs the application".to_string()
                })?;
                copy_entry(app, &source, &dest_path.join(filename))?;
                return Ok(crate::library::file_transfer::copied_plain());
            }
            let in_place = source.parent().and_then(|p| p.canonicalize().ok())
                == dest_path.canonicalize().ok();
            crate::library::file_transfer::transfer(&source, &dest_path.join(filename), in_place)
        })();
        summary.record(result);
    }
    Ok(summary)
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
        move_files_on_disk_with_partial(&source_paths, &destination_folder)
    })
    .await
    .map_err(|e| format!("Task failed: {}", e))?;
    if !renames.is_empty() {
        sync_album_path_changes(&app_handle, Some(&renames), None, None);
    }
    result.map(|()| renames)
}

#[cfg(test)]
fn move_files_on_disk(
    source_paths: &[String],
    destination_folder: &str,
) -> Result<HashMap<String, String>, String> {
    let (renames, result) = move_files_on_disk_with_partial(source_paths, destination_folder);
    result.map(|()| renames)
}

fn move_files_on_disk_with_partial(
    source_paths: &[String],
    destination_folder: &str,
) -> (HashMap<String, String>, Result<(), String>) {
    let dest_path = Path::new(destination_folder);
    if let Err(e) = ensure_card_writable(dest_path) {
        return (HashMap::new(), Err(e));
    }
    for path in source_paths {
        if let Err(e) = ensure_card_tree_writable(&parse_virtual_path(path).0) {
            return (HashMap::new(), Err(e));
        }
    }
    if !dest_path.is_dir() {
        return (
            HashMap::new(),
            Err(format!(
                "Destination is not a folder: {}",
                destination_folder
            )),
        );
    }

    let unique_source_images: HashSet<PathBuf> = source_paths
        .iter()
        .map(|p| parse_virtual_path(p).0)
        .collect();

    let mut operations_to_perform = Vec::new();
    let mut renames = HashMap::new();

    for source_image_path in &unique_source_images {
        let Some(source_parent) = source_image_path.parent() else {
            return (HashMap::new(), Err("Could not get parent directory".into()));
        };

        if source_parent == dest_path {
            return (
                HashMap::new(),
                Err("Cannot move files into the same folder they are already in.".to_string()),
            );
        }

        let all_files_to_move = match find_all_associated_files(source_image_path) {
            Ok(files) => files,
            Err(e) => return (HashMap::new(), Err(e)),
        };
        let is_remote = crate::integrations::immich::is_remote(source_image_path);

        for file_to_move in &all_files_to_move {
            if let Some(file_name) = file_to_move.file_name() {
                let dest_file_path = dest_path.join(file_name);

                if dest_file_path.exists()
                    || operations_to_perform
                        .iter()
                        .any(|(_, dest, _)| *dest == dest_file_path)
                {
                    return (
                        HashMap::new(),
                        Err(format!(
                            "Move aborted: File already exists at destination: {}",
                            dest_file_path.display()
                        )),
                    );
                }

                operations_to_perform.push((file_to_move.clone(), dest_file_path, is_remote));
            }
        }

        if is_remote {
            continue;
        }
        let dest_image_path = dest_path.join(source_image_path.file_name().unwrap());
        renames.insert(
            source_image_path.to_string_lossy().into_owned(),
            dest_image_path.to_string_lossy().into_owned(),
        );
    }

    let mut moved = HashSet::new();
    let mut result = Ok(());
    for (source, dest, is_remote) in operations_to_perform {
        if is_remote {
            if let Err(e) = fs::copy(&source, &dest) {
                result = Err(format!("Copy failed for {}: {}", source.display(), e));
                break;
            }
        } else if fs::rename(&source, &dest).is_err() {
            if let Err(e) = fs::copy(&source, &dest) {
                result = Err(format!(
                    "Move failed during copy for {}: {}",
                    source.display(),
                    e
                ));
                break;
            }

            if let Err(e) = fs::remove_file(&source) {
                log::warn!(
                    "Moved file successfully, but failed to delete original {}: {}",
                    source.display(),
                    e
                );
            }
        }
        moved.insert(source);
    }

    renames.retain(|source, _| moved.contains(Path::new(source)));
    (renames, result)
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
    let (final_paths_to_delete, deletions) = plan_file_deletions(paths)?;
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

type DeletionPlan = (Vec<PathBuf>, HashSet<String>);

fn plan_file_deletions(paths: Vec<String>) -> Result<DeletionPlan, String> {
    ensure_card_writable_for_paths(&paths)?;
    let mut files_to_trash = HashSet::new();
    let mut deletions = HashSet::new();

    for path_str in paths {
        let (source_path, sidecar_path) = parse_virtual_path(&path_str);
        deletions.insert(path_str.clone());

        if path_str.contains("?vc=") {
            if sidecar_path.exists() {
                files_to_trash.insert(sidecar_path);
            }
        } else if source_path.exists() {
            match find_all_associated_files(&source_path) {
                Ok(associated_files) => {
                    for file in associated_files {
                        files_to_trash.insert(file);
                    }
                }
                Err(e) => {
                    log::warn!(
                        "Could not find associated files for {}: {}",
                        source_path.display(),
                        e
                    );
                }
            }
        }
    }

    Ok((files_to_trash.into_iter().collect(), deletions))
}

fn deletion_stem_for(filename: &str) -> Option<&str> {
    let image_filename = if let Some((image_name, _)) = parse_sidecar_name(filename) {
        image_name
    } else if filename.ends_with(".rrexif") {
        filename.trim_end_matches(".rrexif")
    } else if is_supported_image_file(filename) {
        filename
    } else {
        return None;
    };
    Path::new(image_filename)
        .file_stem()
        .and_then(|s| s.to_str())
}

#[tauri::command]
pub fn delete_files_with_associated(
    paths: Vec<String>,
    app_handle: AppHandle,
) -> Result<(), String> {
    let paths = crate::integrations::immich::trash_remote(&app_handle, paths, true)?;
    let (final_paths_to_delete, deletions) = plan_associated_deletions(&paths)?;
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

fn plan_associated_deletions(paths: &[String]) -> Result<DeletionPlan, String> {
    ensure_card_writable_for_paths(paths)?;

    // Stems are matched per folder: deleting /a/IMG_1 and /b/IMG_2 must not
    // also trash /a/IMG_2 or /b/IMG_1.
    let mut stems_by_dir: HashMap<PathBuf, HashSet<String>> = HashMap::new();
    let mut deletions = HashSet::new();
    let mut files_to_trash = HashSet::new();

    for path_str in paths {
        deletions.insert(path_str.clone());
        let (source_path, _) = parse_virtual_path(path_str);
        if is_video_project_file(&source_path) {
            if source_path.is_file() {
                files_to_trash.insert(source_path);
            }
            continue;
        }
        if let (Some(stem), Some(parent)) = (
            source_path.file_stem().and_then(|s| s.to_str()),
            source_path.parent(),
        ) {
            stems_by_dir
                .entry(parent.to_path_buf())
                .or_default()
                .insert(stem.to_string());
        }
    }

    if stems_by_dir.is_empty() {
        return Ok((files_to_trash.into_iter().collect(), deletions));
    }

    for (parent_dir, stems_to_delete) in stems_by_dir {
        if let Ok(entries) = fs::read_dir(parent_dir) {
            for entry in entries.filter_map(Result::ok) {
                let entry_path = entry.path();
                if !entry_path.is_file() {
                    continue;
                }

                let entry_filename = entry.file_name();
                let entry_filename_str = entry_filename.to_string_lossy();

                if let Some(stem) = deletion_stem_for(&entry_filename_str)
                    && stems_to_delete.contains(stem)
                {
                    files_to_trash.insert(entry_path);
                }
            }
        }
    }

    for path in &files_to_trash {
        if is_supported_image_file(path) {
            deletions.insert(path.to_string_lossy().into_owned());
        }
    }

    Ok((files_to_trash.into_iter().collect(), deletions))
}

fn ensure_import_writable(
    source_paths: &[String],
    destination_folder: &str,
    delete_after_import: bool,
) -> Result<(), String> {
    ensure_card_writable(Path::new(destination_folder))?;
    if delete_after_import {
        ensure_card_writable_for_paths(source_paths)?;
    }
    Ok(())
}

#[tauri::command]
pub async fn import_files(
    source_paths: Vec<String>,
    destination_folder: String,
    settings: ImportSettings,
    app_handle: AppHandle,
) -> Result<(), String> {
    ensure_import_writable(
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

            let import_result: Result<crate::library::file_transfer::TransferOutcome, String> =
                (|| {
                    #[cfg(target_os = "android")]
                    if is_android_content_uri(source_path_str) {
                        let resolved_name = resolve_android_content_uri_name(source_path_str)?;
                        let source_bytes = read_android_content_uri(source_path_str)?;
                        let source_name_path = Path::new(&resolved_name);
                        let file_date = exif_processing::get_creation_date_from_bytes(
                            &resolved_name,
                            &source_bytes,
                        );

                        let mut final_dest_folder = PathBuf::from(&destination_folder);
                        if settings.organize_by_date {
                            let date_format_str = settings
                                .date_folder_format
                                .replace("YYYY", "%Y")
                                .replace("MM", "%m")
                                .replace("DD", "%d");
                            let subfolder = file_date.format(&date_format_str).to_string();
                            final_dest_folder.push(subfolder);
                        }

                        fs::create_dir_all(&final_dest_folder)
                            .map_err(|e| format!("Failed to create destination folder: {}", e))?;

                        let new_stem = generate_filename_from_template(
                            &settings.filename_template,
                            source_name_path,
                            i + 1,
                            total_files,
                            &file_date,
                        );
                        let extension = source_name_path
                            .extension()
                            .and_then(|s| s.to_str())
                            .unwrap_or("");
                        let new_filename = if extension.is_empty() {
                            new_stem
                        } else {
                            format!("{new_stem}.{extension}")
                        };
                        let dest_file_path = final_dest_folder.join(new_filename);

                        let outcome = crate::library::file_transfer::transfer_bytes(
                            &source_bytes,
                            &dest_file_path,
                        )?;

                        if settings.delete_after_import {
                            log::info!(
                                "Skipping delete_after_import for Android content URI source: {}",
                                source_path_str
                            );
                        }

                        return Ok(outcome);
                    }

                    let (source_path, _source_sidecar) = parse_virtual_path(source_path_str);
                    if !source_path.exists() {
                        return Err(format!("Source file not found: {}", source_path_str));
                    }

                    let file_date = exif_processing::get_creation_date_from_path(&source_path);

                    let mut final_dest_folder = PathBuf::from(&destination_folder);
                    if settings.organize_by_date {
                        let date_format_str = settings
                            .date_folder_format
                            .replace("YYYY", "%Y")
                            .replace("MM", "%m")
                            .replace("DD", "%d");
                        let subfolder = file_date
                            .with_timezone(&chrono::Local)
                            .format(&date_format_str)
                            .to_string();
                        final_dest_folder.push(subfolder);
                    }

                    fs::create_dir_all(&final_dest_folder)
                        .map_err(|e| format!("Failed to create destination folder: {}", e))?;

                    let new_stem = generate_filename_from_template(
                        &settings.filename_template,
                        &source_path,
                        i + 1,
                        total_files,
                        &file_date,
                    );
                    let extension = source_path
                        .extension()
                        .and_then(|s| s.to_str())
                        .unwrap_or("");
                    let new_filename = if extension.is_empty() {
                        new_stem
                    } else {
                        format!("{new_stem}.{extension}")
                    };
                    let dest_file_path = final_dest_folder.join(new_filename);

                    let outcome = crate::library::file_transfer::transfer(
                        &source_path,
                        &dest_file_path,
                        false,
                    )?;
                    if settings.delete_after_import
                        && let crate::library::file_transfer::TransferOutcome::Copied {
                            files, ..
                        } = &outcome
                    {
                        crate::library::file_transfer::remove_import_sources(files, |source| {
                            #[cfg(any(
                                target_os = "windows",
                                target_os = "macos",
                                target_os = "linux"
                            ))]
                            trash::delete(source).map_err(|e| {
                                format!("Copied, but could not trash {}: {e}", source.display())
                            })?;
                            #[cfg(not(any(
                                target_os = "windows",
                                target_os = "macos",
                                target_os = "linux"
                            )))]
                            fs::remove_file(source).map_err(|e| e.to_string())?;
                            Ok(())
                        })?;
                    }

                    Ok(outcome)
                })();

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

pub fn generate_filename_from_template(
    template: &str,
    original_path: &std::path::Path,
    sequence: usize,
    total: usize,
    file_date: &DateTime<Utc>,
) -> String {
    let facts = crate::library::file_naming::PhotoFacts::new(original_path);
    crate::library::file_naming::render_lenient(
        template,
        &crate::library::file_naming::NamingContext {
            source_path: original_path,
            sequence,
            total,
            date: *file_date,
            group: None,
            group_count: 0,
            member_count: 0,
            facts: &facts,
        },
    )
}

/// Resolve a single export filename stem from a template for one image. Used by
/// the export panel to build the suggested name shown in the save dialog, so the
/// same tokens (dates, metadata, original filename) work for single-image export
/// as for batch export. Falls back to the original stem if the result is empty.
#[tauri::command]
pub fn generate_export_filename(path: String, template: String) -> String {
    let (source_path, _) = parse_virtual_path(&path);
    let file_date = exif_processing::get_creation_date_from_path(&source_path);
    let stem = generate_filename_from_template(&template, &source_path, 1, 1, &file_date);
    let trimmed = stem.trim();
    if trimmed.is_empty() {
        source_path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("image")
            .to_string()
    } else {
        trimmed.to_string()
    }
}

#[tauri::command]
pub fn preview_rename_files(
    paths: Vec<String>,
    name_template: String,
    options: Option<RenameOptions>,
) -> Result<RenamePreview, String> {
    Ok(plan_rename(&paths, &name_template, &options.unwrap_or_default())?.preview)
}

#[tauri::command]
pub fn rename_files(
    paths: Vec<String>,
    name_template: String,
    options: Option<RenameOptions>,
    app_handle: AppHandle,
) -> Result<RenameOutcome, String> {
    let outcome = rename_files_on_disk(&paths, &name_template, &options.unwrap_or_default())?;
    match rename_journal_path(&app_handle)
        .and_then(|journal| crate::library::batch_rename::save_journal(&journal, &outcome))
    {
        Ok(()) => {}
        Err(e) => log::warn!("Could not save the rename for undo: {}", e),
    }
    update_references_after_rename(&app_handle, &outcome);
    Ok(outcome)
}

#[tauri::command]
pub fn get_last_rename(app_handle: AppHandle) -> Option<UndoInfo> {
    crate::library::batch_rename::undo_info(&rename_journal_path(&app_handle).ok()?)
}

#[tauri::command]
pub fn undo_last_rename(app_handle: AppHandle) -> Result<RenameOutcome, String> {
    let outcome =
        crate::library::batch_rename::undo_from_journal(&rename_journal_path(&app_handle)?)?;
    update_references_after_rename(&app_handle, &outcome);
    Ok(outcome)
}

fn rename_journal_path(app_handle: &AppHandle) -> Result<PathBuf, String> {
    Ok(app_handle
        .path()
        .app_data_dir()
        .map_err(|e| e.to_string())?
        .join("last_rename.json"))
}

fn update_references_after_rename(app_handle: &AppHandle, outcome: &RenameOutcome) {
    if outcome.files.is_empty() {
        return;
    }
    sync_album_path_changes(app_handle, Some(&outcome.image_map()), None, None);
    for change in &outcome.files {
        crate::metadata::exif_cache::rename_cached_exif(
            Path::new(&change.from),
            Path::new(&change.to),
        );
    }
    if let Ok(thumb_cache_dir) = resolve_thumbnail_cache_dir(app_handle) {
        let settings = load_settings(app_handle.clone()).unwrap_or_default();
        migrate_thumbnail_cache(&thumb_cache_dir, &outcome.images, &settings);
    }
}

/// The single entry point for renaming images on disk: plans the rename (pairs,
/// sidecars, tokens, collisions) and carries it out in two phases.
fn rename_files_on_disk(
    paths: &[String],
    name_template: &str,
    options: &RenameOptions,
) -> Result<RenameOutcome, String> {
    ensure_card_writable_for_paths(paths)?;
    if paths.is_empty() {
        return Ok(RenameOutcome::default());
    }
    crate::library::batch_rename::apply_plan(&plan_rename(paths, name_template, options)?)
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

#[cfg(test)]
pub(crate) mod card_mode_test_support {
    use std::collections::BTreeMap;
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::{Mutex, MutexGuard};

    use super::set_card_browse_root;

    static CARD_MODE_LOCK: Mutex<()> = Mutex::new(());

    /// Holds the global Card mode root for one test and clears it on drop.
    pub struct CardMode {
        _lock: MutexGuard<'static, ()>,
    }

    impl CardMode {
        pub fn on(root: &Path) -> Self {
            let lock = CARD_MODE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            set_card_browse_root(Some(root.to_string_lossy().into_owned())).unwrap();
            CardMode { _lock: lock }
        }

        pub fn off() -> Self {
            let lock = CARD_MODE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            set_card_browse_root(None).unwrap();
            CardMode { _lock: lock }
        }
    }

    impl Drop for CardMode {
        fn drop(&mut self) {
            let _ = set_card_browse_root(None);
        }
    }

    /// A temp folder with a `card` (DCIM layout) and a `library` next to it.
    pub struct Folders {
        _dir: tempfile::TempDir,
        pub card: PathBuf,
        pub dcim: PathBuf,
        pub library: PathBuf,
    }

    pub fn folders() -> Folders {
        let dir = tempfile::tempdir().unwrap();
        let card = dir.path().join("card");
        let dcim = card.join("DCIM").join("100CANON");
        let library = dir.path().join("library");
        fs::create_dir_all(&dcim).unwrap();
        fs::create_dir_all(&library).unwrap();
        for folder in [&dcim, &library] {
            fs::write(folder.join("IMG_0001.jpg"), b"jpeg bytes").unwrap();
            fs::write(
                folder.join("IMG_0001.jpg.rrdata"),
                r#"{"version":1,"rating":2,"adjustments":{},"tags":["ai:dog","user:keep","color:red"]}"#,
            )
            .unwrap();
            fs::write(
                folder.join("IMG_0001.xmp"),
                r#"<x:xmpmeta><rdf:RDF><rdf:Description xmp:Rating="2"></rdf:Description></rdf:RDF></x:xmpmeta>"#,
            )
            .unwrap();
        }
        Folders {
            _dir: dir,
            card,
            dcim,
            library,
        }
    }

    /// Every file and folder under `root` with its contents, to prove nothing changed.
    pub fn snapshot(root: &Path) -> BTreeMap<PathBuf, Option<Vec<u8>>> {
        walkdir::WalkDir::new(root)
            .into_iter()
            .filter_map(Result::ok)
            .map(|entry| {
                let contents = entry
                    .file_type()
                    .is_file()
                    .then(|| fs::read(entry.path()).unwrap());
                (entry.path().to_path_buf(), contents)
            })
            .collect()
    }

    pub fn path_str(path: &Path) -> String {
        path.to_string_lossy().into_owned()
    }
}

#[cfg(test)]
mod card_mode_tests {
    use super::card_mode_test_support::{CardMode, folders, path_str, snapshot};
    use super::*;
    use crate::library::folders::{create_folder, delete_folder_on_disk, rename_folder_on_disk};
    use crate::library::listing::update_exif_fields;
    use crate::library::presets::handle_export_presets_to_file;
    #[cfg(feature = "mcp")]
    use crate::library::sidecars::create_virtual_copy_from_draft;
    use crate::library::sidecars::{clear_all_sidecars, create_virtual_copy_on_disk};
    use crate::metadata::sidecar::ImageMetadata;
    use crate::metadata::xmp::{extract_xmp_rating, sync_metadata_to_xmp};

    fn assert_read_only<T: std::fmt::Debug>(result: Result<T, String>) {
        assert_eq!(result.unwrap_err(), CARD_READ_ONLY_ERROR);
    }

    #[test]
    fn guard_covers_the_card_and_nothing_else() {
        let f = folders();
        let _mode = CardMode::on(&f.card);

        assert!(is_card_read_only_path(&f.card));
        assert!(is_card_read_only_path(&f.dcim.join("IMG_0001.jpg")));
        assert!(is_card_read_only_path(&f.dcim.join("new.jpg.rrdata")));
        assert!(is_card_read_only_path(
            &f.library.join("..").join("card").join("x.jpg")
        ));
        assert!(!is_card_read_only_path(&f.library.join("IMG_0001.jpg")));
        let sibling = f.card.with_file_name("card2");
        fs::create_dir_all(&sibling).unwrap();
        assert!(!is_card_read_only_path(&sibling.join("x.jpg")));

        let virtual_copy = format!("{}?vc=abc123", path_str(&f.dcim.join("IMG_0001.jpg")));
        assert_read_only(ensure_card_writable_for_paths(&[virtual_copy]));
        assert!(
            ensure_card_writable_for_paths(&[path_str(&f.library.join("IMG_0001.jpg"))]).is_ok()
        );

        let parent = f.card.parent().unwrap();
        assert!(touches_card_tree(parent));
        assert!(!is_card_read_only_path(parent));
        assert!(!touches_card_tree(&f.library));
    }

    #[cfg(unix)]
    #[test]
    fn guard_follows_symlinks_into_the_card() {
        let f = folders();
        let link = f.library.join("card-link");
        std::os::unix::fs::symlink(&f.dcim, &link).unwrap();
        let _mode = CardMode::on(&f.card);
        let before = snapshot(&f.card);

        assert!(is_card_read_only_path(&link.join("IMG_0001.jpg.rrdata")));
        assert!(write_file_atomically(link.join("IMG_0001.jpg.rrdata"), "{}").is_err());
        assert!(write_file_atomically(link.join("new.jpg.rrdata"), "{}").is_err());
        assert_eq!(snapshot(&f.card), before);
    }

    #[test]
    fn clearing_card_mode_makes_the_card_writable_again() {
        let f = folders();
        {
            let _mode = CardMode::on(&f.card);
            assert!(is_card_read_only_path(&f.dcim));
        }
        let _mode = CardMode::off();
        assert!(!is_card_read_only_path(&f.dcim));
    }

    #[test]
    fn sidecar_writes_refuse_the_card() {
        let f = folders();
        let _mode = CardMode::on(&f.card);
        let before = snapshot(&f.card);

        let existing = write_file_atomically(f.dcim.join("IMG_0001.jpg.rrdata"), "{}");
        assert_eq!(
            existing.unwrap_err().kind(),
            std::io::ErrorKind::PermissionDenied
        );
        assert!(write_file_atomically(f.dcim.join("IMG_0002.jpg.rrdata"), "{}").is_err());
        assert_eq!(snapshot(&f.card), before);

        write_file_atomically(f.library.join("IMG_0001.jpg.rrdata"), "{}").unwrap();
        assert_eq!(
            fs::read_to_string(f.library.join("IMG_0001.jpg.rrdata")).unwrap(),
            "{}"
        );
    }

    fn rated(rating: u8) -> ImageMetadata {
        ImageMetadata {
            rating,
            ..Default::default()
        }
    }

    #[test]
    fn xmp_write_back_refuses_the_card() {
        let f = folders();
        {
            let _mode = CardMode::on(&f.card);
            let before = snapshot(&f.card);
            sync_metadata_to_xmp(
                &f.dcim.join("IMG_0001.jpg"),
                &f.dcim.join("IMG_0001.jpg.rrdata"),
                &rated(5),
                true,
            );
            assert_eq!(snapshot(&f.card), before);
        }
        let _mode = CardMode::off();
        sync_metadata_to_xmp(
            &f.library.join("IMG_0001.jpg"),
            &f.library.join("IMG_0001.jpg.rrdata"),
            &rated(5),
            true,
        );
        let xmp = fs::read_to_string(f.library.join("IMG_0001.xmp")).unwrap();
        assert!(xmp.contains("xmp:Rating=\"5\""));
    }

    #[test]
    fn creating_a_missing_xmp_refuses_the_card() {
        let f = folders();
        fs::remove_file(f.dcim.join("IMG_0001.xmp")).unwrap();
        fs::remove_file(f.library.join("IMG_0001.xmp")).unwrap();
        {
            let _mode = CardMode::on(&f.card);
            let before = snapshot(&f.card);
            sync_metadata_to_xmp(
                &f.dcim.join("IMG_0001.jpg"),
                &f.dcim.join("IMG_0001.jpg.rrdata"),
                &rated(4),
                true,
            );
            assert_eq!(snapshot(&f.card), before);
        }
        let _mode = CardMode::off();
        sync_metadata_to_xmp(
            &f.library.join("IMG_0001.jpg"),
            &f.library.join("IMG_0001.jpg.rrdata"),
            &rated(4),
            true,
        );
        assert_eq!(
            extract_xmp_rating(&fs::read_to_string(f.library.join("IMG_0001.xmp")).unwrap()),
            Some(4)
        );
    }

    #[test]
    fn exif_refresh_refuses_the_card() {
        let f = folders();
        let updates = HashMap::from([("Artist".to_string(), "Tomas".to_string())]);
        {
            let _mode = CardMode::on(&f.card);
            let before = snapshot(&f.card);
            let result = tauri::async_runtime::block_on(update_exif_fields(
                vec![path_str(&f.dcim.join("IMG_0001.jpg"))],
                updates.clone(),
            ));
            assert_read_only(result);
            assert_eq!(snapshot(&f.card), before);
        }
        let _mode = CardMode::off();
        tauri::async_runtime::block_on(update_exif_fields(
            vec![path_str(&f.library.join("IMG_0001.jpg"))],
            updates,
        ))
        .unwrap();
        let sidecar = fs::read_to_string(f.library.join("IMG_0001.jpg.rrdata")).unwrap();
        assert!(sidecar.contains("\"Artist\": \"Tomas\""));
    }

    #[test]
    fn create_folder_refuses_the_card() {
        let f = folders();
        {
            let _mode = CardMode::on(&f.card);
            let before = snapshot(&f.card);
            assert_read_only(create_folder(path_str(&f.dcim.join("Picks"))));
            assert_eq!(snapshot(&f.card), before);
        }
        let _mode = CardMode::off();
        create_folder(path_str(&f.library.join("Picks"))).unwrap();
        assert!(f.library.join("Picks").is_dir());
    }

    #[test]
    fn rename_folder_refuses_the_card_and_its_parents() {
        let f = folders();
        {
            let _mode = CardMode::on(&f.card);
            let before = snapshot(&f.card);
            assert_read_only(rename_folder_on_disk(&path_str(&f.dcim), "renamed"));
            let parent = f.card.parent().unwrap();
            assert_read_only(rename_folder_on_disk(&path_str(parent), "renamed"));
            assert_eq!(snapshot(&f.card), before);
        }
        let _mode = CardMode::off();
        let renamed = rename_folder_on_disk(&path_str(&f.library), "renamed").unwrap();
        assert!(Path::new(&renamed).join("IMG_0001.jpg").is_file());
    }

    #[test]
    fn delete_folder_refuses_the_card_and_its_parents() {
        let f = folders();
        let _mode = CardMode::on(&f.card);
        let before = snapshot(&f.card);
        assert_read_only(delete_folder_on_disk(&path_str(&f.dcim)));
        assert_read_only(delete_folder_on_disk(&path_str(&f.card)));
        assert_read_only(delete_folder_on_disk(&path_str(f.card.parent().unwrap())));
        assert_eq!(snapshot(&f.card), before);
    }

    #[test]
    fn copy_into_the_card_is_refused_and_copy_out_works() {
        let f = folders();
        let _mode = CardMode::on(&f.card);
        let before = snapshot(&f.card);

        assert_read_only(copy_files_blocking(
            vec![path_str(&f.library.join("IMG_0001.jpg"))],
            path_str(&f.dcim),
        ));
        assert_eq!(snapshot(&f.card), before);

        let out = f.library.join("from-card");
        fs::create_dir(&out).unwrap();
        copy_files_blocking(vec![path_str(&f.dcim.join("IMG_0001.jpg"))], path_str(&out)).unwrap();
        assert!(out.join("IMG_0001.jpg").is_file());
        assert!(out.join("IMG_0001.jpg.rrdata").is_file());
        assert_eq!(snapshot(&f.card), before);
    }

    #[test]
    fn move_refuses_the_card_both_ways() {
        let f = folders();
        let elsewhere = f.library.join("elsewhere");
        fs::create_dir(&elsewhere).unwrap();
        {
            let _mode = CardMode::on(&f.card);
            let before = snapshot(&f.card);
            assert_read_only(move_files_on_disk(
                &[path_str(&f.dcim.join("IMG_0001.jpg"))],
                &path_str(&elsewhere),
            ));
            assert_read_only(move_files_on_disk(
                &[path_str(&f.library.join("IMG_0001.jpg"))],
                &path_str(&f.dcim),
            ));
            assert_eq!(snapshot(&f.card), before);
        }
        let _mode = CardMode::off();
        let renames = move_files_on_disk(
            &[path_str(&f.library.join("IMG_0001.jpg"))],
            &path_str(&elsewhere),
        )
        .unwrap();
        assert_eq!(renames.len(), 1);
        assert!(elsewhere.join("IMG_0001.jpg").is_file());
        assert!(elsewhere.join("IMG_0001.jpg.rrdata").is_file());
    }

    #[test]
    fn moving_keeps_virtual_copies_with_their_image_only() {
        let dir = tempfile::tempdir().unwrap();
        let (src, dest) = (dir.path().join("src"), dir.path().join("dest"));
        fs::create_dir_all(&src).unwrap();
        fs::create_dir_all(&dest).unwrap();
        let lightroom = "IMG.CR2.0f8fad5b-d9cb-469f-a165-70867728950e.rrdata";
        for name in [
            "IMG.CR2",
            "IMG.CR2.rrdata",
            "IMG.CR2.a1b2c3.rrdata",
            lightroom,
            "IMG.CR2.jpg",
            "IMG.CR2.jpg.rrdata",
        ] {
            fs::write(src.join(name), name).unwrap();
        }
        move_files_on_disk(&[path_str(&src.join("IMG.CR2"))], &path_str(&dest)).unwrap();
        let names = |dir: &Path| {
            let mut names: Vec<String> = fs::read_dir(dir)
                .unwrap()
                .map(|e| e.unwrap().file_name().into_string().unwrap())
                .collect();
            names.sort();
            names
        };
        assert_eq!(
            names(&dest),
            [
                "IMG.CR2",
                lightroom,
                "IMG.CR2.a1b2c3.rrdata",
                "IMG.CR2.rrdata"
            ]
        );
        assert_eq!(names(&src), ["IMG.CR2.jpg", "IMG.CR2.jpg.rrdata"]);
    }

    #[test]
    fn duplicate_and_virtual_copy_refuse_the_card() {
        let f = folders();
        {
            let _mode = CardMode::on(&f.card);
            let before = snapshot(&f.card);
            let photo = path_str(&f.dcim.join("IMG_0001.jpg"));
            assert_read_only(duplicate_file_on_disk(&photo));
            assert_read_only(create_virtual_copy_on_disk(&photo));
            assert_eq!(snapshot(&f.card), before);
        }
        let _mode = CardMode::off();
        let photo = path_str(&f.library.join("IMG_0001.jpg"));
        assert!(Path::new(&duplicate_file_on_disk(&photo).unwrap()).is_file());
        let copy = create_virtual_copy_on_disk(&photo).unwrap();
        assert!(parse_virtual_path(&copy).1.is_file());
    }

    #[cfg(feature = "mcp")]
    #[test]
    fn assistant_copy_snapshots_unsaved_draft_and_preserves_source_and_other_metadata() {
        let f = folders();
        {
            let _mode = CardMode::on(&f.card);
            let before = snapshot(&f.card);
            assert_read_only(create_virtual_copy_from_draft(
                &path_str(&f.dcim.join("IMG_0001.jpg")),
                serde_json::json!({"exposure":1.25}),
            ));
            assert_eq!(snapshot(&f.card), before);
        }
        let _mode = CardMode::off();
        let photo = path_str(&f.library.join("IMG_0001.jpg"));
        let (_, source_sidecar) = parse_virtual_path(&photo);
        let raw_before = fs::read(&photo).unwrap();
        let metadata = serde_json::json!({"version":1,"rating":4,"tags":["keep"],"adjustments":{"exposure":0.2},"futureField":{"retained":true}});
        fs::write(
            &source_sidecar,
            serde_json::to_vec_pretty(&metadata).unwrap(),
        )
        .unwrap();
        let source_before = fs::read(&source_sidecar).unwrap();
        let draft = serde_json::json!({"exposure":1.25,"masks":[]});
        let copy = create_virtual_copy_from_draft(&photo, draft.clone()).unwrap();
        let copied: Value =
            serde_json::from_slice(&fs::read(parse_virtual_path(&copy).1).unwrap()).unwrap();
        assert_eq!(copied["adjustments"], draft);
        assert_eq!(copied["rating"], 4);
        assert_eq!(copied["futureField"]["retained"], true);
        assert_eq!(fs::read(&source_sidecar).unwrap(), source_before);
        assert_eq!(fs::read(&photo).unwrap(), raw_before);
        assert_ne!(create_virtual_copy_from_draft(&photo, draft).unwrap(), copy);
        fs::write(&source_sidecar, b"malformed").unwrap();
        let before = snapshot(&f.library);
        assert!(create_virtual_copy_from_draft(&photo, serde_json::json!({})).is_err());
        assert_eq!(snapshot(&f.library), before);
    }

    #[test]
    fn rename_files_refuses_the_card() {
        let f = folders();
        {
            let _mode = CardMode::on(&f.card);
            let before = snapshot(&f.card);
            assert_read_only(rename_files_on_disk(
                &[path_str(&f.dcim.join("IMG_0001.jpg"))],
                "trip_{sequence}",
                &RenameOptions::default(),
            ));
            assert_eq!(snapshot(&f.card), before);
        }
        let _mode = CardMode::off();
        let outcome = rename_files_on_disk(
            &[path_str(&f.library.join("IMG_0001.jpg"))],
            "trip",
            &RenameOptions::default(),
        )
        .unwrap();
        assert_eq!(outcome.images[0].to, path_str(&f.library.join("trip.jpg")));
        assert!(f.library.join("trip.jpg.rrdata").is_file());
    }

    #[test]
    fn deleting_files_refuses_the_card() {
        let f = folders();
        {
            let _mode = CardMode::on(&f.card);
            let photo = path_str(&f.dcim.join("IMG_0001.jpg"));
            assert_read_only(plan_file_deletions(vec![photo.clone()]));
            assert_read_only(plan_associated_deletions(&[photo]));
        }
        let _mode = CardMode::off();
        let photo = path_str(&f.library.join("IMG_0001.jpg"));
        let (files, _) = plan_file_deletions(vec![photo.clone()]).unwrap();
        assert!(files.contains(&f.library.join("IMG_0001.jpg.rrdata")));
        let (files, _) = plan_associated_deletions(&[photo]).unwrap();
        assert!(files.contains(&f.library.join("IMG_0001.jpg")));
    }

    #[test]
    fn deleting_from_two_folders_matches_stems_per_folder() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (dir.path().join("a"), dir.path().join("b"));
        for folder in [&a, &b] {
            fs::create_dir_all(folder).unwrap();
            for name in [
                "IMG_1.jpg",
                "IMG_2.jpg",
                "IMG_1.jpg.rrdata",
                "IMG_2.jpg.rrdata",
            ] {
                fs::write(folder.join(name), "x").unwrap();
            }
        }
        let (files, _) = plan_associated_deletions(&[
            path_str(&a.join("IMG_1.jpg")),
            path_str(&b.join("IMG_2.jpg")),
        ])
        .unwrap();
        let mut files: Vec<_> = files.into_iter().collect();
        files.sort();
        assert_eq!(
            files,
            vec![
                a.join("IMG_1.jpg"),
                a.join("IMG_1.jpg.rrdata"),
                b.join("IMG_2.jpg"),
                b.join("IMG_2.jpg.rrdata"),
            ]
        );
    }

    #[test]
    fn clearing_sidecars_never_touches_the_card() {
        let f = folders();
        let _mode = CardMode::on(&f.card);
        let before = snapshot(&f.card);

        assert_read_only(clear_all_sidecars(path_str(&f.dcim)));
        let parent = f.card.parent().unwrap();
        assert_eq!(clear_all_sidecars(path_str(parent)).unwrap(), 1);
        assert!(!f.library.join("IMG_0001.jpg.rrdata").exists());
        assert_eq!(snapshot(&f.card), before);
    }

    #[test]
    fn import_refuses_writing_to_or_deleting_from_the_card() {
        let f = folders();
        let _mode = CardMode::on(&f.card);
        let from_card = vec![path_str(&f.dcim.join("IMG_0001.jpg"))];
        let from_library = vec![path_str(&f.library.join("IMG_0001.jpg"))];

        assert_read_only(ensure_import_writable(
            &from_library,
            &path_str(&f.dcim),
            false,
        ));
        assert_read_only(ensure_import_writable(
            &from_card,
            &path_str(&f.library),
            true,
        ));
        assert!(ensure_import_writable(&from_card, &path_str(&f.library), false).is_ok());
    }

    #[test]
    fn preset_export_refuses_the_card() {
        let f = folders();
        {
            let _mode = CardMode::on(&f.card);
            let before = snapshot(&f.card);
            assert_read_only(handle_export_presets_to_file(
                Vec::new(),
                path_str(&f.dcim.join("presets.rrpreset")),
            ));
            assert_eq!(snapshot(&f.card), before);
        }
        let _mode = CardMode::off();
        let target = f.library.join("presets.rrpreset");
        handle_export_presets_to_file(Vec::new(), path_str(&target)).unwrap();
        assert!(target.is_file());
    }
}

#[cfg(test)]
mod export_framing_sidecar_transactions {
    use super::*;
    use crate::metadata::sidecar::update_export_framing;
    use serde_json::json;

    #[test]
    fn framing_and_stale_edit_saves_preserve_each_others_owned_fields() {
        let dir = tempfile::tempdir().unwrap();
        let raw = dir.path().join("photo.jpg");
        let (_, primary) = parse_virtual_path(raw.to_str().unwrap());
        let (_, copy) = parse_virtual_path(&format!("{}?vc=1", raw.display()));
        let original = json!({"version":1,"adjustments":{"exposure":0,"crop":{"x":12,"y":8,"width":400,"height":300}},"rating":4,"flag":"pick","tags":["trip"],"unknown":{"preserve":true}});
        write_file_atomically(&primary, serde_json::to_vec(&original).unwrap()).unwrap();
        write_file_atomically(&copy, serde_json::to_vec(&original).unwrap()).unwrap();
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
        assert_eq!(without_frame, original);
        old_editor_snapshot["adjustments"]["exposure"] = json!(1.2);
        // This save began before the framing transaction and finishes afterward.
        write_file_atomically(&primary, serde_json::to_vec(&old_editor_snapshot).unwrap()).unwrap();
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
