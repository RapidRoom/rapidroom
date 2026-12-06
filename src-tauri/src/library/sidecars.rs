use crate::adjustments::auto_adjust::{
    AutoAdjustMode, auto_results_to_json, perform_auto_analysis,
};
use crate::app::settings::{AppSettings, load_settings};
use crate::app::state::AppState;
use crate::decode::as_shot::as_shot;
use crate::decode::baseline_exposure::BaselineOptions;
use crate::decode::image_loader;
use crate::library::albums::add_to_album;
use crate::library::file_ops::{
    ensure_card_writable, ensure_card_writable_for_paths, is_card_read_only_path, write_file_atomic,
};
use crate::library::rapidroom_history::{Actor, append_history_locked, emit_warning};
use crate::library::tagging::COLOR_TAG_PREFIX;
use crate::library::thumbnails::{
    add_to_thumbnail_queue, emit_thumbnail_cache_setup_error, emit_thumbnail_generated,
    generate_single_thumbnail_and_cache, has_ai_patches, increment_thumbnail_progress,
    resolve_thumbnail_cache_dir, stream_thumbnail_regeneration,
};
use crate::metadata::sidecar::{
    ImageFlag, ImageMetadata, apply_user_flag, apply_user_rating,
    update_sidecar_file_clearing_applied_preset_with, update_sidecar_file_with,
};
use crate::metadata::xmp::{load_sidecar_syncing_xmp, sync_metadata_to_xmp};
use crate::render::adjustment_utils::{default_adjustments, effective_baseline_exposure};
use crate::render::cache_utils::ThumbnailSourceFingerprint;
use crate::render::gpu::context::get_or_init_gpu_context;
use image::DynamicImage;
use rayon::prelude::*;
use serde::Serialize;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::{fs, thread};
use tauri::{AppHandle, Manager};
use uuid::Uuid;
use walkdir::WalkDir;

mod rapidroom;
#[cfg(test)]
mod rapidroom_tests;
pub use rapidroom::*;

pub fn parse_sidecar_name(file_name: &str) -> Option<(&str, Option<&str>)> {
    let base = file_name.strip_suffix(".rrdata")?;
    if let Some((source, id)) = base.rsplit_once('.')
        && is_virtual_copy_id(id)
    {
        return Some((source, Some(id)));
    }
    Some((base, None))
}

pub fn parse_virtual_path(virtual_path: &str) -> (PathBuf, PathBuf) {
    let (source_path_str, copy_id) = if let Some((base, id)) = virtual_path.rsplit_once("?vc=") {
        (base.to_string(), Some(id.to_string()))
    } else {
        (virtual_path.to_string(), None)
    };

    let source_path = PathBuf::from(source_path_str);

    let sidecar_filename = if let Some(id) = copy_id {
        format!(
            "{}.{}.rrdata",
            source_path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy(),
            id
        )
    } else {
        format!(
            "{}.rrdata",
            source_path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
        )
    };

    let sidecar_path = source_path.with_file_name(sidecar_filename);
    (source_path, sidecar_path)
}

#[tauri::command]
pub async fn save_metadata_and_update_thumbnail(
    path: String,
    adjustments: Value,
    app_handle: AppHandle,
) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        save_metadata_and_update_thumbnail_blocking(path, adjustments, None, app_handle).map(|_| ())
    })
    .await
    .map_err(|error| error.to_string())?
}

