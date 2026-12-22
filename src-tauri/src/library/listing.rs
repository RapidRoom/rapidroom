use crate::app::settings::{AppSettings, load_settings};
use crate::app::state::{AppState, PendingMetadata};
use crate::decode::formats::{is_supported_media_file, is_video_file, is_video_project_file};
use crate::decode::rapidroom_image_loader::RawFile;
use crate::library::file_ops::{
    ensure_card_writable_for_paths, is_cloud_placeholder, write_file_atomic_unmerged,
};
use crate::library::sidecars::{parse_sidecar_name, parse_virtual_path};
use crate::metadata::sidecar::{
    ImageFlag, ImageMetadata, is_image_edited, is_lock_file_name, lock_sidecar,
    metadata_bytes_preserving_owned, remove_stale_lock_files, update_sidecar_file,
};
use crate::metadata::xmp::{resolve_xmp_path, sync_metadata_from_xmp};
use crate::render::options::resolve_tonemapper_override;
use anyhow::Result;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::{fs, thread};
use sysinfo::Disks;
use tauri::{AppHandle, Emitter, Manager};
#[path = "rapidroom_listing.rs"]
mod rapidroom_listing;
pub(crate) use rapidroom_listing::exif_for_path;
use rapidroom_listing::*;
pub use rapidroom_listing::{list_images_in_dir_blocking, list_images_recursive_blocking};

pub(crate) struct ImageFileMetadata {
    pub(crate) is_edited: bool,
    pub(crate) tags: Option<Vec<String>>,
    pub(crate) rating: u8,
    pub(crate) flag: Option<ImageFlag>,
    pub(crate) is_raw: bool,
    pub(crate) stack: Option<crate::library::photo_stacks::StackMember>,
    pub(crate) needs_ai: bool,
    pub(crate) capture_time_override: Option<String>,
}

pub fn rating_and_edited(path_str: &str, settings: &AppSettings) -> (u8, bool) {
    let (source_path, sidecar_path) = parse_virtual_path(path_str);
    let metadata = resolve_image_metadata(
        &source_path,
        &sidecar_path,
        sidecar_path.exists(),
        false,
        settings,
        false,
    );
    (metadata.rating, metadata.is_edited)
}

pub(crate) fn resolve_image_metadata(
    image_path: &Path,
    sidecar_path: &Path,
    sidecar_exists: bool,
    enable_xmp_sync: bool,
    settings: &AppSettings,
    read_only: bool,
) -> ImageFileMetadata {
    // Atomic replacement makes ordinary listing reads safe without a global
    // metadata mutex. Only XMP read/modify/write needs a write transaction.
    let mut metadata = if sidecar_exists {
        crate::metadata::sidecar::load_sidecar_unlocked(sidecar_path)
    } else {
        ImageMetadata::default()
    };
    if enable_xmp_sync {
        // Almost every photo has nothing new to import. Those never take the sidecar lock, so a
        // listing creates no lock files. Card mode (and an unwritable directory) still reads XMP.
        if sync_metadata_from_xmp(image_path, sidecar_path, &mut metadata)
            && !read_only
            && let Ok(_guard) = lock_sidecar(sidecar_path)
        {
            metadata = crate::metadata::sidecar::load_sidecar_unlocked(sidecar_path);
            if sync_metadata_from_xmp(image_path, sidecar_path, &mut metadata)
                && let Ok(bytes) = metadata_bytes_preserving_owned(sidecar_path, &metadata)
            {
                let _ = write_file_atomic_unmerged(sidecar_path, &bytes);
            }
        }
    }

    let is_raw = crate::decode::formats::is_raw_file(image_path);
    let tm_override = resolve_tonemapper_override(settings, is_raw);
    let is_edited = is_image_edited(&metadata.adjustments, image_path, is_raw, tm_override);
    let needs_ai = crate::ai::jobs::needs_generation(&metadata.adjustments, image_path);
    ImageFileMetadata {
        is_edited,
        rating: crate::metadata::exif_processing::resolve_rating(image_path, &metadata),
        tags: metadata.tags,
        flag: metadata.flag,
        stack: metadata.stack.clone(),
        is_raw,
        needs_ai,
        // A virtual copy shows its original's photo date (#745).
        capture_time_override: if sidecar_path
            == crate::metadata::sidecar::get_primary_sidecar_path(image_path)
        {
            metadata.capture_time_override
        } else {
            crate::library::capture_dates::photo_capture_override(image_path)
        },
    }
}

