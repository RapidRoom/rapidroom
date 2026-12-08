use crate::app::perf_trace;
use crate::app::settings::{AppSettings, load_settings};
use crate::app::state::{AppState, PreviewJob, PreviewSelection, PreviewTarget, PreviewTask};
use crate::decode::formats::is_raw_file;
use crate::decode::image_loader::{
    self, PristineCachePolicy, load_and_prepare, prepare_base_image,
};
use crate::library::culling_preview;
use crate::library::file_ops::read_file_mapped;
use crate::library::sidecars::parse_virtual_path;
use crate::masks::generation::{
    MaskContent, MaskDefinition, build_warped_image_for_masks, generate_mask_bitmap,
    get_cached_or_generate_masks, parse_mask_definitions,
};
use crate::render::adjustment_utils::hydrate_adjustments;
use crate::render::cache_utils::{
    DecodeFlights, DecodedImageCache, calculate_effects_hash, calculate_transform_hash,
};
use crate::render::geometry::{WarpModel, get_geometry_params_from_json, is_geometry_identity};
use crate::render::gpu::context::get_or_init_gpu_context;
use crate::render::gpu::display::DisplayLayer;
use crate::render::gpu::output::{
    process_and_get_dynamic_image, process_and_get_dynamic_image_oneshot,
    process_and_get_dynamic_image_with_precision,
};
use crate::render::gpu::processor::{RenderOutputPrecision, RenderRequest};
use crate::render::image_processing::downscale_f32_image;
use crate::render::options::{resolve_render_options, resolve_render_options_from_handle};
use crate::render::preview::{EditorRender, base_cache_key, base_image, loaded_image_cache_hash};
use crate::render::source::{Frame, RenderSource, SourceTransform};
use crate::render::uniforms::get_all_adjustments_from_json;
use image::{DynamicImage, GenericImageView, ImageBuffer, Luma};
use imgref::ImgRef;
use mozjpeg_rs::{Encoder, Preset};
use rgb::FromSlice;
use serde_json::Value;
use std::borrow::Cow;
use std::collections::hash_map::DefaultHasher;
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use tauri::{
    Manager,
    ipc::{Channel, Response},
};