pub(crate) fn save_metadata_and_update_thumbnail_blocking(
    path: String,
    adjustments: Value,
    history: Option<(Value, Value)>,
    app_handle: AppHandle,
) -> Result<(ImageMetadata, Option<String>), String> {
    let state = app_handle.state::<AppState>();
    let (source_path, sidecar_path) = parse_virtual_path(&path);
    ensure_card_writable(&source_path)?;
    let lens_db = crate::adjustments::lens_correction::database();
    let source_id = crate::ai::jobs::source_id(&source_path);

    let settings = load_settings(app_handle.clone()).unwrap_or_else(|_| AppSettings {
        enable_xmp_sync: Some(false),
        ..Default::default()
    });
    let exif = crate::metadata::sidecar::load_sidecar_with_exif(&sidecar_path, &source_path).exif;
    let mut had_ai_work = false;
    let mut stripped_ai_results = false;
    let update = |current: &mut ImageMetadata| {
        if current.exif.is_none() {
            current.exif = exif;
        }
        had_ai_work = crate::ai::jobs::needs_generation(&current.adjustments, &source_path);
        let mut final_adjustments = adjustments;
        let dropped = crate::video::ai_maps::drop_clip_maps(&mut final_adjustments, &source_path);
        stripped_ai_results = source_id.as_ref().is_some_and(|source_id| {
            crate::ai::jobs::reconcile_ai_results(
                &mut final_adjustments,
                &current.adjustments,
                source_id,
                true,
            )
        }) || (dropped
            && crate::ai::jobs::has_ai_results(&final_adjustments));
        resolve_lens_params_in_adjustments(
            &mut final_adjustments,
            &current.exif,
            lens_db,
            &source_path,
        );
        current.adjustments = final_adjustments;
    };
    let (metadata, history_warning) = save_develop_metadata_with_history(
        &source_path,
        &sidecar_path,
        &settings,
        history,
        update,
    )?;

    if stripped_ai_results {
        crate::ai::jobs::enqueue(&app_handle, std::slice::from_ref(&path), true);
    } else if had_ai_work && !crate::ai::jobs::needs_generation(&metadata.adjustments, &source_path)
    {
        crate::ai::jobs::resolve(&app_handle, std::slice::from_ref(&path));
    }

    queue_import_thumbnail_refresh(path, app_handle.clone(), &state);
    Ok((metadata, history_warning))
}

