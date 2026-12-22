use super::*;

/// One photo's EXIF for the library: the sidecar snapshot if there is one,
/// otherwise read from the file (in chunks on a network share).
pub(crate) fn exif_for_path(
    virtual_path: &str,
    read_only: bool,
) -> Option<HashMap<String, String>> {
    let (source_path, _) = parse_virtual_path(virtual_path);
    let source_path_str = source_path.to_string_lossy().to_string();
    let sidecar_exif = if read_only {
        crate::metadata::exif_processing::read_rrexif_sidecar_read_only(&source_path)
    } else {
        crate::metadata::exif_processing::read_rrexif_sidecar(&source_path)
    };
    let read = |bytes: &[u8]| {
        if read_only {
            crate::metadata::sidecar::read_exif_data_read_only(&source_path_str, bytes)
        } else {
            crate::metadata::sidecar::read_exif_data(&source_path_str, bytes)
        }
    };
    let map = if let Some(sidecar_exif) = sidecar_exif {
        sidecar_exif
    } else if is_cloud_placeholder(&source_path) {
        HashMap::new()
    } else if is_video_file(&source_path_str) {
        read(&[])
    } else if let Ok(file) = RawFile::open_or_read(&source_path) {
        crate::metadata::sidecar::read_exif_data_from_file(&source_path_str, &file, read_only)
    } else {
        HashMap::new()
    };
    (!map.is_empty()).then_some(map)
}
pub(super) struct ListingRow {
    pub(super) virtual_path: String,
    pub(super) sidecar_path: PathBuf,
    pub(super) sidecar_exists: bool,
}
/// Rows shown for one source photo: the physical original always comes first,
/// then each virtual copy that has a sidecar. A copy sidecar never hides the
/// original, for example after importing only a Lightroom virtual copy of an
/// unedited photo.
pub(super) fn listing_rows(
    image_path: &Path,
    file_name: &str,
    sidecars: Option<Vec<Option<String>>>,
) -> Vec<ListingRow> {
    let sidecars = sidecars.unwrap_or_default();
    let path_str = image_path.to_string_lossy().into_owned();
    let primary_sidecar_exists = sidecars.iter().any(Option::is_none);

    let mut rows = vec![ListingRow {
        virtual_path: path_str.clone(),
        sidecar_path: image_path.with_file_name(format!("{file_name}.rrdata")),
        sidecar_exists: primary_sidecar_exists,
    }];
    rows.extend(sidecars.into_iter().flatten().map(|id| ListingRow {
        virtual_path: format!("{path_str}?vc={id}"),
        sidecar_path: image_path.with_file_name(format!("{file_name}.{id}.rrdata")),
        sidecar_exists: true,
    }));
    rows
}
pub(super) type SidecarIndex = HashMap<PathBuf, Vec<Option<String>>>;
/// Media files, their sidecars, and the lock-file-looking names seen in one folder.
pub(super) type DirScan = (Vec<(fs::DirEntry, String)>, SidecarIndex, Vec<PathBuf>);
pub(super) fn scan_dir(
    path: &str,
    videos_supported: &impl Fn() -> bool,
) -> std::io::Result<DirScan> {
    let mut images = Vec::new();
    let mut sidecars_by_path = SidecarIndex::new();
    let mut lock_files = Vec::new();

    for entry in fs::read_dir(path)?.filter_map(Result::ok) {
        let file_name = entry
            .file_name()
            .into_string()
            .unwrap_or_else(|os| os.to_string_lossy().into_owned());

        if let Some((source_filename, copy_id)) = parse_sidecar_name(&file_name) {
            sidecars_by_path
                .entry(entry.path().with_file_name(source_filename))
                .or_default()
                .push(copy_id.map(str::to_string));
        } else if is_supported_media_file(&file_name, videos_supported) {
            images.push((entry, file_name));
        } else if is_lock_file_name(&file_name) {
            lock_files.push(entry.path());
        }
    }
    Ok((images, sidecars_by_path, lock_files))
}
pub(super) fn scan_recursive(
    path: &str,
    videos_supported: &impl Fn() -> bool,
) -> std::io::Result<(Vec<walkdir::DirEntry>, SidecarIndex)> {
    fs::read_dir(path)?;
    let mut images = Vec::new();
    let mut sidecars_by_path = SidecarIndex::new();

    for entry in walkdir::WalkDir::new(path)
        .into_iter()
        .filter_entry(|entry| {
            entry.depth() == 0 || !entry.file_name().to_string_lossy().starts_with('.')
        })
        .filter_map(Result::ok)
    {
        let file_type = entry.file_type();
        if !(file_type.is_file() || (file_type.is_symlink() && entry.path().is_file())) {
            continue;
        }

        let file_name = entry.file_name().to_string_lossy();
        if let Some((source_filename, copy_id)) = parse_sidecar_name(&file_name) {
            sidecars_by_path
                .entry(entry.path().with_file_name(source_filename))
                .or_default()
                .push(copy_id.map(str::to_string));
        } else if is_supported_media_file(file_name.as_ref(), videos_supported) {
            images.push(entry);
        }
    }
    Ok((images, sidecars_by_path))
}
/// Folders whose stale lock files were already tried this session.
pub(super) static LOCK_CLEANUP_TRIED: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashSet<PathBuf>>,
> = std::sync::LazyLock::new(Default::default);
/// Removes the stale lock files a listing saw, off the listing's path: on a NAS each one costs
/// several round trips, and the listing never shows them. Tried once per folder per session, so a
/// folder where it cannot work (no write access, locks unsupported) is not retried by every
/// listing. Returns the worker, or `None` when there is nothing to do or the folder was tried.
pub(super) fn clean_stale_lock_files_in_background(
    dir: &Path,
    lock_files: Vec<PathBuf>,
) -> Option<thread::JoinHandle<usize>> {
    if lock_files.is_empty() {
        return None;
    }
    let first_try = LOCK_CLEANUP_TRIED
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .insert(dir.to_path_buf());
    first_try.then(|| {
        thread::Builder::new()
            .name("stale-lock-cleanup".into())
            .spawn(move || remove_stale_lock_files(&lock_files))
            .ok()
    })?
}
fn list_live_folder(
    path: &str,
    recursive: bool,
    app_handle: &AppHandle,
) -> std::io::Result<Vec<ImageFile>> {
    update_rotational_disk_flag(path, app_handle);
    let videos_supported = std::cell::LazyCell::new(|| crate::video::libav::get().is_some());
    if recursive {
        let (images, sidecars_by_path) = scan_recursive(path, &|| *videos_supported)?;
        Ok(collect_image_files(
            images,
            |entry| {
                let metadata = entry.metadata().map_err(std::io::Error::from);
                let size = metadata.as_ref().map_or(0, fs::Metadata::len);
                ListedImage {
                    modified: modified_secs(metadata, entry.path()),
                    size,
                    file_name: entry.file_name().to_string_lossy().into_owned(),
                    path: entry.into_path(),
                }
            },
            sidecars_by_path,
            app_handle,
        ))
    } else {
        let (images, sidecars_by_path, lock_files) = scan_dir(path, &|| *videos_supported)?;
        // Older versions left a hidden lock file next to every photo they listed.
        clean_stale_lock_files_in_background(Path::new(path), lock_files);
        Ok(collect_image_files(
            images,
            |(entry, file_name)| {
                let path = entry.path();
                let metadata = entry.metadata();
                let size = metadata.as_ref().map_or(0, fs::Metadata::len);
                ListedImage {
                    modified: modified_secs(metadata, &path),
                    size,
                    path,
                    file_name,
                }
            },
            sidecars_by_path,
            app_handle,
        ))
    }
}

pub(super) fn list_folder_with_snapshot(
    path: String,
    recursive: bool,
    app_handle: AppHandle,
) -> Result<crate::library::offline::FolderListing, String> {
    let settings = load_settings(app_handle.clone()).unwrap_or_default();
    let live = list_live_folder(&path, recursive, &app_handle);
    crate::library::offline::resolve_listing(&app_handle, &path, recursive, live, &settings)
}

/// Live rows only: an offline folder is an error here (MCP and headless callers).
fn list_live_rows(
    path: String,
    recursive: bool,
    app_handle: AppHandle,
) -> Result<Vec<ImageFile>, String> {
    let listing = list_folder_with_snapshot(path, recursive, app_handle)?;
    if listing.offline {
        return Err(crate::library::offline::OFFLINE_REASON.to_string());
    }
    Ok(listing.images)
}

pub fn list_images_in_dir_blocking(
    path: String,
    app_handle: AppHandle,
) -> Result<Vec<ImageFile>, String> {
    list_live_rows(path, false, app_handle)
}

pub fn list_images_recursive_blocking(
    path: String,
    app_handle: AppHandle,
) -> Result<Vec<ImageFile>, String> {
    list_live_rows(path, true, app_handle)
}
