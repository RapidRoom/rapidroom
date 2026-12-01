use crate::app::settings::{AppSettings, load_settings};
use crate::app::state::{AppState, ThumbnailSource};
use crate::decode::as_shot::as_shot;
use crate::decode::formats::{is_raw_file, is_video_file, is_video_project_file, may_have_alpha};
use crate::decode::image_loader;
use crate::library::file_ops::{is_cloud_placeholder, read_file_mapped};
use crate::library::listing::enqueue_metadata;
use crate::library::sidecars::{parse_virtual_path, run_batch_workers};
use crate::masks::generation::MaskDefinition;
use crate::metadata::sidecar::{ImageMetadata, is_image_edited};
use crate::render::adjustment_utils::{effective_baseline_exposure, is_default_adjustments};
use crate::render::geometry::{
    Crop, apply_coarse_rotation, get_geometry_params_from_json, is_geometry_identity,
};
use crate::render::gpu::context::{GpuContext, get_or_init_gpu_context};
use crate::render::gpu::output::process_and_get_dynamic_image;
use crate::render::gpu::processor::RenderRequest;
use crate::render::image_processing::{
    apply_cpu_default_raw_processing, apply_exposure, fitted_size,
};
use crate::render::options::{resolve_render_options, resolve_tonemapper_override};
use crate::render::preview::cached_patched_image;
use crate::render::source::{Frame, RenderSource, SourceTransform};
use crate::render::uniforms::get_all_adjustments_from_json;
use crate::video::engine::transparency::transparent_still;
use anyhow::Result;
use image::codecs::jpeg::JpegEncoder;
use image::{DynamicImage, GenericImageView, Rgb32FImage, Rgba32FImage};
use rayon::prelude::*;
use serde::Serialize;
use std::borrow::Cow;
use std::fs;
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use tauri::{AppHandle, Emitter, Manager};

#[tauri::command]
pub fn cancel_thumbnail_generation(
    state: tauri::State<AppState>,
    app_handle: tauri::AppHandle,
) -> Result<(), String> {
    state
        .thumbnail_cancellation_token
        .store(true, Ordering::SeqCst);

    let mut tracker = state.thumbnail_progress.lock().unwrap();
    tracker.total = 0;
    tracker.completed = 0;
    drop(tracker);

    let _ = app_handle.emit(
        "thumbnail-progress",
        serde_json::json!({ "current": 0, "total": 0 }),
    );
    Ok(())
}

pub fn resolve_thumbnail_cache_dir(app_handle: &AppHandle) -> std::result::Result<PathBuf, String> {
    let cache_dir = app_handle
        .path()
        .app_cache_dir()
        .map_err(|e| e.to_string())?;
    let thumb_cache_dir = cache_dir.join("thumbnails");
    if !thumb_cache_dir.exists() {
        fs::create_dir_all(&thumb_cache_dir).map_err(|e| e.to_string())?;
    }
    Ok(thumb_cache_dir)
}

pub fn emit_thumbnail_cache_setup_error(app_handle: &AppHandle, path: &str, reason: &str) {
    let _ = app_handle.emit(
        "thumbnail-generation-error",
        serde_json::json!({ "path": path, "reason": reason }),
    );
}

fn thumbnail_render_key(settings: &AppSettings, is_raw: bool) -> String {
    let render = resolve_render_options(settings, is_raw);
    format!(
        "RenderOptions {{ tonemapper_override: {:?}, non_raw_tonemapper_override: {:?}, \
         baseline: {:?} }}{:?}",
        render.tonemapper_override,
        render.non_raw_tonemapper_override,
        render.baseline,
        settings.always_decode_raw_thumbnails
    )
}

fn compute_thumbnail_cache_hash(
    path_str: &str,
    adjustments_bytes: &[u8],
    settings: &AppSettings,
) -> Option<String> {
    let (source_path, _) = parse_virtual_path(path_str);
    let render_key = thumbnail_render_key(settings, is_raw_file(&source_path));
    let img_mod_time = thumbnail_mtime(&source_path)?;
    Some(thumbnail_cache_hash(
        path_str,
        img_mod_time,
        adjustments_bytes,
        &render_key,
    ))
}

fn thumbnail_mtime(source_path: &Path) -> Option<u64> {
    Some(
        fs::metadata(source_path)
            .ok()?
            .modified()
            .ok()?
            .duration_since(std::time::UNIX_EPOCH)
            .ok()?
            .as_secs(),
    )
}

fn thumbnail_cache_hash(
    path_str: &str,
    img_mod_time: u64,
    adjustments_bytes: &[u8],
    render_key: &str,
) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(path_str.as_bytes());
    hasher.update(&img_mod_time.to_le_bytes());
    hasher.update(adjustments_bytes);
    hasher.update(render_key.as_bytes());
    if may_have_alpha(parse_virtual_path(path_str).0) {
        hasher.update(CHECKERBOARD_KEY);
    }
    hasher.finalize().to_hex().to_string()
}

fn thumbnail_adjustment_bytes(path_str: &str) -> Vec<u8> {
    let (_, sidecar_path) = parse_virtual_path(path_str);
    let mut metadata = fs::read_to_string(&sidecar_path)
        .ok()
        .and_then(|content| crate::metadata::sidecar::parse_sidecar(&content));
    let mut adjustments_bytes = metadata_adjustments_bytes(&metadata);
    if resolve_unedited_metadata(&mut metadata, path_str) {
        adjustments_bytes = metadata_adjustments_bytes(&metadata);
    }
    adjustments_bytes
}

/// Cached thumbnails are keyed by path, so move them to the new names instead
/// of regenerating every renamed image.
pub(crate) fn migrate_thumbnail_cache(
    thumb_cache_dir: &Path,
    images: &[crate::library::batch_rename::PathChange],
    settings: &AppSettings,
) {
    for change in images {
        let (source_path, _) = parse_virtual_path(&change.to);
        let Some(mtime) = thumbnail_mtime(&source_path) else {
            continue;
        };
        let adjustments = thumbnail_adjustment_bytes(&change.to);
        let render_key = thumbnail_render_key(settings, is_raw_file(&source_path));
        let old_hash = thumbnail_cache_hash(&change.from, mtime, &adjustments, &render_key);
        let new_hash = thumbnail_cache_hash(&change.to, mtime, &adjustments, &render_key);
        for size in ["small", "medium"] {
            let old = thumb_cache_dir.join(format!("{}_{}.jpg", old_hash, size));
            if old.exists() {
                let _ = fs::rename(
                    &old,
                    thumb_cache_dir.join(format!("{}_{}.jpg", new_hash, size)),
                );
            }
        }
    }
}

const CHECKERBOARD_KEY: &[u8] = b"checkerboard";

const CHECKERBOARD_TILES: usize = 32;

const CHECKERBOARD_SHADES: [f32; 2] = [0.6, 0.4];

