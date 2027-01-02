use crate::app::settings::AppSettings;
use crate::app::settings::load_settings;
use crate::app::state::{AppState, PendingMetadata};
use crate::catalog::index::roots::{self, name_key};
use crate::catalog::index::rows::{
    Companion, DirSnapshot, ExifColumns, FileRow, ImageRow, LooseImage, SidecarFacts, Stamp,
    StoredDir, StoredFile, default_row, exif_columns,
};
use crate::catalog::index::{self, rapidroom_volumes as volumes, scanner};
use crate::decode::formats::{is_supported_media_file, is_video_file, is_video_project_file};
use crate::decode::rapidroom_image_loader::RawFile;
use crate::library::file_ops::{
    is_card_read_only_path, is_cloud_placeholder, is_video_companion_of, video_companion_stem,
};
use crate::library::sidecars::{parse_sidecar_name, parse_virtual_path};
use crate::library::{rapidroom_moved_photos, rapidroom_thumbnail_order};
use crate::metadata::sidecar::{ImageFlag, Meta, get_primary_sidecar_path, is_image_edited};
use crate::render::options::resolve_tonemapper_override;
use anyhow::Result;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::{fs, thread};
use tauri::{AppHandle, Emitter, Manager};

/// `None` when the edits can't be read now: then the grid keeps what it shows.
pub fn rating_and_edited(path_str: &str, settings: &AppSettings) -> Option<(u8, bool)> {
    let (source_path, sidecar_path) = parse_virtual_path(path_str);
    let metadata = photo_metadata(
        &source_path,
        &sidecar_path,
        settings.enable_xmp_sync.unwrap_or(false),
    )
    .ok()?;
    let is_raw = crate::decode::formats::is_raw_file(&source_path);
    let tm_override = resolve_tonemapper_override(settings, is_raw);
    Some((
        metadata.meta.rating,
        is_image_edited(&metadata.adjustments, &source_path, is_raw, tm_override),
    ))
}

fn needs_ai(facts: &SidecarFacts, source_path: &Path) -> bool {
    facts
        .ai_adjustments
        .as_deref()
        .and_then(|adjustments| serde_json::from_str::<Value>(adjustments).ok())
        .is_some_and(|adjustments| crate::ai::jobs::needs_generation(&adjustments, source_path))
}

fn emit_image_metadata_loaded(app_handle: &AppHandle, path: &str, file: &ImageFile) {
    let _ = app_handle.emit(
        "image-metadata-loaded",
        serde_json::json!({
            "path": path,
            "rating": file.rating,
            "flag": file.flag,
            "is_edited": file.is_edited,
            "tags": file.tags,
            "label": file.label,
            "keywords": file.keywords,
            "from_ai": file.from_ai,
            "stack": file.stack,
            "needs_ai": file.needs_ai,
            "capture_time_override": file.capture_time_override,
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
        attempts: 0,
        due: None,
    });
    manager.cvar.notify_one();
}

// Not compute-heavy — these threads mostly block waiting on iCloud to
// materialize a file, not burning CPU — so a small fixed pool is enough and
// doesn't need a user-facing setting the way thumbnail_worker_threads does.
const METADATA_WORKER_THREADS: usize = 4;
const METADATA_RETRIES: u32 = 4;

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
                    loop {
                        let now = std::time::Instant::now();
                        if let Some(at) = queue
                            .iter()
                            .position(|item| item.due.is_none_or(|due| due <= now))
                        {
                            break queue.remove(at).unwrap();
                        }
                        queue = match queue.iter().filter_map(|item| item.due).min() {
                            Some(due) => {
                                manager_clone
                                    .cvar
                                    .wait_timeout(queue, due.saturating_duration_since(now))
                                    .unwrap()
                                    .0
                            }
                            None => manager_clone.cvar.wait(queue).unwrap(),
                        };
                    }
                };

                let stamp = Stamp::read(&item.sidecar_path);
                let metadata = match crate::metadata::xmp::try_load_shown(
                    &item.image_path,
                    &item.sidecar_path,
                    false,
                ) {
                    Ok(metadata) => metadata,
                    Err(e)
                        if item.attempts >= METADATA_RETRIES
                            && e.kind() == std::io::ErrorKind::InvalidData =>
                    {
                        Default::default()
                    }
                    Err(_) if item.attempts < METADATA_RETRIES => {
                        let due = std::time::Instant::now()
                            + std::time::Duration::from_millis(500 << item.attempts);
                        manager_clone
                            .queue
                            .lock()
                            .unwrap()
                            .push_back(PendingMetadata {
                                attempts: item.attempts + 1,
                                due: Some(due),
                                ..item
                            });
                        manager_clone.cvar.notify_one();
                        continue;
                    }
                    Err(_) => {
                        manager_clone
                            .pending
                            .lock()
                            .unwrap()
                            .remove(&item.sidecar_path);
                        continue;
                    }
                };
                let row = index::sidecar_row(&metadata, &item.image_path, None);
                let file = image_file(
                    &item.image_path,
                    item.virtual_path.clone(),
                    0,
                    0,
                    false,
                    &row,
                    RowOrigin::Disk,
                );
                emit_image_metadata_loaded(&app_clone, &item.virtual_path, &file);
                if Stamp::read(&item.sidecar_path) == stamp {
                    index::note_sidecar(&item.image_path, &item.sidecar_path, &metadata, stamp);
                }

                manager_clone
                    .pending
                    .lock()
                    .unwrap()
                    .remove(&item.sidecar_path);
            }
        });
    }
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct ImageFile {
    pub path: String,
    pub(crate) modified: u64,
    #[serde(default)]
    pub(crate) size: u64,
    pub(crate) is_edited: bool,
    pub(crate) rating: u8,
    flag: Option<ImageFlag>,
    tags: Option<Vec<String>>,
    label: Option<String>,
    #[serde(default)]
    keywords: Vec<Vec<String>>,
    #[serde(default)]
    from_ai: Vec<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    stack: Option<crate::library::photo_stacks::StackMember>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) exif: Option<HashMap<String, String>>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    is_virtual_copy: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    is_cloud_placeholder: bool,
    is_raw: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    is_video: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    is_video_project: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    group_id: Option<String>,
    #[serde(default)]
    needs_ai: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    is_offline: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) is_pending: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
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
            label: None,
            keywords: Vec::new(),
            from_ai: Vec::new(),
            stack: None,
            exif: None,
            is_virtual_copy: false,
            is_cloud_placeholder: true,
            is_raw,
            is_video,
            is_video_project,
            group_id: None,
            needs_ai: false,
            is_offline: false,
            is_pending: false,
            capture_time_override: None,
        }
    }
}

#[derive(Clone, Copy)]
enum RowOrigin<'a> {
    Disk,
    Catalog {
        primary_override: Option<&'a str>,
        offline: bool,
    },
}

fn image_file(
    source_path: &Path,
    virtual_path: String,
    modified: u64,
    size: u64,
    is_cloud_placeholder: bool,
    row: &ImageRow,
    origin: RowOrigin,
) -> ImageFile {
    let is_offline = matches!(origin, RowOrigin::Catalog { offline: true, .. });
    if is_video_project_file(source_path) {
        return ImageFile {
            is_cloud_placeholder,
            size,
            is_offline,
            ..ImageFile::placeholder(virtual_path, modified)
        };
    }
    let facts = &row.facts;
    let is_virtual_copy = virtual_path.contains("?vc=");
    let is_pending = row.pending && !is_offline && !waits_for_cloud(&virtual_path);
    // A virtual copy shows its original's photo date (#745).
    let capture_time_override = if is_virtual_copy {
        match origin {
            RowOrigin::Disk => crate::library::capture_dates::photo_capture_override(source_path),
            RowOrigin::Catalog {
                primary_override, ..
            } => primary_override.map(str::to_string),
        }
    } else {
        facts.capture_time_override.clone()
    };
    ImageFile {
        is_virtual_copy,
        path: virtual_path,
        modified,
        size,
        is_edited: facts.edited,
        rating: facts.rating,
        flag: facts.flag,
        tags: crate::metadata::sidecar::flat_tags(
            facts.label.as_deref(),
            &facts.keywords,
            &facts.from_ai,
        ),
        label: facts.label.clone(),
        keywords: facts.keywords.clone(),
        from_ai: facts.from_ai.clone(),
        stack: facts.stack.clone(),
        exif: None,
        is_cloud_placeholder,
        is_raw: crate::decode::formats::is_raw_file(source_path),
        is_video: is_video_file(source_path),
        is_video_project: false,
        group_id: None,
        needs_ai: !is_offline && !row.pending && needs_ai(facts, source_path),
        is_offline,
        is_pending,
        capture_time_override,
    }
}