fn queue_import_thumbnail_refresh(
    path: String,
    app_handle: AppHandle,
    state: &tauri::State<'_, AppState>,
) {
    let gpu_context = get_or_init_gpu_context(state, &app_handle).ok();
    let app_handle_clone = app_handle.clone();
    let path_clone = path.clone();

    add_to_thumbnail_queue(state, 1, &app_handle);

    thread::spawn(move || {
        let state = app_handle_clone.state::<AppState>();
        let settings = load_settings(app_handle_clone.clone()).unwrap_or_default();

        let thumb_cache_dir = match resolve_thumbnail_cache_dir(&app_handle_clone) {
            Ok(dir) => dir,
            Err(e) => {
                log::warn!(
                    "Unable to initialize thumbnail cache directory for '{}': {}",
                    path_clone,
                    e
                );
                emit_thumbnail_cache_setup_error(&app_handle_clone, &path_clone, &e);
                increment_thumbnail_progress(&state, &app_handle_clone);
                return;
            }
        };

        let result = generate_single_thumbnail_and_cache(
            &path_clone,
            &thumb_cache_dir,
            gpu_context.as_ref(),
            // Import can run while the editor still holds pixels from an earlier file.
            None,
            true,
            &app_handle_clone,
            &settings,
        );

        if let Some((small_path, medium_path, rating, is_edited)) = result {
            emit_thumbnail_generated(
                &app_handle_clone,
                &path_clone,
                &small_path,
                &medium_path,
                rating,
                is_edited,
            );
        }

        increment_thumbnail_progress(&state, &app_handle_clone);
    });
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BatchSidecarFailure {
    pub path: String,
    pub error: String,
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BatchSidecarResult {
    pub succeeded: Vec<String>,
    pub failed: Vec<BatchSidecarFailure>,
}

pub(crate) fn apply_adjustments_to_path(
    path: &str,
    adjustments: &Value,
    regenerates_ai: bool,
    settings: &AppSettings,
    lens_db: Option<&crate::adjustments::lens_correction::LensDatabase>,
) -> Result<(bool, Option<String>), String> {
    let (source_path, sidecar_path) = parse_virtual_path(path);

    let fallback_exif =
        crate::metadata::sidecar::load_sidecar_with_exif(&sidecar_path, &source_path).exif;
    let source_id = regenerates_ai
        .then(|| crate::ai::jobs::source_id(&source_path))
        .flatten();

    let before = std::cell::RefCell::new(Value::Null);
    let mut needs_ai_work = false;
    let (metadata, history_warning) = update_sidecar_file_with(
        &sidecar_path,
        |existing_metadata| {
            if existing_metadata.exif.is_none() {
                existing_metadata.exif = fallback_exif.clone();
            }
            apply_raw_defaults_and_resolve_auto_lens(
                existing_metadata,
                &source_path,
                &sidecar_path,
                settings,
                lens_db,
            );

            let mut new_adjustments = existing_metadata.adjustments.clone();
            if new_adjustments.is_null() {
                new_adjustments = default_adjustments(&source_path);
            }
            let before_value = new_adjustments.clone();
            *before.borrow_mut() = before_value.clone();

            // AI results pasted from another photo are dropped and regenerated for this one
            // by the AI job tracker (upstream).
            let mut pasted = adjustments.clone();
            crate::video::ai_maps::drop_clip_maps(&mut pasted, &source_path);
            if let Some(source_id) = &source_id {
                crate::ai::jobs::reconcile_ai_results(&mut pasted, &before_value, source_id, false);
            }

            if let (Some(new_map), Some(pasted_map)) =
                (new_adjustments.as_object_mut(), pasted.as_object())
            {
                // A pasted lens is a new choice of lens, so its values are
                // resolved afresh instead of keeping the old evaluation.
                if (pasted_map.contains_key("lensMaker") || pasted_map.contains_key("lensModel"))
                    && !pasted_map.contains_key("lensDistortionParams")
                {
                    new_map.remove("lensDistortionParams");
                }
                for (k, v) in pasted_map {
                    new_map.insert(k.clone(), v.clone());
                }
            }

            normalize_lens_policy_version(&before_value, adjustments, &mut new_adjustments, 100.0);
            resolve_lens_params_in_adjustments(
                &mut new_adjustments,
                &existing_metadata.exif,
                lens_db,
                &source_path,
            );

            if let Some(source_id) = &source_id
                && crate::ai::jobs::has_pending_jobs(&new_adjustments, path, source_id)
            {
                needs_ai_work = true;
            }

            existing_metadata.adjustments = new_adjustments;
        },
        |saved| {
            append_history_locked(
                &sidecar_path,
                &before.borrow(),
                &saved.adjustments,
                "Paste / Sync (Library)",
                Actor::User,
            )
            .err()
        },
    )?;

    if settings.enable_xmp_sync.unwrap_or(false) {
        sync_metadata_to_xmp(
            &source_path,
            &sidecar_path,
            &metadata,
            settings.create_xmp_if_missing.unwrap_or(false),
        );
    }

    Ok((needs_ai_work, history_warning))
}

#[tauri::command]
pub async fn apply_adjustments_to_paths(
    paths: Vec<String>,
    adjustments: Value,
    app_handle: AppHandle,
) -> Result<BatchSidecarResult, String> {
    ensure_card_writable_for_paths(&paths)?;
    let state = app_handle.state::<AppState>();
    add_to_thumbnail_queue(&state, paths.len(), &app_handle);

    let regenerates_ai = crate::ai::jobs::has_ai_results(&adjustments);
    if regenerates_ai {
        crate::ai::jobs::reserve(&paths);
    }

    tauri::async_runtime::spawn_blocking(move || {
        let settings = load_settings(app_handle.clone()).unwrap_or_default();
        let lens_db = crate::adjustments::lens_correction::database();

        let ai_work = std::sync::Mutex::new(Vec::new());
        let result = std::sync::Mutex::new(BatchSidecarResult::default());
        let thumbnails = stream_thumbnail_regeneration(&app_handle, &settings);
        paths
            .par_iter()
            .for_each_with(
                thumbnails,
                |thumbnails, path| match apply_adjustments_to_path(
                    path,
                    &adjustments,
                    regenerates_ai,
                    &settings,
                    lens_db,
                ) {
                    Ok((needs_ai_work, warning)) => {
                        emit_warning(&app_handle, path, warning);
                        if needs_ai_work {
                            ai_work.lock().unwrap().push(path.to_string());
                        }
                        result.lock().unwrap().succeeded.push(path.clone());
                        let _ = thumbnails.send(path.clone());
                    }
                    Err(error) => {
                        increment_thumbnail_progress(&app_handle.state::<AppState>(), &app_handle);
                        result.lock().unwrap().failed.push(BatchSidecarFailure {
                            path: path.clone(),
                            error,
                        });
                    }
                },
            );

        if regenerates_ai {
            crate::ai::jobs::enqueue(&app_handle, &ai_work.into_inner().unwrap(), false);
            crate::ai::jobs::release(&paths);
        }

        result.into_inner().unwrap()
    })
    .await
    .map_err(|e| format!("Task failed: {}", e))
}

pub(crate) fn reset_adjustments_for_path(
    path: &str,
    to_neutral: bool,
    settings: &AppSettings,
    lens_db: Option<&crate::adjustments::lens_correction::LensDatabase>,
) -> Result<Option<String>, String> {
    let (source_path, sidecar_path) = parse_virtual_path(path);
    let fallback_exif = (!to_neutral
        && crate::decode::formats::is_raw_file(&source_path)
        && settings.develop_defaults.auto_lens_correction)
        .then(|| crate::metadata::exif_processing::read_exif_for_query(&sidecar_path, &source_path))
        .flatten();

    let before = std::cell::RefCell::new(Value::Null);
    // Reset and Style (`appliedPreset`) removal happen in one locked sidecar transaction.
    let (metadata, history_warning) = update_sidecar_file_clearing_applied_preset_with(
        &sidecar_path,
        |existing_metadata| {
            *before.borrow_mut() = existing_metadata.adjustments.clone();
            if to_neutral {
                existing_metadata.adjustments =
                    crate::render::adjustment_utils::neutral_adjustments();
            } else {
                if existing_metadata.exif.is_none() {
                    existing_metadata.exif = fallback_exif.clone();
                }
                existing_metadata.adjustments = default_adjustments(&source_path);
                apply_default_raw_lens_policy(
                    existing_metadata,
                    &source_path,
                    &sidecar_path,
                    settings,
                    lens_db,
                );
            }
        },
        |saved| {
            append_history_locked(
                &sidecar_path,
                &before.borrow(),
                &saved.adjustments,
                "Reset (Library)",
                Actor::User,
            )
            .err()
        },
    )?;

    if settings.enable_xmp_sync.unwrap_or(false) {
        sync_metadata_to_xmp(
            &source_path,
            &sidecar_path,
            &metadata,
            settings.create_xmp_if_missing.unwrap_or(false),
        );
    }

    Ok(history_warning)
}

#[tauri::command]
pub async fn reset_adjustments_for_paths(
    paths: Vec<String>,
    to_neutral: Option<bool>,
    app_handle: AppHandle,
) -> Result<BatchSidecarResult, String> {
    ensure_card_writable_for_paths(&paths)?;
    let to_neutral = to_neutral.unwrap_or(false);
    let state = app_handle.state::<AppState>();
    add_to_thumbnail_queue(&state, paths.len(), &app_handle);

    tauri::async_runtime::spawn_blocking(move || {
        let settings = load_settings(app_handle.clone()).unwrap_or_default();
        let lens_db = crate::adjustments::lens_correction::database();
        let result = std::sync::Mutex::new(BatchSidecarResult::default());
        let thumbnails = stream_thumbnail_regeneration(&app_handle, &settings);
        paths
            .par_iter()
            .for_each_with(
                thumbnails,
                |thumbnails, path| match reset_adjustments_for_path(
                    path, to_neutral, &settings, lens_db,
                ) {
                    Ok(warning) => {
                        emit_warning(&app_handle, path, warning);
                        result.lock().unwrap().succeeded.push(path.clone());
                        let _ = thumbnails.send(path.clone());
                    }
                    Err(error) => {
                        increment_thumbnail_progress(&app_handle.state::<AppState>(), &app_handle);
                        result.lock().unwrap().failed.push(BatchSidecarFailure {
                            path: path.clone(),
                            error,
                        });
                    }
                },
            );
        let result = result.into_inner().unwrap();
        if !result.succeeded.is_empty() {
            crate::ai::jobs::resolve(&app_handle, &result.succeeded);
        }
        result
    })
    .await
    .map_err(|e| format!("Task failed: {}", e))
}

const RAM_PER_BATCH_DECODE_BYTES: u64 = 2 * 1024 * 1024 * 1024;

pub fn run_batch_workers<T: Send>(items: impl Iterator<Item = T> + Send, work: impl Fn(T) + Sync) {
    static WORKERS: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    let workers = *WORKERS.get_or_init(|| {
        let mut sys = sysinfo::System::new();
        sys.refresh_memory();
        let ram_limit = (sys.total_memory() / RAM_PER_BATCH_DECODE_BYTES).max(1) as usize;
        rayon::current_num_threads().min(ram_limit).max(1)
    });

    let items = std::sync::Mutex::new(items);
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                loop {
                    let next = items.lock().unwrap_or_else(|e| e.into_inner()).next();
                    match next {
                        Some(item) => work(item),
                        None => break,
                    }
                }
            });
        }
    });
}

