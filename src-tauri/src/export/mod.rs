pub mod atomic_export;
pub mod derivatives;
pub mod encode;
pub mod export_framing;
pub mod export_recipes;
pub mod gain_map;
pub mod geometry;
pub mod masks;
pub mod original;
pub mod output_sharpening;
pub mod rapidroom_clipboard;
pub mod rapidroom_export;
pub mod rapidroom_jxl;
pub(crate) mod rapidroom_lut;
pub mod rapidroom_versions;
mod rapidroom_watermark_profile;
pub mod records;
pub mod settings;
pub mod size_estimate;
pub mod tasks;
pub mod watermark;

use crate::adjustments::develop_defaults;
use std::borrow::Cow;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};

use image::{DynamicImage, ImageBuffer, Luma};
use serde_json::Value;
use tauri::Emitter;
use tauri::Manager;

use crate::adjustments::lut_processing::get_or_load_lut;
use crate::app::launch_request::HeadlessExportSession;
use crate::app::settings::{AppSettings, load_settings};
use crate::app::state::AppState;
use crate::decode::as_shot::as_shot_for;
use crate::decode::formats::is_raw_file;
use crate::decode::image_loader::prepare_base_image;
use crate::export::encode::{save_image_unless_cancelled, set_timestamps_from_exif};
use crate::export::geometry::apply_export_geometry_and_watermark;
use crate::export::masks::export_masks_for_image;
use crate::export::original::{
    load_export_source_image, original_export_adjustments, original_output_path,
};
use crate::export::rapidroom_lut::export_adjustments_as_lut;
use crate::export::rapidroom_versions::{ExportVersion, Kept, RenderKey, SharedPhoto, VersionEnd};
use crate::export::records::ExportRecords;
use crate::export::settings::{
    ConflictAction, ExportAdjustmentsMode, ExportSettings, render_output_precision,
};
use crate::export::tasks::{
    ExportTaskGuard, ensure_export_not_cancelled, estimate_export_memory, finish_export_task,
    register_export_task,
};
use crate::export::watermark::{WatermarkCacheGuard, clear_watermark_cache};
use crate::library::file_naming;
use crate::library::file_ops::generate_filename_for_sidecar;
use crate::library::rapidroom_copy_numbers::copy_numbers;
use crate::library::sidecars::{UnsavedPhoto, parse_virtual_path};
use crate::masks::generation::{
    MaskContent, MaskDefinition, build_warped_image_for_masks, generate_mask_bitmap,
};
use crate::render::adjustment_utils::hydrate_adjustments;
use crate::render::gpu::context::{GpuContext, get_or_init_gpu_context};
use crate::render::gpu::output::process_and_get_dynamic_image_with_precision;
use crate::render::gpu::processor::{RenderOutputPrecision, RenderRequest};
use crate::render::options::RenderOptions;
use crate::render::preview::cached_base_image;
use crate::render::source::{RenderSource, fit_to_gpu, source_id};
use crate::render::uniforms::get_all_adjustments_from_json;