pub(crate) fn make_group_key(source_path: &Path) -> String {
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
        offline: bool,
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
            let source_path = PathBuf::from(crate::catalog::query::split_virtual(&file.path).0);
            let key = make_group_key(&source_path);
            Candidate {
                index,
                source_path,
                key,
                offline: file.is_offline,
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
        let (offline, online): (Vec<&Candidate>, Vec<&Candidate>) = stem_groups
            .values()
            .filter(|candidates| candidates.len() >= 2)
            .flatten()
            .partition(|candidate| candidate.offline);
        let mut exif_dates: HashMap<PathBuf, Option<chrono::DateTime<chrono::Utc>>> = online
            .par_iter()
            .map(|candidate| {
                (
                    candidate.source_path.clone(),
                    crate::metadata::exif_processing::try_get_exif_creation_date(
                        &candidate.source_path,
                    ),
                )
            })
            .collect();
        exif_dates.extend(rapidroom_offline::creation_dates(
            offline.iter().map(|candidate| &candidate.source_path),
        ));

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

pub fn io_pool() -> Option<&'static rayon::ThreadPool> {
    static POOL: std::sync::OnceLock<Option<rayon::ThreadPool>> = std::sync::OnceLock::new();
    POOL.get_or_init(|| {
        rayon::ThreadPoolBuilder::new()
            .num_threads(rayon::current_num_threads())
            .build()
            .ok()
    })
    .as_ref()
}

fn shown_exif(virtual_path: &str) -> Option<(String, HashMap<String, String>)> {
    let (source_path, sidecar_path) = parse_virtual_path(virtual_path);
    let source_path_str = source_path.to_string_lossy().to_string();
    let mut metadata = crate::metadata::sidecar::load_sidecar(&sidecar_path);
    let stored = metadata
        .exif
        .take()
        .filter(|_| {
            sidecar_path == crate::metadata::sidecar::get_primary_sidecar_path(&source_path)
        })
        .or_else(|| crate::metadata::exif_processing::read_rrexif_sidecar(&source_path));

    let map = if let Some(sidecar_exif) = stored {
        sidecar_exif
    } else if is_cloud_placeholder(&source_path) {
        HashMap::new()
    } else if is_video_file(&source_path_str) {
        crate::metadata::sidecar::read_exif_data(&source_path_str, &[])
    } else if let Ok(file) = RawFile::open_or_read(&source_path) {
        crate::metadata::sidecar::read_exif_data_from_file(&source_path_str, &file, false)
    } else {
        HashMap::new()
    };
    if map.is_empty() {
        None
    } else {
        Some((virtual_path.to_string(), map))
    }
}

const INDEXED_PHOTOS: &str =
    "FROM dirs d JOIN files f ON f.dir_id = d.dir_id JOIN images i ON i.file_id = f.file_id
  WHERE d.root_id = ?1 AND d.rel_path = ?2";
const CURRENT_PHOTOS: &str = "AND f.kind = 'photo' AND f.cloud = 0 AND f.exif_state IN (1, 2)
     AND (i.pending = 0 OR i.sidecar_size IS NULL)";

// Without the names, a request for the photos in view reads the camera data of the whole folder.
const WANTED_NAMES: &str = "AND f.name IN (SELECT value FROM json_each(?3))";

fn indexed_photos_query(columns: &str, filter: &str) -> String {
    format!("SELECT f.name, i.copy_tag, {columns} {INDEXED_PHOTOS} {WANTED_NAMES} {filter}")
}

fn indexed_photos<T>(
    paths: &[String],
    columns: &str,
    filter: &str,
    read: impl Fn(&rusqlite::Row) -> rusqlite::Result<T>,
) -> Vec<Option<T>> {
    let mut found: Vec<Option<T>> = paths.iter().map(|_| None).collect();
    let Some(index) = index::get() else {
        return found;
    };
    let mut by_dir: HashMap<&Path, HashMap<(String, &str), usize>> = HashMap::new();
    let sources: Vec<PathBuf> = paths
        .iter()
        .map(|path| parse_virtual_path(path).0)
        .collect();
    for (slot, (path, source)) in paths.iter().zip(&sources).enumerate() {
        if let (Some(dir), Some(name)) = (source.parent(), source.file_name()) {
            let copy_tag = crate::catalog::query::split_virtual(path).1;
            by_dir
                .entry(dir)
                .or_default()
                .insert((name.to_string_lossy().into_owned(), copy_tag), slot);
        }
    }
    index::barrier();
    let _ = index.read(|conn| {
        let mut statement = conn.prepare_cached(&indexed_photos_query(columns, filter))?;
        for (dir, wanted) in &by_dir {
            let Some((root, rel)) = roots::locate_dir(dir) else {
                continue;
            };
            let names: Vec<&str> = wanted.keys().map(|(name, _)| name.as_str()).collect();
            let names = serde_json::to_string(&names).unwrap_or_default();
            let mut rows = statement.query(rusqlite::params![root.id, rel, names])?;
            while let Some(row) = rows.next()? {
                let name: String = row.get(0)?;
                let copy_tag: String = row.get(1)?;
                if let Some(&slot) = wanted.get(&(name, copy_tag.as_str())) {
                    found[slot] = Some(read(row)?);
                }
            }
        }
        Ok(())
    });
    found
}

fn indexed_exif(paths: &[String], filter: &str) -> Vec<Option<Option<HashMap<String, String>>>> {
    indexed_photos(paths, "f.exif", filter, |row| {
        let map: HashMap<String, String> = row
            .get::<_, Option<String>>(2)?
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default();
        Ok((!map.is_empty()).then_some(map))
    })
}

fn read_exif_files(
    paths: &[&String],
    is_hdd: bool,
    background: bool,
) -> HashMap<String, HashMap<String, String>> {
    if is_hdd {
        paths.iter().filter_map(|path| shown_exif(path)).collect()
    } else if background {
        rapidroom_thumbnail_order::read_rest_of_folder(|| {
            paths
                .par_iter()
                .filter_map(|path| {
                    rapidroom_thumbnail_order::let_thumbnails_go_first(Path::new(path));
                    shown_exif(path)
                })
                .collect()
        })
    } else if let Some(pool) = io_pool() {
        pool.install(|| {
            paths
                .par_iter()
                .filter_map(|path| shown_exif(path))
                .collect()
        })
    } else {
        paths
            .par_iter()
            .filter_map(|path| shown_exif(path))
            .collect()
    }
}

fn exif_for_paths(
    paths: &[String],
    is_hdd: bool,
    all_offline: bool,
    background: bool,
) -> HashMap<String, HashMap<String, String>> {
    let (offline, online) = rapidroom_offline::split(paths, all_offline);
    let mut exif = online_exif_for_paths(&online, is_hdd, background);
    exif.extend(rapidroom_offline::exif(offline));
    exif
}

fn online_exif_for_paths(
    paths: &[String],
    is_hdd: bool,
    background: bool,
) -> HashMap<String, HashMap<String, String>> {
    let indexed = indexed_exif(paths, CURRENT_PHOTOS);
    let unindexed: Vec<&String> = paths
        .iter()
        .zip(&indexed)
        .filter(|(_, found)| found.is_none())
        .map(|(path, _)| path)
        .collect();
    let mut exif_data = read_exif_files(&unindexed, is_hdd, background);
    exif_data.extend(
        paths
            .iter()
            .zip(indexed)
            .filter_map(|(path, found)| Some((path.clone(), found??))),
    );
    exif_data
}

#[derive(Serialize, Default)]
pub struct SortValues(
    Option<String>,
    Option<i64>,
    Option<f64>,
    Option<f64>,
    Option<f64>,
);

impl From<ExifColumns> for SortValues {
    fn from(columns: ExifColumns) -> Self {
        Self(
            columns.capture_time,
            columns.iso,
            columns.shutter,
            columns.aperture,
            columns.focal,
        )
    }
}

fn indexed_sort_values(paths: &[String], filter: &str) -> Vec<Option<SortValues>> {
    indexed_photos(
        paths,
        "i.capture_time, i.iso, i.shutter, i.aperture, i.focal",
        filter,
        |row| {
            Ok(SortValues(
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
                row.get(5)?,
                row.get(6)?,
            ))
        },
    )
}

fn sort_values_for_paths(paths: &[String], is_hdd: bool, all_offline: bool) -> Vec<SortValues> {
    let (offline, online) = rapidroom_offline::split(paths, all_offline);
    let mut values: HashMap<String, SortValues> = online_sort_values(&online, is_hdd)
        .into_iter()
        .zip(online)
        .map(|(values, path)| (path, values))
        .collect();
    values.extend(rapidroom_offline::sort_values(offline));
    paths
        .iter()
        .map(|path| values.remove(path).unwrap_or_default())
        .collect()
}

fn online_sort_values(paths: &[String], is_hdd: bool) -> Vec<SortValues> {
    let indexed = indexed_sort_values(paths, CURRENT_PHOTOS);
    let unindexed: Vec<&String> = paths
        .iter()
        .zip(&indexed)
        .filter(|(_, found)| found.is_none())
        .map(|(path, _)| path)
        .collect();
    let mut exif = read_exif_files(&unindexed, is_hdd, false);
    paths
        .iter()
        .zip(indexed)
        .map(|(path, found)| {
            found.unwrap_or_else(|| {
                exif.remove(path)
                    .map(|exif| exif_columns(&exif).into())
                    .unwrap_or_default()
            })
        })
        .collect()
}

async fn read_exif_gated<T: Send + 'static>(
    state: tauri::State<'_, AppState>,
    read: impl FnOnce(bool) -> T + Send + 'static,
) -> Result<T, String> {
    let manager = state.thumbnail_manager.clone();
    let is_hdd = manager.rotational_disk.load(Ordering::Relaxed);
    tauri::async_runtime::spawn_blocking(move || {
        let _disk = is_hdd.then(|| {
            manager
                .io_gate
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
        });
        read(is_hdd)
    })
    .await
    .map_err(|e| format!("Task failed: {}", e))
}

