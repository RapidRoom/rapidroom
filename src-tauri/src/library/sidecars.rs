use crate::adjustments::auto_adjust::{
    AutoAdjustMode, auto_results_to_json, perform_auto_analysis,
};
use crate::app::settings::{AppSettings, load_settings};
use crate::app::state::AppState;
use crate::decode::as_shot::as_shot_for;
use crate::decode::formats::is_raw_file;
use crate::decode::image_loader;
use crate::integrations::immich;
use crate::library::file_ops::{
    ensure_card_writable, ensure_card_writable_for_paths, is_card_read_only_path, write_file_atomic,
};
use crate::library::rapidroom_batch_undo::{BatchMark, in_batch};
use crate::library::rapidroom_given_values as given_values;
use crate::library::rapidroom_history::{
    AI_COMPLETION_LABEL, Actor, append_completion_locked, append_history_locked, emit_warning,
};
use crate::library::rapidroom_write_batch::{
    spawn_write_batch_after, thumbnails_after_batch, write_batch,
};
use crate::library::tagging::COLOR_TAG_PREFIX;
use crate::library::thumbnails::{
    add_to_thumbnail_queue, emit_thumbnail_cache_setup_error, emit_thumbnail_generated,
    generate_single_thumbnail_and_cache, increment_thumbnail_progress, resolve_thumbnail_cache_dir,
};
use crate::metadata::sidecar::{
    ImageFlag, ImageMetadata, apply_user_flag, apply_user_rating, still_there,
    update_sidecar_file_and_styles_with, update_sidecar_file_with,
};
use crate::metadata::xmp::rapidroom::XmpCullingUpdate;
use crate::metadata::xmp::sync_metadata_to_xmp;
use crate::render::adjustment_utils::{CAMERA_MATCH_KEY, default_adjustments};
use crate::render::cache_utils::ThumbnailSourceFingerprint;
use crate::render::gpu::context::get_or_init_gpu_context;
use crate::render::options::resolve_render_options;
use anyhow::Result;
use image::DynamicImage;
use rayon::prelude::*;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::{fs, thread};
use tauri::ipc::{Channel, JavaScriptChannelId};
use tauri::{AppHandle, Manager, Webview};
use uuid::Uuid;
use walkdir::WalkDir;

