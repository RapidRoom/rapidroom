pub mod atomic_export;
pub mod encode;
pub mod export_framing;
pub mod export_recipes;
pub mod gain_map;
pub mod geometry;
pub mod masks;
pub mod original;
pub mod output_sharpening;
pub mod records;
pub mod settings;
pub mod size_estimate;
pub mod tasks;
pub mod watermark;

use crate::adjustments::develop_defaults;
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};

use image::{DynamicImage, GenericImageView, ImageBuffer, Luma, imageops};
use serde_json::Value;
use tauri::Emitter;
use tauri::Manager;

use crate::adjustments::lut_processing::{Lut, export_adjustments_as_lut, get_or_load_lut};
use crate::app::launch_request::HeadlessExportSession;
use crate::app::settings::load_settings;
use crate::app::state::AppState;
use crate::decode::as_shot::{AsShot, as_shot};
use crate::decode::formats::is_raw_file;
use crate::decode::image_loader::prepare_base_image;
use crate::export::encode::{
    save_image_with_metadata, set_timestamps_from_exif, write_export_bytes,
};
use crate::export::geometry::apply_export_geometry_and_watermark;
use crate::export::masks::export_masks_for_image;
use crate::export::original::{
    load_export_source_image, original_export_adjustments, original_output_path,
};
use crate::export::records::ExportRecords;
#[cfg(feature = "mcp")]
pub(crate) use crate::export::settings::ExportRequest;
use crate::export::settings::{
    ConflictAction, ExportAdjustmentsMode, ExportSettings, TiffBitDepth,
    configure_instagram_output, render_output_precision,
};
use crate::export::tasks::{
    ExportTaskGuard, ensure_export_not_cancelled, estimate_export_memory, finish_export_task,
    register_export_task,
};
use crate::export::watermark::{WatermarkCacheGuard, clear_watermark_cache};
use crate::library::file_ops::generate_filename_from_template;
use crate::library::sidecars::parse_virtual_path;
use crate::masks::generation::{
    MaskDefinition, build_warped_image_for_masks, generate_mask_bitmap, parse_mask_definitions,
};
use crate::metadata::exif_processing;
use crate::render::adjustment_utils::{
    apply_spatial_transformations, hydrate_adjustments, is_effect_enabled,
};
use crate::render::color_space::OutputColorSpace;
use crate::render::geometry::apply_geometry_warp;
use crate::render::gpu::context::{GpuContext, get_or_init_gpu_context};
use crate::render::gpu::output::process_and_get_dynamic_image_with_precision;
use crate::render::gpu::processor::{RenderOutputPrecision, RenderRequest};
use crate::render::options::RenderOptions;
use crate::render::preview::cached_patched_image;
use crate::render::source::{RenderSource, fit_to_gpu, source_id};
use crate::render::uniforms::get_all_adjustments_from_json;

pub(crate) struct SourceViewOptions {
    pub render: crate::render::options::RenderOptions,
    pub as_shot: AsShot,
    pub lut: Option<Arc<Lut>>,
    pub job_hash: u64,
    pub output_precision: RenderOutputPrecision,
    pub require_gpu_render: bool,
}

// Keep the crop-sized fallback for rendered denoise without downsampling the TIFF.
pub(crate) fn prepare_source_view<'a>(
    base_image: &'a DynamicImage,
    path: &str,
    js_adjustments: &Value,
    required_gpu_limit: Option<u32>,
) -> Result<(Cow<'a, DynamicImage>, (f32, f32)), String> {
    let geometry = apply_geometry_warp(base_image, path, js_adjustments);
    let (image, offset) = apply_spatial_transformations(geometry, js_adjustments);
    let (width, height) = image.dimensions();
    if let Some(limit) = required_gpu_limit
        && (width > limit || height > limit)
    {
        return Err(format!(
            "Rendered RAW denoise view {width}x{height} exceeds GPU image limit {limit}; source edits cannot be baked. Crop smaller or use Fast/Best sensor denoise."
        ));
    }
    Ok((image, offset))
}

/// The normal source renderer, before export-only framing, sizing and decoration.
#[allow(clippy::too_many_arguments)]
pub(crate) fn process_source_view(
    path: &str,
    base_image: &DynamicImage,
    base_scale: f32,
    js_adjustments: &Value,
    context: &GpuContext,
    state: &tauri::State<AppState>,
    is_raw: bool,
    debug_tag: &str,
    options: &SourceViewOptions,
) -> Result<DynamicImage, String> {
    let limit = context.limits.max_texture_dimension_2d;
    let (width, height) = base_image.dimensions();
    let (fitted, fit_scale, baked_crop) = if options.require_gpu_render && width.max(height) > limit
    {
        let source_effects = [
            ("relight", "relightEnabled"),
            ("fog", "fogEnabled"),
            ("lensBlur", "lensBlurEnabled"),
        ];
        if source_effects
            .iter()
            .any(|(tool, enabled)| is_effect_enabled(js_adjustments, tool, enabled))
        {
            return Err(format!(
                "Rendered RAW denoise source {width}x{height} exceeds GPU image limit {limit} for depth effects"
            ));
        }
        let (cropped, offset) = prepare_source_view(base_image, path, js_adjustments, Some(limit))?;
        (cropped, 1.0, Some(offset))
    } else {
        let (fitted, fit_scale) = fit_to_gpu(context, base_image);
        (fitted, fit_scale, None)
    };
    let scale = fit_scale * base_scale;
    let source = if baked_crop.is_some() {
        RenderSource::new(
            &fitted,
            options.job_hash,
            js_adjustments,
            Default::default(),
        )
    } else {
        RenderSource::edited(&fitted, options.job_hash, path, js_adjustments).scaled(scale)
    };
    let crop_offset = baked_crop.unwrap_or_else(|| source.crop_offset());
    let (img_w, img_h) = source.size();

    let mask_definitions: Vec<MaskDefinition> = parse_mask_definitions(js_adjustments);

    let warped_image = build_warped_image_for_masks(
        base_image,
        base_scale,
        is_raw,
        path,
        js_adjustments,
        &mask_definitions,
    );
    let mask_bitmaps: Vec<ImageBuffer<Luma<u8>, Vec<u8>>> = mask_definitions
        .iter()
        .filter_map(|def| {
            generate_mask_bitmap(
                def,
                img_w,
                img_h,
                scale,
                crop_offset,
                warped_image.as_deref(),
            )
        })
        .collect();

    let mut all_adjustments =
        get_all_adjustments_from_json(js_adjustments, is_raw, options.as_shot, options.render);
    all_adjustments.global.show_clipping = 0;

    process_and_get_dynamic_image_with_precision(
        context,
        state,
        &source,
        RenderRequest {
            adjustments: all_adjustments,
            mask_bitmaps: &mask_bitmaps,
            lut: options.lut.clone(),
            mask_cache_key: None,
            roi: None,
            hsl_probe: false,
            motion_blur: crate::effects::motion_blur::MotionBlurs::new(
                path,
                js_adjustments,
                (img_w, img_h),
                crop_offset,
                base_image.width().max(base_image.height()) as f32 * fit_scale,
            ),
        },
        debug_tag,
        options.output_precision,
    )
}