#[derive(serde::Serialize)]
pub struct ImageDimensions {
    width: u32,
    height: u32,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WgpuTransformPayload {
    pub window_width: f32,
    pub window_height: f32,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub clip_x: f32,
    pub clip_y: f32,
    pub clip_width: f32,
    pub clip_height: f32,
    pub bg_primary: [f32; 4],
    pub bg_secondary: [f32; 4],
    pub pixelated: bool,
    #[serde(default)]
    pub checker: f32,
    pub split_origin: [f32; 2],
    pub split_normal: [f32; 2],
    pub split_offset: [f32; 2],
    #[serde(default)]
    pub focus_peaking: f32,
    #[serde(default)]
    pub focus_peaking_sensitivity: f32,
    #[serde(default)]
    pub focus_peaking_color: Option<[f32; 4]>,
    #[serde(default)]
    pub clipping_preview: Option<crate::rapidroom::clipping_preview::ClippingPreviewMode>,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub await_present: bool,
}

#[tauri::command]
pub fn get_image_dimensions(path: String) -> Result<ImageDimensions, String> {
    let (source_path, _) = parse_virtual_path(&path);
    image::image_dimensions(&source_path)
        .map(|(width, height)| ImageDimensions { width, height })
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn update_wgpu_transform(
    payload: WgpuTransformPayload,
    state: tauri::State<'_, AppState>,
    app_handle: tauri::AppHandle,
) -> Result<bool, String> {
    crate::platform::viewer_window::set_viewer_background(&app_handle, payload.bg_secondary);

    let Some(context) = crate::render::gpu::context::current_gpu_context(&state) else {
        return Ok(false);
    };

    tokio::task::spawn_blocking(move || {
        let (_, headroom) = crate::render::gpu::display::frame_output(&context);
        let mut display_lock = context.display.lock().unwrap_or_else(|e| e.into_inner());
        let Some(display) = display_lock.as_mut() else {
            return false;
        };
        display.apply_pending_size(&context);
        let content = payload
            .path
            .as_deref()
            .map(crate::render::gpu::display::display_content_key);
        let rect_applied = display.place_editor_rect(
            &context.device,
            content,
            [payload.x, payload.y, payload.width, payload.height],
        );
        display.latest_transform.clip = [
            payload.clip_x,
            payload.clip_y,
            payload.clip_width,
            payload.clip_height,
        ];
        display.latest_transform.window = [payload.window_width, payload.window_height];
        display.set_backgrounds(payload.bg_primary, payload.bg_secondary);
        display.latest_transform.pixelated = if payload.pixelated { 1.0 } else { 0.0 };
        display.latest_transform.checker = payload.checker;
        display.latest_transform.split_origin = payload.split_origin;
        display.latest_transform.split_normal = payload.split_normal;
        display.latest_transform.split_offset = payload.split_offset;
        display.latest_transform.peak = [
            payload.focus_peaking.clamp(0.0, 1.0),
            payload.focus_peaking_sensitivity.clamp(0.0, 1.0),
            0.0,
            0.0,
        ];
        if let Some(color) = payload.focus_peaking_color {
            display.latest_transform.peak_color = color;
        }
        display.set_clipping_preview(payload.clipping_preview.unwrap_or_default(), headroom);
        let presented = display.flush(&context.device, &context.queue);
        drop(display_lock);
        if presented && payload.await_present {
            let _ = context.device.poll(wgpu::PollType::Wait {
                submission_index: None,
                timeout: Some(std::time::Duration::from_millis(250)),
            });
        }
        rect_applied && presented
    })
    .await
    .map_err(|e| format!("Task panicked: {}", e))
}

#[tauri::command]
pub async fn release_original_preview(state: tauri::State<'_, AppState>) -> Result<(), String> {
    let Some(context) = state
        .gpu_context
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
    else {
        return Ok(());
    };

    tokio::task::spawn_blocking(move || {
        if let Some(display) = context
            .display
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_mut()
        {
            display.original_texture = None;
            display.rebind(&context.device);
        }
    })
    .await
    .map_err(|e| format!("Task panicked: {}", e))
}

#[tauri::command]
pub async fn sample_preview_area(
    js_adjustments: serde_json::Value,
    x: f32,
    y: f32,
    radius: f32,
    hsl: bool,
    app_handle: tauri::AppHandle,
) -> Result<Response, String> {
    tokio::task::spawn_blocking(move || {
        let state = app_handle.state::<AppState>();
        let context = get_or_init_gpu_context(&state, &app_handle)?;
        let loaded_image = state
            .original_image
            .lock()
            .unwrap()
            .clone()
            .ok_or("No original image loaded")?;
        let mut adjustments = js_adjustments;
        hydrate_adjustments(&state, &mut adjustments);
        crate::video::frame_adjustments(&app_handle, &loaded_image, &mut adjustments);
        crate::masks::anchor::resolve_loaded(&mut adjustments, &loaded_image, None);

        let transform_hash =
            loaded_image_cache_hash(&loaded_image, calculate_transform_hash(&adjustments));
        let preview = state
            .cached_preview_for(PreviewTarget::Editor)
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .filter(|cached| cached.transform_hash == transform_hash)
            .map(|cached| cached.preview.clone())
            .ok_or("Editor preview is not ready")?;
        let source = preview.render_source(&adjustments).retouched(
            preview.scale,
            (
                preview.unscaled_crop_offset.0 * preview.scale,
                preview.unscaled_crop_offset.1 * preview.scale,
            ),
            loaded_image.is_raw,
        );

        let (width, height) = source.size();
        let half = (radius * width as f32).max(1.0);
        let x0 = (x * width as f32 - half).clamp(0.0, width as f32 - 1.0) as u32;
        let y0 = (y * height as f32 - half).clamp(0.0, height as f32 - 1.0) as u32;
        let x1 = ((x * width as f32 + half).ceil() as u32).clamp(x0 + 1, width);
        let y1 = ((y * height as f32 + half).ceil() as u32).clamp(y0 + 1, height);

        let editor_render = EditorRender::prepare(
            &state,
            &loaded_image,
            &source,
            &adjustments,
            (width, height),
            preview.scale,
            preview.unscaled_crop_offset,
            resolve_render_options_from_handle(&app_handle, loaded_image.is_raw),
            state.load_image_generation.load(Ordering::SeqCst),
        );
        let roi = crate::render::gpu::processor::Roi {
            x: x0,
            y: y0,
            width: x1 - x0,
            height: y1 - y0,
        };
        let probe = process_and_get_dynamic_image(
            &context,
            &state,
            &source,
            editor_render.request(Some(roi), hsl),
            "sample_preview_area",
        )?;
        Ok(Response::new(probe.into_bytes()))
    })
    .await
    .map_err(|e| format!("Task panicked: {}", e))?
}

#[tauri::command]
pub async fn sample_point_color_input(
    path: String,
    mask_id: Option<String>,
    mut adjustments: serde_json::Value,
    x: f32,
    y: f32,
    radius: f32,
    app_handle: tauri::AppHandle,
) -> Result<crate::render::point_color::Sample, String> {
    if adjustments["monochromeEnabled"].as_bool().unwrap_or(false) {
        return Err("Point Color sampling is unavailable in Black & White mode".into());
    }
    if ![x, y, radius].iter().all(|value| value.is_finite())
        || !(0.0..=1.0).contains(&x)
        || !(0.0..=1.0).contains(&y)
        || !(0.0..=0.1).contains(&radius)
    {
        return Err("Invalid Point Color sample coordinates".into());
    }
    tokio::task::spawn_blocking(move || {
        let state = app_handle.state::<AppState>();
        let context = get_or_init_gpu_context(&state, &app_handle)?;
        let active_image = || {
            state
                .original_image
                .lock()
                .map_err(|_| "Image state unavailable".to_string())
                .map(|image| image.as_ref().filter(|image| image.path == path).cloned())
        };
        let loaded_image = active_image()?.ok_or("Active image changed")?;
        hydrate_adjustments(&state, &mut adjustments);
        crate::video::frame_adjustments(&app_handle, &loaded_image, &mut adjustments);
        crate::masks::anchor::resolve_loaded(&mut adjustments, &loaded_image, None);

        let transform_hash =
            loaded_image_cache_hash(&loaded_image, calculate_transform_hash(&adjustments));
        let preview = state
            .cached_preview_for(PreviewTarget::Editor)
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .filter(|cached| cached.transform_hash == transform_hash)
            .map(|cached| cached.preview.clone())
            .ok_or("Editor preview is not ready")?;
        let source = preview.render_source(&adjustments).retouched(
            preview.scale,
            (
                preview.unscaled_crop_offset.0 * preview.scale,
                preview.unscaled_crop_offset.1 * preview.scale,
            ),
            loaded_image.is_raw,
        );

        let (width, height) = source.size();
        let half = (radius * width as f32).max(1.0);
        let x0 = (x * width as f32 - half).clamp(0.0, width as f32 - 1.0) as u32;
        let y0 = (y * height as f32 - half).clamp(0.0, height as f32 - 1.0) as u32;
        let x1 = ((x * width as f32 + half).ceil() as u32).clamp(x0 + 1, width);
        let y1 = ((y * height as f32 + half).ceil() as u32).clamp(y0 + 1, height);

        let editor_render = EditorRender::prepare(
            &state,
            &loaded_image,
            &source,
            &adjustments,
            (width, height),
            preview.scale,
            preview.unscaled_crop_offset,
            resolve_render_options_from_handle(&app_handle, loaded_image.is_raw),
            state.load_image_generation.load(Ordering::SeqCst),
        );
        let roi = crate::render::gpu::processor::Roi {
            x: x0,
            y: y0,
            width: x1 - x0,
            height: y1 - y0,
        };
        let mut request = editor_render.request(Some(roi), false);
        request.adjustments.global.point_color_input = 1;
        if let Some(id) = mask_id {
            let definitions = parse_mask_definitions(&adjustments);
            if !definitions.iter().any(|mask| mask.id == id) {
                return Err("Selected mask changed".into());
            }
            let index = definitions
                .iter()
                .filter(|mask| mask.visible && !mask.sub_masks.is_empty())
                .take(crate::render::uniforms::MAX_MASKS)
                .position(|mask| mask.id == id)
                .ok_or("Selected mask is hidden, empty, or unavailable")?;
            request.adjustments.global.point_color_input = index as u32 + 2;
        }
        let output = process_and_get_dynamic_image_with_precision(
            &context,
            &state,
            &source,
            request,
            "sample_point_color_input",
            RenderOutputPrecision::SixteenBit,
        )?;
        if active_image()?.is_none() {
            return Err("Active image changed".into());
        }
        let (roi_width, roi_height) = (roi.width as f32, roi.height as f32);
        crate::render::point_color::average_sample(
            &output,
            (x * width as f32 - x0 as f32) / roi_width,
            (y * height as f32 - y0 as f32) / roi_height,
            radius * width as f32 / roi_width,
        )
    })
    .await
    .map_err(|error| format!("Point Color sampling task failed: {error}"))?
}

#[tauri::command]
pub fn subscribe_analytics(channel: Channel, state: tauri::State<AppState>) {
    *state.analytics_channel.lock().unwrap() = Some(channel);
}

#[allow(clippy::too_many_arguments)]
#[tauri::command]
pub async fn apply_adjustments(
    image_path: String,
    load_generation: usize,
    js_adjustments: serde_json::Value,
    original: bool,
    is_interactive: bool,
    target_resolution: Option<u32>,
    roi: Option<(f32, f32, f32, f32)>,
    request_analytics: bool,
    compute_waveform: bool,
    active_waveform_channel: Option<String>,
    influence: Option<crate::rapidroom::influence::Influence>,
    soft_proof: Option<crate::rapidroom::print_proof::PrintProfileOptions>,
    scope_mask: Option<String>,
    state: tauri::State<'_, AppState>,
) -> Result<Response, String> {
    let source = {
        let image = state
            .original_image
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let generation = state.load_image_generation.load(Ordering::SeqCst);
        let source = PreviewSelection {
            path: image_path,
            generation: load_generation,
        };
        if !source.matches(generation, image.as_ref()) {
            return Ok(Response::new(Vec::<u8>::new()));
        }
        source
    };
    let (tx, rx) = tokio::sync::oneshot::channel();

    {
        let tx_guard = state.preview_worker_tx.lock().unwrap();
        if let Some(worker_tx) = tx_guard.as_ref() {
            let job = PreviewJob {
                source,
                adjustments: js_adjustments,
                layer: if original {
                    DisplayLayer::Original
                } else {
                    DisplayLayer::Edited
                },
                is_interactive,
                target_resolution,
                roi,
                request_analytics,
                compute_waveform,
                active_waveform_channel,
                influence,
                soft_proof,
                scope_mask,
                responder: tx,
            };
            worker_tx
                .send(PreviewTask::Editor(job))
                .map_err(|e| format!("Failed to send to preview worker: {}", e))?;
        } else {
            return Err("Preview worker not running".to_string());
        }
    }

    match rx.await {
        Ok(result) => result.map(Response::new),
        Err(_) => Err("Preview worker failed".to_string()),
    }
}

const WARP_GRID_NODES: u32 = 65;

#[tauri::command]
pub fn warp_grid(
    js_adjustments: Value,
    state: tauri::State<'_, AppState>,
) -> Result<Response, String> {
    let loaded_image = state
        .original_image
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
        .ok_or("No original image loaded")?;
    let (width, height) = loaded_image.image.dimensions();
    let geometry = get_geometry_params_from_json(loaded_image.lens_path(), &js_adjustments);
    if width == 0 || height == 0 || is_geometry_identity(&geometry) {
        return Ok(Response::new(Vec::new()));
    }
    let model = WarpModel::new(&geometry, width, height);
    let size = (width as f64, height as f64);
    let last = (WARP_GRID_NODES - 1) as f64;
    let table = |map: &dyn Fn(f64, f64) -> Option<(f64, f64)>| -> Vec<u8> {
        (0..WARP_GRID_NODES * WARP_GRID_NODES)
            .flat_map(|index| {
                let at = (
                    (index % WARP_GRID_NODES) as f64 / last * size.0,
                    (index / WARP_GRID_NODES) as f64 / last * size.1,
                );
                let (x, y) = map(at.0, at.1).unwrap_or((f64::NAN, f64::NAN));
                [(x / size.0) as f32, (y / size.1) as f32]
            })
            .flat_map(f32::to_le_bytes)
            .collect()
    };
    let bytes: Vec<u8> = WARP_GRID_NODES
        .to_le_bytes()
        .into_iter()
        .chain(table(&|x, y| model.warped_point(x, y)))
        .chain(table(&|x, y| model.raw_point(x, y)))
        .collect();
    Ok(Response::new(bytes))
}

#[tauri::command]
pub async fn generate_uncropped_preview(
    image_path: String,
    load_generation: usize,
    js_adjustments: serde_json::Value,
    target_resolution: Option<u32>,
    soft_proof: Option<crate::rapidroom::print_proof::PrintProfileOptions>,
    state: tauri::State<'_, AppState>,
    app_handle: tauri::AppHandle,
) -> Result<Response, String> {
    let loaded_image = {
        let image = state
            .original_image
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let source = PreviewSelection {
            path: image_path,
            generation: load_generation,
        };
        let generation = state.load_image_generation.load(Ordering::SeqCst);
        match image.as_ref() {
            Some(image) if source.matches(generation, Some(image)) => image.clone(),
            _ => return Ok(Response::new(Vec::<u8>::new())),
        }
    };

    let context = get_or_init_gpu_context(&state, &app_handle)?;
    let mut adjustments_clone = js_adjustments;
    hydrate_adjustments(&state, &mut adjustments_clone);

    let mut unrotated = crate::masks::anchor::snapshot(&adjustments_clone);
    unrotated["rotation"] = serde_json::json!(0.0);
    crate::masks::anchor::resolve_loaded(&mut adjustments_clone, &loaded_image, Some(&unrotated));
    tokio::task::spawn_blocking(move || {
        let state = app_handle.state::<AppState>();
        let path = loaded_image.path.clone();
        let is_raw = loaded_image.is_raw;
        let settings = load_settings(app_handle.clone()).unwrap_or_default();
        let target_dim =
            target_resolution.unwrap_or_else(|| settings.editor_preview_resolution.unwrap_or(1920));

        let mut hasher = DefaultHasher::new();
        base_cache_key(&loaded_image, &adjustments_clone).hash(&mut hasher);
        calculate_effects_hash(&adjustments_clone).hash(&mut hasher);
        target_dim.hash(&mut hasher);
        let source_key = hasher.finish();

        let cached_source = state
            .uncropped_source_cache
            .lock()
            .unwrap()
            .get(&source_key)
            .cloned();
        let source_image = match cached_source {
            Some(cached) => cached,
            None => {
                let base = base_image(&state, &loaded_image, &adjustments_clone);
                let downscaled = Arc::new(downscale_f32_image(&base, target_dim, target_dim));
                drop(base);

                let mut cache = state.uncropped_source_cache.lock().unwrap();
                if cache.len() > 2 {
                    cache.clear();
                }
                cache.insert(source_key, Arc::clone(&downscaled));
                downscaled
            }
        };

        let scale_for_gpu = if loaded_image.image.width() > 0 {
            source_image.width() as f32 / loaded_image.image.width() as f32
        } else {
            1.0
        };

        crate::adjustments::auto_ca::prime_for_edit(
            loaded_image.lens_path(),
            &loaded_image.image,
            &adjustments_clone,
        );
        let geometry = crate::render::geometry::GeometryParams {
            decoded_lateral_ca: loaded_image.lateral_ca,
            ..get_geometry_params_from_json(loaded_image.lens_path(), &adjustments_clone)
        };
        let has_geometry = !is_geometry_identity(&geometry);
        let source = RenderSource::new(
            &source_image,
            source_key,
            &adjustments_clone,
            SourceTransform {
                warp: has_geometry.then_some(geometry),
                effects: true,
                frame: Frame {
                    rotation: 0.0,
                    crop: None,
                    ..Frame::from_adjustments(&adjustments_clone)
                },
                ..Default::default()
            },
        )
        .retouched(scale_for_gpu, (0.0, 0.0), is_raw);
        let (preview_width, preview_height) = source.size();

        let mask_definitions: Vec<MaskDefinition> = parse_mask_definitions(&adjustments_clone);

        let mask_bitmaps = get_cached_or_generate_masks(
            &state,
            &path,
            &mask_definitions,
            preview_width,
            preview_height,
            scale_for_gpu,
            (0.0, 0.0),
            &adjustments_clone,
            None,
        )
        .bitmaps;

        let render = resolve_render_options_from_handle(&app_handle, is_raw);
        let mut uncropped_adjustments =
            get_all_adjustments_from_json(&adjustments_clone, is_raw, loaded_image.as_shot, render);
        uncropped_adjustments.global.show_clipping = 0;
        let lut_path = adjustments_clone["lutPath"].as_str();
        let lut = lut_path
            .and_then(|p| crate::adjustments::lut_processing::get_or_load_lut(&state, p).ok());

        if let Ok(processed_image) = process_and_get_dynamic_image(
            &context,
            &state,
            &source,
            RenderRequest {
                adjustments: uncropped_adjustments,
                mask_bitmaps: &mask_bitmaps,
                mask_cache_key: None,
                lut,
                roi: None,
                hsl_probe: false,
                motion_blur: crate::effects::motion_blur::MotionBlurs::new(
                    &source,
                    (preview_width, preview_height),
                    (0.0, 0.0),
                    preview_width.max(preview_height) as f32,
                ),
            },
            "generate_uncropped_preview",
        ) {
            let processed_image = crate::rapidroom::print_proof::soft_proof_image(
                processed_image,
                soft_proof.as_ref(),
            )?;
            let (width, height) = processed_image.dimensions();
            let rgb_pixels = processed_image.to_rgb8().into_vec();

            if let Ok(bytes) = Encoder::new(Preset::BaselineFastest)
                .quality(80)
                .encode_rgb(&rgb_pixels, width, height)
            {
                return Ok(Response::new(bytes));
            }
        }

        Err("Failed to process uncropped preview".to_string())
    })
    .await
    .map_err(|e| format!("Task execution failed: {}", e))?
}

#[tauri::command]
pub async fn generate_preview_for_path(
    path: String,
    js_adjustments: Value,
    read_only: Option<bool>,
    app_handle: tauri::AppHandle,
) -> Result<Response, String> {
    let options = PreviewRenderOptions {
        read_only: read_only.unwrap_or(false),
        ..PreviewRenderOptions::default()
    };
    match render_preview_for_path(path, js_adjustments, 0, options, app_handle).await? {
        RenderedPreview::Jpeg { bytes, .. } => Ok(Response::new(bytes)),
        #[cfg(feature = "mcp")]
        RenderedPreview::Pixels(_) => Err("Expected encoded preview".into()),
    }
}

#[tauri::command]
pub async fn generate_culling_preview_for_path(
    path: String,
    js_adjustments: Value,
    generation: usize,
    app_handle: tauri::AppHandle,
) -> Result<Response, String> {
    match render_preview_for_path(
        path,
        js_adjustments,
        0,
        PreviewRenderOptions {
            cancel_token: Some(culling_preview::token(generation)),
            reuse_decoded: true,
            ..PreviewRenderOptions::default()
        },
        app_handle,
    )
    .await?
    {
        RenderedPreview::Jpeg { bytes, .. } => Ok(Response::new(bytes)),
        #[cfg(feature = "mcp")]
        RenderedPreview::Pixels(_) => Err("Expected encoded preview".into()),
    }
}

#[tauri::command]
pub async fn warm_culling_decode(
    path: String,
    generation: usize,
    app_handle: tauri::AppHandle,
) -> Result<(), String> {
    let token = Some(culling_preview::token(generation));
    let semaphore = app_handle.state::<AppState>().decode_permit.clone();
    let permit = culling_preview::acquire_decode_permit(semaphore, &token).await?;
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        culling_preview::ensure_current(&token)?;
        let state = app_handle.state::<AppState>();
        let (source, _) = parse_virtual_path(&path);
        if !state
            .decoded_image_cache
            .lock()
            .unwrap()
            .retains_culling_path(&source.to_string_lossy())
        {
            return Ok(());
        }

        let settings = crate::adjustments::rapidroom_lateral_ca::editor_settings(
            &load_settings(app_handle.clone()).unwrap_or_default(),
            &path,
        );
        decode_reusable_pristine(
            &state.decoded_image_cache,
            &state.decode_flights,
            &source,
            &settings,
            token,
        )?;
        Ok(())
    })
    .await
    .map_err(|err| err.to_string())?
}