mod rapidroom;
#[cfg(test)]
mod rapidroom_import_undo_tests;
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
    history_kind: Option<crate::metadata::history::Kind>,
    history_label: Option<String>,
    batches: Option<Vec<BatchMark>>,
    is_reset: Option<bool>,
    app_handle: AppHandle,
) -> Result<(), String> {
    let arrived = crate::library::rapidroom_arrived_saves::ArrivedSave::new(&path, is_reset);
    tauri::async_runtime::spawn_blocking(move || {
        in_batch(&batches.unwrap_or_default(), &path.clone(), || {
            save_metadata_and_update_thumbnail_blocking(
                path,
                adjustments,
                None,
                crate::metadata::history::Record {
                    kind: history_kind.unwrap_or(crate::metadata::history::Kind::Edit),
                    label: history_label,
                },
                &arrived,
                app_handle,
            )
        })
        .map(|_| ())
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn apply_adjustments_to_paths(
    paths: Vec<String>,
    adjustments: Value,
    history_kind: Option<crate::metadata::history::Kind>,
    history_label: Option<String>,
    history_title: Option<String>,
    drops_styles: Option<bool>,
    batches: Option<Vec<BatchMark>>,
    on_written: Option<JavaScriptChannelId>,
    webview: Webview,
    app_handle: AppHandle,
) -> Result<BatchSidecarResult, String> {
    ensure_card_writable_for_paths(&paths)?;
    let mut step = StepName::new(history_kind, history_label, history_title);
    step.drops_styles = drops_styles.unwrap_or(false);
    let batches = batches.unwrap_or_default();
    let written = on_written.map(|id| id.channel_on(webview));
    let state = app_handle.state::<AppState>();
    add_to_thumbnail_queue(&state, paths.len(), &app_handle);

    let regenerates_ai = crate::ai::jobs::has_ai_results(&adjustments);
    let since = crate::library::rapidroom_moved_photos::now();
    if regenerates_ai {
        crate::ai::jobs::reserve(&paths);
    }

    let prepare = |paths: &[String]| immich::download_for_first_edit(paths, false);
    spawn_write_batch_after(paths.clone(), prepare, move || {
        let settings = load_settings(app_handle.clone()).unwrap_or_default();
        let lens_db = crate::adjustments::lens_correction::database();

        let ai_work = std::sync::Mutex::new(Vec::new());
        let result = std::sync::Mutex::new(BatchSidecarResult::default());
        let thumbnails = thumbnails_after_batch(&app_handle, &settings);
        write_batch(&paths)
            .report_to(written)
            .for_each_with(thumbnails, |thumbnails, path| {
                match in_batch(&batches, path, || {
                    apply_adjustments_to_path(
                        path,
                        &adjustments,
                        regenerates_ai,
                        &settings,
                        lens_db,
                        &step,
                    )
                }) {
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
                }
            });

        if regenerates_ai {
            let ai_work = since.paths_now(&ai_work.into_inner().unwrap());
            crate::ai::jobs::enqueue(&app_handle, &ai_work, false);
            crate::ai::jobs::release(&since.paths_now(&paths));
        }

        result.into_inner().unwrap()
    })
    .await
    .map_err(|e| format!("Task failed: {}", e))
}

#[tauri::command]
pub async fn reset_adjustments_for_paths(
    paths: Vec<String>,
    to_neutral: Option<bool>,
    batches: Option<Vec<BatchMark>>,
    on_written: Option<JavaScriptChannelId>,
    webview: Webview,
    app_handle: AppHandle,
) -> Result<BatchSidecarResult, String> {
    ensure_card_writable_for_paths(&paths)?;
    let to_neutral = to_neutral.unwrap_or(false);
    let batches = batches.unwrap_or_default();
    let written = on_written.map(|id| id.channel_on(webview));
    let state = app_handle.state::<AppState>();
    add_to_thumbnail_queue(&state, paths.len(), &app_handle);

    let prepare = move |paths: &[String]| {
        if !to_neutral {
            immich::download_for_first_edit(paths, true);
        }
    };
    spawn_write_batch_after(paths.clone(), prepare, move || {
        let settings = load_settings(app_handle.clone()).unwrap_or_default();
        let lens_db = crate::adjustments::lens_correction::database();
        let result = std::sync::Mutex::new(BatchSidecarResult::default());
        let thumbnails = thumbnails_after_batch(&app_handle, &settings);
        write_batch(&paths)
            .report_to(written)
            .for_each_with(thumbnails, |thumbnails, path| {
                match in_batch(&batches, path, || {
                    reset_adjustments_for_path(path, to_neutral, &settings, lens_db)
                }) {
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
                }
            });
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

fn batch_workers() -> usize {
    static WORKERS: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *WORKERS.get_or_init(|| {
        let mut sys = match sysinfo::System::new() {
            Ok(sys) => sys,
            Err(_) => sysinfo::System::new_with_specifics(sysinfo::RefreshKind::nothing())
                .expect("sysinfo must support this platform"),
        };
        sys.refresh_memory();
        let ram_limit = (sys.total_memory() / RAM_PER_BATCH_DECODE_BYTES).max(1) as usize;
        rayon::current_num_threads().min(ram_limit).max(1)
    })
}

pub fn run_batch_workers<T: Send>(items: impl Iterator<Item = T> + Send, work: impl Fn(T) + Sync) {
    run_workers(batch_workers(), items, work);
}

fn run_workers<T: Send>(
    workers: usize,
    items: impl Iterator<Item = T> + Send,
    work: impl Fn(T) + Sync,
) {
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

#[tauri::command]
pub async fn apply_auto_lens_correction_to_paths(
    paths: Vec<String>,
    batches: Option<Vec<BatchMark>>,
    on_written: Option<JavaScriptChannelId>,
    webview: Webview,
    app_handle: tauri::AppHandle,
) -> Result<BatchSidecarResult, String> {
    ensure_card_writable_for_paths(&paths)?;
    let batches = batches.unwrap_or_default();
    let written = on_written.map(|id| id.channel_on(webview));
    let settings = load_settings(app_handle.clone()).unwrap_or_default();
    let lens_db = crate::adjustments::lens_correction::database();

    add_to_thumbnail_queue(&app_handle.state::<AppState>(), paths.len(), &app_handle);
    let thumbnails = thumbnails_after_batch(&app_handle, &settings);
    let prepare = |paths: &[String]| immich::download_for_first_edit(paths, false);
    spawn_write_batch_after(paths.clone(), prepare, move || {
        let result = std::sync::Mutex::new(BatchSidecarResult::default());
        write_batch(&paths)
            .report_to(written)
            .for_each_with(thumbnails, |thumbnails, path| {
                match in_batch(&batches, path, || {
                    apply_auto_lens_correction_to_path(path, &settings, lens_db)
                }) {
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
                }
            });
        result.into_inner().unwrap()
    })
    .await
    .map_err(|e| e.to_string())
}

const FULL_DECODE_WORKER_THREADS: usize = 2;

/// `update` returns false when a photo has nothing to change; its files then stay as they are.
/// Answers with the photos that could not be changed.
pub(crate) async fn update_sidecars_from_images(
    paths: Vec<String>,
    batches: Option<Vec<BatchMark>>,
    written: Option<Channel<Vec<String>>>,
    app_handle: AppHandle,
    operation: &'static str,
    fast_decode: bool,
    update: impl Fn(&DynamicImage, &str, &AppSettings, &mut Value) -> bool + Send + Sync + 'static,
) -> Result<Vec<UnsavedPhoto>, String> {
    let auto = crate::library::rapidroom_arrived_saves::AutoCommand::new(&paths);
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
                return Err(e.to_string());
            }
        };

        let gpu_context = get_or_init_gpu_context(&state, &app_handle).ok();

        let batches = batches.unwrap_or_default();
        let failed = std::sync::Mutex::new(Vec::new());
        let process = |path: &String| {
            let is_untouched = std::cell::Cell::new(false);
            let loaded_image =
                (|| -> Result<Option<(DynamicImage, ThumbnailSourceFingerprint)>, String> {
                    let (source_path, sidecar_path) = parse_virtual_path(path);
                    let source_path_str = source_path.to_string_lossy().to_string();

                    let snapshot = snapshot_analysis_sidecar(&sidecar_path)?;
                    let fingerprint = ThumbnailSourceFingerprint::read(&source_path);
                    let (file_bytes, source_hash) =
                        read_for_analysis(&source_path).map_err(|e| e.to_string())?;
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

                    apply_fresh_raw_defaults(
                        &mut existing_metadata,
                        &source_path,
                        &sidecar_path,
                        &settings,
                        lens_db,
                    );

                    let before = existing_metadata.adjustments.clone();
                    let is_changed = update(
                        &image,
                        &source_path_str,
                        &settings,
                        &mut existing_metadata.adjustments,
                    );
                    if !is_changed {
                        is_untouched.set(true);
                        return Ok(None);
                    }

                    // A rename goes before or after this, never in between: the photo would get the
                    // result of the one whose name it takes.
                    let _action = crate::library::rapidroom_file_actions::begin_write(&source_path);
                    let start = existing_metadata.clone();
                    let shown = |recipe: &Value| {
                        let mut metadata = start.clone();
                        metadata.adjustments = recipe.clone();
                        apply_fresh_raw_defaults(
                            &mut metadata,
                            &source_path,
                            &sidecar_path,
                            &settings,
                            lens_db,
                        );
                        metadata.adjustments
                    };
                    let Some(existing_metadata) = in_batch(&batches, path, || {
                        publish_analyzed_adjustments(
                            &sidecar_path,
                            &source_path,
                            source_hash,
                            &snapshot,
                            &before,
                            existing_metadata,
                            &auto,
                            shown,
                        )
                    })?
                    else {
                        is_untouched.set(true);
                        return Ok(None);
                    };
                    if let Some(written) = &written {
                        let _ = written.send(vec![path.clone()]);
                    }

                    if enable_xmp_sync {
                        sync_metadata_to_xmp(
                            &source_path,
                            &sidecar_path,
                            &existing_metadata,
                            create_xmp_if_missing,
                        );
                    }
                    // #672: this base has no lateral-CA alignment, so a recipe with TCA decodes its own.
                    Ok(fingerprint
                        .filter(|_| {
                            use crate::adjustments::rapidroom_lateral_ca::{
                                for_recipe, for_thumbnail,
                            };
                            let recipe = for_thumbnail(path, &existing_metadata.adjustments);
                            for_recipe(path, &recipe).is_none()
                        })
                        .map(|fingerprint| (image, fingerprint)))
                })()
                .map_err(|e| {
                    eprintln!("Failed to apply {} to {}: {}", operation, path, e);
                    failed.lock().unwrap().push(UnsavedPhoto {
                        path: path.clone(),
                        reason: e,
                    });
                })
                .ok()
                .flatten();
            if is_untouched.get() {
                increment_thumbnail_progress(&state, &app_handle);
                return;
            }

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
        let workers = if fast_decode {
            batch_workers()
        } else {
            batch_workers().min(FULL_DECODE_WORKER_THREADS)
        };
        run_workers(workers, paths.iter(), process);
        Ok(failed.into_inner().unwrap())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn apply_auto_adjustments_to_paths(
    paths: Vec<String>,
    mode: Option<AutoAdjustMode>,
    batches: Option<Vec<BatchMark>>,
    on_written: Option<JavaScriptChannelId>,
    webview: Webview,
    app_handle: AppHandle,
) -> Result<Vec<UnsavedPhoto>, String> {
    let mode = mode.unwrap_or_default();
    update_sidecars_from_images(
        paths,
        batches,
        on_written.map(|id| id.channel_on(webview)),
        app_handle,
        "auto adjustments",
        true,
        move |image, source_path, settings, adjustments| {
            let is_raw = is_raw_file(source_path);
            let as_shot = as_shot_for(source_path, adjustments);
            let render = resolve_render_options(settings, is_raw);
            let auto_results = perform_auto_analysis(image, is_raw, adjustments, as_shot, render);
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
            true
        },
    )
    .await
}

#[tauri::command]
pub async fn apply_auto_straighten_to_paths(
    paths: Vec<String>,
    batches: Option<Vec<BatchMark>>,
    on_written: Option<JavaScriptChannelId>,
    webview: Webview,
    app_handle: AppHandle,
) -> Result<Vec<UnsavedPhoto>, String> {
    update_sidecars_from_images(
        paths,
        batches,
        on_written.map(|id| id.channel_on(webview)),
        app_handle,
        "auto straighten",
        false,
        |image, source_path, _, adjustments| {
            crate::adjustments::auto_straighten::straighten_adjustments(
                image,
                source_path,
                adjustments,
            );
            true
        },
    )
    .await
}

pub(crate) fn ensure_online(paths: &[String]) -> Result<(), String> {
    let offline = paths
        .iter()
        .filter(|path| crate::library::offline::is_offline_path(&parse_virtual_path(path).0))
        .count();
    match offline {
        0 => Ok(()),
        1 => Err("This file is offline".to_string()),
        count => Err(format!("{} files are offline", count)),
    }
}

pub(crate) fn update_metadata_for_paths(
    paths: &[String],
    app_handle: &AppHandle,
    culling: XmpCullingUpdate,
    update: impl Fn(&mut ImageMetadata) + Sync,
) -> Result<Vec<UnsavedPhoto>, String> {
    ensure_online(paths)?;
    ensure_card_writable_for_paths(paths)?;
    let paths = &still_there(paths)?;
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
    let unsaved = update_metadata_with_jpeg(
        paths,
        xmp_sync.map(|create| (create, culling)),
        settings.write_jpeg_metadata.unwrap_or(false),
        update,
    )?;
    if let Some(before) = before {
        let is_saved = |path: &&String| unsaved.iter().all(|photo| photo.path != **path);
        let saved: Vec<String> = paths.iter().filter(is_saved).cloned().collect();
        crate::library::jpeg_culling::sync(&saved, before, app_handle, true);
    }
    Ok(unsaved)
}

#[tauri::command]
pub async fn set_color_label_for_paths(
    paths: Vec<String>,
    color: Option<String>,
    app_handle: AppHandle,
) -> Result<Vec<UnsavedPhoto>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        given_values::note(given_values::Value::Label, &paths);
        update_metadata_for_paths(
            &paths,
            &app_handle,
            XmpCullingUpdate::AllWithLabelEdit,
            |metadata| {
                let mut tags = metadata.legacy_tags().unwrap_or_default();
                tags.retain(|tag| !tag.starts_with(COLOR_TAG_PREFIX));

                if let Some(c) = &color
                    && !c.is_empty()
                {
                    tags.push(format!("{}{}", COLOR_TAG_PREFIX, c));
                }

                metadata.set_legacy_tags(tags);
            },
        )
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
) -> Result<Vec<UnsavedPhoto>, String> {
    if rating > 5 {
        return Err("Rating must be between 0 and 5".into());
    }
    tauri::async_runtime::spawn_blocking(move || {
        let paths = if apply_to_stack.unwrap_or(false) {
            crate::library::photo_stacks::metadata_paths(&paths)?
        } else {
            paths
        };
        given_values::note(given_values::Value::Rating, &paths);
        update_metadata_for_paths(&paths, &app_handle, XmpCullingUpdate::All, |metadata| {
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
) -> Result<Vec<UnsavedPhoto>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let paths = if apply_to_stack.unwrap_or(false) {
            crate::library::photo_stacks::metadata_paths(&paths)?
        } else {
            paths
        };
        given_values::note(given_values::Value::Flag, &paths);
        update_metadata_for_paths(&paths, &app_handle, XmpCullingUpdate::All, |metadata| {
            apply_user_flag(metadata, flag)
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn load_metadata(
    path: String,
    reconcile: Option<bool>,
    app_handle: AppHandle,
) -> Result<ImageMetadata, String> {
    let (source_path, _) = parse_virtual_path(&path);
    crate::integrations::immich::fetch_edits(&app_handle, &source_path).await;

    tauri::async_runtime::spawn_blocking(move || {
        let settings = load_settings(app_handle.clone()).unwrap_or_default();
        let enable_xmp_sync = settings.enable_xmp_sync.unwrap_or(false);

        let (source_path, sidecar_path) = parse_virtual_path(&path);
        let lens_db = crate::adjustments::lens_correction::database();
        // Never an empty edit for edits that can't be read: autosave would write it (#1193).
        let mut metadata =
            crate::metadata::rapidroom_sidecar::load_to_edit(&source_path, &sidecar_path)
                .map_err(|e| e.to_string())?;
        if enable_xmp_sync {
            metadata = crate::metadata::xmp::shown(
                &source_path,
                &sidecar_path,
                reconcile.unwrap_or(false),
                metadata,
            );
        }
        apply_raw_defaults_and_resolve_auto_lens(
            &mut metadata,
            &source_path,
            &sidecar_path,
            &settings,
            lens_db,
        );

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

#[tauri::command]
pub async fn create_virtual_copy(
    source_virtual_path: String,
    target_album_id: Option<String>,
    app_handle: AppHandle,
) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || {
        virtual_copy(&source_virtual_path, None, target_album_id, &app_handle)
    })
    .await
    .map_err(|error| error.to_string())?
}

pub(crate) fn resolve_for_editor(adjustments: &mut Value, source_path: &Path) {
    crate::adjustments::develop_defaults::resolve_in_place(adjustments, source_path);
    if crate::ai::jobs::has_ai_results(adjustments)
        && let Some(source_id) = crate::ai::jobs::source_id(source_path)
    {
        crate::ai::jobs::reconcile_ai_results(adjustments, &Value::Null, &source_id, true);
    }
}

pub(crate) fn virtual_copy(
    source_virtual_path: &str,
    adjustments: Option<Value>,
    target_album_id: Option<String>,
    app_handle: &AppHandle,
) -> Result<String, String> {
    let (source, sidecar) = parse_virtual_path(source_virtual_path);
    crate::metadata::xmp::adopt_changes(&source, &sidecar);
    let path = match adjustments {
        Some(adjustments) => create_virtual_copy_from_draft(source_virtual_path, adjustments),
        None => create_virtual_copy_on_disk(source_virtual_path),
    }?;
    let (source, sidecar) = parse_virtual_path(&path);
    // Otherwise the next listing reads it.
    if let Ok(metadata) = crate::metadata::sidecar::try_load_sidecar(&sidecar) {
        crate::metadata::sidecar::notify_written(&source, &sidecar, &metadata);
    }
    if let Some(album_id) = target_album_id {
        let _ = crate::library::albums::add_paths(&album_id, vec![path.clone()], app_handle);
    }
    Ok(path)
}

pub(crate) fn update_keyword_metadata_for_paths(
    paths: &[String],
    update: impl Fn(&mut ImageMetadata) + Sync,
) -> Result<Vec<UnsavedPhoto>, String> {
    ensure_online(paths)?;
    ensure_card_writable_for_paths(paths)?;
    save_each(&still_there(paths)?, |path| {
        let (source, sidecar) = parse_virtual_path(path);
        crate::metadata::xmp::adopt_changes(&source, &sidecar);
        crate::metadata::sidecar::update_sidecar(&sidecar, &source, &update)
            .map(drop)
            .map_err(|e| format!("{path}: {e}"))
    })
}