#[cfg(feature = "mcp")]
pub(crate) use rapidroom_export::export_request_and_wait;
#[cfg(test)]
pub(crate) use rapidroom_export::prepare_source_view;
pub(crate) use rapidroom_export::{
    SourceViewOptions, process_source_view, reserve_mask_export_paths,
};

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
    let anchored = crate::masks::anchor::anchored(
        js_adjustments,
        path,
        crate::masks::anchor::original_dims(base_image, base_scale),
    );
    let js_adjustments = &*anchored;
    let (fitted, fit_scale) = fit_to_gpu(context, base_image);
    let scale = fit_scale * base_scale;
    let source = RenderSource::edited(&fitted, image_id, path, js_adjustments).scaled(scale);
    let crop_offset = source.crop_offset();
    let source = source.retouched(scale, crop_offset, is_raw);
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
                MaskContent::of(js_adjustments, warped_image.as_ref()),
            )
        })
        .collect();

    let lut_path = js_adjustments["lutPath"].as_str();
    let lut = lut_path.and_then(|p| get_or_load_lut(state, p).ok());

    renders
        .iter()
        .map(|(render, output_precision)| {
            let mut all_adjustments = get_all_adjustments_from_json(
                js_adjustments,
                is_raw,
                as_shot_for(path, js_adjustments),
                *render,
            );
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
                    camera_profile: crate::adjustments::dcp::library::table_lut(
                        js_adjustments,
                        is_raw,
                        as_shot_for(path, js_adjustments),
                    ),
                    roi: None,
                    hsl_probe: false,
                    motion_blur: crate::effects::motion_blur::MotionBlurs::new(
                        &source,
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
    clamped: Option<rapidroom_export::ExportClampedItem>,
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
    shared: Option<(&mut Kept, &[ExportVersion])>,
) -> Result<ExportImage, String> {
    crate::ai::denoise::require_result(path, js_adjustments)?;
    let settings = load_settings(app_handle.clone()).unwrap_or_default();
    let color_space = export_settings.color_space_for(output_format);
    let renders = export_renders(export_settings, output_format, &settings, is_raw);
    let render = || {
        render_for_export(
            path,
            base_image,
            base_scale,
            js_adjustments,
            context,
            state,
            is_raw,
            &settings,
            &renders,
        )
    };
    let rendered = match shared {
        Some((kept, versions)) => kept.rendered(
            RenderKey {
                adjustments: js_adjustments.clone(),
                renders: renders.clone(),
            },
            |version| {
                let ExportVersion {
                    export_settings,
                    output_format,
                    ..
                } = &versions[version];
                export_renders(export_settings, output_format, &settings, is_raw) == renders
            },
            render,
        )?,
        None => render()?,
    };
    let mut images = rendered.into_iter().map(|image| {
        let image = rapidroom_export::apply_instagram_framing(
            image,
            path,
            js_adjustments,
            framing,
            export_settings,
        );
        apply_export_geometry_and_watermark(image, export_settings, color_space)
            .map(|(image, _)| image)
    });

    let image = images.next().ok_or("Export produced no image")??;
    let hdr = images.next().transpose()?;
    let clamped = rapidroom_export::report_export_clamp(
        path,
        (base_image.width(), base_image.height()),
        base_scale,
        js_adjustments,
        export_settings,
        output_format,
        context.limits.max_texture_dimension_2d,
        (image.width(), image.height()),
    );

    Ok(ExportImage {
        image,
        hdr,
        clamped,
    })
}

fn export_renders(
    export_settings: &ExportSettings,
    output_format: &str,
    settings: &AppSettings,
    is_raw: bool,
) -> Vec<(RenderOptions, RenderOutputPrecision)> {
    let mut renders = vec![(
        export_settings.render_options(output_format, settings, is_raw),
        render_output_precision(output_format, export_settings),
    )];
    renders.extend(
        export_settings
            .gain_map_render_options(output_format, settings, is_raw)
            .map(|options| (options, RenderOutputPrecision::Float)),
    );
    renders
}

#[allow(clippy::too_many_arguments)]
fn render_for_export(
    path: &str,
    base_image: &DynamicImage,
    base_scale: f32,
    js_adjustments: &Value,
    context: &GpuContext,
    state: &tauri::State<AppState>,
    is_raw: bool,
    settings: &AppSettings,
    renders: &[(RenderOptions, RenderOutputPrecision)],
) -> Result<Vec<DynamicImage>, String> {
    let gains: Vec<_> = renders
        .iter()
        .map(|(options, _)| {
            crate::decode::image_loader::gain_layer_for(path, settings, options.headroom)
        })
        .collect();
    if gains.iter().all(Option::is_none) {
        process_image_for_export_pipeline(
            path,
            base_image,
            base_scale,
            js_adjustments,
            context,
            state,
            is_raw,
            "process_image_for_export",
            renders,
            source_id("export", path, js_adjustments),
        )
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
        Ok(rendered)
    }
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
        let steady = crate::ai::shake_reduction::is_enabled(adjustments);
        let alignment = crate::adjustments::rapidroom_lateral_ca::decoded(path, adjustments);
        if steady
            && !crate::ai::shake_reduction::generate_for_base(app_handle, path, base, alignment)?
        {
            return Ok(false);
        }
        if crate::ai::denoise::is_enabled(adjustments)
            && !crate::ai::denoise::generate_for_base(
                app_handle,
                path,
                base,
                crate::ai::denoise::Layer::for_recipe(path, adjustments),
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

/// The place of each photo in the export and the number of a virtual copy.
fn export_items(
    paths: Vec<String>,
    numbers: &HashMap<String, usize>,
) -> Vec<(usize, String, Option<usize>)> {
    paths
        .into_iter()
        .enumerate()
        .map(|(index, path)| {
            let is_copy = path.contains("?vc=");
            let number = numbers.get(&path).copied().or(is_copy.then_some(1));
            (index, path, number)
        })
        .collect()
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn export_versions_impl(
    paths: Vec<String>,
    versions: Vec<ExportVersion>,
    is_explicit_file_path: bool,
    base_origin_folders: Vec<String>,
    adjustments_mode: ExportAdjustmentsMode,
    state: tauri::State<'_, AppState>,
    app_handle: tauri::AppHandle,
    completion_tx: Option<
        tokio::sync::oneshot::Sender<Result<rapidroom_export::ExportRunResult, Vec<String>>>,
    >,
) -> Result<(), String> {
    let versions = rapidroom_versions::prepare(versions, &paths)?;
    let cancellation_token = register_export_task(&state.export_task_token)?;
    clear_watermark_cache();
    let task_guard = ExportTaskGuard::with_app_handle(
        Arc::clone(&state.export_task_token),
        Arc::clone(&cancellation_token),
        app_handle.clone(),
    );
    // Held to the end of the batch, so that no drive is ejected under it.
    let card_use = crate::library::rapidroom_eject::CardUse::hold(
        paths.iter().chain(
            versions
                .iter()
                .map(|version| &version.output_folder_or_file),
        ),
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
    let clamped_exports: Arc<Mutex<Vec<(usize, rapidroom_export::ExportClampedItem)>>> =
        Arc::new(Mutex::new(Vec::new()));
    let missing_profiles: Arc<Mutex<std::collections::BTreeSet<String>>> = Default::default();

    let available_cores = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1);

    let mut sys = match sysinfo::System::new() {
        Ok(sys) => sys,
        Err(_) => sysinfo::System::new_with_specifics(sysinfo::RefreshKind::nothing())
            .expect("sysinfo must support this platform"),
    };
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
        let _card_use = card_use;
        let total_paths = paths.len();
        let total_files = total_paths * versions.len();
        let settings = load_settings(app_handle.clone()).unwrap_or_default();

        // A file name that was given needs no number.
        let names_files = !(is_explicit_file_path && total_paths == 1);
        let numbers = if names_files {
            let asked = paths.clone();
            tokio::task::spawn_blocking(move || copy_numbers(&asked))
                .await
                .unwrap_or_default()
        } else {
            HashMap::new()
        };
        let export_items = export_items(paths, &numbers);

        let source_paths = rapidroom_export::collect_source_paths(&export_items);
        let used_paths = Arc::new(Mutex::new(std::collections::HashSet::new()));
        let path_turn = Arc::new((Mutex::new(0), Condvar::new()));
        let export_records = Arc::new(ExportRecords::load(&app_handle));
        let semaphore = Arc::new(tokio::sync::Semaphore::new(num_threads));
        let photos_done = Arc::new(AtomicUsize::new(0));
        let mut join_handles = Vec::new();
        let mut shared_photo: Option<Arc<SharedPhoto>> = None;
        let export_items = export_items
            .into_iter()
            .flat_map(|(index, path, copy_number)| {
                (0..versions.len()).map(move |version| (index, path.clone(), copy_number, version))
            });

        for (global_index, image_path_str, copy_number, version_index) in export_items {
            if cancellation_token.load(Ordering::SeqCst) {
                break;
            }
            if version_index == 0 {
                // Lets go of the photo before, or its place would never become free.
                shared_photo = None;
                let permit = semaphore.clone().acquire_owned().await.unwrap();
                if cancellation_token.load(Ordering::SeqCst) {
                    drop(permit);
                    break;
                }
                shared_photo = Some(SharedPhoto::new(&versions, permit));
            }
            let Some(shared_photo) = shared_photo.clone() else {
                break;
            };
            let versions = Arc::clone(&versions);
            let photos_done = Arc::clone(&photos_done);

            let app_handle_clone = app_handle.clone();
            let context_clone = Arc::clone(&context);
            let progress_counter_clone = Arc::clone(&progress_counter);
            let skipped_counter_clone = Arc::clone(&skipped_counter);
            let clamped_exports_clone = Arc::clone(&clamped_exports);
            let missing_profiles_clone = Arc::clone(&missing_profiles);
            let base_origin_folders = base_origin_folders.clone();
            let source_paths = Arc::clone(&source_paths);
            let settings = settings.clone();
            let cancellation_token_clone = Arc::clone(&cancellation_token);
            let adjustments_mode = adjustments_mode.clone();
            let used_paths_clone = Arc::clone(&used_paths);
            let export_records = Arc::clone(&export_records);
            let path_turn = PathTurn {
                turn: Arc::clone(&path_turn),
                index: global_index * versions.len() + version_index,
            };
            let memory_budget = Arc::clone(&memory_budget);

            let exported_path = image_path_str.clone();
            let handle = tokio::task::spawn_blocking(move || {
                ensure_export_not_cancelled(&cancellation_token_clone)?;
                let version = &versions[version_index];
                if let Some(reason) = &version.blocked {
                    return Err(reason.clone());
                }
                let end = VersionEnd::new(&shared_photo, &photos_done);
                let output_folder_path = Path::new(&version.output_folder_or_file);
                let output_format = version.output_format.clone();
                let mut export_settings = version.export_settings.clone();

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
                    &sidecar_path,
                    global_index + 1,
                    total_paths,
                    copy_number,
                );
                let new_stem = version.with_suffix(new_stem);

                let new_filename = format!("{}.{}", new_stem, output_format);

                let output_path =
                    if export_settings.destination_type.as_deref() == Some("originalFolder") {
                        let mut dir = source_path
                            .parent()
                            .unwrap_or(std::path::Path::new(""))
                            .to_path_buf();
                        if let Some(sub) = &export_settings.subfolder {
                            dir.push(file_naming::portable_relative_dir(sub));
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
                        output_folder_path.to_path_buf()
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

                let (output_path, extension) = resolve_export_output(
                    output_path,
                    &output_format,
                    is_explicit_file_path && total_paths == 1,
                );

                rapidroom_export::prepare_instagram_settings(&mut export_settings, &extension)?;

                let on_conflict = export_settings.on_conflict.unwrap_or(
                    if is_explicit_file_path && total_paths == 1 {
                        ConflictAction::Overwrite
                    } else {
                        ConflictAction::CreateUnique
                    },
                );
                let export_original =
                    export_settings.export_original.is_some() && extension != "cube";
                path_turn.wait();
                let reserved = {
                    let mut used = used_paths_clone.lock().unwrap();
                    rapidroom_export::reserve_item_output_paths(
                        output_path,
                        &new_stem,
                        &extension,
                        is_explicit_file_path && total_paths == 1,
                        on_conflict,
                        export_original,
                        &source_paths,
                        |path| {
                            export_records.is_own_number(
                                path,
                                on_conflict,
                                &source_path,
                                &source_paths,
                            )
                        },
                        &mut used,
                    )?
                };
                // The writer then refuses a file that turns up after the name was chosen.
                export_settings.on_conflict = Some(if reserved.may_replace {
                    on_conflict
                } else {
                    ConflictAction::CreateUnique
                });
                let record_number = |path: &Path| {
                    if reserved.is_numbered {
                        export_records.record_number(path, &source_path);
                    }
                };
                let output_path = reserved.path.clone();
                drop(path_turn);
                let mut kept = shared_photo.take_turn(version_index);
                ensure_export_not_cancelled(&cancellation_token_clone)?;
                let outputs_exist = output_path.exists()
                    && (!export_original || original_output_path(&output_path).exists());

                let report_progress = || {
                    if !cancellation_token_clone.load(Ordering::SeqCst) {
                        let current_progress =
                            progress_counter_clone.fetch_add(1, Ordering::SeqCst) + 1;
                        end.count();
                        let _ = app_handle_clone.emit(
                            "batch-export-progress",
                            serde_json::json!({
                                "current": current_progress,
                                "total": total_files,
                                "path": &image_path_str,
                                "photos": photos_done.load(Ordering::SeqCst),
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
                let load_adjustments = || -> Result<_, String> {
                    let sidecar = rapidroom_export::load_export_sidecar(
                        &sidecar_path,
                        &source_path,
                        &settings,
                        &adjustments_mode,
                        is_current_edit,
                    )?;
                    let mut js_adjustments = match &adjustments_mode {
                        ExportAdjustmentsMode::UseSidecars {
                            active_adjustments, ..
                        } => match active_adjustments.as_ref().filter(|_| is_current_edit) {
                            Some(adj) => adj.clone(),
                            None => develop_defaults::resolve(&sidecar.adjustments, &source_path)
                                .into_owned(),
                        },
                        ExportAdjustmentsMode::GlobalOverride(adj) => {
                            let mut adj = crate::library::rapidroom_lightroom_numbers::resolve(
                                adj,
                                &source_path,
                            );
                            crate::ai::jobs::resolve_detached(
                                &app_handle_clone,
                                &image_path_str,
                                &mut adj,
                                &cancellation_token_clone,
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
                    let framing = rapidroom_export::resolve_instagram_framing(
                        &export_settings,
                        &image_path_str,
                        &sidecar,
                    );
                    let export_xmp =
                        crate::metadata::export_metadata::ExportXmp::from_metadata(&sidecar);
                    let fingerprint =
                        (on_conflict == ConflictAction::OverwriteIfChanged).then(|| {
                            export_records.fingerprint(
                                &source_path,
                                &js_adjustments,
                                &extension,
                                &export_settings,
                                &settings,
                                is_raw,
                                framing.as_ref(),
                                &export_xmp,
                            )
                        });
                    Ok((js_adjustments, framing, export_xmp, fingerprint))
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
                    if is_unchanged(&prepared.3) {
                        return skip();
                    }
                    loaded = Some(prepared);
                }

                if !is_current_edit
                    && matches!(adjustments_mode, ExportAdjustmentsMode::UseSidecars { .. })
                {
                    // Edits that can't be read are not a fault of the AI.
                    crate::metadata::sidecar::try_load_sidecar(&sidecar_path)
                        .map_err(|e| e.to_string())?;
                    crate::ai::jobs::ensure_ready(
                        &app_handle_clone,
                        &image_path_str,
                        &cancellation_token_clone,
                    )
                    .map_err(|e| format!("Failed to generate AI results for export: {}", e))?;
                    loaded = None;
                }

                let (js_adjustments, framing, export_xmp, fingerprint) = match loaded {
                    Some(prepared) => prepared,
                    None => load_adjustments()?,
                };
                if is_unchanged(&fingerprint) {
                    return skip();
                }
                // Not under the lock: this can decode the raw, and the other photos would wait.
                let missing_profile = crate::adjustments::dcp::library::missing_profile(
                    &js_adjustments,
                    is_raw,
                    || as_shot_for(&source_path_str, &js_adjustments),
                );
                missing_profiles_clone
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .extend(missing_profile);

                let mut primary_write_started = false;
                let result: Result<(), String> = (|| {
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
                            // #672: the editor's pixels carry its recipe's lateral-CA alignment.
                            .filter(|loaded| {
                                loaded.lateral_ca
                                    == crate::adjustments::rapidroom_lateral_ca::decoded(
                                        &image_path_str,
                                        &js_adjustments,
                                    )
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
                    let Some(()) = kept.reserve(
                        estimated_memory,
                        &memory_budget,
                        &state.memory_budget,
                        &cancellation_token_clone,
                    ) else {
                        return Err("Export cancelled".to_string());
                    };

                    let decode_settings = crate::adjustments::rapidroom_lateral_ca::settings_for(
                        &settings,
                        &image_path_str,
                        &js_adjustments,
                    );
                    let source_image_path = loaded_image
                        .as_ref()
                        .map_or(source_path_str.as_str(), |loaded| loaded.path.as_str());
                    let source_image =
                        kept.source(&js_adjustments, || match loaded_image.clone() {
                            Some(loaded) => crate::decode::rapidroom_image_loader::exact_for_file(
                                &state.decoded_image_cache,
                                &state.decode_flights,
                                loaded,
                                &decode_settings,
                            )
                            .map(|exact| exact.image),
                            None => load_export_source_image(&source_path_str, &decode_settings)
                                .map(Arc::new),
                        })?;
                    ensure_export_not_cancelled(&cancellation_token_clone)?;
                    if is_current_edit {
                        wait_for_ai_bases(
                            &app_handle_clone,
                            &image_path_str,
                            &source_image,
                            &js_adjustments,
                            &cancellation_token_clone,
                        )?;
                    }

                    let cached_base = loaded_image
                        .as_ref()
                        .and_then(|_| cached_base_image(&state, &source_image, &js_adjustments));
                    let prepare_base = |adjustments: &Value| -> Arc<DynamicImage> {
                        match prepare_base_image(&source_image, source_image_path, adjustments) {
                            Cow::Owned(prepared) => Arc::new(prepared),
                            Cow::Borrowed(_) => Arc::clone(&source_image),
                        }
                    };

                    let base_image = kept.base(&js_adjustments, || {
                        cached_base.unwrap_or_else(|| prepare_base(&js_adjustments))
                    })?;
                    let base_scale = crate::ai::upscale::scale_between(&source_image, &base_image);
                    if extension == "cube" {
                        let cube_bytes = export_adjustments_as_lut(
                            &rapidroom_lut::Photo {
                                path: &source_path_str,
                                base_image: &base_image,
                                base_scale,
                                is_raw,
                            },
                            &js_adjustments,
                            &context_clone,
                            &state,
                            &app_handle_clone,
                            &cancellation_token_clone,
                        )?;
                        ensure_export_not_cancelled(&cancellation_token_clone)?;
                        primary_write_started = true;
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
                        rapidroom_export::write_cube_export(
                            &output_path,
                            &cube_bytes,
                            &export_settings,
                        )?;
                        record_number(&output_path);
                        ensure_export_not_cancelled(&cancellation_token_clone)?;
                        return Ok(());
                    }

                    let original_render = export_settings.export_original.as_ref().map(|options| {
                        let adjustments = original_export_adjustments(&js_adjustments, options);
                        let base = prepare_base(&adjustments);
                        let scale = crate::ai::upscale::scale_between(&source_image, &base);
                        (base, scale, adjustments)
                    });
                    drop(source_image);
                    let mut base_image = Some(base_image);
                    ensure_export_not_cancelled(&cancellation_token_clone)?;

                    let mut main_export_adjustments = js_adjustments.clone();
                    if export_settings.export_masks
                        && let Some(obj) = main_export_adjustments.as_object_mut()
                    {
                        obj.insert("masks".to_string(), serde_json::json!([]));
                    }

                    rapidroom_export::validate_instagram_destination(&export_settings, &extension)?;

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
                        &extension,
                        (versions.len() > 1).then_some((&mut *kept, versions.as_slice())),
                    )?;
                    if !export_settings.export_masks {
                        base_image = None;
                    }
                    ensure_export_not_cancelled(&cancellation_token_clone)?;
                    primary_write_started = true;
                    save_image_unless_cancelled(
                        &final_image.image,
                        final_image.hdr.as_ref(),
                        &output_path,
                        &source_path_str,
                        &export_xmp,
                        &export_settings,
                        Some(&cancellation_token_clone),
                    )?;
                    record_number(&output_path);
                    if let Some(clamped) = final_image.clamped {
                        clamped_exports_clone
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner)
                            .push((global_index, clamped));
                    }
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
                            &extension,
                            None,
                        )?;
                        drop(original_base);
                        ensure_export_not_cancelled(&cancellation_token_clone)?;
                        let original_path = original_output_path(&output_path);
                        save_image_unless_cancelled(
                            &original_image.image,
                            original_image.hdr.as_ref(),
                            &original_path,
                            &source_path_str,
                            &export_xmp,
                            &export_settings,
                            Some(&cancellation_token_clone),
                        )?;
                        record_number(&original_path);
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
                            &export_records,
                        )?;
                    }

                    crate::integrations::immich::on_exported(
                        &app_handle_clone,
                        &source_path_str,
                        &output_path,
                    )
                })();

                if result.is_ok() {
                    export_records.record_output(&output_path, &source_path);
                    if export_original {
                        export_records
                            .record_output(&original_output_path(&output_path), &source_path);
                    }
                    match fingerprint {
                        Some(fingerprint) => export_records.record(&output_path, fingerprint),
                        None => export_records.forget(&output_path),
                    }
                } else if primary_write_started {
                    export_records.forget(&output_path);
                }
                report_progress();

                if cancellation_token_clone.load(Ordering::SeqCst) {
                    Err("Export cancelled".to_string())
                } else {
                    result
                }
            });

            join_handles.push((exported_path, version_index, handle));
        }
        drop(shared_photo);

        let mut failed = Vec::new();
        for (path, version, handle) in join_handles {
            let result = match handle.await {
                Ok(result) => result,
                Err(e) => Err(format!("Thread crashed: {e}")),
            };
            if let Err(reason) = result {
                failed.push((version, UnsavedPhoto { path, reason }));
            }
        }

        for version in versions.iter() {
            crate::integrations::immich::finish_export(Path::new(&version.output_folder_or_file));
        }
        let failed_versions = rapidroom_versions::failed(&versions, &failed);
        let failed: Vec<_> = failed.into_iter().map(|(_, photo)| photo).collect();
        let records = Arc::clone(&export_records);
        let _ = tokio::task::spawn_blocking(move || records.save()).await;

        let skipped_count = skipped_counter.load(Ordering::SeqCst);
        let clamped_exports = {
            let mut items = std::mem::take(
                &mut *clamped_exports
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner),
            );
            items.sort_by_key(|(index, _)| *index);
            items
                .into_iter()
                .map(|(_, item)| item)
                .collect::<Vec<rapidroom_export::ExportClampedItem>>()
        };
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

                for UnsavedPhoto { path, reason } in &failed {
                    log::error!("Export error: {path}: {reason}");
                }

                if let Some(failed) = &failed_versions {
                    let _ = app_handle.emit(
                        "export-error",
                        serde_json::json!({ "failedVersions": failed, "total": total_files }),
                    );
                } else if !failed.is_empty() {
                    let _ = app_handle.emit(
                        "export-error",
                        serde_json::json!({ "failed": failed, "total": total_paths }),
                    );
                } else {
                    let _ = app_handle.emit(
                        "batch-export-progress",
                        serde_json::json!({
                            "current": total_files, "total": total_files, "path": "",
                            "photos": total_paths,
                        }),
                    );
                    let instagram_output_folder = versions.iter().find_map(|version| {
                        rapidroom_export::instagram_output_folder(
                            &version.export_settings,
                            is_explicit_file_path,
                            Path::new(&version.output_folder_or_file),
                        )
                    });
                    let _ = app_handle.emit(
                        "export-complete",
                        serde_json::json!({
                            "exported": total_files.saturating_sub(skipped_count),
                            "skipped": skipped_count,
                            "instagramOutputFolder": instagram_output_folder.map(|p| p.to_string_lossy()),
                            "clampedExports": &clamped_exports,
                            "missingProfiles": &*missing_profiles
                                .lock()
                                .unwrap_or_else(PoisonError::into_inner),
                        }),
                    );
                }
            },
        );

        if !finalized {
            log::warn!("Ignoring terminal events from a stale export task");
        }

        if let Some(tx) = completion_tx {
            if !failed.is_empty() {
                let reasons = match failed_versions {
                    Some(failed) => failed.iter().map(|version| version.text()).collect(),
                    None => failed.into_iter().map(|photo| photo.reason).collect(),
                };
                let _ = tx.send(Err(reasons));
            } else {
                let _ = tx.send(Ok(rapidroom_export::ExportRunResult {
                    skipped: skipped_count,
                    clamped: clamped_exports,
                }));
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
) -> Result<rapidroom_export::ExportRunResult, String> {
    export_versions_and_wait(
        paths,
        vec![ExportVersion::single(
            output_folder_or_file,
            export_settings,
            output_format,
        )],
        is_explicit_file_path,
        base_origin_folders,
        adjustments_mode,
        state,
        app_handle,
    )
    .await
}

pub(crate) async fn export_versions_and_wait(
    paths: Vec<String>,
    versions: Vec<ExportVersion>,
    is_explicit_file_path: bool,
    base_origin_folders: Vec<String>,
    adjustments_mode: ExportAdjustmentsMode,
    state: tauri::State<'_, AppState>,
    app_handle: tauri::AppHandle,
) -> Result<rapidroom_export::ExportRunResult, String> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    export_versions_impl(
        paths,
        versions,
        is_explicit_file_path,
        base_origin_folders,
        adjustments_mode,
        state,
        app_handle,
        Some(tx),
    )
    .await?;

    match rx.await {
        Ok(Ok(result)) => Ok(result),
        Ok(Err(errors)) => Err(rapidroom_export::format_export_errors(&errors)),
        Err(_) => Err("Export task panicked or was cancelled.".to_string()),
    }
}

fn resolve_export_output(
    mut path: PathBuf,
    panel_format: &str,
    explicit_file: bool,
) -> (PathBuf, String) {
    let panel_format = panel_format.to_lowercase();
    let path_format = path
        .extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_lowercase)
        .filter(|extension| {
            matches!(
                extension.as_str(),
                "jpg" | "jpeg" | "png" | "tif" | "tiff" | "webp" | "jxl" | "avif" | "cube"
            )
        });
    if explicit_file {
        if let Some(path_format) = path_format {
            return (path, path_format);
        }
        path.set_file_name(format!(
            "{}.{}",
            path.file_name().unwrap_or_default().to_string_lossy(),
            panel_format
        ));
    }
    (path, panel_format)
}

fn export_file_stem(
    filename_template: Option<&str>,
    source_path: &std::path::Path,
    sidecar_path: &std::path::Path,
    sequence: usize,
    total: usize,
    copy_number: Option<usize>,
) -> String {
    let file_date = crate::library::capture_dates::name_date_or_legacy(source_path);
    let stem = generate_filename_for_sidecar(
        filename_template.unwrap_or("{original_filename}_edited"),
        source_path,
        sidecar_path,
        sequence,
        total,
        &file_date,
    );
    let stem = safe_export_stem(&stem, source_path);
    match copy_number {
        Some(copy_number) => format!("{}_VC{:02}", stem, copy_number),
        None => stem,
    }
}

// The template is typed by the user, and literal text in it is copied as is.
// Keep the result a single, visible file name inside the chosen folder.
fn safe_export_stem(rendered: &str, source_path: &std::path::Path) -> String {
    let stem = file_naming::portable_stem(rendered, '_');
    if !stem.is_empty() {
        return stem;
    }
    let original = source_path
        .file_stem()
        .map(|stem| file_naming::portable_stem(&stem.to_string_lossy(), '_'))
        .unwrap_or_default();
    if original.is_empty() {
        "export".to_string()
    } else {
        original
    }
}

#[tauri::command]
pub async fn resolve_export_file_stem(path: String, filename_template: Option<String>) -> String {
    let (source_path, sidecar_path) = parse_virtual_path(&path);
    let asked = [path];
    let number = tokio::task::spawn_blocking(move || copy_numbers(&asked).into_values().next());
    export_file_stem(
        filename_template.as_deref(),
        &source_path,
        &sidecar_path,
        1,
        1,
        number.await.ok().flatten(),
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
    export_versions_impl(
        paths,
        vec![ExportVersion::single(
            output_folder_or_file,
            export_settings,
            output_format,
        )],
        is_explicit_file_path,
        base_origin_folders,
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

pub async fn run_headless_export(
    session: HeadlessExportSession,
    app_handle: tauri::AppHandle,
) -> Result<(), String> {
    cli_println!("Starting headless export...");
    let state = app_handle.state::<AppState>();
    let versions = rapidroom_export::headless_export_versions(&session, &app_handle)?;

    let source_path = std::path::Path::new(&session.source);
    if !source_path.exists() {
        return Err(format!("Source path does not exist: {}", session.source));
    }

    let mut paths = Vec::new();
    if source_path.is_dir() {
        let images = crate::library::listing::list_images_recursive(
            session.source.clone(),
            None,
            app_handle.clone(),
        )
        .await?;
        if images.offline {
            return Err("Cannot export from an offline folder".to_string());
        }
        paths = images.images.into_iter().map(|img| img.path).collect();
    } else {
        paths.push(session.source.clone());
    }

    if paths.is_empty() {
        return Err("No supported images found at the source path.".to_string());
    }

    let output_path = std::path::Path::new(&session.output);
    let is_explicit_file_path =
        paths.len() == 1 && output_path.extension().is_some() && !output_path.is_dir();
    if is_explicit_file_path && versions.len() > 1 {
        return Err("Give a folder as --output when --preset is used more than once.".to_string());
    }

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

    let total = paths.len() * versions.len();
    let result = export_versions_and_wait(
        paths,
        versions,
        is_explicit_file_path,
        vec![session.source],
        mode,
        state.clone(),
        app_handle.clone(),
    )
    .await?;
    for item in &result.clamped {
        cli_println!(
            "Warning: '{}' was shrunk to the GPU texture limit ({} px): requested {}x{}, exported {}x{}.",
            item.path,
            item.max_texture_dimension,
            item.requested_width,
            item.requested_height,
            item.actual_width,
            item.actual_height,
        );
    }
    if result.skipped > 0 {
        cli_println!(
            "Skipped {} of {} images because their output files already exist.",
            result.skipped,
            total
        );
    }
    Ok(())
}

fn portable_relative_dir_components(rel_dir: &Path) -> PathBuf {
    rel_dir
        .components()
        .filter_map(|component| match component {
            std::path::Component::Normal(name) => Some(file_naming::portable_component(
                &name.to_string_lossy(),
                '_',
                255,
            ))
            .filter(|name| !name.is_empty()),
            _ => None,
        })
        .collect()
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
                Some(portable_relative_dir_components(rel_dir))
            } else {
                None
            }
        })
}

#[cfg(test)]
#[path = "rapidroom_export_export_file_stem_tests.rs"]
mod export_file_stem_tests;