fn keep_exif_fields(exif: &mut HashMap<String, HashMap<String, String>>, fields: &[String]) {
    for values in exif.values_mut() {
        values.retain(|field, _| fields.contains(field));
    }
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn read_exif_for_paths(
    read_only: Option<bool>,
    paths: Vec<String>,
    folder_path: Option<String>,
    recursive: Option<bool>,
    offline: Option<bool>,
    // The rest of a folder, which waits for the thumbnails of the photos on the screen.
    background: Option<bool>,
    // Only these of each photo: the Library keeps them for the whole folder.
    fields: Option<Vec<String>>,
    app_handle: AppHandle,
    state: tauri::State<'_, AppState>,
) -> Result<HashMap<String, HashMap<String, String>>, String> {
    read_exif_gated(state, move |is_hdd| {
        let is_read_only = read_only.unwrap_or(false)
            || paths.iter().any(|p| is_card_read_only_path(Path::new(p)));
        let mut exif_data = if is_read_only {
            paths
                .iter()
                .filter_map(|path| {
                    rapidroom_listing::exif_for_path(path, true).map(|map| (path.clone(), map))
                })
                .collect()
        } else {
            exif_for_paths(
                &paths,
                is_hdd,
                offline.unwrap_or(false),
                background.unwrap_or(false),
            )
        };
        // Rewriting the snapshot of an offline folder would move its "last seen" date.
        if !is_read_only
            && let Some(folder_path) = folder_path.as_deref()
            && !offline.unwrap_or(false)
            && !crate::library::offline::is_offline_path(Path::new(folder_path))
        {
            crate::library::offline::queue_snapshot_exif(
                &app_handle,
                folder_path,
                recursive.unwrap_or(false),
                &exif_data,
            );
        }
        if let Some(fields) = fields {
            keep_exif_fields(&mut exif_data, &fields);
        }
        exif_data
    })
    .await
}

#[tauri::command]
pub async fn read_sort_values(
    paths: Vec<String>,
    offline: Option<bool>,
    state: tauri::State<'_, AppState>,
) -> Result<Vec<SortValues>, String> {
    read_exif_gated(state, move |is_hdd| {
        sort_values_for_paths(&paths, is_hdd, offline.unwrap_or(false))
    })
    .await
}

#[tauri::command]
pub async fn update_exif_fields(
    paths: Vec<String>,
    updates: HashMap<String, String>,
) -> Result<(), String> {
    crate::library::file_ops::ensure_card_writable_for_paths(&paths)?;
    tauri::async_runtime::spawn_blocking(move || write_exif_fields(&paths, &updates))
        .await
        .map_err(|e| format!("Task failed: {}", e))?
}

pub(crate) fn write_exif_fields(
    paths: &[String],
    updates: &HashMap<String, String>,
) -> Result<(), String> {
    let save = |path: &String| {
        let original_path = Path::new(path);
        let primary_path = crate::metadata::sidecar::get_primary_sidecar_path(original_path);
        // Read before the sidecar is locked or created: an unread file saves nothing.
        let mut source = crate::metadata::sidecar::load_sidecar(&primary_path);
        if let Err(e) = crate::metadata::sidecar::fill_missing_exif(&mut source, original_path) {
            log::warn!("Could not read {}: {}", original_path.display(), e);
            return false;
        }

        let saved =
            crate::metadata::sidecar::update_sidecar(&primary_path, original_path, |metadata| {
                if metadata.exif.is_none() {
                    metadata.exif = source.exif.take();
                }
                let exif_data = metadata.exif.get_or_insert_default();

                for (k, v) in updates {
                    let trimmed = v.trim();
                    if trimmed.is_empty() {
                        exif_data.remove(k);
                    } else {
                        exif_data.insert(k.clone(), trimmed.to_string());
                    }
                }
            });
        if let Err(e) = saved {
            log::warn!("Could not save {}: {e}", primary_path.display());
            return false;
        }
        crate::adjustments::lens_correction::forget_lens_profiles(path);
        true
    };
    let unsaved = paths.par_iter().map(save).filter(|saved| !saved).count();
    if unsaved > 0 {
        return Err(format!(
            "Could not read or save {unsaved} of {} photos, so their metadata was not changed",
            paths.len()
        ));
    }
    Ok(())
}

fn update_rotational_disk_flag(path: &str, app_handle: &AppHandle) {
    let rotational = roots::locate_dir(Path::new(path)).is_some_and(|(root, _)| root.rotational);
    app_handle
        .state::<AppState>()
        .thumbnail_manager
        .rotational_disk
        .store(rotational, Ordering::Relaxed);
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

/// Raise this when a value that a stored listing keeps is worked out differently: rating, flag, texts,
/// `edited`, `thumb_key`, or a new one that an older build does not keep up to date (2: `gps_own`).
/// Unchanged photos keep their old value until then. The app version is not in
/// the key, because every update would read all sidecars and raw headers of the library again (#1071).
const LISTED_VALUES: u32 = 2;

pub struct ListingContext {
    pub settings: AppSettings,
    pub key: String,
    pub videos_supported: bool,
    pub fill: Fill,
}

fn presets_stamp(settings: &AppSettings) -> Option<Stamp> {
    let defaults = &settings.develop_defaults;
    let uses_presets = defaults.preset_id.is_some()
        || defaults.cameras.iter().any(|rule| rule.preset_id.is_some());
    if !uses_presets {
        return None;
    }
    let dir = crate::catalog::app()?.path().app_data_dir().ok()?;
    Stamp::read(&dir.join("presets").join("presets.json"))
}

impl ListingContext {
    pub fn current() -> ListingContext {
        let settings = index::current_settings();
        index::set_edit_context(&settings);
        let videos_supported = crate::video::libav::get().is_some();
        let presets = presets_stamp(&settings);
        let key_source = serde_json::json!([
            LISTED_VALUES,
            index::schema::SCHEMA_VERSION,
            resolve_tonemapper_override(&settings, true),
            resolve_tonemapper_override(&settings, false),
            crate::library::thumbnails::thumbnail_render_key(&settings, true),
            crate::library::thumbnails::thumbnail_render_key(&settings, false),
            settings.develop_defaults,
            presets.map(|stamp| (stamp.size, stamp.mtime)),
            videos_supported,
        ]);
        let key = blake3::hash(key_source.to_string().as_bytes()).to_hex()[..16].to_string();
        ListingContext {
            settings,
            key,
            videos_supported,
            fill: Fill::All,
        }
    }
}

type SidecarEntries = Vec<(Option<String>, Option<Stamp>)>;

#[derive(Default)]
struct DirEntries {
    media: Vec<(String, Option<Stamp>)>,
    sidecars: HashMap<String, SidecarEntries>,
    xmps: Vec<(String, Option<Stamp>)>,
    companions: Vec<(String, Option<Stamp>)>,
    subdirs: Vec<String>,
    leftovers: Vec<PathBuf>,
}

fn has_extension(name: &str, extensions: &[&str]) -> bool {
    Path::new(name)
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| extensions.iter().any(|e| e.eq_ignore_ascii_case(ext)))
}

fn add_sidecar(
    entries: &mut DirEntries,
    source_name: &str,
    copy_id: Option<&str>,
    stamp: Option<Stamp>,
) {
    let list = entries.sidecars.entry(source_name.to_string()).or_default();
    match list.iter_mut().find(|(tag, _)| tag.as_deref() == copy_id) {
        Some((_, existing)) => *existing = stamp,
        None => list.push((copy_id.map(str::to_string), stamp)),
    }
}

fn read_entries(dir: &Path, videos_supported: bool) -> std::io::Result<DirEntries> {
    let mut entries = DirEntries::default();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry
            .file_name()
            .into_string()
            .unwrap_or_else(|os| os.to_string_lossy().into_owned());
        let file_type = match entry.file_type() {
            Ok(file_type) => file_type,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e),
        };
        if file_type.is_dir() {
            if !is_skipped_dir(&entry) {
                entries.subdirs.push(name);
            }
            continue;
        }
        let path = entry.path();
        if file_type.is_symlink() && path.is_dir() {
            continue;
        }
        let stamp = || {
            let metadata = if file_type.is_symlink() {
                fs::metadata(&path)
            } else {
                entry.metadata()
            };
            metadata.ok().map(|metadata| Stamp::of(&metadata))
        };
        if let Some((source_name, copy_id)) = parse_sidecar_name(&name) {
            let stamp = stamp();
            if copy_id.is_some() || stamp.is_none_or(|stamp| stamp.size > 0) {
                add_sidecar(&mut entries, source_name, copy_id, stamp);
            }
        } else if is_supported_media_file(&name, || videos_supported) {
            entries.media.push((name, stamp()));
        } else if has_extension(&name, &["xmp"]) {
            entries.xmps.push((name, stamp()));
        } else if video_companion_stem(&name).is_some() {
            entries.companions.push((name, stamp()));
        } else if rapidroom_listing::is_leftover_name(&name) {
            entries.leftovers.push(path);
        }
    }
    Ok(entries)
}

/// Whether `dir` has no photos, videos or folders that a listing would show.
pub(crate) fn lists_nothing(dir: &Path, videos_supported: bool) -> std::io::Result<bool> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let shown = if entry.file_type()?.is_dir() {
            !is_skipped_dir(&entry)
        } else {
            is_supported_media_file(entry.file_name(), || videos_supported)
        };
        if shown {
            return Ok(false);
        }
    }
    Ok(true)
}

fn xmp_owners(entries: &DirEntries) -> HashMap<String, Vec<String>> {
    let owners =
        crate::metadata::xmp::xmp_owners(entries.media.iter().map(|(name, _)| name.as_str()));
    entries
        .xmps
        .iter()
        .filter_map(|(name, _)| Some((name_key(name), owners.get(&name.to_lowercase())?.clone())))
        .collect()
}