#[allow(clippy::too_many_arguments)]
fn process_image_for_export_pipeline(
    path: &str,
    base_image: &DynamicImage,
    base_scale: f32,
    js_adjustments: &Value,
    context: &GpuContext,
    state: &tauri::State<AppState>,
    is_raw: bool,
    debug_tag: &str,
    renders: &[(RenderOptions, RenderOutputPrecision)],
    image_id: u64,
) -> Result<Vec<DynamicImage>, String> {
    let (fitted, fit_scale) = fit_to_gpu(context, base_image);
    let scale = fit_scale * base_scale;
    let source = RenderSource::edited(&fitted, image_id, path, js_adjustments).scaled(scale);
    let crop_offset = source.crop_offset();
    let (img_w, img_h) = source.size();

    let mask_definitions: Vec<MaskDefinition> = js_adjustments
        .get("masks")
        .and_then(|m| serde_json::from_value(m.clone()).ok())
        .unwrap_or_default();

    let warped_image = build_warped_image_for_masks(
        base_image,
        base_scale,
        is_raw,
        path,
        js_adjustments,
        &mask_definitions,
    );
    let mask_bitmaps: Vec<ImageBuffer<Luma<u8>, Vec<u8>>> = mask_definitions
        .iter()
        .filter_map(|def| {
            generate_mask_bitmap(
                def,
                img_w,
                img_h,
                scale,
                crop_offset,
                warped_image.as_deref(),
            )
        })
        .collect();

    let lut_path = js_adjustments["lutPath"].as_str();
    let lut = lut_path.and_then(|p| get_or_load_lut(state, p).ok());

    renders
        .iter()
        .map(|(render, output_precision)| {
            let mut all_adjustments =
                get_all_adjustments_from_json(js_adjustments, is_raw, as_shot(path), *render);
            all_adjustments.global.show_clipping = 0;

            process_and_get_dynamic_image_with_precision(
                context,
                state,
                &source,
                RenderRequest {
                    adjustments: all_adjustments,
                    mask_bitmaps: &mask_bitmaps,
                    mask_cache_key: None,
                    lut: lut.clone(),
                    roi: None,
                    hsl_probe: false,
                    motion_blur: crate::effects::motion_blur::MotionBlurs::new(
                        path,
                        js_adjustments,
                        (img_w, img_h),
                        crop_offset,
                        base_image.width().max(base_image.height()) as f32 * fit_scale,
                    ),
                },
                debug_tag,
                *output_precision,
            )
        })
        .collect()
}

struct ExportImage {
    image: DynamicImage,
    hdr: Option<DynamicImage>,
}

#[allow(clippy::too_many_arguments)]
fn process_image_for_export(
    path: &str,
    framing: Option<&crate::export::export_framing::InstagramFraming>,
    base_image: &DynamicImage,
    base_scale: f32,
    js_adjustments: &Value,
    export_settings: &ExportSettings,
    context: &GpuContext,
    state: &tauri::State<AppState>,
    is_raw: bool,
    app_handle: &tauri::AppHandle,
    output_format: &str,
) -> Result<ExportImage, String> {
    crate::ai::denoise::require_result(path, js_adjustments)?;
    let settings = load_settings(app_handle.clone()).unwrap_or_default();
    let color_space = export_settings.color_space_for(output_format);
    let mut renders = vec![(
        export_settings.render_options(output_format, &settings, is_raw),
        render_output_precision(output_format, export_settings),
    )];
    renders.extend(
        export_settings
            .gain_map_render_options(output_format, &settings, is_raw)
            .map(|options| (options, RenderOutputPrecision::Float)),
    );

    let gains: Vec<_> = renders
        .iter()
        .map(|(options, _)| {
            crate::decode::image_loader::gain_layer_for(path, &settings, options.headroom)
        })
        .collect();
    let rendered = if gains.iter().all(Option::is_none) {
        process_image_for_export_pipeline(
            path,
            base_image,
            base_scale,
            js_adjustments,
            context,
            state,
            is_raw,
            "process_image_for_export",
            &renders,
            source_id("export", path, js_adjustments),
        )?
    } else {
        let mut rendered = Vec::with_capacity(renders.len());
        for (render, gain) in renders.iter().zip(&gains) {
            let gained = gain
                .as_ref()
                .and_then(|(layer, weight)| layer.apply(base_image, *weight));
            rendered.extend(process_image_for_export_pipeline(
                path,
                gained.as_ref().unwrap_or(base_image),
                base_scale,
                js_adjustments,
                context,
                state,
                is_raw,
                "process_image_for_export",
                std::slice::from_ref(render),
                source_id("export", path, js_adjustments),
            )?);
        }
        rendered
    };
    let mut images = rendered.into_iter().map(|image| {
        let image = if let Some(instagram) = &export_settings.instagram {
            let cropped = crate::export::export_framing::apply_instagram_crop(
                image,
                framing,
                instagram.ratio,
                &crate::export::export_framing::geometry_signature(path, js_adjustments),
            );
            let (width, height) = instagram.ratio.dimensions();
            cropped.resize_exact(width, height, imageops::FilterType::Lanczos3)
        } else {
            image
        };
        apply_export_geometry_and_watermark(image, export_settings, color_space)
            .map(|(image, _)| image)
    });

    Ok(ExportImage {
        image: images.next().ok_or("Export produced no image")??,
        hdr: images.next().transpose()?,
    })
}

struct PathTurn {
    turn: Arc<(Mutex<usize>, Condvar)>,
    index: usize,
}

impl PathTurn {
    fn lock_turn(&self) -> MutexGuard<'_, usize> {
        let (lock, cvar) = &*self.turn;
        cvar.wait_while(
            lock.lock().unwrap_or_else(PoisonError::into_inner),
            |current| *current != self.index,
        )
        .unwrap_or_else(PoisonError::into_inner)
    }

    fn wait(&self) {
        drop(self.lock_turn());
    }
}

impl Drop for PathTurn {
    fn drop(&mut self) {
        *self.lock_turn() += 1;
        self.turn.1.notify_all();
    }
}