fn emit_image_metadata_loaded(app_handle: &AppHandle, path: &str, metadata: &ImageFileMetadata) {
    let _ = app_handle.emit(
        "image-metadata-loaded",
        serde_json::json!({
            "path": path,
            "rating": metadata.rating,
            "flag": metadata.flag,
            "is_edited": metadata.is_edited,
            "tags": metadata.tags,
            "needs_ai": metadata.needs_ai,
            "capture_time_override": metadata.capture_time_override,
            "stack": if path.contains("?vc=") { None } else { metadata.stack.as_ref() },
        }),
    );
}

pub fn enqueue_metadata(
    app_handle: &AppHandle,
    virtual_path: String,
    image_path: PathBuf,
    sidecar_path: PathBuf,
) {
    let state = app_handle.state::<AppState>();
    let manager = &state.metadata_manager;

    let mut pending = manager.pending.lock().unwrap();
    if !pending.insert(sidecar_path.clone()) {
        return;
    }
    drop(pending);

    manager.queue.lock().unwrap().push_back(PendingMetadata {
        virtual_path,
        image_path,
        sidecar_path,
    });
    manager.cvar.notify_one();
}

// Not compute-heavy — these threads mostly block waiting on iCloud to
// materialize a file, not burning CPU — so a small fixed pool is enough and
// doesn't need a user-facing setting the way thumbnail_worker_threads does.
const METADATA_WORKER_THREADS: usize = 4;

pub fn start_metadata_workers(app_handle: tauri::AppHandle) {
    let state = app_handle.state::<AppState>();
    let manager = state.metadata_manager.clone();

    for _ in 0..METADATA_WORKER_THREADS {
        let app_clone = app_handle.clone();
        let manager_clone = manager.clone();

        std::thread::spawn(move || {
            loop {
                let item = {
                    let mut queue = manager_clone.queue.lock().unwrap();
                    while queue.is_empty() {
                        queue = manager_clone.cvar.wait(queue).unwrap();
                    }
                    queue.pop_front().unwrap()
                };

                let settings = load_settings(app_clone.clone()).unwrap_or_default();
                let enable_xmp_sync = settings.enable_xmp_sync.unwrap_or(false);

                let metadata = resolve_image_metadata(
                    &item.image_path,
                    &item.sidecar_path,
                    true,
                    enable_xmp_sync,
                    &settings,
                    false,
                );

                emit_image_metadata_loaded(&app_clone, &item.virtual_path, &metadata);

                manager_clone
                    .pending
                    .lock()
                    .unwrap()
                    .remove(&item.sidecar_path);
            }
        });
    }
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct ImageFile {
    pub path: String,
    pub(crate) modified: u64,
    #[serde(default)]
    pub(crate) size: u64,
    pub(crate) is_edited: bool,
    pub(crate) rating: u8,
    flag: Option<ImageFlag>,
    tags: Option<Vec<String>>,
    pub(crate) exif: Option<HashMap<String, String>>,
    is_virtual_copy: bool,
    is_cloud_placeholder: bool,
    is_raw: bool,
    #[serde(default)]
    is_video: bool,
    #[serde(default)]
    is_video_project: bool,
    group_id: Option<String>,
    #[serde(default)]
    stack: Option<crate::library::photo_stacks::StackMember>,
    #[serde(default)]
    needs_ai: bool,
    #[serde(default)]
    capture_time_override: Option<String>,
}

impl ImageFile {
    pub fn placeholder(path: String, modified: u64) -> Self {
        let is_raw = crate::decode::formats::is_raw_file(&path);
        let is_video = is_video_file(&path);
        let is_video_project = is_video_project_file(&path);
        Self {
            path,
            modified,
            size: 0,
            is_edited: false,
            rating: 0,
            flag: None,
            tags: None,
            exif: None,
            is_virtual_copy: false,
            is_cloud_placeholder: true,
            is_raw,
            is_video,
            is_video_project,
            group_id: None,
            stack: None,
            needs_ai: false,
            capture_time_override: None,
        }
    }
}

fn make_group_key(source_path: &Path) -> String {
    let parent = source_path.parent().unwrap_or(Path::new(""));
    let stem = source_path.file_stem().unwrap_or_default();
    format!("{}/{}", parent.to_string_lossy(), stem.to_string_lossy())
}

pub fn assign_group_ids(files: &mut [ImageFile], settings: &AppSettings) {
    let require_matching_exif = settings.require_matching_exif.unwrap_or(false);
    let group_edited_files = settings.group_edited_files.unwrap_or(true);

    #[derive(Clone)]
    struct Candidate {
        index: usize,
        source_path: PathBuf,
        key: String,
    }

    let candidates: Vec<Candidate> = files
        .iter()
        .enumerate()
        .filter(|(_, file)| {
            !file.is_virtual_copy
                && !file.is_video
                && !file.is_video_project
                && (group_edited_files || !file.is_edited)
        })
        .map(|(index, file)| {
            let (source_path, _) = parse_virtual_path(&file.path);
            let key = make_group_key(&source_path);
            Candidate {
                index,
                source_path,
                key,
            }
        })
        .collect();

    let mut stem_groups: HashMap<String, Vec<Candidate>> = HashMap::new();
    for candidate in candidates {
        stem_groups
            .entry(candidate.key.clone())
            .or_default()
            .push(candidate);
    }

    if require_matching_exif {
        let groupable_paths: Vec<PathBuf> = stem_groups
            .values()
            .filter(|candidates| candidates.len() >= 2)
            .flat_map(|candidates| candidates.iter().map(|c| c.source_path.clone()))
            .collect();
        let exif_dates: HashMap<PathBuf, Option<chrono::DateTime<chrono::Utc>>> = groupable_paths
            .par_iter()
            .map(|p| {
                (
                    p.clone(),
                    crate::metadata::exif_processing::try_get_exif_creation_date(p),
                )
            })
            .collect();

        stem_groups.retain(|_, candidates| {
            if candidates.len() < 2 {
                return false;
            }
            let first = exif_dates
                .get(&candidates[0].source_path)
                .copied()
                .flatten();
            if first.is_none() {
                return false;
            }
            candidates
                .iter()
                .skip(1)
                .all(|c| exif_dates.get(&c.source_path).copied().flatten() == first)
        });
    } else {
        stem_groups.retain(|_, candidates| candidates.len() >= 2);
    }

    for (key, candidates) in stem_groups {
        for candidate in candidates {
            files[candidate.index].group_id = Some(key.clone());
        }
    }
}

fn exif_read_pool() -> Option<&'static rayon::ThreadPool> {
    static POOL: std::sync::OnceLock<Option<rayon::ThreadPool>> = std::sync::OnceLock::new();
    POOL.get_or_init(|| {
        rayon::ThreadPoolBuilder::new()
            .num_threads(rayon::current_num_threads())
            .build()
            .ok()
    })
    .as_ref()
}