#[derive(Default)]
struct XmpView {
    pending: HashSet<String>,
    shown: HashMap<String, Meta>,
    touched: HashSet<String>,
}

fn reconcile_xmps(dir: &Path, entries: &DirEntries) -> XmpView {
    let mut view = XmpView::default();
    if entries.xmps.is_empty() || !crate::metadata::xmp::updates_xmp() {
        return view;
    }
    let stamps = index::xmp_states_in(dir);
    let owners = xmp_owners(entries);
    for (xmp_name, stamp) in &entries.xmps {
        let Some(names) = owners.get(&name_key(xmp_name)) else {
            continue;
        };
        if is_cloud_placeholder(&dir.join(xmp_name)) {
            view.pending.extend(names.iter().cloned());
            continue;
        }
        let unchanged = stamp.is_some_and(|stamp| {
            stamps
                .get(xmp_name)
                .is_some_and(|stored| index::xmp_stamp_matches((stored.size, stored.mtime), stamp))
        });
        for name in names.iter().filter(|name| !is_video_project_file(name)) {
            let has_sidecar = entries
                .sidecars
                .get(name)
                .is_some_and(|list| list.iter().any(|(tag, _)| tag.is_none()));
            let another = view.shown.remove(name).is_some();
            if !unchanged || another {
                view.touched.insert(name.clone());
            } else if !has_sidecar && !view.touched.contains(name) {
                view.shown
                    .insert(name.clone(), recorded_values(&stamps[xmp_name].base));
            }
        }
    }
    view
}

pub fn virtual_path(source: &str, copy_tag: &str) -> String {
    if copy_tag.is_empty() {
        source.to_string()
    } else {
        format!("{}?vc={}", source, copy_tag)
    }
}

fn unread_row(
    virtual_path: &str,
    source: &Path,
    sidecar_path: &Path,
    copy_tag: String,
    sidecar: Option<Stamp>,
) -> ImageRow {
    if let Some(app) = crate::catalog::app() {
        enqueue_metadata(
            app,
            virtual_path.to_string(),
            source.to_path_buf(),
            sidecar_path.to_path_buf(),
        );
    }
    ImageRow {
        copy_tag,
        sidecar,
        pending: true,
        facts: SidecarFacts::default(),
        thumb_key: None,
    }
}

fn build_file_rows(
    dir: &Path,
    entries: &DirEntries,
    stored: Option<&StoredDir>,
    was_listed: bool,
    xmp: &XmpView,
    fill: Fill,
) -> Vec<FileRow> {
    let stored_files: HashMap<&str, &StoredFile> = stored
        .map(|dir| {
            dir.files
                .iter()
                .map(|(name, file)| (name.as_str(), file))
                .collect()
        })
        .unwrap_or_default();
    entries
        .media
        .par_iter()
        .map(|(name, stamp)| {
            let source = dir.join(name);
            // A link to nowhere has no values to wait for.
            let dead_link = stamp.is_none() && source.is_symlink();
            let stamp = stamp.unwrap_or_default();
            let cloud = is_cloud_placeholder(&source);
            let known = stored_files
                .get(name.as_str())
                .filter(|file| file.stamp == stamp);
            let touched = xmp.touched.contains(name);
            let previous = known.filter(|_| was_listed && !touched);
            let sidecars = entries
                .sidecars
                .get(name)
                .filter(|_| !is_video_project_file(name));
            let meta = if touched {
                (!fill.is_over())
                    .then(|| rapidroom_pending::shown_values(&source))
                    .flatten()
            } else {
                xmp.shown.get(name).cloned()
            };
            let xmp_unread = touched && meta.is_none();
            let later = |tag: &str, sidecar: Option<Stamp>| {
                rapidroom_pending::later(known.copied(), tag, sidecar)
            };
            // Left to whoever listed the folder: the grid reads these itself.
            let waiting = |tag: &str, sidecar: Option<Stamp>| {
                previous
                    .filter(|_| matches!(fill, Fill::Changed))
                    .and_then(|file| {
                        file.images.iter().find(|image| {
                            image.pending && image.copy_tag == tag && image.sidecar == sidecar
                        })
                    })
                    .cloned()
            };
            let shown = |row: ImageRow| match &meta {
                Some(meta) if row.copy_tag.is_empty() => ImageRow {
                    facts: row.facts.with_meta(meta),
                    ..row
                },
                _ => row,
            };
            let mut images: Vec<ImageRow> = sidecars
                .into_iter()
                .flatten()
                .map(|(copy_tag, sidecar_stamp)| {
                    let tag = copy_tag.clone().unwrap_or_default();
                    let virtual_path = virtual_path(&source.to_string_lossy(), &tag);
                    let (_, sidecar_path) = parse_virtual_path(&virtual_path);
                    let unread = |tag: String| {
                        unread_row(&virtual_path, &source, &sidecar_path, tag, *sidecar_stamp)
                    };
                    // The grid keeps the stars and the edited mark it had.
                    let not_read = |tag: String| {
                        let known = later(&tag, *sidecar_stamp);
                        ImageRow {
                            facts: known.facts,
                            thumb_key: known.thumb_key,
                            ..unread(tag)
                        }
                    };
                    if is_cloud_placeholder(&sidecar_path) || xmp.pending.contains(name) {
                        return unread(tag);
                    }
                    if tag.is_empty() && xmp_unread {
                        return later(&tag, *sidecar_stamp);
                    }
                    let reused = previous.and_then(|file| {
                        file.images.iter().find(|image| {
                            image.copy_tag == tag
                                && !image.pending
                                && sidecar_stamp.is_some()
                                && image.sidecar == *sidecar_stamp
                        })
                    });
                    if reused.is_none() {
                        if let Some(row) = waiting(&tag, *sidecar_stamp) {
                            return row;
                        }
                        if fill.is_over() {
                            return later(&tag, *sidecar_stamp);
                        }
                    }
                    shown(match reused {
                        Some(image) => image.clone(),
                        None => match crate::metadata::sidecar::try_load_stamped(&sidecar_path) {
                            Ok((metadata, read)) if read.is_some() => ImageRow {
                                copy_tag: tag,
                                thumb_key: Some(index::thumbnail_key(
                                    &virtual_path,
                                    stamp,
                                    Some(&metadata),
                                )),
                                ..index::sidecar_row(&metadata, &source, read)
                            },
                            Ok(_) => return not_read(tag),
                            Err(e) => {
                                log::warn!(
                                    "Sidecar {} not read yet: {}",
                                    sidecar_path.display(),
                                    e
                                );
                                return not_read(tag);
                            }
                        },
                    })
                })
                .collect();
            if !images.iter().any(|image| image.copy_tag.is_empty()) {
                let previous_original = previous.and_then(|file| {
                    file.images
                        .iter()
                        .find(|image| image.copy_tag.is_empty() && image.sidecar.is_none())
                });
                let thumb_key = previous_original
                    .and_then(|image| image.thumb_key.clone())
                    .or_else(|| index::unedited_thumbnail_key(&source, stamp));
                // No .rrdata yet. Cache the camera's stars with the source stamp, without
                // downloading a cloud placeholder or creating a sidecar just to list it.
                let needs_rating = !cloud
                    && !dead_link
                    && !touched
                    && !is_video_project_file(name)
                    && match &meta {
                        Some(meta) => meta.rating == 0 && !meta.rating_is_explicit,
                        None => !is_video_file(name),
                    };
                let row = waiting("", None).unwrap_or_else(|| {
                    if xmp_unread {
                        return ImageRow {
                            thumb_key,
                            ..later("", None)
                        };
                    }
                    let mut row = shown(ImageRow {
                        thumb_key,
                        ..default_row("")
                    });
                    if needs_rating {
                        let rating = previous_original
                            .filter(|image| {
                                meta.is_none()
                                    && !image.pending
                                    && previous.is_some_and(|file| !file.cloud)
                            })
                            .map(|image| image.facts.rating)
                            .or_else(|| rapidroom_pending::camera_rating(&source, fill));
                        row.pending = rating.is_none();
                        row.facts.rating = rating.unwrap_or(later("", None).facts.rating);
                    }
                    row
                });
                images.insert(0, row);
            }
            FileRow {
                name: name.clone(),
                stamp,
                cloud,
                images,
            }
        })
        .collect()
}

fn companion_rows(entries: &DirEntries) -> Vec<Companion> {
    let videos: HashMap<String, &String> = entries
        .media
        .iter()
        .filter(|(name, _)| is_video_file(name))
        .filter_map(|(name, _)| {
            Path::new(name)
                .file_stem()
                .map(|stem| (name_key(&stem.to_string_lossy()), name))
        })
        .collect();
    entries
        .companions
        .iter()
        .filter_map(|(name, stamp)| {
            let owner = videos
                .get(&name_key(video_companion_stem(name)?))
                .or_else(|| {
                    videos
                        .values()
                        .find(|video| is_video_companion_of(Path::new(video), name))
                })?;
            Some(Companion {
                name: name.clone(),
                stamp: stamp.unwrap_or_default(),
                owner: (*owner).clone(),
            })
        })
        .collect()
}

fn stored_dir(root_id: &str, rel_path: &str) -> Option<StoredDir> {
    index::get()?
        .read(|conn| index::rows::read_tree(conn, root_id, rel_path, false))
        .ok()?
        .into_iter()
        .next()
}