fn over_checkerboard(image: &DynamicImage) -> DynamicImage {
    let rgba = image.to_rgba32f();
    let (width, height) = rgba.dimensions();
    let row = width.max(1) as usize;
    let tile = (row.max(height as usize) / CHECKERBOARD_TILES).max(1);
    let mut rgb = Rgb32FImage::new(width, height);
    rgb.par_chunks_exact_mut(row * 3)
        .zip(rgba.par_chunks_exact(row * 4))
        .enumerate()
        .for_each(|(y, (out, pixels))| {
            for (x, (out, pixel)) in out
                .as_chunks_mut::<3>()
                .0
                .iter_mut()
                .zip(pixels.as_chunks::<4>().0)
                .enumerate()
            {
                let shade = CHECKERBOARD_SHADES[(x / tile + y / tile) % 2];
                let alpha = pixel[3];
                *out = [0, 1, 2].map(|c| pixel[c] * alpha + shade * (1.0 - alpha));
            }
        });
    DynamicImage::ImageRgb32F(rgb)
}

fn with_alpha(image: &DynamicImage, source_path: &Path, longest: u32) -> Option<Rgba32FImage> {
    let size = fitted_size(image.dimensions(), (longest, longest)).unwrap_or(image.dimensions());
    may_have_alpha(source_path)
        .then(|| transparent_still(image, source_path, size))
        .flatten()
}

fn checkered(image: DynamicImage, source_path: &Path, longest: u32) -> DynamicImage {
    match with_alpha(&image, source_path, longest) {
        Some(rgba) => over_checkerboard(&DynamicImage::ImageRgba32F(rgba)),
        None => image,
    }
}

const THUMBNAIL_SOURCE_CACHE_ENTRIES: usize = 8;

const THUMBNAIL_SOURCE_CACHE_BYTES: usize = 256 << 20;

fn can_use_embedded_preview(
    adjustments: &serde_json::Value,
    settings: &AppSettings,
    file_bytes: &[u8],
    source_path: &Path,
) -> bool {
    if adjustments.is_null() {
        return true;
    }
    if !adjustments.is_object() {
        return false;
    }
    let tm = resolve_tonemapper_override(settings, true);
    if is_image_edited(adjustments, source_path, true, tm)
        || adjustments["lensBlurEnabled"].as_bool().unwrap_or(false)
    {
        return false;
    }
    if adjustments["crop"].is_null() {
        return true;
    }
    let Ok(crop) = serde_json::from_value::<Crop>(adjustments["crop"].clone()) else {
        return false;
    };
    let Some((w, h, _)) = crate::decode::raw_processing::get_raw_dimensions(file_bytes) else {
        return false;
    };
    full_size_crop(&crop, w, h)
}

fn thumbnail_embedded_preview(
    adjustments: &serde_json::Value,
    settings: &AppSettings,
    file_bytes: &[u8],
    path: &str,
) -> Option<DynamicImage> {
    if settings.always_decode_raw_thumbnails.unwrap_or(false)
        || !can_use_embedded_preview(adjustments, settings, file_bytes, Path::new(path))
    {
        return None;
    }
    let resolution = settings.medium_thumbnail_resolution.unwrap_or(1280);
    let preview = image_loader::safe_embedded_preview(file_bytes, path, Some(resolution))?;
    (preview.width().max(preview.height()) >= (resolution as f32 * 0.95) as u32).then_some(preview)
}

fn reserve_thumbnail_decode(
    state: &AppState,
    source_path: &Path,
    file_bytes: &[u8],
    is_raw: bool,
) -> Option<crate::app::memory_budget::MemoryReservation> {
    if rayon::current_thread_index().is_some() {
        return None;
    }
    let pixels = if is_raw {
        crate::app::memory_budget::raw_pixel_count(file_bytes)?
    } else {
        crate::app::memory_budget::image_pixel_count(source_path, false)?
    };
    state
        .memory_budget
        .reserve(pixels * if is_raw { 10 } else { 20 }, None)
}

fn full_size_crop(crop: &Crop, width: u32, height: u32) -> bool {
    let near = |a: f64, b: u32| a.is_finite() && a > 0.0 && (a - b as f64).abs() <= 1.0;
    crop.x.abs() <= 0.1
        && crop.y.abs() <= 0.1
        && ((near(crop.width, width) && near(crop.height, height))
            || (near(crop.width, height) && near(crop.height, width)))
}

pub(crate) fn has_ai_patches(adjustments: &serde_json::Value) -> bool {
    adjustments["aiPatches"]
        .as_array()
        .is_some_and(|patches| !patches.is_empty())
}

pub(crate) fn try_load_embedded_raw_preview(
    source_path: &Path,
    target_res: u32,
) -> Option<DynamicImage> {
    let mmap = read_file_mapped(source_path).ok()?;
    let min_size = (target_res as f32 * 0.95) as u32;
    image_loader::safe_embedded_preview(&mmap, &source_path.to_string_lossy(), Some(target_res))
        .filter(|preview| preview.width().max(preview.height()) >= min_size)
}

#[cfg(test)]
fn thumbnail_proxy_min_dim(
    file_bytes: &[u8],
    target_res: u32,
    crop: Option<&Crop>,
) -> Option<usize> {
    let (full_w, full_h, is_linear) =
        crate::decode::raw_processing::get_raw_dimensions(file_bytes)?;
    if !is_linear {
        return None;
    }
    let full_max_dim = full_w.max(full_h) as f64;
    let needed = match crop {
        Some(c) if c.width > 0.0 && c.height > 0.0 => {
            target_res as f64 * full_max_dim / c.width.max(c.height)
        }
        _ => target_res as f64,
    };
    Some(needed.min(full_max_dim).ceil() as usize)
}

pub fn generate_thumbnail_data(
    path_str: &str,
    gpu_context: Option<&GpuContext>,
    preloaded_image: Option<&DynamicImage>,
    app_handle: &AppHandle,
) -> anyhow::Result<DynamicImage> {
    let metadata = read_thumbnail_metadata(path_str, app_handle);
    let settings = load_settings(app_handle.clone()).unwrap_or_default();
    generate_thumbnail_data_with_metadata(
        path_str,
        gpu_context,
        preloaded_image,
        app_handle,
        metadata.as_ref(),
        &settings,
        None,
    )
}

pub(crate) fn read_thumbnail_metadata(
    path_str: &str,
    app_handle: &AppHandle,
) -> Option<ImageMetadata> {
    let (source_path, sidecar_path) = parse_virtual_path(path_str);
    if is_cloud_placeholder(&sidecar_path) {
        enqueue_metadata(
            app_handle,
            path_str.to_string(),
            source_path.clone(),
            sidecar_path.clone(),
        );
        None
    } else {
        let mut metadata = fs::read_to_string(&sidecar_path)
            .ok()
            .and_then(|content| crate::metadata::sidecar::parse_sidecar(&content));
        resolve_unedited_metadata(&mut metadata, path_str);
        metadata
    }
}

fn metadata_adjustments_bytes(metadata: &Option<ImageMetadata>) -> Vec<u8> {
    metadata
        .as_ref()
        .map(|meta| serde_json::to_vec(&meta.adjustments).unwrap_or_default())
        .unwrap_or_default()
}