#[tauri::command]
pub async fn read_exif_for_paths(
    paths: Vec<String>,
    read_only: Option<bool>,
    folder_path: Option<String>,
    recursive: Option<bool>,
    app_handle: AppHandle,
    state: tauri::State<'_, AppState>,
) -> Result<HashMap<String, HashMap<String, String>>, String> {
    let is_hdd = state
        .thumbnail_manager
        .rotational_disk
        .load(Ordering::Relaxed);

    tauri::async_runtime::spawn_blocking(move || {
        let read_only = read_only.unwrap_or(false);
        let process_path = |virtual_path: &String| {
            exif_for_path(virtual_path, read_only).map(|map| (virtual_path.clone(), map))
        };

        let exif_data: HashMap<String, HashMap<String, String>> = if is_hdd {
            paths.iter().filter_map(process_path).collect()
        } else if let Some(pool) = exif_read_pool() {
            pool.install(|| paths.par_iter().filter_map(process_path).collect())
        } else {
            paths.par_iter().filter_map(process_path).collect()
        };

        if let Some(folder_path) = folder_path.as_deref() {
            crate::library::offline::queue_snapshot_exif(
                &app_handle,
                folder_path,
                recursive.unwrap_or(false),
                &exif_data,
            );
        }

        Ok(exif_data)
    })
    .await
    .unwrap_or_else(|e| Err(format!("Task failed: {}", e)))
}