#[derive(Default)]
struct PreviewRenderOptions {
    reuse_decoded: bool,
    #[cfg(feature = "mcp")]
    mask_id: Option<String>,
    native_region: Option<(u32, u32, u32, u32)>,
    raw_pixels: bool,
    cancel_token: Option<culling_preview::CancelToken>,
    /// Comparison rendering must not cause source metadata/cache persistence.
    read_only: bool,
}

enum RenderedPreview {
    Jpeg {
        bytes: Vec<u8>,
        finished_dimensions: (u32, u32),
    },
    #[cfg(feature = "mcp")]
    Pixels(DynamicImage),
}

pub async fn generate_preview_bytes_for_path(
    path: String,
    js_adjustments: Value,
    target_resolution: u32,
    app_handle: tauri::AppHandle,
) -> Result<Vec<u8>, String> {
    generate_preview_with_geometry_for_path(path, js_adjustments, target_resolution, app_handle)
        .await
        .map(|(bytes, _)| bytes)
}

// Framing belongs to the finished image, before rounding its thumbnail dimensions.
// Keep the existing bytes-only API for callers that do not need geometry.
pub(crate) async fn generate_preview_with_geometry_for_path(
    path: String,
    js_adjustments: Value,
    target_resolution: u32,
    app_handle: tauri::AppHandle,
) -> Result<(Vec<u8>, (u32, u32)), String> {
    match render_preview_for_path(
        path,
        js_adjustments,
        target_resolution,
        PreviewRenderOptions::default(),
        app_handle,
    )
    .await?
    {
        RenderedPreview::Jpeg {
            bytes,
            finished_dimensions,
        } => Ok((bytes, finished_dimensions)),
        #[cfg(feature = "mcp")]
        RenderedPreview::Pixels(_) => Err("Expected encoded preview".into()),
    }
}