fn wait_for_ai_bases(
    app_handle: &tauri::AppHandle,
    path: &str,
    base: &DynamicImage,
    adjustments: &Value,
    cancellation_token: &AtomicBool,
) -> Result<(), String> {
    let generate = || -> Result<bool, String> {
        if crate::ai::denoise::is_enabled(adjustments)
            && !crate::ai::denoise::generate_for_base(
                app_handle,
                path,
                base,
                crate::ai::denoise::DenoiseMethod::from_adjustments(adjustments),
            )?
        {
            return Ok(false);
        }
        Ok(!crate::ai::upscale::is_enabled(adjustments)
            || crate::ai::upscale::generate_for_base(app_handle, path, base, adjustments)?)
    };
    loop {
        ensure_export_not_cancelled(cancellation_token)?;
        if generate().map_err(|e| format!("Failed to generate AI results for export: {}", e))? {
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn export_images_impl(
    paths: Vec<String>,
    output_folder_or_file: String,
    is_explicit_file_path: bool,
    base_origin_folders: Vec<String>,
    export_settings: ExportSettings,
    output_format: String,
    adjustments_mode: ExportAdjustmentsMode,
    state: tauri::State<'_, AppState>,
    app_handle: tauri::AppHandle,
    completion_tx: Option<tokio::sync::oneshot::Sender<Result<usize, Vec<String>>>>,
) -> Result<(), String> {
    ensure_export_destination_writable(
        &paths,
        &output_folder_or_file,
        export_settings.destination_type.as_deref(),
    )?;
    let cancellation_token = register_export_task(&state.export_task_token)?;
    clear_watermark_cache();
    let task_guard = ExportTaskGuard::with_app_handle(
        Arc::clone(&state.export_task_token),
        Arc::clone(&cancellation_token),
        app_handle.clone(),
    );
    tokio::time::sleep(std::time::Duration::from_millis(10)).await;

    if cancellation_token.load(Ordering::SeqCst) {
        return Ok(());
    }

    let context = match get_or_init_gpu_context(&state, &app_handle) {
        Ok(context) => context,
        Err(_) if cancellation_token.load(Ordering::SeqCst) => return Ok(()),
        Err(error) => return Err(error),
    };

    if cancellation_token.load(Ordering::SeqCst) {
        return Ok(());
    }

    let context = Arc::new(context);
    let progress_counter = Arc::new(AtomicUsize::new(0));
    let skipped_counter = Arc::new(AtomicUsize::new(0));

    let available_cores = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1);

    let mut sys = sysinfo::System::new();
    sys.refresh_memory();

    let app_settings = load_settings(app_handle.clone()).unwrap_or_default();
    let memory_limit = app_settings.export_memory_limit.unwrap_or(80).clamp(25, 95);

    let available_ram = sys.available_memory();
    let available_ram_gb = available_ram as f64 / 1024.0 / 1024.0 / 1024.0;
    let memory_budget = crate::app::memory_budget::MemoryBudget::new(
        (available_ram as f64 * memory_limit as f64 / 100.0) as u64,
    );

    let num_threads = if paths.len() == 1 {
        1
    } else {
        match app_settings.export_worker_threads {
            Some(threads) if threads > 0 => (threads as usize).clamp(1, 8),
            _ => available_cores.clamp(1, 4),
        }
    };

    log::info!(
        "Batch Export: {} cores, {:.1} GB free RAM -> up to {} threads",
        available_cores,
        available_ram_gb,
        num_threads
    );

    let _export_task = tokio::spawn(async move {
        let _watermark_cache_guard = WatermarkCacheGuard;
        let _task_guard = task_guard;
        let output_folder_path = std::path::Path::new(&output_folder_or_file);
        let total_paths = paths.len();
        let settings = load_settings(app_handle.clone()).unwrap_or_default();

        let mut copy_counts: HashMap<PathBuf, usize> = HashMap::new();
        let export_items: Vec<_> = paths
            .into_iter()
            .enumerate()
            .map(|(i, path_str)| {
                let copy_number = path_str.contains("?vc=").then(|| {
                    let count = copy_counts
                        .entry(parse_virtual_path(&path_str).0)
                        .or_default();
                    *count += 1;
                    *count
                });
                (i, path_str, copy_number)
            })
            .collect();

        let source_paths: Arc<Vec<PathBuf>> = Arc::new(
            export_items
                .iter()
                .map(|(_, path, _)| parse_virtual_path(path).0)
                .collect(),
        );
        let used_paths = Arc::new(Mutex::new(std::collections::HashSet::new()));
        let path_turn = Arc::new((Mutex::new(0), Condvar::new()));
        let export_records = Arc::new(ExportRecords::load(&app_handle));
        let semaphore = Arc::new(tokio::sync::Semaphore::new(num_threads));
        let mut join_handles = Vec::new();

        for (global_index, image_path_str, copy_number) in export_items {
            if cancellation_token.load(Ordering::SeqCst) {
                break;
            }
            let permit = semaphore.clone().acquire_owned().await.unwrap();
            if cancellation_token.load(Ordering::SeqCst) {
                drop(permit);
                break;
            }

            let app_handle_clone = app_handle.clone();
            let context_clone = Arc::clone(&context);
            let progress_counter_clone = Arc::clone(&progress_counter);
            let skipped_counter_clone = Arc::clone(&skipped_counter);
            let output_folder_path = output_folder_path.to_path_buf();
            let base_origin_folders = base_origin_folders.clone();
            let mut export_settings = export_settings.clone();
            let source_paths = Arc::clone(&source_paths);
            let output_format = output_format.clone();
            let settings = settings.clone();
            let cancellation_token_clone = Arc::clone(&cancellation_token);
            let adjustments_mode = adjustments_mode.clone();
            let used_paths_clone = Arc::clone(&used_paths);
            let export_records = Arc::clone(&export_records);
            let path_turn = PathTurn {
                turn: Arc::clone(&path_turn),
                index: global_index,
            };
            let memory_budget = Arc::clone(&memory_budget);

            let handle = tokio::task::spawn_blocking(move || {
                ensure_export_not_cancelled(&cancellation_token_clone)?;

                let state = app_handle_clone.state::<AppState>();
                let (source_path, sidecar_path) = parse_virtual_path(&image_path_str);
                let source_path_str = source_path.to_string_lossy().to_string();
                tauri::async_runtime::block_on(crate::integrations::immich::ensure_local(
                    &app_handle_clone,
                    &source_path,
                ))?;

                let is_current_edit = match &adjustments_mode {
                    ExportAdjustmentsMode::UseSidecars { active_path, .. } => {
                        Some(&image_path_str) == active_path.as_ref()
                    }
                    ExportAdjustmentsMode::GlobalOverride(_) => false,
                };

                let new_stem = export_file_stem(
                    export_settings.filename_template.as_deref(),
                    &source_path,
                    global_index + 1,
                    total_paths,
                    copy_number,
                );

                let new_filename = format!("{}.{}", new_stem, output_format);

                let mut output_path =
                    if export_settings.destination_type.as_deref() == Some("originalFolder") {
                        let mut dir = source_path
                            .parent()
                            .unwrap_or(std::path::Path::new(""))
                            .to_path_buf();
                        if let Some(sub) = &export_settings.subfolder {
                            let mut trimmed = sub.trim();

                            while trimmed.starts_with('/') || trimmed.starts_with('\\') {
                                trimmed = &trimmed[1..];
                            }

                            if !trimmed.is_empty() {
                                dir = dir.join(trimmed);
                            }
                        }

                        if let Err(e) = std::fs::create_dir_all(&dir) {
                            return Err(format!(
                                "Failed to create export subdirectory '{}': {}",
                                dir.display(),
                                e
                            ));
                        }

                        dir.join(&new_filename)
                    } else if is_explicit_file_path && total_paths == 1 {
                        output_folder_path.clone()
                    } else if export_settings.preserve_folders {
                        if let Some(rel_dir) = relative_export_dir_for_preserved_folders(
                            source_path.as_path(),
                            &base_origin_folders,
                        ) {
                            let full_dir = output_folder_path.join(rel_dir);
                            if let Err(e) = std::fs::create_dir_all(&full_dir) {
                                return Err(format!(
                                    "Failed to create export subdirectory '{}': {}",
                                    full_dir.display(),
                                    e
                                ));
                            }
                            full_dir.join(&new_filename)
                        } else {
                            output_folder_path.join(&new_filename)
                        }
                    } else {
                        output_folder_path.join(&new_filename)
                    };

                let extension = output_format.to_lowercase();

                if export_settings.instagram.is_some() {
                    if !matches!(extension.as_str(), "jpg" | "jpeg") {
                        return Err("Instagram recipes require JPEG output".to_owned());
                    }
                    configure_instagram_output(&mut export_settings);
                }

                let on_conflict = export_settings.on_conflict.unwrap_or(
                    if is_explicit_file_path && total_paths == 1 {
                        ConflictAction::Overwrite
                    } else {
                        ConflictAction::CreateUnique
                    },
                );
                export_settings.on_conflict = Some(on_conflict);
                let export_original =
                    export_settings.export_original.is_some() && extension != "cube";
                path_turn.wait();
                {
                    let mut used = used_paths_clone.lock().unwrap();
                    if is_explicit_file_path && total_paths == 1 {
                        if export_destination_is_source(&output_path, &source_paths)
                            || (export_original
                                && export_destination_is_source(
                                    &original_output_path(&output_path),
                                    &source_paths,
                                ))
                        {
                            return Err(
                                "Export destination is a source photo. Choose another name.".into(),
                            );
                        }
                        if export_original {
                            used.insert(export_destination_identity(&original_output_path(
                                &output_path,
                            )));
                        }
                        used.insert(export_destination_identity(&output_path));
                    } else {
                        let parent_dir = output_path
                            .parent()
                            .unwrap_or(std::path::Path::new(""))
                            .to_path_buf();
                        let stem = output_path
                            .file_stem()
                            .map(|stem| stem.to_string_lossy().into_owned())
                            .unwrap_or_else(|| new_stem.clone());
                        let output_extension = output_path
                            .extension()
                            .map(|ext| ext.to_string_lossy().into_owned())
                            .unwrap_or_else(|| extension.clone());
                        let mut counter = 1;
                        let avoid_existing = on_conflict == ConflictAction::CreateUnique;
                        let is_taken = |path: &PathBuf| {
                            used.contains(&export_destination_identity(path))
                                || (avoid_existing && path.exists())
                                || export_destination_is_source(path, &source_paths)
                                || path.is_dir()
                        };

                        while is_taken(&output_path)
                            || (export_original && is_taken(&original_output_path(&output_path)))
                        {
                            output_path = parent_dir
                                .join(format!("{}_{}.{}", stem, counter, output_extension));
                            counter += 1;
                        }
                        if export_original {
                            used.insert(export_destination_identity(&original_output_path(
                                &output_path,
                            )));
                        }
                        used.insert(export_destination_identity(&output_path));
                    }
                }
                drop(path_turn);
                let outputs_exist = output_path.exists()
                    && (!export_original || original_output_path(&output_path).exists());

                let report_progress = || {
                    if !cancellation_token_clone.load(Ordering::SeqCst) {
                        let current_progress =
                            progress_counter_clone.fetch_add(1, Ordering::SeqCst) + 1;
                        let _ = app_handle_clone.emit(
                            "batch-export-progress",
                            serde_json::json!({
                                "current": current_progress,
                                "total": total_paths,
                                "path": &image_path_str
                            }),
                        );
                    }
                };
                let skip = || {
                    skipped_counter_clone.fetch_add(1, Ordering::SeqCst);
                    report_progress();
                    ensure_export_not_cancelled(&cancellation_token_clone)
                };
                if on_conflict == ConflictAction::Skip && outputs_exist {
                    return skip();
                }

                let is_raw = is_raw_file(&source_path_str);
                let uses_fresh_sidecar = match &adjustments_mode {
                    ExportAdjustmentsMode::UseSidecars {
                        active_adjustments, ..
                    } => !is_current_edit || active_adjustments.is_none(),
                    ExportAdjustmentsMode::GlobalOverride(_) => false,
                };
                let load_adjustments = || -> Result<_, String> {
                    let sidecar = if uses_fresh_sidecar {
                        let lens_db = crate::adjustments::lens_correction::database();
                        crate::library::sidecars::load_sidecar_with_raw_defaults(
                            &sidecar_path,
                            &source_path,
                            &settings,
                            lens_db,
                        )
                    } else {
                        crate::metadata::sidecar::load_sidecar_with_camera_crop(
                            &sidecar_path,
                            &source_path,
                        )
                    };
                    let mut js_adjustments = match &adjustments_mode {
                        ExportAdjustmentsMode::UseSidecars {
                            active_adjustments, ..
                        } => match active_adjustments.as_ref().filter(|_| is_current_edit) {
                            Some(adj) => adj.clone(),
                            None => develop_defaults::resolve(&sidecar.adjustments, &source_path)
                                .into_owned(),
                        },
                        ExportAdjustmentsMode::GlobalOverride(adj) => {
                            let mut adj = adj.clone();
                            crate::ai::jobs::resolve_detached(
                                &app_handle_clone,
                                &image_path_str,
                                &mut adj,
                            )
                            .map_err(|e| {
                                format!("Failed to generate AI results for export: {}", e)
                            })?;
                            crate::decode::raw_processing::apply_camera_crop_default_from_path(
                                &mut adj,
                                &source_path,
                            );
                            adj
                        }
                    };
                    hydrate_adjustments(&state, &mut js_adjustments);
                    let fingerprint =
                        (on_conflict == ConflictAction::OverwriteIfChanged).then(|| {
                            export_records.fingerprint(
                                &source_path,
                                &js_adjustments,
                                &output_format,
                                &export_settings,
                                &settings,
                                is_raw,
                            )
                        });
                    Ok((sidecar, js_adjustments, fingerprint))
                };

                let is_unchanged = |fingerprint: &Option<String>| {
                    outputs_exist
                        && fingerprint.as_ref().is_some_and(|fingerprint| {
                            export_records.is_current(&output_path, fingerprint)
                        })
                };

                let mut loaded = None;
                if outputs_exist && on_conflict == ConflictAction::OverwriteIfChanged {
                    let prepared = load_adjustments()?;
                    if is_unchanged(&prepared.2) {
                        return skip();
                    }
                    loaded = Some(prepared);
                }

                if !is_current_edit
                    && matches!(adjustments_mode, ExportAdjustmentsMode::UseSidecars { .. })
                {
                    crate::ai::jobs::ensure_ready(&app_handle_clone, &image_path_str)
                        .map_err(|e| format!("Failed to generate AI results for export: {}", e))?;
                    loaded = None;
                }

                let (sidecar, js_adjustments, fingerprint) = match loaded {
                    Some(prepared) => prepared,
                    None => load_adjustments()?,
                };
                if is_unchanged(&fingerprint) {
                    return skip();
                }

                let framing = export_settings.instagram.as_ref().and_then(|instagram| {
                    instagram
                        .frames_by_path
                        .get(&image_path_str)
                        .cloned()
                        .or_else(|| {
                            sidecar
                                .export_framing
                                .as_ref()
                                .and_then(|v| serde_json::from_value(v["instagram"].clone()).ok())
                        })
                });

                let export_xmp =
                    crate::metadata::export_metadata::ExportXmp::from_metadata(&sidecar);

                let result: Result<(), String> = (|| {
                    if extension == "cube" {
                        let cube_bytes = export_adjustments_as_lut(
                            &js_adjustments,
                            &source_path_str,
                            &context_clone,
                            &state,
                            &app_handle_clone,
                            &cancellation_token_clone,
                        )?;
                        ensure_export_not_cancelled(&cancellation_token_clone)?;
                        #[cfg(target_os = "android")]
                        {
                            let file_name = output_path
                                .file_name()
                                .and_then(|name| name.to_str())
                                .ok_or_else(|| "Missing Android LUT file name".to_string())?;
                            crate::platform::android::save_file_bytes_to_android_downloads(
                                file_name,
                                "application/octet-stream",
                                &cube_bytes,
                            )?;
                        }
                        #[cfg(not(target_os = "android"))]
                        write_export_bytes(
                            &output_path,
                            &cube_bytes,
                            export_settings.allows_overwrite(),
                        )
                        .map_err(|e| e.to_string())?;
                        ensure_export_not_cancelled(&cancellation_token_clone)?;
                        return Ok(());
                    }

                    let loaded_image = if is_current_edit {
                        state
                            .original_image
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .clone()
                            .filter(|loaded| {
                                parse_virtual_path(&loaded.path).0
                                    == parse_virtual_path(&source_path_str).0
                            })
                    } else {
                        None
                    };

                    let estimated_memory = estimate_export_memory(
                        &source_path_str,
                        is_raw,
                        loaded_image
                            .as_ref()
                            .map(|loaded| (loaded.image.width(), loaded.image.height())),
                        crate::export::geometry::upscale_factor(&js_adjustments),
                        js_adjustments["masks"].as_array().map_or(0, |m| m.len()),
                        &output_format,
                        export_settings.jpeg_quality,
                    );
                    let Some(_export_reservation) =
                        memory_budget.reserve(estimated_memory, Some(&cancellation_token_clone))
                    else {
                        return Err("Export cancelled".to_string());
                    };
                    let Some(_app_reservation) = state
                        .memory_budget
                        .reserve(estimated_memory, Some(&cancellation_token_clone))
                    else {
                        return Err("Export cancelled".to_string());
                    };

                    let (source_image, source_image_path) = match &loaded_image {
                        Some(loaded_image) => {
                            (Arc::clone(&loaded_image.image), loaded_image.path.as_str())
                        }
                        None => (
                            Arc::new(load_export_source_image(&source_path_str, &settings)?),
                            source_path_str.as_str(),
                        ),
                    };
                    if is_current_edit {
                        wait_for_ai_bases(
                            &app_handle_clone,
                            &image_path_str,
                            &source_image,
                            &js_adjustments,
                            &cancellation_token_clone,
                        )?;
                    }

                    let cached_patched = loaded_image.as_ref().and_then(|loaded_image| {
                        cached_patched_image(&state, &loaded_image.image, &js_adjustments)
                    });
                    let prepare_base = |adjustments: &Value| -> Result<Arc<DynamicImage>, String> {
                        match prepare_base_image(&source_image, source_image_path, adjustments)
                            .map_err(|e| format!("Failed to composite AI patches: {}", e))?
                        {
                            Cow::Owned(prepared) => Ok(Arc::new(prepared)),
                            Cow::Borrowed(_) => Ok(Arc::clone(&source_image)),
                        }
                    };

                    let base_image = match cached_patched {
                        Some(patched) => patched,
                        None => prepare_base(&js_adjustments)?,
                    };
                    let base_scale = crate::ai::upscale::scale_between(&source_image, &base_image);
                    let original_render = export_settings
                        .export_original
                        .as_ref()
                        .map(|options| {
                            let adjustments = original_export_adjustments(&js_adjustments, options);
                            prepare_base(&adjustments).map(|base| {
                                let scale = crate::ai::upscale::scale_between(&source_image, &base);
                                (base, scale, adjustments)
                            })
                        })
                        .transpose()?;
                    drop(source_image);
                    let mut base_image = Some(base_image);
                    ensure_export_not_cancelled(&cancellation_token_clone)?;

                    let mut main_export_adjustments = js_adjustments.clone();
                    if export_settings.export_masks
                        && let Some(obj) = main_export_adjustments.as_object_mut()
                    {
                        obj.insert("masks".to_string(), serde_json::json!([]));
                    }

                    let actual_output_format = output_path
                        .extension()
                        .and_then(|extension| extension.to_str())
                        .unwrap_or(output_format.as_str());

                    if export_settings.instagram.is_some()
                        && !matches!(actual_output_format.to_lowercase().as_str(), "jpg" | "jpeg")
                    {
                        return Err(
                            "Instagram recipes require a .jpg or .jpeg destination".to_owned()
                        );
                    }

                    let final_image = process_image_for_export(
                        &source_path_str,
                        framing.as_ref(),
                        base_image.as_deref().unwrap(),
                        base_scale,
                        &main_export_adjustments,
                        &export_settings,
                        &context_clone,
                        &state,
                        is_raw,
                        &app_handle_clone,
                        actual_output_format,
                    )?;
                    if !export_settings.export_masks {
                        base_image = None;
                    }
                    ensure_export_not_cancelled(&cancellation_token_clone)?;
                    save_image_with_metadata(
                        &final_image.image,
                        final_image.hdr.as_ref(),
                        &output_path,
                        &source_path_str,
                        &export_xmp,
                        &export_settings,
                    )?;
                    ensure_export_not_cancelled(&cancellation_token_clone)?;

                    if export_settings.preserve_timestamps {
                        set_timestamps_from_exif(Path::new(&source_path_str), &output_path);
                    }
                    ensure_export_not_cancelled(&cancellation_token_clone)?;

                    if let Some((original_base, original_scale, original_adjustments)) =
                        original_render
                    {
                        let original_image = process_image_for_export(
                            &source_path_str,
                            framing.as_ref(),
                            &original_base,
                            original_scale,
                            &original_adjustments,
                            &export_settings,
                            &context_clone,
                            &state,
                            is_raw,
                            &app_handle_clone,
                            actual_output_format,
                        )?;
                        drop(original_base);
                        ensure_export_not_cancelled(&cancellation_token_clone)?;
                        let original_path = original_output_path(&output_path);
                        save_image_with_metadata(
                            &original_image.image,
                            original_image.hdr.as_ref(),
                            &original_path,
                            &source_path_str,
                            &export_xmp,
                            &export_settings,
                        )?;
                        if export_settings.preserve_timestamps {
                            set_timestamps_from_exif(Path::new(&source_path_str), &original_path);
                        }
                        ensure_export_not_cancelled(&cancellation_token_clone)?;
                    }

                    if export_settings.export_masks
                        && let Some(base_image) = &base_image
                    {
                        export_masks_for_image(
                            base_image,
                            base_scale,
                            &js_adjustments,
                            &export_settings,
                            &output_path,
                            &source_path_str,
                            &export_xmp,
                            &context_clone,
                            &state,
                            is_raw,
                            &app_handle_clone,
                            &cancellation_token_clone,
                            &source_paths,
                            &used_paths_clone,
                        )?;
                    }

                    crate::integrations::immich::on_exported(
                        &app_handle_clone,
                        &source_path_str,
                        &output_path,
                    )
                })();

                if result.is_ok() {
                    match fingerprint {
                        Some(fingerprint) => export_records.record(&output_path, fingerprint),
                        None => export_records.forget(&output_path),
                    }
                }
                report_progress();

                drop(permit);
                if cancellation_token_clone.load(Ordering::SeqCst) {
                    Err("Export cancelled".to_string())
                } else {
                    result
                }
            });

            join_handles.push(handle);
        }

        let mut results = Vec::new();
        for handle in join_handles {
            match handle.await {
                Ok(res) => results.push(res),
                Err(e) => results.push(Err(format!("Thread crashed: {}", e))),
            }
        }

        let records = Arc::clone(&export_records);
        let _ = tokio::task::spawn_blocking(move || records.save()).await;

        let errors: Vec<String> = results.into_iter().filter_map(Result::err).collect();
        let error_count = errors.len();
        let skipped_count = skipped_counter.load(Ordering::SeqCst);
        let export_state = app_handle.state::<AppState>();
        let finalized = finish_export_task(
            &export_state.export_task_token,
            &cancellation_token,
            |cancelled| {
                if cancelled {
                    log::info!("Batch export cancelled and worker cleanup completed");
                    let _ = app_handle.emit("export-cancelled", ());
                    return;
                }

                for error in &errors {
                    log::error!("Export error: {}", error);
                    if total_paths == 1 {
                        let _ = app_handle.emit("export-error", error.clone());
                    }
                }

                if error_count > 0 && total_paths > 1 {
                    let _ = app_handle.emit(
                        "export-error",
                        format!("{error_count} of {total_paths} exports failed"),
                    );
                } else if error_count == 0 {
                    let _ = app_handle.emit(
                        "batch-export-progress",
                        serde_json::json!({ "current": total_paths, "total": total_paths, "path": "" }),
                    );
                    let instagram_output_folder =
                        export_settings.instagram.as_ref().and_then(|_| {
                            if export_settings.destination_type.as_deref() == Some("originalFolder")
                            {
                                None
                            } else if is_explicit_file_path {
                                output_folder_path.parent()
                            } else {
                                Some(output_folder_path)
                            }
                        });
                    let _ = app_handle.emit(
                        "export-complete",
                        serde_json::json!({
                            "exported": total_paths.saturating_sub(skipped_count),
                            "skipped": skipped_count,
                            "instagramOutputFolder": instagram_output_folder.map(|p| p.to_string_lossy()),
                        }),
                    );
                }
            },
        );

        if !finalized {
            log::warn!("Ignoring terminal events from a stale export task");
        }

        if let Some(tx) = completion_tx {
            if error_count > 0 {
                let _ = tx.send(Err(errors));
            } else {
                let _ = tx.send(Ok(skipped_count));
            }
        }
    });

    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn export_images_and_wait(
    paths: Vec<String>,
    output_folder_or_file: String,
    is_explicit_file_path: bool,
    base_origin_folders: Vec<String>,
    export_settings: ExportSettings,
    output_format: String,
    adjustments_mode: ExportAdjustmentsMode,
    state: tauri::State<'_, AppState>,
    app_handle: tauri::AppHandle,
) -> Result<usize, String> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    export_images_impl(
        paths,
        output_folder_or_file,
        is_explicit_file_path,
        base_origin_folders,
        export_settings,
        output_format,
        adjustments_mode,
        state,
        app_handle,
        Some(tx),
    )
    .await?;

    match rx.await {
        Ok(Ok(skipped)) => Ok(skipped),
        Ok(Err(errors)) => Err(match errors.as_slice() {
            [error] => error.clone(),
            _ => format!(
                "{} exports failed:\n  {}",
                errors.len(),
                errors.join("\n  ")
            ),
        }),
        Err(_) => Err("Export task panicked or was cancelled.".to_string()),
    }
}

fn export_file_stem(
    filename_template: Option<&str>,
    source_path: &std::path::Path,
    sequence: usize,
    total: usize,
    copy_number: Option<usize>,
) -> String {
    let file_date = exif_processing::get_creation_date_from_path(source_path);
    let stem = generate_filename_from_template(
        filename_template.unwrap_or("{original_filename}_edited"),
        source_path,
        sequence,
        total,
        &file_date,
    );
    match copy_number {
        Some(copy_number) => format!("{}_VC{:02}", stem, copy_number),
        None => stem,
    }
}

#[tauri::command]
pub async fn resolve_export_file_stem(path: String, filename_template: Option<String>) -> String {
    let (source_path, _) = parse_virtual_path(&path);
    export_file_stem(
        filename_template.as_deref(),
        &source_path,
        1,
        1,
        path.contains("?vc=").then_some(1),
    )
}

#[allow(clippy::too_many_arguments)]
#[tauri::command]
pub async fn export_images(
    paths: Vec<String>,
    output_folder_or_file: String,
    is_explicit_file_path: bool,
    base_origin_folders: Vec<String>,
    export_settings: ExportSettings,
    output_format: String,
    current_edit_path: Option<String>,
    current_edit_adjustments: Option<Value>,
    state: tauri::State<'_, AppState>,
    app_handle: tauri::AppHandle,
) -> Result<(), String> {
    export_images_impl(
        paths,
        output_folder_or_file,
        is_explicit_file_path,
        base_origin_folders,
        export_settings,
        output_format,
        ExportAdjustmentsMode::UseSidecars {
            active_path: current_edit_path,
            active_adjustments: current_edit_adjustments,
        },
        state,
        app_handle,
        None,
    )
    .await
}

fn headless_export_settings(
    session: &HeadlessExportSession,
    app_handle: &tauri::AppHandle,
) -> Result<(ExportSettings, String), String> {
    let (mut settings, preset_format) = match &session.preset {
        Some(query) => {
            let user_presets = load_settings(app_handle.clone())
                .map(|settings| settings.export_presets)
                .unwrap_or_default();
            let preset = crate::export::export_recipes::find_export_preset(&user_presets, query)?;
            cli_println!("Using export preset \"{}\".", preset.name);
            let settings = crate::export::export_recipes::preset_to_export_settings(&preset)?;
            (
                settings,
                Some(crate::export::export_recipes::preset_output_format(&preset)),
            )
        }
        None => (
            ExportSettings {
                instagram: None,
                dpi: None,
                jpeg_quality: 90,
                tiff_bit_depth: TiffBitDepth::default(),
                color_space: OutputColorSpace::default(),
                hdr: false,
                hdr_headroom: crate::render::hdr::Headroom::DEFAULT_STOPS,
                resize: None,
                border: None,
                pad: None,
                keep_metadata: false,
                preserve_timestamps: true,
                strip_gps: false,
                filename_template: None,
                watermark: None,
                export_masks: false,
                preserve_folders: true,
                destination_type: None,
                subfolder: None,
                on_conflict: None,
                export_original: None,
                output_sharpening: None,
            },
            None,
        ),
    };

    if let Some(options) = session.export_original {
        settings.export_original = Some(options);
    }
    settings.preserve_timestamps = true;
    settings.preserve_folders = true;
    settings.export_masks = false;
    settings.destination_type = None;
    settings.subfolder = None;
    if let Some(quality) = session.quality {
        settings.jpeg_quality = quality;
    }
    if let Some(depth) = session.tiff_bit_depth {
        settings.tiff_bit_depth = depth;
    }
    if let Some(color_space) = session.color_space {
        settings.color_space = color_space;
    }
    if let Some(hdr) = session.hdr {
        settings.hdr = hdr;
    }
    if let Some(headroom) = session.hdr_headroom {
        settings.hdr_headroom = headroom;
    }
    if let Some(keep_metadata) = session.keep_metadata {
        settings.keep_metadata = keep_metadata;
    }
    if let Some(on_conflict) = session.on_conflict {
        settings.on_conflict = Some(on_conflict);
    }
    if let Some(sharpening) = session.sharpening {
        settings.output_sharpening = sharpening;
    }

    let format = session
        .format
        .clone()
        .or(preset_format)
        .unwrap_or_else(|| "jpeg".to_string());
    Ok((settings, format))
}

#[cfg(feature = "mcp")]
pub(crate) async fn export_request_and_wait(
    request: ExportRequest,
    app_handle: tauri::AppHandle,
) -> Result<(), String> {
    let app_handle_for_state = app_handle.clone();
    let state = app_handle_for_state.state::<AppState>();
    let skipped = export_images_and_wait(
        request.paths,
        request.output_folder,
        false,
        request.base_origin_folders,
        request.export_settings,
        request.output_format,
        ExportAdjustmentsMode::UseSidecars {
            active_path: request.current_edit_path,
            active_adjustments: request.current_edit_adjustments,
        },
        state,
        app_handle,
    )
    .await?;
    if skipped > 0 {
        log::info!("Export skipped {skipped} existing files");
    }
    Ok(())
}

pub async fn run_headless_export(
    session: HeadlessExportSession,
    app_handle: tauri::AppHandle,
) -> Result<(), String> {
    cli_println!("Starting headless export...");
    let state = app_handle.state::<AppState>();
    let (export_settings, output_format) = headless_export_settings(&session, &app_handle)?;

    let source_path = std::path::Path::new(&session.source);
    if !source_path.exists() {
        return Err(format!("Source path does not exist: {}", session.source));
    }

    let mut paths = Vec::new();
    if source_path.is_dir() {
        let images = crate::library::listing::list_images_recursive(
            session.source.clone(),
            app_handle.clone(),
        )
        .await?;
        paths = images.into_iter().map(|img| img.path).collect();
    } else {
        paths.push(session.source.clone());
    }

    if paths.is_empty() {
        return Err("No supported images found at the source path.".to_string());
    }

    let output_path = std::path::Path::new(&session.output);
    let is_explicit_file_path =
        paths.len() == 1 && output_path.extension().is_some() && !output_path.is_dir();

    if is_explicit_file_path {
        if let Some(parent) = output_path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("Failed to create output parent directory: {}", e))?;
        }
    } else {
        std::fs::create_dir_all(&session.output)
            .map_err(|e| format!("Failed to create output directory: {}", e))?;
    }

    cli_println!("Found {} images to export. Processing...", paths.len());

    let mut custom_adjustments = None;
    if let Some(adj_path) = &session.adjustments_override {
        let content = std::fs::read_to_string(adj_path)
            .map_err(|e| format!("Failed to read adjustments file: {}", e))?;
        let json: serde_json::Value = serde_json::from_str(&content)
            .map_err(|e| format!("Failed to parse adjustments JSON: {}", e))?;
        custom_adjustments = Some(json);
        cli_println!(
            "Loaded custom adjustments to override sidecars from: {}",
            adj_path
        );
    }

    let mode = if let Some(adj) = custom_adjustments {
        ExportAdjustmentsMode::GlobalOverride(adj)
    } else {
        ExportAdjustmentsMode::UseSidecars {
            active_path: None,
            active_adjustments: None,
        }
    };

    let total = paths.len();
    let skipped = export_images_and_wait(
        paths,
        session.output,
        is_explicit_file_path,
        vec![session.source],
        export_settings,
        output_format,
        mode,
        state.clone(),
        app_handle.clone(),
    )
    .await?;
    if skipped > 0 {
        cli_println!(
            "Skipped {} of {} images because their output files already exist.",
            skipped,
            total
        );
    }
    Ok(())
}