fn resolve_unedited_metadata(metadata: &mut Option<ImageMetadata>, path_str: &str) -> bool {
    let (source_path, _) = parse_virtual_path(path_str);
    if !crate::adjustments::develop_defaults::is_customized(&source_path) {
        return false;
    }
    let meta = metadata.get_or_insert_with(ImageMetadata::default);
    if !crate::render::adjustment_utils::is_unedited(&meta.adjustments) {
        return false;
    }
    crate::adjustments::develop_defaults::resolve_in_place(&mut meta.adjustments, &source_path);
    true
}

fn generate_thumbnail_data_with_metadata(
    path_str: &str,
    gpu_context: Option<&GpuContext>,
    preloaded_image: Option<&DynamicImage>,
    app_handle: &AppHandle,
    metadata: Option<&ImageMetadata>,
    settings: &AppSettings,
    before_decode: Option<&dyn Fn()>,
) -> anyhow::Result<DynamicImage> {
    let (source_path, _) = parse_virtual_path(path_str);
    let source_path_str = source_path.to_string_lossy().to_string();
    let is_raw = is_raw_file(&source_path_str);

    let null_adjustments = serde_json::Value::Null;
    let adjustments = metadata.map_or(&null_adjustments, |m| &m.adjustments);
    let cached_patched = preloaded_image
        .and_then(|img| cached_patched_image(&app_handle.state::<AppState>(), img, adjustments));

    let always_decode_raw = settings.always_decode_raw_thumbnails.unwrap_or(false);
    let thumbnail_size = settings.medium_thumbnail_resolution.unwrap_or(1280);

    let untouched = || {
        adjustments.is_null()
            || (crate::adjustments::develop_defaults::keeps_embedded_preview(&source_path)
                && is_default_adjustments(adjustments, &source_path))
    };

    if is_raw
        && preloaded_image.is_none()
        && !always_decode_raw
        && untouched()
        && let Ok(mmap) = read_file_mapped(&source_path)
        && let Some(preview) =
            thumbnail_embedded_preview(adjustments, settings, &mmap, &source_path_str)
    {
        return Ok(preview);
    }

    if let (Some(context), Some(meta)) = (gpu_context, metadata)
        && !meta.adjustments.is_null()
    {
        let state = app_handle.state::<AppState>();

        let base_cache_hash = crate::render::cache_utils::calculate_thumbnail_source_hash(
            path_str,
            &meta.adjustments,
        );

        let crop_data: Option<Crop> = serde_json::from_value(meta.adjustments["crop"].clone()).ok();

        let thumbnail_transform = |base: &ThumbnailSource| {
            let geometry = get_geometry_params_from_json(path_str, &meta.adjustments);
            let warp = (!is_geometry_identity(&geometry)).then_some(geometry);
            let mut transform = SourceTransform {
                warp,
                working_fit: Some((base.processing_dim, base.processing_dim)),
                effects: true,
                ..Default::default()
            };
            let (w, h) = transform.working_size(base.image.dimensions());
            let scale = if base.full_max_dim > 0 {
                w.max(h) as f32 / base.full_max_dim as f32
            } else {
                1.0
            } * base.raw_scale_factor;
            transform.frame = Frame::from_adjustments(&meta.adjustments).scale_crop(scale as f64);
            if meta.adjustments["crop"]["unit"].as_str() == Some("%") {
                let (oriented_w, oriented_h) = if transform.frame.orientation % 2 == 1 {
                    (h, w)
                } else {
                    (w, h)
                };
                transform.frame.crop = crate::render::geometry::crop_in_pixels(
                    &meta.adjustments["crop"],
                    f64::from(oriented_w),
                    f64::from(oriented_h),
                );
            }
            (transform, scale)
        };

        let cached_base: Option<Arc<ThumbnailSource>> = {
            let cache = state.thumbnail_source_cache.lock().unwrap();
            cache
                .get(path_str)
                .filter(|base| {
                    let (_, scale) = thumbnail_transform(base);
                    let sufficient_resolution = crop_data
                        .as_ref()
                        .filter(|c| c.width > 0.0 && c.height > 0.0)
                        .is_none_or(|c| {
                            (c.width as f32 * scale).max(c.height as f32 * scale)
                                >= thumbnail_size as f32 * 0.95
                        });
                    base.hash == base_cache_hash && sufficient_resolution
                })
                .cloned()
        };

        let base = if let Some(base) = cached_base {
            base
        } else {
            let mut raw_scale_factor = 1.0f32;

            let _decode_reservation;
            let composite_image: Cow<DynamicImage> = if let Some(patched) = &cached_patched {
                if let Some(img) = preloaded_image {
                    raw_scale_factor = crate::ai::upscale::scale_between(img, patched);
                }
                Cow::Borrowed(patched)
            } else if let Some(img) = preloaded_image {
                let prepared =
                    image_loader::prepare_base_image(img, &source_path_str, adjustments)?;
                raw_scale_factor = crate::ai::upscale::scale_between(img, &prepared);
                prepared
            } else {
                if let Some(before_decode) = before_decode.filter(|_| !is_video_file(&source_path))
                {
                    before_decode();
                }
                let mmap_guard;
                let vec_guard;

                let file_slice: &[u8] = match read_file_mapped(&source_path) {
                    Ok(mmap) => {
                        mmap_guard = Some(mmap);
                        mmap_guard.as_ref().unwrap()
                    }
                    Err(e) => {
                        log::warn!("Fallback read for {}: {}", source_path_str, e);
                        let bytes = fs::read(&source_path).map_err(|io_err| {
                            anyhow::anyhow!(
                                "Fallback read failed for {}: {}",
                                source_path_str,
                                io_err
                            )
                        })?;
                        vec_guard = Some(bytes);
                        vec_guard.as_ref().unwrap()
                    }
                };

                _decode_reservation =
                    reserve_thumbnail_decode(&state, &source_path, file_slice, is_raw);
                crate::decode::as_shot::as_shot_from_bytes(&source_path_str, file_slice);
                // Saved repair offsets and bitmaps are in native pixels.
                // Composite before the thumbnail resize, without fast RAW shrinking.
                // Mainline rawler has no LinearRaw proxy, so this is a full decode.
                let base = image_loader::load_base_image_from_bytes(
                    file_slice,
                    &source_path_str,
                    !has_ai_patches(adjustments),
                    settings,
                    None,
                )?;
                let prepared =
                    image_loader::prepare_base_image(&base, &source_path_str, adjustments)?;
                let upscale = crate::ai::upscale::scale_between(&base, &prepared);
                let img = prepared.into_owned();

                raw_scale_factor = upscale;
                Cow::Owned(img)
            };

            let full_max_dim = composite_image.width().max(composite_image.height());
            let texture_limit = context.limits.max_texture_dimension_2d;

            let mut processing_dim = thumbnail_size;
            if let Some(c) = &crop_data
                && c.width > 0.0
                && c.height > 0.0
            {
                let crop_max_dim_loaded = c.width.max(c.height) * raw_scale_factor as f64;
                if crop_max_dim_loaded > 0.0 {
                    processing_dim = ((thumbnail_size as f64 * full_max_dim as f64
                        / crop_max_dim_loaded)
                        .round() as u32)
                        .min(full_max_dim);
                }
            }

            let has_geometry =
                !is_geometry_identity(&get_geometry_params_from_json(path_str, &meta.adjustments));
            let processing_dim = processing_dim.min(texture_limit);
            let working_image = match with_alpha(&composite_image, &source_path, processing_dim) {
                Some(rgba) => DynamicImage::ImageRgba32F(rgba),
                None => {
                    let working_dim = if has_geometry {
                        processing_dim.saturating_mul(2).min(full_max_dim)
                    } else {
                        processing_dim
                    }
                    .min(texture_limit);
                    if full_max_dim > working_dim {
                        crate::render::image_processing::downscale_f32_image(
                            &composite_image,
                            working_dim,
                            working_dim,
                        )
                    } else {
                        composite_image.into_owned()
                    }
                }
            };

            let base = Arc::new(ThumbnailSource {
                hash: base_cache_hash,
                image: Arc::new(working_image),
                full_max_dim,
                processing_dim,
                raw_scale_factor,
            });
            let mut cache = state.thumbnail_source_cache.lock().unwrap();
            cache.remove(path_str);
            let bytes = |entry: &ThumbnailSource| entry.image.as_bytes().len();
            let mut total: usize = cache.values().map(|entry| bytes(entry)).sum();
            while !cache.is_empty()
                && (cache.len() >= THUMBNAIL_SOURCE_CACHE_ENTRIES
                    || total + bytes(&base) > THUMBNAIL_SOURCE_CACHE_BYTES)
            {
                let key = cache.keys().next().cloned().unwrap();
                total -= cache.remove(&key).map_or(0, |entry| bytes(&entry));
            }
            cache.insert(path_str.to_string(), Arc::clone(&base));
            base
        };

        let (transform, total_scale) = thumbnail_transform(&base);
        let source_id = {
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            std::hash::Hash::hash(&(path_str, base.hash), &mut hasher);
            std::hash::Hasher::finish(&hasher)
        };
        let source = RenderSource::new(&base.image, source_id, &meta.adjustments, transform);
        let (preview_w, preview_h) = source.size();
        let scaled_crop_offset = source.crop_offset();

        let mask_definitions: Vec<MaskDefinition> =
            crate::masks::generation::parse_mask_definitions(&meta.adjustments);

        let mask_bitmaps = crate::masks::generation::get_cached_or_generate_masks(
            &state,
            path_str,
            &mask_definitions,
            preview_w,
            preview_h,
            total_scale,
            scaled_crop_offset,
            &meta.adjustments,
        )
        .bitmaps;

        let gpu_adjustments = get_all_adjustments_from_json(
            &meta.adjustments,
            is_raw,
            as_shot(&source_path_str),
            resolve_render_options(settings, is_raw),
        );
        let lut_path = meta.adjustments["lutPath"].as_str();
        let lut = lut_path
            .and_then(|p| crate::adjustments::lut_processing::get_or_load_lut(&state, p).ok());

        let processed_image = process_and_get_dynamic_image(
            context,
            &state,
            &source,
            RenderRequest {
                adjustments: gpu_adjustments,
                mask_bitmaps: &mask_bitmaps,
                mask_cache_key: None,
                lut,
                roi: None,
                hsl_probe: false,
                motion_blur: crate::effects::motion_blur::MotionBlurs::new(
                    path_str,
                    &meta.adjustments,
                    (preview_w, preview_h),
                    scaled_crop_offset,
                    {
                        let (w, h) = source.transform.working_size(base.image.dimensions());
                        w.max(h) as f32
                    },
                ),
            },
            "generate_thumbnail_data",
        );
        let transparent = base.image.color().has_alpha();
        return processed_image
            .map(|image| {
                if transparent {
                    over_checkerboard(&image)
                } else {
                    image
                }
            })
            .map_err(|e| anyhow::anyhow!(e));
    }

    let _decode_reservation;
    let final_image: Cow<DynamicImage> = if let Some(patched) = &cached_patched {
        Cow::Borrowed(patched)
    } else if let Some(img) = preloaded_image {
        image_loader::prepare_base_image(img, &source_path_str, adjustments)?
    } else {
        let is_video = is_video_file(&source_path);
        let display_only = adjustments.is_null()
            && resolve_render_options(settings, is_raw).tonemapper_override != Some(1);
        if is_video && display_only {
            return crate::video::thumbnail_frame(&source_path, thumbnail_size)
                .map_err(|e| anyhow::anyhow!(e));
        }
        if let Some(before_decode) = before_decode.filter(|_| !is_video) {
            before_decode();
        }
        let mmap_guard;
        let vec_guard;
        let file_slice: &[u8] = match read_file_mapped(&source_path) {
            Ok(mmap) => {
                mmap_guard = mmap;
                &mmap_guard
            }
            Err(e) => {
                log::warn!("Fallback read for {}: {}", source_path_str, e);
                vec_guard = fs::read(&source_path)?;
                &vec_guard
            }
        };
        _decode_reservation = reserve_thumbnail_decode(
            &app_handle.state::<AppState>(),
            &source_path,
            file_slice,
            is_raw,
        );
        if adjustments.is_null() {
            crate::decode::as_shot::as_shot_from_bytes(&source_path_str, file_slice);
        }
        if !is_raw && display_only {
            return image_loader::load_display_image(file_slice, &source_path_str)
                .map(|image| checkered(image, &source_path, thumbnail_size));
        }
        Cow::Owned(
            image_loader::load_and_composite(
                file_slice,
                &source_path_str,
                adjustments,
                !has_ai_patches(adjustments),
                settings,
                None,
            )?
            .0,
        )
    };

    let mut owned_image = final_image.into_owned();
    if adjustments.is_null() {
        owned_image = render_unedited(owned_image, &source_path_str, settings, is_raw);
    }
    crate::render::image_processing::apply_working_display_to_srgb(&mut owned_image, is_raw);
    let owned_image = checkered(owned_image, &source_path, thumbnail_size);

    let fallback_orientation_steps = adjustments["orientationSteps"].as_u64().unwrap_or(0) as u8;
    Ok(apply_coarse_rotation(Cow::Owned(owned_image), fallback_orientation_steps).into_owned())
}