#[tauri::command]
pub async fn update_exif_fields(
    paths: Vec<String>,
    updates: HashMap<String, String>,
) -> Result<(), String> {
    ensure_card_writable_for_paths(&paths)?;
    tauri::async_runtime::spawn_blocking(move || {
        paths.par_iter().for_each(|path| {
            let original_path = Path::new(&path);
            let primary_path = crate::metadata::sidecar::get_primary_sidecar_path(original_path);
            let temp_metadata = crate::metadata::sidecar::load_sidecar(&primary_path);
            let stamp = crate::metadata::exif_cache::get_file_stamp(original_path);

            let exif_data = temp_metadata.exif.unwrap_or_else(|| {
                if let Some(existing) =
                    crate::metadata::exif_processing::read_rrexif_sidecar(original_path)
                {
                    existing
                } else if let Ok(file) = RawFile::open_or_read(original_path) {
                    crate::metadata::exif_processing::read_exif_data_in(path, &file)
                } else {
                    HashMap::new()
                }
            });

            if let Err(error) = update_sidecar_file(&primary_path, |current| {
                if current.exif.is_none() {
                    current.exif_stamp = stamp;
                }
                let exif = current.exif.get_or_insert_with(|| exif_data.clone());
                for (k, v) in &updates {
                    let trimmed = v.trim();
                    if trimmed.is_empty() {
                        exif.remove(k);
                    } else {
                        exif.insert(k.clone(), trimmed.to_string());
                    }
                }
            }) {
                log::error!("Failed to save EXIF edits: {error}");
            } else {
                crate::adjustments::lens_correction::forget_lens_profiles(path);
            }
        });
        Ok(())
    })
    .await
    .map_err(|e| format!("Task failed: {}", e))?
}

fn match_disk_kind(disks: &Disks, canonical: &Path) -> Option<bool> {
    let mut best_match: Option<(&Path, bool)> = None;

    for disk in disks.iter() {
        let mount_point = disk.mount_point();
        if canonical.starts_with(mount_point) {
            let is_longer_match = best_match
                .map(|(current, _)| mount_point.as_os_str().len() > current.as_os_str().len())
                .unwrap_or(true);
            if is_longer_match {
                best_match = Some((mount_point, disk.kind() == sysinfo::DiskKind::HDD));
            }
        }
    }

    best_match.map(|(_, is_hdd)| is_hdd)
}

fn update_rotational_disk_flag(path: &str, app_handle: &AppHandle) {
    let state = app_handle.state::<AppState>();
    let Ok(canonical) = Path::new(path).canonicalize() else {
        return;
    };

    let cached_match = {
        let cache = state.disks_cache.lock().unwrap();
        cache
            .as_ref()
            .and_then(|disks| match_disk_kind(disks, &canonical))
    };

    match cached_match {
        Some(is_hdd) => {
            state
                .thumbnail_manager
                .rotational_disk
                .store(is_hdd, Ordering::Relaxed);
        }
        None => {
            if !state.disks_cache_refreshing.swap(true, Ordering::Relaxed) {
                let refresh_app_handle = app_handle.clone();
                thread::spawn(move || {
                    let disks = Disks::new_with_refreshed_list().unwrap_or_else(|_| {
                        Disks::new().expect("sysinfo must support this platform")
                    });
                    let state = refresh_app_handle.state::<AppState>();
                    *state.disks_cache.lock().unwrap() = Some(disks);
                    state.disks_cache_refreshing.store(false, Ordering::Relaxed);
                });
            }
        }
    }
}

pub fn modified_secs(metadata: std::io::Result<fs::Metadata>, path: &Path) -> u64 {
    let metadata = match metadata {
        Ok(m) if m.file_type().is_symlink() => fs::metadata(path),
        other => other,
    };
    metadata
        .ok()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs())
}

struct ListedImage {
    path: PathBuf,
    file_name: String,
    modified: u64,
    size: u64,
}

#[allow(clippy::too_many_arguments)]
pub fn build_image_file(
    app_handle: &AppHandle,
    settings: &AppSettings,
    source_path: &Path,
    virtual_path: String,
    sidecar_path: &Path,
    sidecar_exists: bool,
    modified: u64,
    size: u64,
    is_cloud_placeholder: bool,
    read_only: bool,
) -> ImageFile {
    if is_video_project_file(source_path) {
        return ImageFile {
            is_cloud_placeholder,
            size,
            ..ImageFile::placeholder(virtual_path, modified)
        };
    }

    let enable_xmp_sync = settings.enable_xmp_sync.unwrap_or(false);
    let is_virtual_copy = virtual_path.contains("?vc=");

    let xmp_is_placeholder = enable_xmp_sync
        && resolve_xmp_path(source_path).is_some_and(|p| self::is_cloud_placeholder(&p));

    let metadata =
        if (sidecar_exists && self::is_cloud_placeholder(sidecar_path)) || xmp_is_placeholder {
            enqueue_metadata(
                app_handle,
                virtual_path.clone(),
                source_path.to_path_buf(),
                sidecar_path.to_path_buf(),
            );
            ImageFileMetadata {
                is_edited: false,
                tags: None,
                rating: 0,
                flag: None,
                stack: None,
                is_raw: crate::decode::formats::is_raw_file(source_path),
                needs_ai: false,
                capture_time_override: None,
            }
        } else {
            resolve_image_metadata(
                source_path,
                sidecar_path,
                sidecar_exists,
                enable_xmp_sync,
                settings,
                read_only,
            )
        };

    ImageFile {
        path: virtual_path,
        modified,
        size,
        is_edited: metadata.is_edited,
        tags: metadata.tags,
        exif: None,
        is_virtual_copy,
        is_raw: metadata.is_raw,
        is_video: is_video_file(source_path),
        is_video_project: false,
        group_id: None,
        rating: metadata.rating,
        flag: metadata.flag,
        stack: if is_virtual_copy {
            None
        } else {
            metadata.stack
        },
        is_cloud_placeholder,
        needs_ai: metadata.needs_ai,
        capture_time_override: metadata.capture_time_override,
    }
}