fn relative_dir_is_safe(rel_dir: &Path) -> bool {
    rel_dir.components().all(|component| {
        matches!(
            component,
            std::path::Component::Normal(_) | std::path::Component::CurDir
        )
    })
}

#[cfg(windows)]
fn component_matches(left: std::path::Component<'_>, right: std::path::Component<'_>) -> bool {
    left.as_os_str()
        .to_string_lossy()
        .eq_ignore_ascii_case(&right.as_os_str().to_string_lossy())
}

#[cfg(not(windows))]
fn component_matches(left: std::path::Component<'_>, right: std::path::Component<'_>) -> bool {
    left == right
}

fn strip_prefix_preserving_source_case(source_path: &Path, base_path: &Path) -> Option<PathBuf> {
    let source_components: Vec<_> = source_path.components().collect();
    let base_components: Vec<_> = base_path.components().collect();

    if base_components.len() > source_components.len() {
        return None;
    }

    if !source_components
        .iter()
        .zip(base_components.iter())
        .all(|(source, base)| component_matches(*source, *base))
    {
        return None;
    }

    Some(source_components[base_components.len()..].iter().collect())
}

fn relative_export_dir_for_preserved_folders(
    source_path: &Path,
    base_origin_folders: &[String],
) -> Option<PathBuf> {
    base_origin_folders
        .iter()
        .filter_map(|base| {
            let base_path = Path::new(base);
            strip_prefix_preserving_source_case(source_path, base_path)
                .map(|rel_path| (base_path.components().count(), rel_path))
        })
        .max_by_key(|(component_count, _)| *component_count)
        .and_then(|(_, rel_path)| {
            let rel_dir = rel_path.parent().unwrap_or_else(|| Path::new(""));
            if relative_dir_is_safe(rel_dir) {
                Some(rel_dir.to_path_buf())
            } else {
                None
            }
        })
}