pub(crate) fn render_unedited(
    image: DynamicImage,
    source_path: &str,
    settings: &AppSettings,
    is_raw: bool,
) -> DynamicImage {
    let render = resolve_render_options(settings, is_raw);
    let mut image = apply_exposure(
        image,
        effective_baseline_exposure(
            &serde_json::Value::Null,
            as_shot(source_path),
            render.baseline,
        ),
    );
    if render.tonemapper_override == Some(1) {
        if !is_raw {
            image = crate::render::image_processing::apply_srgb_to_linear(image);
        }
        crate::render::image_processing::apply_cpu_agx_tonemap(&mut image);
    } else if is_raw {
        apply_cpu_default_raw_processing(&mut image);
    } else {
        crate::decode::hdr_source::roll_off_encoded(&mut image, as_shot(source_path).source_peak);
    }
    image
}

fn encode_thumbnail(image: &DynamicImage, target_width: u32) -> Result<Vec<u8>> {
    let downscaled = crate::render::image_processing::downscale_f32_image_if_needed(
        image,
        target_width,
        target_width,
    );
    let thumbnail = downscaled.as_ref().unwrap_or(image);
    let mut buf = Cursor::new(Vec::new());
    let mut encoder = JpegEncoder::new_with_quality(&mut buf, 75);
    match thumbnail.as_rgb8() {
        Some(rgb) => encoder.encode_image(rgb)?,
        None => encoder.encode_image(&thumbnail.to_rgb8())?,
    }
    Ok(buf.into_inner())
}