#[cfg(feature = "mcp")]
pub(crate) async fn generate_mask_pixels_for_path(
    path: String,
    js_adjustments: Value,
    mask_id: String,
    target_resolution: u32,
    app_handle: tauri::AppHandle,
) -> Result<DynamicImage, String> {
    match render_preview_for_path(
        path,
        js_adjustments,
        target_resolution,
        PreviewRenderOptions {
            mask_id: Some(mask_id),
            raw_pixels: true,
            ..Default::default()
        },
        app_handle,
    )
    .await?
    {
        RenderedPreview::Pixels(image) => Ok(image),
        _ => Err("Expected mask pixels".into()),
    }
}

#[cfg(feature = "mcp")]
pub(crate) async fn generate_measurement_pixels_for_path(
    path: String,
    js_adjustments: Value,
    target_resolution: u32,
    native_region: Option<(u32, u32, u32, u32)>,
    app_handle: tauri::AppHandle,
) -> Result<DynamicImage, String> {
    match render_preview_for_path(
        path,
        js_adjustments,
        target_resolution,
        PreviewRenderOptions {
            native_region,
            raw_pixels: true,
            ..PreviewRenderOptions::default()
        },
        app_handle,
    )
    .await?
    {
        RenderedPreview::Pixels(image) => Ok(image),
        RenderedPreview::Jpeg { .. } => Err("Expected uncompressed rendered pixels".into()),
    }
}