fn ensure_export_destination_writable(
    paths: &[String],
    output_folder_or_file: &str,
    destination_type: Option<&str>,
) -> Result<(), String> {
    if destination_type == Some("originalFolder") {
        crate::library::file_ops::ensure_card_writable_for_paths(paths)
    } else {
        crate::library::file_ops::ensure_card_writable(Path::new(output_folder_or_file))
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn reserve_mask_export_paths(
    directory: &Path,
    stem: &str,
    index: usize,
    extension: &str,
    overwrite: bool,
    sources: &[PathBuf],
    used: &mut HashSet<PathBuf>,
) -> (PathBuf, PathBuf) {
    let image_stem = format!("{stem}_mask_{index}_image");
    let alpha_stem = format!("{stem}_mask_{index}_alpha");
    let image = reserve_export_path(
        directory.join(format!("{image_stem}.{extension}")),
        &image_stem,
        extension,
        overwrite,
        sources,
        used,
    );
    let alpha = reserve_export_path(
        directory.join(format!("{alpha_stem}.png")),
        &alpha_stem,
        "png",
        overwrite,
        sources,
        used,
    );
    (image, alpha)
}

fn export_destination_is_source(output: &Path, sources: &[PathBuf]) -> bool {
    let Ok(output_path) = output.canonicalize() else {
        return false;
    };
    sources.iter().any(|source| {
        if source.canonicalize().is_ok_and(|path| path == output_path) {
            return true;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if let (Ok(left), Ok(right)) = (output.metadata(), source.metadata()) {
                return left.dev() == right.dev() && left.ino() == right.ino();
            }
        }
        false
    })
}

fn export_destination_identity(path: &Path) -> PathBuf {
    if let Ok(resolved) = path.canonicalize() {
        return resolved;
    }
    let parent = path.parent().unwrap_or(Path::new("."));
    let resolved_parent = parent
        .canonicalize()
        .unwrap_or_else(|_| std::env::current_dir().unwrap_or_default().join(parent));
    resolved_parent.join(path.file_name().unwrap_or_default())
}

fn reserve_export_path(
    mut output: PathBuf,
    stem: &str,
    extension: &str,
    overwrite_existing: bool,
    sources: &[PathBuf],
    used: &mut HashSet<PathBuf>,
) -> PathBuf {
    let parent = output.parent().unwrap_or(Path::new("")).to_path_buf();
    let mut counter = 1;
    while used.contains(&export_destination_identity(&output))
        || (!overwrite_existing && output.exists())
        || export_destination_is_source(&output, sources)
        || output.is_dir()
    {
        output = parent.join(format!("{stem}_{counter}.{extension}"));
        counter += 1;
    }
    used.insert(export_destination_identity(&output));
    output
}

#[cfg(test)]
mod card_mode_tests {
    use super::ensure_export_destination_writable;
    use crate::library::file_ops::CARD_READ_ONLY_ERROR;
    use crate::library::file_ops::card_mode_test_support::{CardMode, folders, path_str};

    #[test]
    fn export_refuses_destinations_on_the_card() {
        let f = folders();
        let _mode = CardMode::on(&f.card);
        let from_card = vec![path_str(&f.dcim.join("IMG_0001.jpg"))];
        let from_library = vec![path_str(&f.library.join("IMG_0001.jpg"))];

        assert_eq!(
            ensure_export_destination_writable(&from_card, "", Some("originalFolder")).unwrap_err(),
            CARD_READ_ONLY_ERROR
        );
        assert_eq!(
            ensure_export_destination_writable(&from_library, &path_str(&f.dcim), None)
                .unwrap_err(),
            CARD_READ_ONLY_ERROR
        );
        assert_eq!(
            ensure_export_destination_writable(
                &from_library,
                &path_str(&f.dcim.join("photo.jpg")),
                Some("custom")
            )
            .unwrap_err(),
            CARD_READ_ONLY_ERROR
        );
        assert!(
            ensure_export_destination_writable(&from_card, &path_str(&f.library), None).is_ok()
        );
        assert!(
            ensure_export_destination_writable(&from_library, "", Some("originalFolder")).is_ok()
        );
    }
}

#[cfg(test)]
mod export_collision_tests {
    use super::*;
    use std::collections::HashSet;
    use std::fs;

    #[test]
    fn rename_remains_default_and_overwrite_keeps_batch_names_distinct() {
        let dir = tempfile::tempdir().unwrap();
        let output = dir.path().join("photo.jpeg");
        fs::write(&output, b"old export").unwrap();
        assert_eq!(
            reserve_export_path(
                output.clone(),
                "photo",
                "jpeg",
                false,
                &[],
                &mut HashSet::new()
            ),
            dir.path().join("photo_1.jpeg")
        );
        let mut used = HashSet::new();
        assert_eq!(
            reserve_export_path(output.clone(), "photo", "jpeg", true, &[], &mut used),
            output
        );
        assert_eq!(
            reserve_export_path(output.clone(), "photo", "jpeg", true, &[], &mut used),
            dir.path().join("photo_1.jpeg")
        );
        assert_eq!(fs::read(output).unwrap(), b"old export");
    }

    #[test]
    fn all_batch_sources_are_protected_from_replacement() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("photo.jpeg");
        fs::write(&source, b"source photo").unwrap();
        let sources = vec![dir.path().join("other.jpeg"), source.clone()];
        assert!(export_destination_is_source(&source, &sources));
        let output = reserve_export_path(
            source.clone(),
            "photo",
            "jpeg",
            true,
            &sources,
            &mut HashSet::new(),
        );
        assert_eq!(output, dir.path().join("photo_1.jpeg"));
        write_export_bytes(&output, b"new export", true).unwrap();
        assert_eq!(fs::read(source).unwrap(), b"source photo");
    }

    #[test]
    fn replacement_preserves_other_hard_links_to_existing_exports() {
        let dir = tempfile::tempdir().unwrap();
        let output = dir.path().join("export.jpeg");
        let alias = dir.path().join("original.jpeg");
        fs::write(&alias, b"source photo").unwrap();
        fs::hard_link(&alias, &output).unwrap();
        write_export_bytes(&output, b"new export", true).unwrap();
        assert_eq!(fs::read(alias).unwrap(), b"source photo");
        assert_eq!(fs::read(output).unwrap(), b"new export");
    }

    #[test]
    fn old_requests_default_to_rename() {
        let settings: ExportSettings = serde_json::from_value(serde_json::json!({
            "jpegQuality":90,"resize":null,"keepMetadata":true,"stripGps":true,
            "filenameTemplate":null,"watermark":null
        }))
        .unwrap();
        assert!(!settings.allows_overwrite());
    }

    #[cfg(unix)]
    #[test]
    fn source_aliases_are_protected() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source.jpeg");
        let symlink = dir.path().join("symlink.jpeg");
        let hardlink = dir.path().join("hardlink.jpeg");
        fs::write(&source, b"source photo").unwrap();
        std::os::unix::fs::symlink(&source, &symlink).unwrap();
        fs::hard_link(&source, &hardlink).unwrap();
        assert!(export_destination_is_source(
            &symlink,
            std::slice::from_ref(&source)
        ));
        assert!(export_destination_is_source(
            &hardlink,
            std::slice::from_ref(&source)
        ));
    }

    #[test]
    fn mask_outputs_protect_sources_and_share_reservations_with_main_outputs() {
        let dir = tempfile::tempdir().unwrap();
        let main = dir.path().join("photo.jpeg");
        let source_image = dir.path().join("photo_mask_0_image.jpeg");
        let source_alpha = dir.path().join("photo_mask_0_alpha.png");
        fs::write(&main, b"prior export").unwrap();
        fs::write(&source_image, b"source image").unwrap();
        fs::write(&source_alpha, b"source alpha").unwrap();
        let sources = vec![source_image.clone(), source_alpha.clone()];
        let mut used = HashSet::new();
        assert_eq!(
            reserve_export_path(main.clone(), "photo", "jpeg", true, &sources, &mut used),
            main
        );
        let (image, alpha) =
            reserve_mask_export_paths(dir.path(), "photo", 0, "jpeg", true, &sources, &mut used);
        assert_eq!(image, dir.path().join("photo_mask_0_image_1.jpeg"));
        assert_eq!(alpha, dir.path().join("photo_mask_0_alpha_1.png"));
        write_export_bytes(&image, b"new mask image", true).unwrap();
        write_export_bytes(&alpha, b"new mask alpha", true).unwrap();
        assert_eq!(fs::read(source_image).unwrap(), b"source image");
        assert_eq!(fs::read(source_alpha).unwrap(), b"source alpha");
        // A later item's main output cannot claim an earlier mask filename.
        assert_eq!(
            reserve_export_path(
                image,
                "photo_mask_0_image_1",
                "jpeg",
                true,
                &sources,
                &mut used
            ),
            dir.path().join("photo_mask_0_image_1_1.jpeg")
        );
    }

    #[test]
    fn mask_outputs_cannot_claim_another_items_main_output() {
        let dir = tempfile::tempdir().unwrap();
        let image = dir.path().join("photo_mask_0_image.jpeg");
        let alpha = dir.path().join("photo_mask_0_alpha.png");
        let mut used = HashSet::from([image, alpha]);
        let (image, alpha) =
            reserve_mask_export_paths(dir.path(), "photo", 0, "jpeg", true, &[], &mut used);
        assert_eq!(image, dir.path().join("photo_mask_0_image_1.jpeg"));
        assert_eq!(alpha, dir.path().join("photo_mask_0_alpha_1.png"));
    }

    #[cfg(unix)]
    #[test]
    fn directory_aliases_share_reservations_for_existing_and_missing_outputs() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real");
        let alias = dir.path().join("alias");
        fs::create_dir(&real).unwrap();
        std::os::unix::fs::symlink(&real, &alias).unwrap();
        for existing in [false, true] {
            let first = real.join("triage.jpeg");
            if existing {
                fs::write(&first, b"old export").unwrap();
            }
            let mut used = HashSet::new();
            assert_eq!(
                reserve_export_path(first.clone(), "triage", "jpeg", true, &[], &mut used),
                first
            );
            assert_eq!(
                reserve_export_path(
                    alias.join("triage.jpeg"),
                    "triage",
                    "jpeg",
                    true,
                    &[],
                    &mut used
                ),
                alias.join("triage_1.jpeg")
            );
            let (image, _) =
                reserve_mask_export_paths(&real, "triage", 0, "jpeg", true, &[], &mut used);
            assert_eq!(
                reserve_export_path(
                    alias.join("triage_mask_0_image.jpeg"),
                    "triage_mask_0_image",
                    "jpeg",
                    true,
                    &[],
                    &mut used
                ),
                alias.join("triage_mask_0_image_1.jpeg")
            );
            assert!(used.contains(&export_destination_identity(&image)));
        }
    }

    #[cfg(unix)]
    #[test]
    fn output_file_symlinks_share_the_atomic_writers_target_identity() {
        let dir = tempfile::tempdir().unwrap();
        let output = dir.path().join("photo.jpeg");
        let alias = dir.path().join("alias.jpeg");
        fs::write(&output, b"old export").unwrap();
        std::os::unix::fs::symlink(&output, &alias).unwrap();
        let mut used = HashSet::new();
        reserve_export_path(alias, "alias", "jpeg", true, &[], &mut used);
        assert_eq!(
            reserve_export_path(output, "photo", "jpeg", true, &[], &mut used),
            dir.path().join("photo_1.jpeg")
        );
    }
}