fn generate_project_thumbnail(
    path_str: &str,
    thumb_cache_dir: &Path,
    gpu_context: Option<&GpuContext>,
    force_regenerate: bool,
    app_handle: &AppHandle,
    settings: &AppSettings,
) -> Option<(String, String, u8, bool)> {
    let cover = crate::video::project_files::project_cover(Path::new(path_str))
        .filter(|cover| !is_video_project_file(cover))?;
    let cover_hash = get_cache_key_hash(&cover, settings)?;
    let cache_hash = compute_thumbnail_cache_hash(path_str, cover_hash.as_bytes(), settings)?;
    let small_path = thumb_cache_dir.join(format!("{}_small.jpg", cache_hash));
    let medium_path = thumb_cache_dir.join(format!("{}_medium.jpg", cache_hash));

    if !force_regenerate && small_path.exists() && medium_path.exists() {
        crate::app::storage::mark_used(&small_path);
    } else {
        let (cover_small, cover_medium, _, _) = generate_single_thumbnail_and_cache(
            &cover,
            thumb_cache_dir,
            gpu_context,
            None,
            false,
            app_handle,
            settings,
        )?;
        let written =
            fs::copy(cover_small, &small_path).ok()? + fs::copy(cover_medium, &medium_path).ok()?;
        crate::app::storage::record_thumbnail_write(written);
    }
    Some((
        small_path.to_string_lossy().into_owned(),
        medium_path.to_string_lossy().into_owned(),
        0,
        false,
    ))
}

#[allow(clippy::too_many_arguments)]
pub fn generate_single_thumbnail_and_cache(
    path_str: &str,
    thumb_cache_dir: &Path,
    gpu_context: Option<&GpuContext>,
    preloaded_image: Option<&DynamicImage>,
    force_regenerate: bool,
    app_handle: &AppHandle,
    settings: &AppSettings,
) -> Option<(String, String, u8, bool)> {
    generate_single_thumbnail_and_cache_with(
        path_str,
        thumb_cache_dir,
        gpu_context,
        preloaded_image,
        force_regenerate,
        app_handle,
        settings,
        |_| {},
        None,
    )
}

#[allow(clippy::too_many_arguments)]
fn generate_single_thumbnail_and_cache_with(
    path_str: &str,
    thumb_cache_dir: &Path,
    gpu_context: Option<&GpuContext>,
    preloaded_image: Option<&DynamicImage>,
    force_regenerate: bool,
    app_handle: &AppHandle,
    settings: &AppSettings,
    before_generate: impl FnOnce(bool),
    before_decode: Option<&dyn Fn()>,
) -> Option<(String, String, u8, bool)> {
    if is_video_project_file(path_str) {
        return generate_project_thumbnail(
            path_str,
            thumb_cache_dir,
            gpu_context,
            force_regenerate,
            app_handle,
            settings,
        );
    }

    let (source_path, sidecar_path) = parse_virtual_path(path_str);
    let sidecar_is_placeholder = is_cloud_placeholder(&sidecar_path);

    let mut metadata: Option<ImageMetadata> = None;
    let (rating, is_edited, mut adjustments_bytes) = if sidecar_is_placeholder {
        enqueue_metadata(
            app_handle,
            path_str.to_string(),
            source_path.clone(),
            sidecar_path.clone(),
        );
        (0, false, Vec::new())
    } else if let Some(meta) = fs::read_to_string(&sidecar_path)
        .ok()
        .and_then(|content| crate::metadata::sidecar::parse_sidecar(&content))
    {
        let is_raw = crate::decode::formats::is_raw_file(path_str);
        let tm = resolve_tonemapper_override(settings, is_raw);
        let info = (
            crate::metadata::exif_processing::resolve_rating(&source_path, &meta),
            is_image_edited(&meta.adjustments, &source_path, is_raw, tm),
            serde_json::to_vec(&meta.adjustments).unwrap_or_default(),
        );
        metadata = Some(meta);
        info
    } else {
        (
            crate::metadata::exif_processing::resolve_rating(
                &source_path,
                &ImageMetadata::default(),
            ),
            false,
            Vec::new(),
        )
    };

    if !sidecar_is_placeholder && resolve_unedited_metadata(&mut metadata, path_str) {
        adjustments_bytes = metadata_adjustments_bytes(&metadata);
    }

    if let Some(remote) =
        crate::integrations::immich::placeholder_thumbnail(app_handle, path_str, thumb_cache_dir)
    {
        return remote.map(|(small, medium)| (small, medium, rating, is_edited));
    }

    let cache_hash = compute_thumbnail_cache_hash(path_str, &adjustments_bytes, settings)?;

    let small_path = thumb_cache_dir.join(format!("{}_small.jpg", cache_hash));
    let medium_path = thumb_cache_dir.join(format!("{}_medium.jpg", cache_hash));

    if !force_regenerate && small_path.exists() && medium_path.exists() {
        crate::app::storage::mark_used(&small_path);
        return Some((
            small_path.to_string_lossy().into_owned(),
            medium_path.to_string_lossy().into_owned(),
            rating,
            is_edited,
        ));
    }

    if is_cloud_placeholder(&source_path) {
        return None;
    }

    before_generate(is_edited);

    let target_width_small = settings.small_thumbnail_resolution.unwrap_or(480);
    let target_width_medium = settings.medium_thumbnail_resolution.unwrap_or(1280);

    let current_settings = load_settings(app_handle.clone()).unwrap_or_default();
    let thumb_result = generate_thumbnail_data_with_metadata(
        path_str,
        gpu_context,
        preloaded_image,
        app_handle,
        metadata.as_ref(),
        &current_settings,
        before_decode,
    );

    if let Ok(thumb_image) = thumb_result
        && let (Ok(small_data), Ok(medium_data)) = (
            encode_thumbnail(&thumb_image, target_width_small),
            encode_thumbnail(&thumb_image, target_width_medium),
        )
    {
        let _ = fs::write(&small_path, &small_data);
        let _ = fs::write(&medium_path, &medium_data);
        crate::app::storage::record_thumbnail_write((small_data.len() + medium_data.len()) as u64);
        return Some((
            small_path.to_string_lossy().into_owned(),
            medium_path.to_string_lossy().into_owned(),
            rating,
            is_edited,
        ));
    }
    None
}