pub(crate) fn apply_auto_lens_correction_to_path(
    path: &str,
    settings: &AppSettings,
    lens_db: Option<&crate::adjustments::lens_correction::LensDatabase>,
) -> Result<Option<String>, String> {
    let (source_path, sidecar_path) = parse_virtual_path(path);
    let fallback_exif =
        crate::metadata::sidecar::load_sidecar_with_exif(&sidecar_path, &source_path).exif;

    let before = std::cell::RefCell::new(Value::Null);
    let (metadata, history_warning) = update_sidecar_file_with(
        &sidecar_path,
        |existing_metadata| {
            if existing_metadata.exif.is_none() {
                existing_metadata.exif = fallback_exif.clone();
            }
            if existing_metadata.adjustments.is_null() {
                crate::decode::raw_processing::apply_camera_crop_default_from_path(
                    &mut existing_metadata.adjustments,
                    &source_path,
                );
            }
            if existing_metadata.adjustments.is_null() {
                existing_metadata.adjustments = default_adjustments(&source_path);
            }
            *before.borrow_mut() = existing_metadata.adjustments.clone();

            if let Some(obj) = existing_metadata.adjustments.as_object_mut() {
                for (key, value) in
                    crate::adjustments::develop_defaults::auto_lens_correction_adjustments()
                {
                    obj.insert(key.to_string(), value);
                }
                obj.insert(
                    "cameraLensCorrectionVersion".to_string(),
                    serde_json::json!(1),
                );
                obj.remove("lensDistortionParams");
            }

            resolve_lens_params_in_adjustments(
                &mut existing_metadata.adjustments,
                &existing_metadata.exif,
                lens_db,
                &source_path,
            );
        },
        |saved| {
            append_history_locked(
                &sidecar_path,
                &before.borrow(),
                &saved.adjustments,
                "Auto lens correction (Library)",
                Actor::User,
            )
            .err()
        },
    )?;

    if settings.enable_xmp_sync.unwrap_or(false) {
        sync_metadata_to_xmp(
            &source_path,
            &sidecar_path,
            &metadata,
            settings.create_xmp_if_missing.unwrap_or(false),
        );
    }

    Ok(history_warning)
}