fn collect_image_files<E: Send>(
    entries: Vec<E>,
    describe: impl Fn(E) -> ListedImage + Sync + Send,
    mut sidecars_by_path: HashMap<PathBuf, Vec<Option<String>>>,
    app_handle: &AppHandle,
) -> Vec<ImageFile> {
    let settings = load_settings(app_handle.clone()).unwrap_or_default();

    let listed: Vec<ListedImage> = entries.into_par_iter().map(describe).collect();
    let tasks: Vec<_> = listed
        .into_iter()
        .map(|image| {
            let sidecars = sidecars_by_path
                .remove(&image.path)
                .filter(|_| !is_video_project_file(&image.path));
            (image, sidecars)
        })
        .collect();

    let mut result_list: Vec<ImageFile> = tasks
        .into_par_iter()
        .flat_map_iter(|(image, sidecars)| {
            let is_cloud_placeholder = is_cloud_placeholder(&image.path);

            listing_rows(&image.path, &image.file_name, sidecars)
                .into_iter()
                .map(|row| {
                    build_image_file(
                        app_handle,
                        &settings,
                        &image.path,
                        row.virtual_path,
                        &row.sidecar_path,
                        row.sidecar_exists,
                        image.modified,
                        image.size,
                        is_cloud_placeholder,
                        false,
                    )
                })
                .collect::<Vec<_>>()
        })
        .collect();

    assign_group_ids(&mut result_list, &settings);
    result_list
}

#[tauri::command]
pub async fn list_images_in_dir(
    path: String,
    app_handle: AppHandle,
) -> Result<crate::library::offline::FolderListing, String> {
    tauri::async_runtime::spawn_blocking(move || list_folder_with_snapshot(path, false, app_handle))
        .await
        .map_err(|e| format!("Task failed: {}", e))?
}

#[tauri::command]
pub async fn list_images_recursive(
    path: String,
    app_handle: AppHandle,
) -> Result<crate::library::offline::FolderListing, String> {
    tauri::async_runtime::spawn_blocking(move || list_folder_with_snapshot(path, true, app_handle))
        .await
        .map_err(|e| format!("Task failed: {}", e))?
}

#[tauri::command]
pub fn get_supported_file_types() -> Result<serde_json::Value, String> {
    let raw_extensions: Vec<&str> = crate::decode::formats::RAW_EXTENSIONS
        .iter()
        .map(|(ext, _)| *ext)
        .collect();
    let non_raw_extensions: Vec<&str> = crate::decode::formats::NON_RAW_EXTENSIONS
        .iter()
        .chain(crate::decode::formats::OS_DECODED_EXTENSIONS)
        .copied()
        .collect();

    Ok(serde_json::json!({
        "raw": raw_extensions,
        "nonRaw": non_raw_extensions,
        "video": crate::decode::formats::VIDEO_EXTENSIONS,
        "audio": crate::decode::formats::AUDIO_EXTENSIONS,
        "videoProject": [crate::decode::formats::VIDEO_PROJECT_EXTENSION]
    }))
}

#[cfg(test)]
#[path = "rapidroom_listing_embedded_rating_tests.rs"]
mod embedded_rating_tests;

#[cfg(test)]
#[path = "rapidroom_listing_virtual_copy_listing_tests.rs"]
mod virtual_copy_listing_tests;

#[cfg(test)]
#[path = "rapidroom_listing_no_lock_files_tests.rs"]
mod no_lock_files_tests;