const RAW_HEADER_PREFETCH_BYTES: u64 = 8 * 1024 * 1024;

fn prefetch_source_file(path_str: &str, is_edited: bool, always_decode_raw: bool) {
    let (source_path, _) = parse_virtual_path(path_str);
    let Ok(mut file) = std::fs::File::open(&source_path) else {
        return;
    };
    let source_path_str = source_path.to_string_lossy().into_owned();
    if is_raw_file(&source_path_str) {
        let mut head = Vec::new();
        if (&mut file)
            .take(RAW_HEADER_PREFETCH_BYTES)
            .read_to_end(&mut head)
            .is_err()
        {
            return;
        }
        if !is_edited && !always_decode_raw {
            return;
        }
        let is_dng = source_path_str.to_lowercase().ends_with(".dng");
        let is_linear_dng = is_dng
            && crate::decode::raw_processing::get_raw_dimensions(&head)
                .is_some_and(|(_, _, is_linear)| is_linear);
        if is_linear_dng && !always_decode_raw {
            return;
        }
    }
    let _ = std::io::copy(&mut file, &mut std::io::sink());
}

pub fn start_thumbnail_workers(app_handle: tauri::AppHandle) {
    let state = app_handle.state::<AppState>();
    let manager = state.thumbnail_manager.clone();
    let settings = load_settings(app_handle.clone()).unwrap_or_default();
    let thread_count = settings.thumbnail_worker_threads.unwrap_or(4).clamp(1, 16);

    for worker in 0..thread_count {
        let app_clone = app_handle.clone();
        let manager_clone = manager.clone();

        std::thread::spawn(move || {
            loop {
                let path_to_process: String = {
                    let mut queue = manager_clone.queue.lock().unwrap();
                    while queue.is_empty() {
                        queue = manager_clone.cvar.wait(queue).unwrap();
                    }
                    let path = queue.pop_back().unwrap();

                    let mut processing = manager_clone.processing_now.lock().unwrap();
                    if processing.contains(&path) {
                        let state = app_clone.state::<AppState>();
                        increment_thumbnail_progress(&state, &app_clone);
                        continue;
                    }
                    processing.insert(path.clone());
                    path
                };
                if worker > 0 {
                    crate::video::wait_while_busy();
                }

                let state = app_clone.state::<AppState>();
                let gpu_context = get_or_init_gpu_context(&state, &app_clone).ok();

                let current_settings = load_settings(app_clone.clone()).unwrap_or_default();

                if let Ok(cache_dir) = resolve_thumbnail_cache_dir(&app_clone) {
                    let always_decode_raw = current_settings
                        .always_decode_raw_thumbnails
                        .unwrap_or(false);
                    let result = generate_single_thumbnail_and_cache_with(
                        &path_to_process,
                        &cache_dir,
                        gpu_context.as_ref(),
                        None,
                        false,
                        &app_clone,
                        &current_settings,
                        |is_edited| {
                            if manager_clone.rotational_disk.load(Ordering::Relaxed) {
                                let _io_permit = manager_clone.io_gate.lock().unwrap();
                                prefetch_source_file(
                                    &path_to_process,
                                    is_edited,
                                    always_decode_raw,
                                );
                            }
                        },
                        None,
                    );

                    if let Some((small_path, medium_path, rating, is_edited)) = result {
                        emit_thumbnail_generated(
                            &app_clone,
                            &path_to_process,
                            &small_path,
                            &medium_path,
                            rating,
                            is_edited,
                        );
                    }
                    increment_thumbnail_progress(&state, &app_clone);
                }
                manager_clone
                    .processing_now
                    .lock()
                    .unwrap()
                    .remove(&path_to_process);
            }
        });
    }
}

const MAX_QUEUED_THUMBNAILS: usize = 500;

#[tauri::command]
pub fn update_thumbnail_queue(
    paths: Vec<String>,
    app_handle: tauri::AppHandle,
) -> Result<(), String> {
    let state = app_handle.state::<AppState>();

    let mut queue = state.thumbnail_manager.queue.lock().unwrap();

    if paths.is_empty() {
        queue.clear();
        let mut tracker = state.thumbnail_progress.lock().unwrap();
        tracker.total = 0;
        tracker.completed = 0;
        drop(tracker);

        let _ = app_handle.emit(
            "thumbnail-progress",
            serde_json::json!({ "current": 0, "total": 0 }),
        );
        state.thumbnail_manager.cvar.notify_all();
        return Ok(());
    }

    let mut unique_paths = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for path in paths {
        if seen.insert(path.clone()) {
            unique_paths.push(path);
        }
    }

    queue.retain(|p| !seen.contains(p));

    unique_paths.truncate(MAX_QUEUED_THUMBNAILS);
    while queue.len() + unique_paths.len() > MAX_QUEUED_THUMBNAILS && queue.pop_front().is_some() {}

    if state
        .thumbnail_manager
        .rotational_disk
        .load(Ordering::Relaxed)
    {
        unique_paths.sort();
        for path in unique_paths.into_iter().rev() {
            queue.push_back(path);
        }
    } else {
        for path in unique_paths {
            queue.push_back(path);
        }
    }

    let queue_len = queue.len();
    drop(queue);

    let mut tracker = state.thumbnail_progress.lock().unwrap();
    tracker.total = tracker.completed + queue_len;

    let current = tracker.completed;
    let total = tracker.total;
    drop(tracker);

    let _ = app_handle.emit(
        "thumbnail-progress",
        serde_json::json!({ "current": current, "total": total }),
    );

    state.thumbnail_manager.cvar.notify_all();
    Ok(())
}

pub fn add_to_thumbnail_queue(state: &AppState, count: usize, app_handle: &AppHandle) {
    let mut tracker = state.thumbnail_progress.lock().unwrap();
    tracker.total += count;
    let current = tracker.completed;
    let total = tracker.total;
    drop(tracker);

    let _ = app_handle.emit(
        "thumbnail-progress",
        serde_json::json!({ "current": current, "total": total }),
    );
}

pub fn increment_thumbnail_progress(state: &AppState, app_handle: &AppHandle) {
    let mut tracker = state.thumbnail_progress.lock().unwrap();
    tracker.completed += 1;
    let current = tracker.completed;
    let total = tracker.total;

    if current >= total {
        tracker.total = 0;
        tracker.completed = 0;
        drop(tracker);

        let _ = app_handle.emit(
            "thumbnail-progress",
            serde_json::json!({ "current": 0, "total": 0 }),
        );
        let _ = app_handle.emit("thumbnail-generation-complete", true);
    } else {
        drop(tracker);
        let _ = app_handle.emit(
            "thumbnail-progress",
            serde_json::json!({ "current": current, "total": total }),
        );
    }
}