#[tauri::command]
pub async fn apply_auto_lens_correction_to_paths(
    paths: Vec<String>,
    app_handle: tauri::AppHandle,
) -> Result<BatchSidecarResult, String> {
    ensure_card_writable_for_paths(&paths)?;
    let settings = load_settings(app_handle.clone()).unwrap_or_default();
    let lens_db = crate::adjustments::lens_correction::database();

    add_to_thumbnail_queue(&app_handle.state::<AppState>(), paths.len(), &app_handle);
    let thumbnails = stream_thumbnail_regeneration(&app_handle, &settings);
    tauri::async_runtime::spawn_blocking(move || {
        let result = std::sync::Mutex::new(BatchSidecarResult::default());
        paths
            .par_iter()
            .for_each_with(
                thumbnails,
                |thumbnails, path| match apply_auto_lens_correction_to_path(
                    path, &settings, lens_db,
                ) {
                    Ok(warning) => {
                        emit_warning(&app_handle, path, warning);
                        result.lock().unwrap().succeeded.push(path.clone());
                        let _ = thumbnails.send(path.clone());
                    }
                    Err(error) => {
                        increment_thumbnail_progress(&app_handle.state::<AppState>(), &app_handle);
                        result.lock().unwrap().failed.push(BatchSidecarFailure {
                            path: path.clone(),
                            error,
                        });
                    }
                },
            );
        result.into_inner().unwrap()
    })
    .await
    .map_err(|e| e.to_string())
}

const FULL_DECODE_WORKER_THREADS: usize = 2;