fn same_images(stored: &[ImageRow], images: &[ImageRow], visible_only: bool) -> bool {
    stored.len() == images.len()
        && images.iter().all(|image| {
            stored.iter().any(|previous| {
                previous.copy_tag == image.copy_tag
                    && previous.pending == image.pending
                    && previous.facts == image.facts
                    && (visible_only
                        || (previous.sidecar == image.sidecar
                            && previous.thumb_key == image.thumb_key))
            })
        })
}

fn compare_rows(stored: Option<&StoredDir>, files: &[FileRow]) -> (bool, bool) {
    let Some(stored) = stored else {
        return (!files.is_empty(), true);
    };
    let previous: HashMap<&str, &StoredFile> = stored
        .files
        .iter()
        .map(|(name, file)| (name.as_str(), file))
        .collect();
    if previous.len() != files.len() {
        return (true, true);
    }
    let mut differs = false;
    for file in files {
        let Some(old) = previous.get(file.name.as_str()) else {
            return (true, true);
        };
        if old.stamp.modified_secs() != file.stamp.modified_secs()
            || old.cloud != file.cloud
            || !same_images(&old.images, &file.images, true)
        {
            return (true, true);
        }
        if old.stamp != file.stamp || !same_images(&old.images, &file.images, false) {
            differs = true;
        }
    }
    (false, differs)
}

fn needs_fill(stored: Option<&StoredDir>, files: &[FileRow]) -> bool {
    let previous: HashMap<&str, &StoredFile> = stored
        .map(|dir| {
            dir.files
                .iter()
                .map(|(name, file)| (name.as_str(), file))
                .collect()
        })
        .unwrap_or_default();
    files.iter().any(|file| {
        !file.cloud
            && previous
                .get(file.name.as_str())
                .is_none_or(|old| old.stamp != file.stamp || old.cloud)
    })
}

#[derive(Default)]
struct DirListing {
    snapshot: Option<Arc<DirSnapshot>>,
    files: Vec<FileRow>,
    subdirs: Vec<String>,
    added: Vec<String>,
    removed: Vec<String>,
    visible_change: bool,
    was_listed: bool,
    needs_fill: bool,
}

fn scan_dir(dir: &Path, ctx: &ListingContext) -> std::io::Result<DirListing> {
    let location = roots::locate_dir(dir).filter(|_| index::get().is_some());
    if location
        .as_ref()
        .is_some_and(|(root, _)| root.is_unavailable())
    {
        return Err(std::io::Error::other("library folder is offline"));
    }
    let library = location
        .as_ref()
        .map(|(root, _)| root.clone())
        .filter(|root| volumes::SUPPORTED && root.kind == roots::RootKind::Library);
    let in_root = location.as_ref().is_some_and(|(_, rel)| rel.is_empty());
    let noted = library
        .as_ref()
        .and_then(|root| volumes::noted_volume(&root.id));
    let volume = library
        .as_ref()
        .filter(|_| in_root || noted.is_some())
        .and_then(|root| volumes::volume_to_list(&root.mount, &noted));
    let seq = index::current_seq();
    let entries = read_entries(dir, ctx.videos_supported)?;
    let stored = location
        .as_ref()
        .and_then(|(root, rel)| stored_dir(&root.id, rel));
    let was_listed = stored
        .as_ref()
        .is_some_and(|stored| stored.listed_key.as_deref() == Some(ctx.key.as_str()));
    let lists_nothing = entries.media.is_empty() && entries.subdirs.is_empty();
    let has_rows = stored
        .as_ref()
        .is_some_and(|s| !s.files.is_empty() || !s.subdirs.is_empty());
    let gone = has_rows
        && match &library {
            // A share also lists empty when something is wrong on the server.
            Some(root) if in_root && lists_nothing => {
                root.network
                    || volumes::on_share(dir)
                    || !volumes::really_empty(&root.id, dir, ctx.videos_supported)
            }
            Some(root) if in_root || noted.is_some() => {
                volume != volumes::current_volume(&root.mount)
                    || !volumes::is_same_library(&root.id, &root.mount, &noted, &volume)
            }
            Some(_) => false,
            None => {
                in_root && lists_nothing && location.as_ref().is_some_and(|(root, _)| root.network)
            }
        };
    if gone {
        return Err(std::io::Error::other("library folder is offline"));
    }
    if let Some(root) = &library
        && in_root
        && !(has_rows && lists_nothing)
    {
        let same = !lists_nothing && volume == volumes::current_volume(dir);
        volumes::note_volume(&root.id, volume.filter(|_| same));
    }
    rapidroom_listing::clean_stale_lock_files_in_background(dir, &entries.leftovers);
    let xmp = reconcile_xmps(dir, &entries);
    let files = build_file_rows(dir, &entries, stored.as_ref(), was_listed, &xmp, ctx.fill);
    let companions = companion_rows(&entries);
    let stored_subdirs: HashSet<&String> = stored.iter().flat_map(|s| &s.subdirs).collect();
    let disk_subdirs: HashSet<&String> = entries.subdirs.iter().collect();
    let added: Vec<String> = entries
        .subdirs
        .iter()
        .filter(|name| stored.is_some() && !stored_subdirs.contains(name))
        .cloned()
        .collect();
    let removed: Vec<String> = stored_subdirs
        .iter()
        .filter(|name| !disk_subdirs.contains(*name))
        .map(|name| (*name).clone())
        .collect();
    let needs_fill = needs_fill(stored.as_ref(), &files);
    let (visible_change, differs) = if was_listed {
        let (visible, differs) = compare_rows(stored.as_ref(), &files);
        let companions_differ = stored.as_ref().is_some_and(|s| {
            s.companions.len() != companions.len()
                || companions
                    .iter()
                    .any(|c| s.companions.get(&c.name) != Some(&c.stamp))
        });
        (
            visible,
            differs || !added.is_empty() || !removed.is_empty() || companions_differ,
        )
    } else {
        (false, true)
    };
    let snapshot = location.filter(|_| differs).map(|(root, rel_path)| {
        Arc::new(DirSnapshot {
            seq,
            root,
            rel_path,
            listed_key: Some(ctx.key.clone()),
            keeps_read: matches!(ctx.fill, Fill::Changed),
            subdirs: entries.subdirs.clone(),
            files: files.clone(),
            companions,
        })
    });
    Ok(DirListing {
        snapshot,
        files,
        subdirs: entries.subdirs,
        added,
        removed,
        visible_change,
        was_listed,
        needs_fill,
    })
}

fn unreadable_dir(dir: &Path, ctx: &ListingContext) -> DirListing {
    let seq = index::current_seq();
    let snapshot = roots::locate_dir(dir)
        .filter(|_| index::get().is_some())
        // It can hold a photo that the index lost during a move, so it stays unread (#1017).
        .filter(|_| !rapidroom_moved_photos::folders().contains(dir))
        .filter(|(root, rel)| {
            stored_dir(&root.id, rel).is_none_or(|s| s.files.is_empty() && s.subdirs.is_empty())
        })
        .map(|(root, rel_path)| {
            Arc::new(DirSnapshot {
                seq,
                root,
                rel_path,
                listed_key: Some(ctx.key.clone()),
                keeps_read: false,
                subdirs: Vec::new(),
                files: Vec::new(),
                companions: Vec::new(),
            })
        });
    DirListing {
        snapshot,
        ..DirListing::default()
    }
}

fn write_snapshots(snapshots: Vec<Arc<DirSnapshot>>, wait: bool) -> bool {
    if snapshots.is_empty() {
        return true;
    }
    let weight = snapshots.iter().map(|s| s.files.len().max(1)).sum();
    let work = move |conn: &rusqlite::Connection| {
        let mut applied = true;
        for snapshot in &snapshots {
            applied &= index::rows::apply_snapshot(conn, snapshot)?;
        }
        Ok(applied)
    };
    if wait {
        index::submit_wait(weight, work).unwrap_or(false)
    } else {
        index::submit(weight, move |conn| work(conn).map(|_| ()));
        true
    }
}

fn rows_to_image_files(dir: &Path, files: &[FileRow]) -> Vec<ImageFile> {
    files
        .par_iter()
        .flat_map_iter(|file| {
            let source = dir.join(&file.name);
            let modified = file.stamp.modified_secs();
            let primary_override = file
                .images
                .iter()
                .find(|image| image.copy_tag.is_empty())
                .and_then(|image| image.facts.capture_time_override.as_deref());
            file.images
                .iter()
                .map(|image| {
                    let virtual_path = virtual_path(&source.to_string_lossy(), &image.copy_tag);
                    image_file(
                        &source,
                        virtual_path,
                        modified,
                        file.stamp.size,
                        file.cloud,
                        image,
                        RowOrigin::Catalog {
                            primary_override,
                            offline: false,
                        },
                    )
                })
                .collect::<Vec<_>>()
        })
        .collect()
}