pub fn emit_thumbnail_generated(
    app_handle: &AppHandle,
    path: &str,
    small_thumbnail_path: &str,
    medium_thumbnail_path: &str,
    rating: u8,
    is_edited: bool,
) {
    let _ = app_handle.emit(
        "thumbnail-generated",
        serde_json::json!({
            "path": path,
            "thumbnailPath": small_thumbnail_path,
            "previewPath": medium_thumbnail_path,
            "rating": rating,
            "is_edited": is_edited
        }),
    );
}

#[derive(Serialize)]
pub struct ThumbnailCacheUsage {
    bytes: u64,
    files: u64,
}

#[tauri::command]
pub async fn get_thumbnail_cache_usage(
    app_handle: AppHandle,
) -> Result<ThumbnailCacheUsage, String> {
    let directory = app_handle
        .path()
        .app_cache_dir()
        .map_err(|error| error.to_string())?
        .join("thumbnails");
    tauri::async_runtime::spawn_blocking(move || {
        let mut usage = ThumbnailCacheUsage { bytes: 0, files: 0 };
        let entries = match fs::read_dir(directory) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(usage),
            Err(error) => return Err(error.to_string()),
        };
        for entry in entries {
            let entry = entry.map_err(|error| error.to_string())?;
            let metadata = match fs::symlink_metadata(entry.path()) {
                Ok(metadata) => metadata,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error.to_string()),
            };
            if metadata.is_file() {
                usage.bytes = usage.bytes.saturating_add(metadata.len());
                usage.files += 1;
            }
        }
        Ok(usage)
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
pub fn clear_thumbnail_cache(app_handle: AppHandle) -> Result<(), String> {
    let cache_dir = app_handle
        .path()
        .app_cache_dir()
        .map_err(|e| e.to_string())?;
    let thumb_cache_dir = cache_dir.join("thumbnails");

    if thumb_cache_dir.exists() {
        fs::remove_dir_all(&thumb_cache_dir)
            .map_err(|e| format!("Failed to remove thumbnail cache: {}", e))?;
    }

    fs::create_dir_all(&thumb_cache_dir)
        .map_err(|e| format!("Failed to recreate thumbnail cache directory: {}", e))?;
    crate::app::storage::reset_thumbnail_estimate();

    Ok(())
}

pub fn get_cache_key_hash(path_str: &str, settings: &AppSettings) -> Option<String> {
    compute_thumbnail_cache_hash(path_str, &thumbnail_adjustment_bytes(path_str), settings)
}

pub fn get_cached_or_generate_thumbnail_image(
    path_str: &str,
    app_handle: &AppHandle,
    gpu_context: Option<&GpuContext>,
) -> Result<DynamicImage> {
    let thumb_cache_dir =
        resolve_thumbnail_cache_dir(app_handle).map_err(|e| anyhow::anyhow!(e))?;
    let settings = load_settings(app_handle.clone()).unwrap_or_default();
    let target_width_small = settings.small_thumbnail_resolution.unwrap_or(480);
    let target_width_medium = settings.medium_thumbnail_resolution.unwrap_or(1280);

    if let Some(cache_hash) = get_cache_key_hash(path_str, &settings) {
        let cache_path = thumb_cache_dir.join(format!("{}_medium.jpg", cache_hash));

        if cache_path.exists() {
            if let Ok(image) = image::open(&cache_path) {
                crate::app::storage::mark_used(&cache_path);
                return Ok(image);
            }
            eprintln!(
                "Could not open cached thumbnail, regenerating: {:?}",
                cache_path
            );
        }

        let thumb_image = generate_thumbnail_data(path_str, gpu_context, None, app_handle)?;
        if let (Ok(small_data), Ok(medium_data)) = (
            encode_thumbnail(&thumb_image, target_width_small),
            encode_thumbnail(&thumb_image, target_width_medium),
        ) {
            let _ = fs::write(
                thumb_cache_dir.join(format!("{}_small.jpg", cache_hash)),
                &small_data,
            );
            let _ = fs::write(
                thumb_cache_dir.join(format!("{}_medium.jpg", cache_hash)),
                &medium_data,
            );
            crate::app::storage::record_thumbnail_write(
                (small_data.len() + medium_data.len()) as u64,
            );
        }

        Ok(thumb_image)
    } else {
        generate_thumbnail_data(path_str, gpu_context, None, app_handle)
    }
}

pub(crate) fn stream_thumbnail_regeneration(
    app_handle: &AppHandle,
    settings: &AppSettings,
) -> std::sync::mpsc::Sender<String> {
    let (sender, receiver) = std::sync::mpsc::channel();
    let app_handle = app_handle.clone();
    let settings = settings.clone();
    tauri::async_runtime::spawn_blocking(move || {
        regenerate_thumbnails(receiver.into_iter(), &app_handle, &settings, true);
    });
    sender
}

pub(crate) fn regenerate_thumbnails(
    paths: impl Iterator<Item = String> + Send,
    app_handle: &AppHandle,
    settings: &AppSettings,
    force_regenerate: bool,
) {
    let state = app_handle.state::<AppState>();
    let thumb_cache_dir = match resolve_thumbnail_cache_dir(app_handle) {
        Ok(dir) => dir,
        Err(e) => {
            log::warn!("Unable to initialize thumbnail cache directory: {}", e);
            for path in paths {
                emit_thumbnail_cache_setup_error(app_handle, &path, &e);
                increment_thumbnail_progress(&state, app_handle);
            }
            return;
        }
    };

    let gpu_context = get_or_init_gpu_context(&state, app_handle).ok();

    run_batch_workers(paths, |path| {
        let path_str = path.as_str();
        let result = generate_single_thumbnail_and_cache(
            path_str,
            &thumb_cache_dir,
            gpu_context.as_ref(),
            None,
            force_regenerate,
            app_handle,
            settings,
        );

        if let Some((small_path, medium_path, rating, is_edited)) = result {
            emit_thumbnail_generated(
                app_handle,
                path_str,
                &small_path,
                &medium_path,
                rating,
                is_edited,
            );
        }

        increment_thumbnail_progress(&state, app_handle);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires RAPIDROOM_THUMBNAIL_QA_INPUT pointing to a local sample"]
    fn real_raw_thumbnail_probe() {
        let path = std::env::var("RAPIDROOM_THUMBNAIL_QA_INPUT").unwrap();
        let io_read_bytes = || {
            fs::read_to_string("/proc/self/io").ok().and_then(|s| {
                s.lines().find_map(|line| {
                    line.strip_prefix("read_bytes: ")
                        .and_then(|v| v.parse::<u64>().ok())
                })
            })
        };
        let io_before = io_read_bytes();
        let _file = fs::File::open(&path).unwrap();
        #[cfg(target_os = "linux")]
        if std::env::var("RAPIDROOM_THUMBNAIL_QA_COLD").as_deref() == Ok("1") {
            use std::os::fd::AsRawFd;
            // Only evict this read-only sample's clean pages, never the system cache.
            assert_eq!(
                unsafe { libc::posix_fadvise(_file.as_raw_fd(), 0, 0, libc::POSIX_FADV_DONTNEED) },
                0
            );
        }
        let mmap = read_file_mapped(Path::new(&path)).unwrap();
        let settings = AppSettings::default();
        let input_dimensions = crate::decode::raw_processing::get_raw_dimensions(&mmap).unwrap();
        let start = std::time::Instant::now();
        let preview = thumbnail_embedded_preview(&serde_json::Value::Null, &settings, &mmap, &path);
        let seconds = start.elapsed().as_secs_f64();
        let dimensions = preview.as_ref().map(|p| (p.width(), p.height()));
        let defaults = thumbnail_embedded_preview(&serde_json::json!({}), &settings, &mmap, &path);
        assert_eq!(
            dimensions,
            defaults.as_ref().map(|p| (p.width(), p.height()))
        );
        assert!(
            thumbnail_embedded_preview(
                &serde_json::json!({"exposure": 0.5}),
                &settings,
                &mmap,
                &path
            )
            .is_none()
        );
        assert!(
            thumbnail_embedded_preview(
                &serde_json::json!({"aiPatches": [{}]}),
                &settings,
                &mmap,
                &path
            )
            .is_none()
        );
        let mut force_raw = settings.clone();
        force_raw.always_decode_raw_thumbnails = Some(true);
        assert!(
            thumbnail_embedded_preview(&serde_json::Value::Null, &force_raw, &mmap, &path)
                .is_none()
        );
        let fraction = std::env::var("RAPIDROOM_THUMBNAIL_QA_CROP_FRACTION")
            .ok()
            .map(|v| v.parse::<f64>().unwrap())
            .unwrap_or(1.0);
        assert!(fraction > 0.0 && fraction <= 1.0);
        let crop = Crop {
            x: 0.0,
            y: 0.0,
            width: f64::from(input_dimensions.0) * fraction,
            height: f64::from(input_dimensions.1) * fraction,
        };
        let proxy_min = thumbnail_proxy_min_dim(&mmap, 1280, Some(&crop));
        let proxy = if input_dimensions.2 && proxy_min.is_some() {
            let image =
                crate::decode::raw_processing::develop_raw_image(&mmap, true, 0.0, 0.0, true, None)
                    .unwrap()
                    .0;
            assert!(image.to_rgb32f().as_raw().iter().all(|v| v.is_finite()));
            let scale = crate::decode::raw_processing::get_fast_demosaic_scale_factor(
                &mmap,
                image.width(),
                image.height(),
            );
            let ratio = image.width().max(image.height()) as f32
                / input_dimensions.0.max(input_dimensions.1) as f32;
            assert!((scale - if ratio > 0.97 { 1.0 } else { ratio }).abs() < 1e-5);
            Some((image.width(), image.height()))
        } else {
            None
        };
        println!(
            "THUMBNAIL_QA {}",
            serde_json::json!({"input": input_dimensions, "preview": dimensions, "preview_seconds": seconds, "physical_read_bytes": io_read_bytes().zip(io_before).map(|(a,b)| a.saturating_sub(b)), "proxy_min_dim": proxy_min, "crop_fraction": fraction, "proxy": proxy})
        );
    }

    #[test]
    fn embedded_preview_keeps_defaults_and_rejects_user_edits() {
        let settings = AppSettings::default();
        for value in [
            serde_json::Value::Null,
            serde_json::json!({}),
            serde_json::json!({"exposure": 0.0}),
        ] {
            assert!(can_use_embedded_preview(
                &value,
                &settings,
                b"",
                Path::new("photo.ARW")
            ));
        }
        for value in [
            serde_json::json!({"exposure": 0.5}),
            serde_json::json!({"lensBlurEnabled": true}),
            serde_json::json!({"aiPatches": [{}]}),
            serde_json::json!({"masks": [{}]}),
            serde_json::json!({"orientationSteps": 1}),
            serde_json::json!({"rotation": 0.5}),
            serde_json::json!({"crop": {}}),
            serde_json::json!(7),
        ] {
            assert!(
                !can_use_embedded_preview(&value, &settings, b"", Path::new("photo.ARW")),
                "{value}"
            );
        }
    }

    #[test]
    fn a_small_real_crop_is_not_discarded_as_a_full_size_crop() {
        let full = Crop {
            x: 0.0,
            y: 0.0,
            width: 7008.0,
            height: 4672.0,
        };
        assert!(full_size_crop(&full, 7008, 4672));
        assert!(full_size_crop(&full, 4672, 7008));
        assert!(full_size_crop(
            &Crop {
                width: 7007.5,
                ..full
            },
            7008,
            4672
        ));
        for crop in [
            Crop {
                width: 7006.0,
                ..full
            },
            Crop { x: 1.0, ..full },
            Crop {
                height: 4640.0,
                ..full
            },
            Crop {
                width: f64::NAN,
                ..full
            },
            Crop {
                width: -7008.0,
                ..full
            },
        ] {
            assert!(!full_size_crop(&crop, 7008, 4672));
        }
    }
}

#[cfg(test)]
mod rename_cache_tests {
    use super::*;
    use crate::library::batch_rename::PathChange;

    #[test]
    fn renamed_thumbnails_are_found_under_the_new_path() {
        let settings = AppSettings::default();
        let dir = tempfile::tempdir().unwrap();
        let photos = dir.path().join("photos");
        let cache = dir.path().join("thumbs");
        fs::create_dir_all(&photos).unwrap();
        fs::create_dir_all(&cache).unwrap();
        let old = photos.join("IMG_1.jpg");
        fs::write(&old, "jpg").unwrap();
        fs::write(
            photos.join("IMG_1.jpg.abc123.rrdata"),
            r#"{"version":1,"rating":0,"adjustments":{"exposure":1.0}}"#,
        )
        .unwrap();
        let old_paths = [
            old.to_string_lossy().into_owned(),
            format!("{}?vc=abc123", old.to_string_lossy()),
        ];
        for path in &old_paths {
            let hash = get_cache_key_hash(path, &settings).unwrap();
            fs::write(cache.join(format!("{}_small.jpg", hash)), path).unwrap();
            fs::write(cache.join(format!("{}_medium.jpg", hash)), path).unwrap();
        }

        let new = photos.join("trip_1.jpg");
        fs::rename(&old, &new).unwrap();
        fs::rename(
            photos.join("IMG_1.jpg.abc123.rrdata"),
            photos.join("trip_1.jpg.abc123.rrdata"),
        )
        .unwrap();
        let new_paths = [
            new.to_string_lossy().into_owned(),
            format!("{}?vc=abc123", new.to_string_lossy()),
        ];
        let changes: Vec<PathChange> = old_paths
            .iter()
            .zip(&new_paths)
            .map(|(from, to)| PathChange {
                from: from.clone(),
                to: to.clone(),
            })
            .collect();
        migrate_thumbnail_cache(&cache, &changes, &settings);

        for (old_path, new_path) in old_paths.iter().zip(&new_paths) {
            let hash = get_cache_key_hash(new_path, &settings).unwrap();
            for size in ["small", "medium"] {
                let cached = cache.join(format!("{}_{}.jpg", hash, size));
                assert_eq!(fs::read_to_string(cached).unwrap(), *old_path);
            }
        }
    }
}