async fn update_sidecars_from_images(
    paths: Vec<String>,
    app_handle: AppHandle,
    operation: &'static str,
    fast_decode: bool,
    update: impl Fn(&DynamicImage, &str, &AppSettings, &mut Value) + Send + Sync + 'static,
) -> Result<(), String> {
    ensure_card_writable_for_paths(&paths)?;
    let state = app_handle.state::<AppState>();
    add_to_thumbnail_queue(&state, paths.len(), &app_handle);

    tauri::async_runtime::spawn_blocking(move || {
        let settings = load_settings(app_handle.clone()).unwrap_or_default();
        let enable_xmp_sync = settings.enable_xmp_sync.unwrap_or(false);
        let create_xmp_if_missing = settings.create_xmp_if_missing.unwrap_or(false);

        let state = app_handle.state::<AppState>();
        let lens_db = crate::adjustments::lens_correction::database();
        let thumb_cache_dir = match resolve_thumbnail_cache_dir(&app_handle) {
            Ok(dir) => dir,
            Err(e) => {
                log::warn!("Unable to initialize thumbnail cache directory: {}", e);
                for path in &paths {
                    emit_thumbnail_cache_setup_error(&app_handle, path, &e);
                }
                for _ in 0..paths.len() {
                    increment_thumbnail_progress(&state, &app_handle);
                }
                return;
            }
        };

        let gpu_context = get_or_init_gpu_context(&state, &app_handle).ok();

        let process = |path: &String| {
            let loaded_image =
                (|| -> Result<Option<(DynamicImage, ThumbnailSourceFingerprint)>, String> {
                    let (source_path, sidecar_path) = parse_virtual_path(path);
                    let source_path_str = source_path.to_string_lossy().to_string();

                    let snapshot = snapshot_analysis_sidecar(&sidecar_path)?;
                    let fingerprint = ThumbnailSourceFingerprint::read(&source_path);
                    let file_bytes = fs::read(&source_path).map_err(|e| e.to_string())?;
                    let source_hash = blake3::hash(&file_bytes);
                    let image = image_loader::load_base_image_from_bytes(
                        &file_bytes,
                        &source_path_str,
                        fast_decode,
                        &settings,
                        None,
                    )
                    .map_err(|e| e.to_string())?;

                    let mut existing_metadata: ImageMetadata =
                        serde_json::from_value(snapshot.clone()).map_err(|e| e.to_string())?;

                    if existing_metadata.adjustments.is_null() {
                        existing_metadata.adjustments = default_adjustments(&source_path);
                        crate::decode::raw_processing::apply_camera_crop_default_from_path(
                            &mut existing_metadata.adjustments,
                            &source_path,
                        );
                        apply_default_raw_lens_policy(
                            &mut existing_metadata,
                            &source_path,
                            &sidecar_path,
                            &settings,
                            lens_db,
                        );
                    }

                    update(
                        &image,
                        &source_path_str,
                        &settings,
                        &mut existing_metadata.adjustments,
                    );

                    let existing_metadata = publish_analyzed_adjustments(
                        &sidecar_path,
                        &source_path,
                        source_hash,
                        &snapshot,
                        existing_metadata,
                    )?;

                    if enable_xmp_sync {
                        sync_metadata_to_xmp(
                            &source_path,
                            &sidecar_path,
                            &existing_metadata,
                            create_xmp_if_missing,
                        );
                    }
                    // A fast analysis base cannot stand in for native repair coordinates,
                    // which require a fresh full-resolution base for the thumbnail.
                    // #672: this base has no lateral-CA alignment, so a recipe with TCA decodes its own.
                    Ok(fingerprint
                        .filter(|_| !fast_decode || !has_ai_patches(&existing_metadata.adjustments))
                        .filter(|_| {
                            crate::adjustments::rapidroom_lateral_ca::for_recipe(
                                path,
                                &existing_metadata.adjustments,
                            )
                            .is_none()
                        })
                        .map(|fingerprint| (image, fingerprint)))
                })()
                .map_err(|e| eprintln!("Failed to apply {} to {}: {}", operation, path, e))
                .ok()
                .flatten();

            let result = generate_single_thumbnail_and_cache(
                path,
                &thumb_cache_dir,
                gpu_context.as_ref(),
                loaded_image
                    .as_ref()
                    .filter(|_| !crate::decode::formats::is_video_file(path))
                    .map(|(image, fingerprint)| (image, *fingerprint)),
                true,
                &app_handle,
                &settings,
            );

            if let Some((small_path, medium_path, rating, is_edited)) = result {
                emit_thumbnail_generated(
                    &app_handle,
                    path,
                    &small_path,
                    &medium_path,
                    rating,
                    is_edited,
                );
            }

            increment_thumbnail_progress(&state, &app_handle);
        };
        if fast_decode {
            run_batch_workers(paths.iter(), process);
        } else if let Ok(pool) = rayon::ThreadPoolBuilder::new()
            .num_threads(FULL_DECODE_WORKER_THREADS)
            .build()
        {
            pool.install(|| paths.par_iter().for_each(process));
        } else {
            paths.iter().for_each(process);
        }
    })
    .await
    .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn apply_auto_adjustments_to_paths(
    paths: Vec<String>,
    mode: Option<AutoAdjustMode>,
    app_handle: AppHandle,
) -> Result<(), String> {
    let mode = mode.unwrap_or_default();
    update_sidecars_from_images(
        paths,
        app_handle,
        "auto adjustments",
        true,
        move |image, source_path, settings, adjustments| {
            let auto_results = perform_auto_analysis(
                image,
                effective_baseline_exposure(
                    adjustments,
                    as_shot(source_path),
                    BaselineOptions::from_settings(settings),
                ),
            );
            let auto_adjustments_json = auto_results_to_json(&auto_results, mode);

            let mut active_tools = crate::render::adjustment_utils::active_tools(adjustments);

            if let (Some(existing_map), Some(auto_map)) = (
                adjustments.as_object_mut(),
                auto_adjustments_json.as_object(),
            ) {
                for (k, v) in auto_map {
                    if k == "activeTools" {
                        if let Some(auto_tools) = v.as_object() {
                            active_tools.extend(auto_tools.clone());
                        }
                        existing_map.insert(
                            k.clone(),
                            serde_json::Value::Object(std::mem::take(&mut active_tools)),
                        );
                    } else {
                        existing_map.insert(k.clone(), v.clone());
                    }
                }
            }
        },
    )
    .await
}

#[tauri::command]
pub async fn apply_auto_straighten_to_paths(
    paths: Vec<String>,
    app_handle: AppHandle,
) -> Result<(), String> {
    update_sidecars_from_images(
        paths,
        app_handle,
        "auto straighten",
        false,
        |image, source_path, _, adjustments| {
            crate::adjustments::auto_straighten::straighten_adjustments(
                image,
                source_path,
                adjustments,
            )
        },
    )
    .await
}

fn update_metadata_for_paths(
    paths: &[String],
    app_handle: &AppHandle,
    update: impl Fn(&mut ImageMetadata) + Sync,
) -> Result<(), String> {
    ensure_card_writable_for_paths(paths)?;
    let settings = load_settings(app_handle.clone()).unwrap_or_default();
    let xmp_sync = settings
        .enable_xmp_sync
        .unwrap_or(false)
        .then(|| settings.create_xmp_if_missing.unwrap_or(false));
    let _guard = crate::library::jpeg_culling::action_guard()?;
    let before = settings
        .write_jpeg_metadata
        .unwrap_or(false)
        .then(|| crate::library::jpeg_culling::capture(paths));
    update_metadata_with_jpeg(
        paths,
        xmp_sync,
        settings.write_jpeg_metadata.unwrap_or(false),
        update,
    )?;
    if let Some(before) = before {
        crate::library::jpeg_culling::sync(paths, before, app_handle, true);
    }
    Ok(())
}

#[tauri::command]
pub async fn set_color_label_for_paths(
    paths: Vec<String>,
    color: Option<String>,
    app_handle: AppHandle,
) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        update_metadata_for_paths(&paths, &app_handle, |metadata| {
            let mut tags = metadata.tags.take().unwrap_or_default();
            tags.retain(|tag| !tag.starts_with(COLOR_TAG_PREFIX));

            if let Some(c) = &color
                && !c.is_empty()
            {
                tags.push(format!("{}{}", COLOR_TAG_PREFIX, c));
            }

            if !tags.is_empty() {
                metadata.tags = Some(tags);
            }
        })
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
pub async fn set_rating_for_paths(
    paths: Vec<String>,
    rating: u8,
    apply_to_stack: Option<bool>,
    app_handle: AppHandle,
) -> Result<(), String> {
    if rating > 5 {
        return Err("Rating must be between 0 and 5".into());
    }
    tauri::async_runtime::spawn_blocking(move || {
        let paths = if apply_to_stack.unwrap_or(false) {
            crate::library::photo_stacks::metadata_paths(&paths)?
        } else {
            paths
        };
        update_metadata_for_paths(&paths, &app_handle, |metadata| {
            apply_user_rating(metadata, rating)
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn set_flag_for_paths(
    paths: Vec<String>,
    flag: Option<ImageFlag>,
    apply_to_stack: Option<bool>,
    app_handle: AppHandle,
) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        let paths = if apply_to_stack.unwrap_or(false) {
            crate::library::photo_stacks::metadata_paths(&paths)?
        } else {
            paths
        };
        update_metadata_for_paths(&paths, &app_handle, |metadata| {
            apply_user_flag(metadata, flag)
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn load_metadata(path: String, app_handle: AppHandle) -> Result<ImageMetadata, String> {
    let (source_path, _) = parse_virtual_path(&path);
    crate::integrations::immich::fetch_edits(&app_handle, &source_path).await;

    tauri::async_runtime::spawn_blocking(move || {
        let settings = load_settings(app_handle.clone()).unwrap_or_default();
        let enable_xmp_sync = settings.enable_xmp_sync.unwrap_or(false);

        let (source_path, sidecar_path) = parse_virtual_path(&path);
        let lens_db = crate::adjustments::lens_correction::database();
        let mut metadata = if enable_xmp_sync {
            let mut metadata = load_sidecar_syncing_xmp(&source_path, &sidecar_path);
            apply_raw_defaults_and_resolve_auto_lens(
                &mut metadata,
                &source_path,
                &sidecar_path,
                &settings,
                lens_db,
            );
            metadata
        } else {
            load_sidecar_with_raw_defaults(&sidecar_path, &source_path, &settings, lens_db)
        };

        // AI results computed for another photo (for example after a copy) are dropped here
        // and regenerated by the AI job tracker (upstream).
        crate::adjustments::develop_defaults::resolve_in_place(
            &mut metadata.adjustments,
            &source_path,
        );
        if crate::ai::jobs::has_ai_results(&metadata.adjustments)
            && let Some(source_id) = crate::ai::jobs::source_id(&source_path)
        {
            crate::ai::jobs::reconcile_ai_results(
                &mut metadata.adjustments,
                &Value::Null,
                &source_id,
                true,
            );
        }

        Ok(metadata)
    })
    .await
    .map_err(|e| format!("Task failed: {}", e))?
}

#[tauri::command]
pub async fn clear_all_sidecars(root_path: String) -> Result<usize, String> {
    tauri::async_runtime::spawn_blocking(move || clear_all_sidecars_blocking(root_path))
        .await
        .map_err(|error| error.to_string())?
}

pub(crate) fn clear_all_sidecars_blocking(root_path: String) -> Result<usize, String> {
    ensure_card_writable(Path::new(&root_path))?;
    if !Path::new(&root_path).exists() {
        return Err(format!("Root path does not exist: {}", root_path));
    }

    let mut deleted_count = 0;
    let walker = WalkDir::new(root_path).into_iter();

    for entry in walker.filter_map(|e| e.ok()) {
        let path = entry.path();
        if path.is_file()
            && let Some(extension) = path.extension()
            && (extension == "rrdata" || extension == "rrexif" || extension == "rrhistory")
            && !is_card_read_only_path(path)
        {
            if fs::remove_file(path).is_ok() {
                deleted_count += 1;
            } else {
                eprintln!("Failed to delete sidecar file: {:?}", path);
            }
        }
    }

    Ok(deleted_count)
}

#[tauri::command]
pub async fn create_virtual_copy(
    source_virtual_path: String,
    target_album_id: Option<String>,
    app_handle: AppHandle,
) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let new_virtual_path = create_virtual_copy_on_disk(&source_virtual_path)?;

        if let Some(album_id) = target_album_id {
            let _ = add_to_album(album_id, vec![new_virtual_path.clone()], app_handle);
        }

        Ok(new_virtual_path)
    })
    .await
    .map_err(|error| error.to_string())?
}

pub(crate) fn create_virtual_copy_on_disk(source_virtual_path: &str) -> Result<String, String> {
    let (source_path, source_sidecar_path) = parse_virtual_path(source_virtual_path);
    ensure_card_writable(&source_path)?;

    let new_copy_id = crate::library::rapidroom_history::fresh_virtual_copy_id(&source_path);
    let new_virtual_path = format!("{}?vc={}", source_path.to_string_lossy(), new_copy_id);
    let (_, new_sidecar_path) = parse_virtual_path(&new_virtual_path);

    let default_json =
        serde_json::to_string_pretty(&ImageMetadata::default()).map_err(|e| e.to_string())?;

    {
        let _layout = crate::metadata::sidecar::SIDECAR_LAYOUT_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);

        // A virtual copy takes one complete atomic snapshot and writes a new
        // destination; it does not modify or need a write lock on the source.
        let mut value = if source_sidecar_path.exists() {
            let bytes = fs::read(&source_sidecar_path).map_err(|e| e.to_string())?;
            serde_json::from_slice::<Value>(&bytes).map_err(|e| e.to_string())?
        } else {
            serde_json::to_value(ImageMetadata::default()).map_err(|e| e.to_string())?
        };
        value
            .as_object_mut()
            .ok_or("Virtual-copy sidecar must be an object")?
            .remove("stack");
        let json_string = serde_json::to_string_pretty(&value).map_err(|e| e.to_string())?;
        write_file_atomic(&new_sidecar_path, json_string.as_bytes()).map_err(|e| e.to_string())?;

        // The library hides the original when only virtual copy sidecars exist.
        let primary_sidecar_path = crate::metadata::sidecar::get_primary_sidecar_path(&source_path);
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&primary_sidecar_path)
        {
            Ok(mut file) => {
                use std::io::Write;
                file.write_all(default_json.as_bytes())
                    .map_err(|e| e.to_string())?;
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e.to_string()),
        }
    }

    Ok(new_virtual_path)
}