fn list_from_index(path: &str, recursive: bool, ctx: &ListingContext) -> Option<Vec<ImageFile>> {
    let base = Path::new(path);
    let (root, rel) = roots::locate_dir(base)?;
    let offline = root.is_unavailable();
    let index = index::get()?;
    index::barrier();
    let mut dirs = index
        .read(|conn| index::rows::read_dirs(conn, &root.id, &rel, recursive))
        .ok()?;
    let current = |dir: &StoredDir| dir.listed_key.as_deref() == Some(ctx.key.as_str());
    if offline && dirs.is_empty() {
        return Some(Vec::new());
    }
    if !offline && (dirs.is_empty() || !dirs.iter().all(current)) {
        return None;
    }
    dirs.par_iter_mut()
        .map(|dir| index.read(|conn| index::rows::read_dir_files(conn, dir)))
        .collect::<rusqlite::Result<()>>()
        .ok()?;
    let dir_paths: Vec<PathBuf> = dirs
        .iter()
        .map(|dir| {
            let suffix = dir.rel_path.get(rel.len()..).unwrap_or_default();
            roots::dir_path(base, suffix.trim_start_matches('/'))
        })
        .collect();
    let files: Vec<(&Path, &String, &StoredFile)> = dirs
        .iter()
        .zip(dir_paths.iter())
        .flat_map(|(dir, dir_path)| {
            dir.files
                .iter()
                .map(move |(name, file)| (dir_path.as_path(), name, file))
        })
        .collect();
    let mut result: Vec<ImageFile> = files
        .par_iter()
        .flat_map_iter(|(dir_path, name, file)| {
            let source = dir_path.join(name);
            file.images
                .iter()
                .map(|image| {
                    let virtual_path = virtual_path(&source.to_string_lossy(), &image.copy_tag);
                    stored_image(&source, virtual_path, file, image, offline)
                })
                .collect::<Vec<_>>()
        })
        .collect();
    assign_group_ids(&mut result, &ctx.settings);
    Some(result)
}

fn stored_image(
    source: &Path,
    virtual_path: String,
    file: &StoredFile,
    image: &ImageRow,
    offline: bool,
) -> ImageFile {
    if image.pending
        && !offline
        && waits_for_cloud(&virtual_path)
        && let Some(app) = crate::catalog::app()
    {
        let (_, sidecar_path) = parse_virtual_path(&virtual_path);
        enqueue_metadata(
            app,
            virtual_path.clone(),
            source.to_path_buf(),
            sidecar_path,
        );
    }
    let primary_override = file
        .images
        .iter()
        .find(|row| row.copy_tag.is_empty())
        .and_then(|row| row.facts.capture_time_override.as_deref());
    image_file(
        source,
        virtual_path,
        file.stamp.modified_secs(),
        file.stamp.size,
        file.cloud,
        image,
        RowOrigin::Catalog {
            primary_override,
            offline,
        },
    )
}

const VOLUME_SYSTEM_DIRS: [&str; 4] = [
    "windows",
    "program files",
    "program files (x86)",
    "perflogs",
];

const SKIPPED_NAMES: [&str; 4] = [
    "node_modules",
    "steamapps",
    "$recycle.bin",
    "system volume information",
];

const SKIPPED_SUFFIXES: [&str; 3] = [".lrdata", ".photoslibrary", ".aplibrary"];

pub fn skipped_dir(path: &Path, metadata: Option<&fs::Metadata>) -> bool {
    let Some(name) = path.file_name().map(|name| name.to_string_lossy()) else {
        return false;
    };
    if name.starts_with('.') {
        return true;
    }
    let lower = name.to_lowercase();
    if SKIPPED_NAMES.contains(&lower.as_str())
        || SKIPPED_SUFFIXES
            .iter()
            .any(|suffix| lower.ends_with(suffix))
    {
        return true;
    }
    #[cfg(target_os = "macos")]
    {
        let home = std::env::var_os("HOME");
        if lower == "library" && home.is_some_and(|home| path.parent() == Some(Path::new(&home))) {
            return true;
        }
    }
    #[cfg(target_os = "linux")]
    if path.parent() == Some(Path::new("/"))
        && matches!(lower.as_str(), "proc" | "sys" | "dev" | "run")
    {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
        if metadata.is_some_and(|m| m.file_attributes() & FILE_ATTRIBUTE_HIDDEN != 0) {
            return true;
        }
        if lower == "appdata"
            && std::env::var_os("USERPROFILE").is_some_and(|home| {
                path.parent()
                    .is_some_and(|parent| roots::same_path(parent, Path::new(&home)))
            })
        {
            return true;
        }
        let at_volume_root = path.parent().is_some_and(|parent| {
            parent.components().all(|part| {
                matches!(
                    part,
                    std::path::Component::Prefix(_) | std::path::Component::RootDir
                )
            })
        });
        if at_volume_root && VOLUME_SYSTEM_DIRS.contains(&name.to_lowercase().as_str()) {
            return true;
        }
    }
    #[cfg(not(windows))]
    let _ = (metadata, VOLUME_SYSTEM_DIRS);
    fs::read(path.join("CACHEDIR.TAG"))
        .is_ok_and(|tag| tag.starts_with(b"Signature: 8a477f597d28d172789f06886806bc55"))
}

pub fn is_skipped_dir(entry: &fs::DirEntry) -> bool {
    skipped_dir(&entry.path(), entry.metadata().ok().as_ref())
}

pub fn in_skipped_dir(base: &Path, dir: &Path) -> bool {
    let Ok(rel) = dir.strip_prefix(base) else {
        return false;
    };
    let mut path = base.to_path_buf();
    rel.components().any(|part| {
        path.push(part);
        skipped_dir(&path, fs::symlink_metadata(&path).ok().as_ref())
    })
}

pub fn walk_tree(base: &Path) -> Vec<PathBuf> {
    let mut dirs = vec![base.to_path_buf()];
    let mut index = 0;
    while index < dirs.len() {
        if let Ok(read) = fs::read_dir(&dirs[index]) {
            let children: Vec<PathBuf> = read
                .filter_map(Result::ok)
                .filter(|entry| {
                    entry.file_type().is_ok_and(|t| t.is_dir()) && !is_skipped_dir(entry)
                })
                .map(|entry| entry.path())
                .collect();
            dirs.extend(children);
        }
        index += 1;
    }
    dirs
}

pub(crate) fn list_from_disk_io(
    path: &str,
    recursive: bool,
    ctx: &ListingContext,
) -> std::io::Result<Vec<ImageFile>> {
    let base = Path::new(path);
    index::barrier();
    let listings: Vec<(PathBuf, DirListing)> = if recursive {
        fs::read_dir(base)?;
        walk_tree(base)
            .into_par_iter()
            .map(|dir| {
                let listing = match scan_dir(&dir, ctx) {
                    Err(e) if volumes::SUPPORTED && dir == base => return Err(e),
                    listing => listing.unwrap_or_else(|_| unreadable_dir(&dir, ctx)),
                };
                Ok((dir, listing))
            })
            .collect::<std::io::Result<_>>()?
    } else {
        vec![(base.to_path_buf(), scan_dir(base, ctx)?)]
    };
    let snapshots: Vec<Arc<DirSnapshot>> = listings
        .iter()
        .filter_map(|(_, listing)| listing.snapshot.clone())
        .collect();
    let complete = index::get().is_some()
        && listings
            .iter()
            .all(|(_, listing)| listing.snapshot.is_some() || listing.was_listed);
    if complete
        && write_snapshots(snapshots, true)
        && let Some(files) = list_from_index(path, recursive, ctx)
    {
        return Ok(files);
    }
    let mut result: Vec<ImageFile> = listings
        .iter()
        .flat_map(|(dir, listing)| rows_to_image_files(dir, &listing.files))
        .collect();
    assign_group_ids(&mut result, &ctx.settings);
    Ok(result)
}

pub struct Refreshed {
    pub visible_change: bool,
    pub new_media: bool,
    pub subdirs: Vec<String>,
    pub added: Vec<String>,
    pub removed: Vec<String>,
    pub needs_fill: bool,
}

pub fn refresh_dir(dir: &Path, ctx: &ListingContext) -> Option<Refreshed> {
    index::barrier();
    let listing = crate::catalog::background::list(|| scan_dir(dir, ctx)).ok()?;
    if let Some(snapshot) = listing.snapshot {
        write_snapshots(vec![snapshot], false);
    }
    Some(Refreshed {
        visible_change: listing.was_listed && listing.visible_change,
        new_media: !listing.was_listed && !listing.files.is_empty(),
        subdirs: listing.subdirs,
        added: listing.added,
        removed: listing.removed,
        needs_fill: listing.needs_fill,
    })
}

pub fn emit_folder_changed(path: &str) {
    if let Some(app) = crate::catalog::app() {
        let _ = app.emit(
            "library-folder-changed",
            serde_json::json!({ "path": path }),
        );
    }
}

fn verify_listing(path: &str, recursive: bool, generation: u64) {
    let ctx = ListingContext::for_changes();
    let mut queue = vec![PathBuf::from(path)];
    let mut changed = false;
    while let Some(dir) = queue.pop() {
        if VERIFY_GENERATION.load(Ordering::SeqCst) != generation {
            return;
        }
        let Some(refreshed) = refresh_dir(&dir, &ctx) else {
            continue;
        };
        changed |= refreshed.visible_change
            || (recursive && (refreshed.new_media || !refreshed.removed.is_empty()));
        if refreshed.needs_fill {
            scanner::schedule_folder(&dir, false);
        }
        if recursive {
            queue.extend(refreshed.subdirs.into_iter().map(|name| dir.join(name)));
        }
    }
    if changed {
        emit_folder_changed(path);
    }
}

struct Verifier {
    current: Option<(String, bool)>,
    next: Option<(String, bool)>,
    running: bool,
}

static VERIFIER: Mutex<Verifier> = Mutex::new(Verifier {
    current: None,
    next: None,
    running: false,
});
static VERIFY_GENERATION: AtomicU64 = AtomicU64::new(0);