fn decode_reusable_pristine(
    decoded_cache: &Mutex<DecodedImageCache>,
    decode_flights: &DecodeFlights,
    source_path: &Path,
    settings: &AppSettings,
    cancel_token: Option<(Arc<AtomicUsize>, usize)>,
) -> Result<Arc<DynamicImage>, String> {
    Ok(image_loader::get_or_decode_pristine_in(
        decoded_cache,
        decode_flights,
        source_path,
        settings,
        cancel_token,
        PristineCachePolicy::StoreCulling,
    )?
    .0)
}

async fn render_preview_for_path(
    path: String,
    js_adjustments: Value,
    target_resolution: u32,
    options: PreviewRenderOptions,
    app_handle: tauri::AppHandle,
) -> Result<RenderedPreview, String> {
    let PreviewRenderOptions {
        reuse_decoded,
        native_region,
        raw_pixels,
        cancel_token,
        read_only,
        #[cfg(feature = "mcp")]
        mask_id,
    } = options;
    let decode_permit = app_handle.state::<AppState>().decode_permit.clone();
    let decode_permit =
        culling_preview::acquire_decode_permit(decode_permit, &cancel_token).await?;

    tokio::task::spawn_blocking(move || {
        let _decode_permit = decode_permit;
        culling_preview::ensure_current(&cancel_token)?;
        let state = app_handle.state::<AppState>();
        let context = get_or_init_gpu_context(&state, &app_handle)?;
        let (source_path, _) = parse_virtual_path(&path);
        let source_path_str = source_path.to_string_lossy().to_string();
        #[cfg(feature = "mcp")]
        let js_adjustments = {
            let mut adjustments = js_adjustments;
            if mask_id.is_some() {
                hydrate_adjustments(&state, &mut adjustments);
            }
            adjustments
        };
        let is_raw = is_raw_file(&source_path_str);
        let settings = load_settings(app_handle.clone()).unwrap_or_default();

        let final_image = {
            let load_span = perf_trace::span("full.decode_raw");
            let decoded = if reuse_decoded && !read_only {
                Some(decode_reusable_pristine(
                    &state.decoded_image_cache,
                    &state.decode_flights,
                    &source_path,
                    &crate::adjustments::rapidroom_lateral_ca::settings_for(
                        &settings,
                        &path,
                        &js_adjustments,
                    ),
                    cancel_token.clone(),
                )?)
            } else {
                None
            };
            let (base_image, base_scale) = if let Some(decoded) = &decoded {
                let prepared = prepare_base_image(decoded, &source_path_str, &js_adjustments);
                let scale = crate::ai::upscale::scale_between(decoded, &prepared);
                (prepared, scale)
            } else {
                let (img, scale) = match read_file_mapped(&source_path) {
                    Ok(mmap) => (if read_only {
                        crate::decode::rapidroom_image_loader::load_and_prepare_read_only
                    } else {
                        load_and_prepare
                    })(
                        &mmap,
                        &source_path_str,
                        &js_adjustments,
                        false,
                        &settings,
                        cancel_token.clone(),
                    )
                    .map_err(|e| e.to_string())?,
                    Err(e) => {
                        log::warn!(
                            "Failed to memory-map file '{}': {}. Falling back to standard read.",
                            source_path_str,
                            e
                        );
                        let bytes = fs::read(&source_path).map_err(|io_err| io_err.to_string())?;
                        (if read_only {
                            crate::decode::rapidroom_image_loader::load_and_prepare_read_only
                        } else {
                            load_and_prepare
                        })(
                            &bytes,
                            &source_path_str,
                            &js_adjustments,
                            false,
                            &settings,
                            cancel_token.clone(),
                        )
                        .map_err(|e| e.to_string())?
                    }
                };
                (Cow::Owned(img), scale)
            };

            culling_preview::ensure_current(&cancel_token)?;
            drop(load_span);
            let original_dims = match &decoded {
                Some(decoded) => decoded.dimensions(),
                None => crate::masks::anchor::original_dims(&base_image, base_scale),
            };
            let mut js_adjustments = js_adjustments;
            crate::masks::anchor::resolve_anchors(&mut js_adjustments, None, &path, original_dims);
            let (fitted, fit_scale) = crate::render::source::fit_to_gpu(&context, &base_image);
            let scale = fit_scale * base_scale;
            let source = RenderSource::edited(
                &fitted,
                crate::render::source::source_id(
                    "preview-for-path",
                    &source_path_str,
                    &js_adjustments,
                ),
                &path,
                &js_adjustments,
            )
            .scaled(scale);
            let crop_offset = source.crop_offset();
            let source = source.retouched(scale, crop_offset, is_raw);
            let (img_w, img_h) = source.size();
            if raw_pixels && u64::from(img_w) * u64::from(img_h) > 100_000_000 {
                return Err("Measurement source exceeds 100 million rendered pixels".into());
            }
            if let Some((x, y, width, height)) = native_region
                && (width == 0
                    || height == 0
                    || width > 2048
                    || height > 2048
                    || x.checked_add(width).is_none_or(|end| end > img_w)
                    || y.checked_add(height).is_none_or(|end| end > img_h))
            {
                return Err(
                    "Native region must fit the rendered image and be at most 2048 pixels per edge"
                        .into(),
                );
            }
            let mask_definitions: Vec<MaskDefinition> = parse_mask_definitions(&js_adjustments);

            #[cfg(feature = "mcp")]
            if let Some(mask_id) = mask_id {
                let definition = mask_definitions
                    .iter()
                    .find(|m| m.id == mask_id)
                    .ok_or("Mask id not found")?;
                let warped = build_warped_image_for_masks(
                    &base_image,
                    base_scale,
                    is_raw,
                    &path,
                    &js_adjustments,
                    std::slice::from_ref(definition),
                );
                let matte = generate_mask_bitmap(
                    definition,
                    img_w,
                    img_h,
                    scale,
                    crop_offset,
                    MaskContent::of(&js_adjustments, warped.as_ref()),
                )
                .unwrap_or_else(|| image::GrayImage::new(img_w, img_h));
                let matte = DynamicImage::ImageLuma8(matte);
                return Ok(RenderedPreview::Pixels(
                    if img_w > target_resolution || img_h > target_resolution {
                        matte.thumbnail(target_resolution, target_resolution)
                    } else {
                        matte
                    },
                ));
            }

            let warped_image = build_warped_image_for_masks(
                &base_image,
                base_scale,
                is_raw,
                &path,
                &js_adjustments,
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
                        MaskContent::of(&js_adjustments, warped_image.as_ref()),
                    )
                })
                .collect();

            let render = resolve_render_options(&settings, is_raw);
            let mut all_adjustments = get_all_adjustments_from_json(
                &js_adjustments,
                is_raw,
                crate::decode::as_shot::as_shot(&source_path_str),
                render,
            );
            all_adjustments.global.show_clipping = 0;
            let lut_path = js_adjustments["lutPath"].as_str();
            let lut = lut_path
                .and_then(|p| crate::adjustments::lut_processing::get_or_load_lut(&state, p).ok());
            culling_preview::ensure_current(&cancel_token)?;
            process_and_get_dynamic_image_oneshot(
                &context,
                &state,
                &source,
                RenderRequest {
                    adjustments: all_adjustments,
                    mask_bitmaps: &mask_bitmaps,
                    mask_cache_key: None,
                    lut,
                    roi: None,
                    hsl_probe: false,
                    motion_blur: crate::effects::motion_blur::MotionBlurs::new(
                        &source,
                        (img_w, img_h),
                        crop_offset,
                        base_image.width().max(base_image.height()) as f32 * fit_scale,
                    ),
                },
                "generate_preview_for_path",
            )?
        };

        let finished_dimensions = final_image.dimensions();
        let (width, height) = finished_dimensions;
        let final_image = if let Some((x, y, width, height)) = native_region {
            final_image.crop_imm(x, y, width, height)
        } else if target_resolution > 0 && (width > target_resolution || height > target_resolution)
        {
            downscale_f32_image(&final_image, target_resolution, target_resolution)
        } else {
            final_image
        };
        #[cfg(feature = "mcp")]
        if raw_pixels {
            return Ok(RenderedPreview::Pixels(DynamicImage::ImageRgb8(
                final_image.to_rgb8(),
            )));
        }
        let _encode_span = perf_trace::span("full.jpeg_encode");
        let rgba = final_image.into_rgba8();
        let (width, height) = rgba.dimensions();
        let pixels = ImgRef::new(rgba.as_raw().as_rgba(), width as usize, height as usize);
        let bytes = crate::render::preview_jpeg::encode_rgba(pixels, 92, false)
            .map_err(|e| format!("Failed to encode with mozjpeg-rs: {}", e))?;

        culling_preview::ensure_current(&cancel_token)?;
        Ok(RenderedPreview::Jpeg {
            bytes,
            finished_dimensions,
        })
    })
    .await
    .map_err(|e| format!("Task execution failed: {}", e))?
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::cache_utils::DecodeFingerprint;
    use std::collections::HashMap;

    #[test]
    fn culling_preview_decode_reuses_cache_without_storing_new_entries() {
        let dir = tempfile::tempdir().unwrap();
        let first_path = dir.path().join("first.png");
        let second_path = dir.path().join("second.png");
        image::RgbImage::from_pixel(4, 3, image::Rgb([12, 34, 56]))
            .save(&first_path)
            .unwrap();
        image::RgbImage::from_pixel(5, 4, image::Rgb([90, 120, 150]))
            .save(&second_path)
            .unwrap();

        let settings = AppSettings::default();
        let first_fp = DecodeFingerprint::for_file(&first_path, &settings).unwrap();
        let second_fp = DecodeFingerprint::for_file(&second_path, &settings).unwrap();
        let first_str = first_path.to_string_lossy().to_string();
        let second_str = second_path.to_string_lossy().to_string();

        let cache = Mutex::new(DecodedImageCache::new(5));
        let flights = DecodeFlights::default();

        // A culling preview miss decodes the file without inserting it into the editor cache.
        let decoded =
            decode_reusable_pristine(&cache, &flights, &first_path, &settings, None).unwrap();
        assert_eq!(decoded.dimensions(), (4, 3));
        assert!(
            !cache.lock().unwrap().contains(&first_str, &first_fp),
            "culling preview decode must not populate the editor decoded-image cache"
        );

        // When the editor already cached a photo at full precision, culling reuses that exact Arc
        // without changing cache order or inserting another photo's decode.
        let cached_arc = Arc::new(DynamicImage::ImageRgb32F(image::Rgb32FImage::from_pixel(
            4,
            3,
            image::Rgb([0.2, 0.3, 0.4]),
        )));
        cache.lock().unwrap().insert(
            first_str.clone(),
            first_fp.clone(),
            Arc::clone(&cached_arc),
            HashMap::new(),
        );
        let reused =
            decode_reusable_pristine(&cache, &flights, &first_path, &settings, None).unwrap();
        assert!(Arc::ptr_eq(&reused, &cached_arc));
        drop(reused);

        let second_decoded =
            decode_reusable_pristine(&cache, &flights, &second_path, &settings, None).unwrap();
        assert_eq!(second_decoded.dimensions(), (5, 4));
        assert!(!cache.lock().unwrap().contains(&second_str, &second_fp));
        assert!(cache.lock().unwrap().contains(&first_str, &first_fp));

        // The selected decode is available to the editor until the selection changes.
        cache
            .lock()
            .unwrap()
            .set_culling_retain_path(Some(second_str.clone()));
        let retained_decoded =
            decode_reusable_pristine(&cache, &flights, &second_path, &settings, None).unwrap();
        assert_eq!(retained_decoded.dimensions(), (5, 4));
        assert!(cache.lock().unwrap().contains(&second_str, &second_fp));

        cache
            .lock()
            .unwrap()
            .set_culling_retain_path(Some("/other/photo.ARW".into()));
        assert!(!cache.lock().unwrap().contains(&second_str, &second_fp));
        // Editor-owned first_path remains untouched.
        assert!(cache.lock().unwrap().contains(&first_str, &first_fp));
    }
}