fn spawn_verify(path: &str, recursive: bool) {
    let job = (path.to_string(), recursive);
    let mut verifier = VERIFIER.lock().unwrap_or_else(PoisonError::into_inner);
    if verifier.current.as_ref() == Some(&job) && verifier.next.is_none() {
        return;
    }
    VERIFY_GENERATION.fetch_add(1, Ordering::SeqCst);
    verifier.next = Some(job);
    if verifier.running {
        return;
    }
    verifier.running = true;
    let spawned = thread::Builder::new()
        .name("library-verify".to_string())
        .spawn(run_verify);
    if spawned.is_err() {
        verifier.running = false;
    }
}

fn run_verify() {
    loop {
        let (job, generation) = {
            let mut verifier = VERIFIER.lock().unwrap_or_else(PoisonError::into_inner);
            verifier.current = verifier.next.take();
            match verifier.current.clone() {
                Some(job) => (job, VERIFY_GENERATION.load(Ordering::SeqCst)),
                None => {
                    verifier.running = false;
                    return;
                }
            }
        };
        verify_listing(&job.0, job.1, generation);
    }
}

fn list_unavailable(path: &str, recursive: bool, ctx: &ListingContext) -> Option<Vec<ImageFile>> {
    roots::unavailable_root(Path::new(path))?;
    list_from_index(path, recursive, ctx)
}

fn catalog_last_seen_secs(path: &str, recursive: bool) -> Option<u64> {
    let (root, rel) = roots::locate_dir(Path::new(path))?;
    let ms = index::get()?
        .read(|conn| index::rows::read_last_seen_ms(conn, &root.id, &rel, recursive))
        .ok()??;
    u64::try_from(ms / 1000).ok().filter(|secs| *secs > 0)
}

struct Member {
    virtual_path: String,
    source: PathBuf,
    sidecar_path: PathBuf,
    copy_tag: String,
    stamp: Stamp,
    modified: u64,
    cloud: bool,
    sidecar: Option<Stamp>,
}

impl Member {
    fn read(virtual_path: String) -> Option<Member> {
        let (source, sidecar_path) = parse_virtual_path(&virtual_path);
        let metadata = fs::metadata(&source).ok()?;
        let stamp = Stamp::of(&metadata);
        let modified = modified_secs(Ok(metadata), &source);
        let cloud = is_cloud_placeholder(&source);
        let copy_tag = crate::catalog::query::split_virtual(&virtual_path)
            .1
            .to_string();
        let sidecar = Stamp::read(&sidecar_path);
        Some(Member {
            virtual_path,
            source,
            sidecar_path,
            copy_tag,
            stamp,
            modified,
            cloud,
            sidecar,
        })
    }

    /// An error when the sidecar can't be read now. A damaged one is read again later.
    fn row(&self) -> std::io::Result<ImageRow> {
        if is_video_project_file(&self.source) {
            return Ok(ImageRow {
                thumb_key: index::unedited_thumbnail_key(&self.source, self.stamp),
                ..default_row("")
            });
        }
        if self.sidecar.is_some() && is_cloud_placeholder(&self.sidecar_path) {
            return Ok(self.unread());
        }
        match crate::metadata::xmp::try_load_shown(&self.source, &self.sidecar_path, false) {
            Ok(metadata) => Ok(ImageRow {
                copy_tag: self.copy_tag.clone(),
                thumb_key: Some(index::thumbnail_key(
                    &self.virtual_path,
                    self.stamp,
                    self.sidecar.map(|_| &metadata),
                )),
                ..index::sidecar_row(&metadata, &self.source, self.sidecar)
            }),
            Err(e) => {
                log::warn!(
                    "Sidecar {} not read yet: {}",
                    self.sidecar_path.display(),
                    e
                );
                if e.kind() == std::io::ErrorKind::InvalidData {
                    Ok(self.unread())
                } else {
                    Err(e)
                }
            }
        }
    }

    fn unread(&self) -> ImageRow {
        unread_row(
            &self.virtual_path,
            &self.source,
            &self.sidecar_path,
            self.copy_tag.clone(),
            self.sidecar,
        )
    }

    fn listed(&self, row: ImageRow) -> (ImageFile, LooseImage) {
        let file = image_file(
            &self.source,
            self.virtual_path.clone(),
            self.modified,
            self.stamp.size,
            self.cloud,
            &row,
            RowOrigin::Disk,
        );
        (file, self.loose(row))
    }

    fn loose(&self, row: ImageRow) -> LooseImage {
        LooseImage {
            source: self.source.clone(),
            stamp: self.stamp,
            cloud: self.cloud,
            row,
        }
    }
}

type IndexedDir = (Arc<roots::Root>, HashMap<String, StoredFile>);

fn indexed_images(paths: &[String], ctx: &ListingContext) -> Vec<Option<ImageFile>> {
    let Some(index) = index::get() else {
        return vec![None; paths.len()];
    };
    index::barrier();
    let mut dirs: HashMap<PathBuf, Option<IndexedDir>> = HashMap::new();
    index
        .read(|conn| {
            Ok(paths
                .iter()
                .map(|path| {
                    let (source, _) = parse_virtual_path(path);
                    let dir = source.parent()?;
                    let (root, files) = dirs
                        .entry(dir.to_path_buf())
                        .or_insert_with(|| {
                            let (root, rel) = roots::locate_dir(dir)?;
                            let stored = index::rows::read_tree(conn, &root.id, &rel, false)
                                .ok()?
                                .into_iter()
                                .next()?;
                            let current = root.is_unavailable()
                                || stored.listed_key.as_deref() == Some(ctx.key.as_str());
                            current.then(|| (root, stored.files.into_iter().collect()))
                        })
                        .as_ref()?;
                    let file = files.get(source.file_name()?.to_string_lossy().as_ref())?;
                    let copy_tag = crate::catalog::query::split_virtual(path).1;
                    let image = file
                        .images
                        .iter()
                        .find(|image| image.copy_tag == copy_tag)?;
                    Some(stored_image(
                        &source,
                        path.clone(),
                        file,
                        image,
                        root.is_unavailable(),
                    ))
                })
                .collect())
        })
        .unwrap_or_else(|_| vec![None; paths.len()])
}

fn index_loose(seq: u64, images: Vec<LooseImage>, wait: bool) {
    if images.is_empty() || index::get().is_none() {
        return;
    }
    let weight = images.len();
    let work = move |conn: &rusqlite::Connection| {
        let unread = index::rows::add_images(conn, seq, &images)?;
        for dir in unread {
            scanner::schedule_folder(&dir, false);
        }
        Ok(())
    };
    if wait {
        index::submit_wait(weight, work);
    } else {
        index::submit(weight, work);
    }
}

pub fn index_paths(paths: &[String]) {
    let seq = index::current_seq();
    let images: Vec<LooseImage> = paths
        .par_iter()
        .filter_map(|path| match Member::read(path.clone()) {
            // What the catalog knows of an unread photo stays there.
            Some(member) => Some(member.loose(member.row().ok()?)),
            None => remote_placeholder(path),
        })
        .collect();
    index_loose(seq, images, true);
}

fn remote_placeholder(path: &str) -> Option<LooseImage> {
    let source = PathBuf::from(path);
    crate::integrations::immich::is_placeholder(&source).then(|| LooseImage {
        source,
        stamp: Stamp { size: 0, mtime: 0 },
        cloud: true,
        row: default_row(""),
    })
}

fn disk_images(paths: Vec<String>) -> Vec<ImageFile> {
    if paths.is_empty() {
        return Vec::new();
    }
    let seq = index::current_seq();
    let (result, loose): (Vec<ImageFile>, Vec<Option<LooseImage>>) = paths
        .into_par_iter()
        .filter_map(Member::read)
        .map(|member| match member.row() {
            Ok(row) => {
                let (file, loose) = member.listed(row);
                (file, Some(loose))
            }
            Err(_) => (member.listed(member.unread()).0, None),
        })
        .unzip();
    index_loose(seq, loose.into_iter().flatten().collect(), false);
    result
}

// A card or a temporary selection must not become a catalog root or enqueue metadata writes.
pub(super) fn read_only_album_images(paths: Vec<String>) -> Vec<ImageFile> {
    let mut images: Vec<_> = paths
        .into_par_iter()
        .filter_map(|virtual_path| {
            let (path, sidecar_path) = parse_virtual_path(&virtual_path);
            let metadata = fs::metadata(&path).ok()?;
            let size = metadata.len();
            let modified = modified_secs(Ok(metadata), &path);
            let row = rapidroom_listing::ListingRow {
                virtual_path,
                sidecar_exists: sidecar_path.exists(),
                sidecar_path,
            };
            Some(build_image_file(row, modified, size))
        })
        .collect();
    assign_group_ids(&mut images, &ListingContext::current().settings);
    images
}

pub fn album_images(paths: Vec<String>) -> Vec<ImageFile> {
    let ctx = ListingContext::current();
    let indexed = indexed_images(&paths, &ctx);
    let unindexed: Vec<String> = paths
        .into_iter()
        .zip(&indexed)
        .filter(|(_, found)| found.is_none())
        .map(|(path, _)| path)
        .collect();
    let mut result = read_pending(indexed.into_iter().flatten().collect(), &ctx.settings);
    result.extend(disk_images(unindexed));
    assign_group_ids(&mut result, &ctx.settings);
    result
}

pub fn library_images() -> Result<Vec<ImageFile>, String> {
    let ctx = ListingContext::current();
    let index = index::get().ok_or_else(crate::catalog::keywords::unavailable)?;
    index::barrier();
    let roots: Vec<(Arc<roots::Root>, Vec<StoredDir>)> = roots::library_roots()
        .into_par_iter()
        .map(|root| {
            index
                .read(|conn| index::rows::read_root_files(conn, &root.id))
                .map(|dirs| (root, dirs))
                .map_err(|e| e.to_string())
        })
        .collect::<Result<_, _>>()?;
    let mut dir_paths: Vec<PathBuf> = Vec::new();
    let mut listed: Vec<(usize, &String, &StoredFile, bool)> = Vec::new();
    let mut unlisted: Vec<String> = Vec::new();
    for (root, dirs) in &roots {
        let offline = root.is_unavailable();
        for dir in dirs.iter().filter(|dir| !dir.files.is_empty()) {
            let dir_path = roots::dir_path(&root.mount, &dir.rel_path);
            if offline || dir.listed_key.as_deref() == Some(ctx.key.as_str()) {
                listed.extend(
                    dir.files
                        .iter()
                        .map(|(name, file)| (dir_paths.len(), name, file, offline)),
                );
            } else {
                for (name, file) in &dir.files {
                    let source = dir_path.join(name).to_string_lossy().into_owned();
                    unlisted.extend(
                        file.images
                            .iter()
                            .map(|image| virtual_path(&source, &image.copy_tag)),
                    );
                }
            }
            dir_paths.push(dir_path);
        }
    }
    let result: Vec<ImageFile> = listed
        .par_iter()
        .flat_map_iter(|(dir, name, file, offline)| {
            let source = dir_paths[*dir].join(name);
            file.images.iter().map(move |image| {
                let virtual_path = virtual_path(&source.to_string_lossy(), &image.copy_tag);
                stored_image(&source, virtual_path, file, image, *offline)
            })
        })
        .collect();
    let mut result = read_pending(result, &ctx.settings);
    result.extend(disk_images(unlisted));
    assign_group_ids(&mut result, &ctx.settings);
    Ok(result)
}

use rapidroom_listing::listing_rows;

struct ListedImage {
    path: PathBuf,
    modified: u64,
    size: u64,
    file_name: String,
}

fn collect_card_images<E: Send>(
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
            listing_rows(&image.path, &image.file_name, sidecars)
                .into_iter()
                .map(|row| build_image_file(row, image.modified, image.size))
                .collect::<Vec<_>>()
        })
        .collect();

    assign_group_ids(&mut result_list, &settings);
    result_list
}

#[path = "rapidroom_listing.rs"]
mod rapidroom_listing;
#[path = "rapidroom_listing_offline.rs"]
mod rapidroom_offline;
#[path = "rapidroom_listing_pending.rs"]
pub(crate) mod rapidroom_pending;
pub(crate) use rapidroom_listing::exif_for_path;
pub use rapidroom_pending::Fill;
use rapidroom_pending::{read_pending, recorded_values, waits_for_cloud};

fn list_folder_with_snapshot(
    path: String,
    recursive: bool,
    allow_pending: bool,
    app_handle: AppHandle,
) -> Result<crate::library::offline::FolderListing, String> {
    update_rotational_disk_flag(&path, &app_handle);
    index::watcher::note_open(Path::new(&path));
    if is_card_read_only_path(Path::new(&path)) {
        let images = if recursive {
            rapidroom_listing::list_images_recursive_blocking(path, app_handle)?
        } else {
            rapidroom_listing::list_images_in_dir_blocking(path, app_handle)?
        };
        return Ok(crate::library::offline::FolderListing::live(images));
    }

    let mut ctx = ListingContext::current();
    let allow_pending = ctx.allow_pending(allow_pending);
    let catalog_offline = |images: Vec<ImageFile>| {
        // Keeps the folder write-protected until it lists live again.
        crate::library::offline::mark_offline(&path, &images);
        crate::library::offline::FolderListing {
            images,
            offline: true,
            snapshot_at: catalog_last_seen_secs(&path, recursive),
            truncated: false,
        }
    };

    if let Some(files) = list_unavailable(&path, recursive, &ctx) {
        if !files.is_empty() {
            return Ok(catalog_offline(files));
        }
        // Not in the catalog yet, but maybe in a snapshot of an earlier version.
        return crate::library::offline::resolve_listing(
            &app_handle,
            &path,
            recursive,
            Err(std::io::Error::other("library folder is offline")),
            &ctx.settings,
        );
    }

    let listed = Path::new(&path)
        .is_dir()
        .then(|| list_from_index(&path, recursive, &ctx))
        .flatten();
    let live: std::io::Result<Vec<ImageFile>> = match listed {
        Some(files) => {
            spawn_verify(&path, recursive);
            index::watcher::watch_listed(Path::new(&path), recursive);
            Ok(files)
        }
        None => match list_from_disk_io(&path, recursive, &ctx) {
            Ok(files) => {
                index::scanner::schedule_folder(Path::new(&path), recursive);
                index::watcher::watch_listed(Path::new(&path), recursive);
                Ok(files)
            }
            Err(e) => {
                let library = roots::locate_dir(Path::new(&path))
                    .is_some_and(|(root, _)| root.kind == roots::RootKind::Library);
                if library {
                    crate::catalog::folders::reload();
                    if let Some(files) = list_unavailable(&path, recursive, &ctx)
                        && !files.is_empty()
                    {
                        return Ok(catalog_offline(files));
                    }
                }
                Err(e)
            }
        },
    };
    let live = live.map(|files| {
        if allow_pending {
            files
        } else {
            read_pending(files, &ctx.settings)
        }
    });
    crate::library::offline::resolve_listing(&app_handle, &path, recursive, live, &ctx.settings)
}

pub fn list_images_in_dir_blocking(
    path: String,
    app_handle: AppHandle,
) -> Result<Vec<ImageFile>, String> {
    let listing = list_folder_with_snapshot(path, false, false, app_handle)?;
    if listing.offline {
        return Err(crate::library::offline::OFFLINE_REASON.to_string());
    }
    Ok(listing.images)
}

pub fn list_images_recursive_blocking(
    path: String,
    app_handle: AppHandle,
) -> Result<Vec<ImageFile>, String> {
    let listing = list_folder_with_snapshot(path, true, false, app_handle)?;
    if listing.offline {
        return Err(crate::library::offline::OFFLINE_REASON.to_string());
    }
    Ok(listing.images)
}

fn build_image_file(row: rapidroom_listing::ListingRow, modified: u64, size: u64) -> ImageFile {
    let virtual_path = row.virtual_path;
    let (source, _) = parse_virtual_path(&virtual_path);
    let metadata = if row.sidecar_exists {
        crate::metadata::sidecar::load_sidecar_unlocked(&row.sidecar_path)
    } else {
        Default::default()
    };
    let row = index::sidecar_row(&metadata, &source, None);
    image_file(
        &source,
        virtual_path,
        modified,
        size,
        is_cloud_placeholder(&source),
        &row,
        RowOrigin::Disk,
    )
}

/// A photo of a server that is not downloaded, with what is saved here for it (#1302).
pub fn remote_placeholder_file(path: String, modified: u64) -> ImageFile {
    let (_, sidecar_path) = parse_virtual_path(&path);
    if !sidecar_path.exists() {
        return ImageFile::placeholder(path, modified);
    }
    let row = rapidroom_listing::ListingRow {
        virtual_path: path,
        sidecar_exists: true,
        sidecar_path,
    };
    ImageFile {
        is_cloud_placeholder: true,
        ..build_image_file(row, modified, 0)
    }
}

#[tauri::command]
pub async fn list_images_in_dir(
    path: String,
    allow_pending: Option<bool>,
    app_handle: AppHandle,
) -> Result<crate::library::offline::FolderListing, String> {
    tauri::async_runtime::spawn_blocking(move || {
        list_folder_with_snapshot(path, false, allow_pending.unwrap_or(false), app_handle)
    })
    .await
    .map_err(|e| format!("Task failed: {}", e))?
}

#[tauri::command]
pub async fn list_images_recursive(
    path: String,
    allow_pending: Option<bool>,
    app_handle: AppHandle,
) -> Result<crate::library::offline::FolderListing, String> {
    tauri::async_runtime::spawn_blocking(move || {
        list_folder_with_snapshot(path, true, allow_pending.unwrap_or(false), app_handle)
    })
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

pub(crate) fn photo_metadata(
    source: &Path,
    sidecar: &Path,
    sync: bool,
) -> std::io::Result<crate::metadata::sidecar::ImageMetadata> {
    let mut metadata = if sync {
        crate::metadata::xmp::load_sidecar_syncing_xmp(source, sidecar)?
    } else {
        crate::metadata::sidecar::try_load_sidecar(sidecar)?
    };
    metadata.meta.rating = crate::metadata::exif_processing::resolve_rating(source, &metadata);
    Ok(metadata)
}

#[cfg(test)]
#[path = "rapidroom_listing_embedded_rating_tests.rs"]
mod embedded_rating_tests;
#[cfg(test)]
#[path = "rapidroom_listing_indexed_tests.rs"]
mod indexed_tests;
#[cfg(test)]
#[path = "rapidroom_listing_no_lock_files_tests.rs"]
mod no_lock_files_tests;
#[cfg(test)]
#[path = "rapidroom_listing_outside_tests.rs"]
mod outside_tests;
#[cfg(test)]
#[path = "rapidroom_listing_stored_values_tests.rs"]
mod stored_values_tests;
#[cfg(all(test, target_os = "linux"))]
#[path = "rapidroom_listing_unmounted_tests.rs"]
mod unmounted_tests;
#[cfg(test)]
#[path = "rapidroom_listing_virtual_copy_listing_tests.rs"]
mod virtual_copy_listing_tests;
