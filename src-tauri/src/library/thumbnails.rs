use crate::app::settings::{AppSettings, load_settings};
use crate::app::state::{AppState, ThumbnailSource};
use crate::decode::as_shot::as_shot;
use crate::decode::formats::{is_raw_file, is_video_file, is_video_project_file, may_have_alpha};
use crate::decode::image_loader;
use crate::library::file_ops::{is_cloud_placeholder, read_file_mapped, read_source_bytes};
use crate::library::listing::enqueue_metadata;
use crate::library::sidecars::{parse_virtual_path, run_batch_workers};
use crate::masks::generation::MaskDefinition;
use crate::metadata::sidecar::ImageMetadata;
use crate::render::adjustment_utils::{effective_baseline_exposure, is_default_adjustments};
use crate::render::cache_utils::ThumbnailSourceFingerprint;
use crate::render::geometry::{
    Crop, apply_coarse_rotation, get_geometry_params_from_json, is_geometry_identity,
};
use crate::render::gpu::context::{GpuContext, get_or_init_gpu_context};
use crate::render::gpu::output::process_and_get_dynamic_image_oneshot;
use crate::render::gpu::processor::RenderRequest;
use crate::render::image_processing::{
    apply_cpu_default_raw_processing, apply_exposure, fitted_size,
};
use crate::render::options::resolve_render_options;
use crate::render::preview::cached_base_image;
use crate::render::source::{Frame, RenderSource, SourceTransform};
use crate::render::uniforms::get_all_adjustments_from_json;
use crate::video::engine::transparency::transparent_still;
use anyhow::Result;
use image::codecs::jpeg::JpegEncoder;
use image::{DynamicImage, GenericImageView, Rgb32FImage, Rgba32FImage};
use rayon::prelude::*;
use std::borrow::Cow;
use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use tauri::{AppHandle, Emitter, Manager};

use crate::library::rapidroom_thumbnails;

pub(crate) use rapidroom_thumbnails::generate_single_thumbnail_and_cache;
pub(crate) use rapidroom_thumbnails::{
    cached_thumbnail, invalidate_renamed_thumbnails, stream_thumbnail_regeneration,
    write_thumbnail_pair,
};

#[tauri::command]
pub async fn get_thumbnail_cache_usage(
    app_handle: AppHandle,
) -> std::result::Result<rapidroom_thumbnails::ThumbnailCacheUsage, String> {
    rapidroom_thumbnails::get_thumbnail_cache_usage(app_handle).await
}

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

/// Settings that change a thumbnail's size or the decode it comes from. Only values that differ from the
/// defaults are named, so the key (and every thumbnail already cached) stays as it is until one is changed.
fn thumbnail_setting_overrides(settings: &AppSettings) -> String {
    static DEFAULTS: std::sync::LazyLock<AppSettings> =
        std::sync::LazyLock::new(AppSettings::default);
    let defaults = &*DEFAULTS;
    let mut overrides = String::new();
    macro_rules! differs {
        ($field:ident) => {
            // A setting that was never written (`None`) behaves as the default, so it must not change the key.
            if settings.$field.or(defaults.$field) != defaults.$field {
                overrides.push_str(&format!("{}:{:?};", stringify!($field), settings.$field));
            }
        };
    }
    differs!(small_thumbnail_resolution);
    differs!(medium_thumbnail_resolution);
    differs!(raw_highlight_compression);
    differs!(raw_preprocessing_color_nr);
    differs!(capture_sharpening);
    differs!(apply_preprocessing_to_non_raws);
    differs!(use_apple_raw9);
    differs!(remove_hot_pixels);
    overrides
}

pub(crate) fn thumbnail_render_key(settings: &AppSettings, is_raw: bool) -> String {
    let render = resolve_render_options(settings, is_raw);
    let overrides = thumbnail_setting_overrides(settings);
    format!(
        "RenderOptions {{ tonemapper_override: {:?}, non_raw_tonemapper_override: {:?}, \
         baseline: {:?} }}{:?}{}",
        render.tonemapper_override,
        render.non_raw_tonemapper_override,
        render.baseline,
        settings.always_decode_raw_thumbnails,
        overrides
    )
}

fn compute_thumbnail_cache_hash(
    path_str: &str,
    adjustments_bytes: &[u8],
    settings: &AppSettings,
) -> Option<String> {
    rapidroom_thumbnails::compute_thumbnail_cache_hash(path_str, adjustments_bytes, settings)
}

pub(crate) const CHECKERBOARD_KEY: &[u8] = b"checkerboard";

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

/// Keeps `base` for the next thumbnail of the same photo, within the entry and byte bounds. An entry that
/// is larger than the byte bound on its own is not kept (the caller still holds its own `Arc`).
fn remember_thumbnail_source(
    cache: &mut std::collections::HashMap<String, Arc<ThumbnailSource>>,
    path: &str,
    base: &Arc<ThumbnailSource>,
    max_entries: usize,
    max_bytes: usize,
) {
    cache.remove(path);
    let bytes = |entry: &ThumbnailSource| entry.image.as_bytes().len();
    if bytes(base) > max_bytes {
        return;
    }
    let mut total: usize = cache.values().map(|entry| bytes(entry)).sum();
    while !cache.is_empty() && (cache.len() >= max_entries || total + bytes(base) > max_bytes) {
        let key = cache.keys().next().cloned().unwrap();
        total -= cache.remove(&key).map_or(0, |entry| bytes(&entry));
    }
    cache.insert(path.to_string(), Arc::clone(base));
}

const THUMBNAIL_SOURCE_CACHE_ENTRIES: usize = 8;

const THUMBNAIL_SOURCE_CACHE_BYTES: usize = 256 << 20;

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

pub(crate) fn try_load_embedded_raw_preview(
    source_path: &Path,
    target_res: u32,
) -> Option<DynamicImage> {
    let min_size = (target_res as f32 * 0.95) as u32;
    let preview = if crate::library::file_ops::on_network_share(source_path) {
        crate::decode::rapidroom_image_loader::safe_embedded_preview_from_file(
            source_path,
            Some(target_res),
        )
    } else {
        let mmap = read_file_mapped(source_path).ok()?;
        image_loader::safe_embedded_preview(&mmap, &source_path.to_string_lossy(), Some(target_res))
    };
    preview.filter(|preview| preview.width().max(preview.height()) >= min_size)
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

pub(crate) fn metadata_adjustments_bytes(metadata: &Option<ImageMetadata>) -> Vec<u8> {
    metadata
        .as_ref()
        .map(|meta| serde_json::to_vec(&meta.adjustments).unwrap_or_default())
        .unwrap_or_default()
}

pub(crate) fn resolve_unedited_metadata(
    metadata: &mut Option<ImageMetadata>,
    path_str: &str,
) -> bool {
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

#[allow(clippy::too_many_arguments)]
pub(crate) fn generate_thumbnail_data_with_metadata(
    path_str: &str,
    gpu_context: Option<&GpuContext>,
    preloaded_image: Option<rapidroom_thumbnails::ThumbnailPreload<'_>>,
    app_handle: &AppHandle,
    metadata: Option<&ImageMetadata>,
    settings: &AppSettings,
    before_decode: Option<&dyn Fn()>,
    fingerprint: ThumbnailSourceFingerprint,
) -> anyhow::Result<DynamicImage> {
    let (source_path, _) = parse_virtual_path(path_str);
    let source_path_str = source_path.to_string_lossy().to_string();
    let is_raw = is_raw_file(&source_path_str);

    let null_adjustments = serde_json::Value::Null;
    let adjustments = metadata.map_or(&null_adjustments, |m| &m.adjustments);
    let preloaded_image =
        rapidroom_thumbnails::checked_thumbnail_preload(preloaded_image, fingerprint);
    let prepared_base = preloaded_image
        .and_then(|img| cached_base_image(&app_handle.state::<AppState>(), img, adjustments));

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
        && let Some(preview) =
            rapidroom_thumbnails::embedded_thumbnail(adjustments, settings, &source_path)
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
            Some(fingerprint),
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
            rapidroom_thumbnails::apply_percent_crop(&mut transform.frame, &meta.adjustments, w, h);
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
            let composite_image: Cow<DynamicImage> = if let Some(cached) = &prepared_base {
                if let Some(img) = preloaded_image {
                    raw_scale_factor = crate::ai::upscale::scale_between(img, cached);
                }
                Cow::Borrowed(cached)
            } else if let Some(img) = preloaded_image {
                let prepared = image_loader::prepare_base_image(img, &source_path_str, adjustments);
                raw_scale_factor = crate::ai::upscale::scale_between(img, &prepared);
                prepared
            } else {
                if let Some(before_decode) = before_decode.filter(|_| !is_video_file(&source_path))
                {
                    before_decode();
                }
                let source_bytes = read_source_bytes(&source_path).map_err(|io_err| {
                    anyhow::anyhow!("Fallback read failed for {}: {}", source_path_str, io_err)
                })?;
                let file_slice: &[u8] = &source_bytes;

                _decode_reservation =
                    reserve_thumbnail_decode(&state, &source_path, file_slice, is_raw);
                crate::decode::as_shot::as_shot_from_bytes(&source_path_str, file_slice);
                let (img, upscale) = image_loader::load_and_prepare(
                    file_slice,
                    &source_path_str,
                    adjustments,
                    true,
                    settings,
                    None,
                )?;
                raw_scale_factor = upscale;
                Cow::Owned(img)
            };

            let full_max_dim = composite_image.width().max(composite_image.height());
            let original_dims =
                crate::masks::anchor::original_dims(&composite_image, raw_scale_factor);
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
                original_dims,
                full_max_dim,
                processing_dim,
                raw_scale_factor,
            });
            let mut cache = state.thumbnail_source_cache.lock().unwrap();
            anyhow::ensure!(
                fingerprint.matches(&source_path),
                "Thumbnail source changed during decode"
            );
            remember_thumbnail_source(
                &mut cache,
                path_str,
                &base,
                THUMBNAIL_SOURCE_CACHE_ENTRIES,
                THUMBNAIL_SOURCE_CACHE_BYTES,
            );
            base
        };

        let adjustments =
            crate::masks::anchor::anchored(&meta.adjustments, path_str, base.original_dims);
        let (transform, total_scale) = thumbnail_transform(&base);
        let source_id = {
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            std::hash::Hash::hash(&(path_str, base.hash), &mut hasher);
            std::hash::Hasher::finish(&hasher)
        };
        let source = RenderSource::new(&base.image, source_id, &adjustments, transform);
        let scaled_crop_offset = source.crop_offset();
        let source = source.retouched(total_scale, scaled_crop_offset, is_raw);
        let (preview_w, preview_h) = source.size();

        let mask_definitions: Vec<MaskDefinition> =
            crate::masks::generation::parse_mask_definitions(&adjustments);

        let mask_bitmaps = crate::masks::generation::get_cached_or_generate_masks(
            &state,
            path_str,
            &mask_definitions,
            preview_w,
            preview_h,
            total_scale,
            scaled_crop_offset,
            &adjustments,
            Some(crate::masks::source::MaskBase {
                image: &base.image,
                units: base.image.width() as f32 / base.original_dims.0.max(1) as f32,
                is_raw,
                // As the thumbnail's own warp (get_geometry_params_from_json).
                lateral_ca: crate::adjustments::rapidroom_lateral_ca::decoded(
                    path_str,
                    &adjustments,
                ),
            }),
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

        let processed_image = process_and_get_dynamic_image_oneshot(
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
                    &source,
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
    let final_image: Cow<DynamicImage> = if let Some(cached) = &prepared_base {
        Cow::Borrowed(cached)
    } else if let Some(img) = preloaded_image {
        image_loader::prepare_base_image(img, &source_path_str, adjustments)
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
        let source_bytes = read_source_bytes(&source_path)?;
        let file_slice: &[u8] = &source_bytes;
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
            image_loader::load_and_prepare(
                file_slice,
                &source_path_str,
                adjustments,
                true,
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

pub(crate) fn encode_thumbnail(image: &DynamicImage, target_width: u32) -> Result<Vec<u8>> {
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

pub(crate) fn generate_project_thumbnail(
    path_str: &str,
    thumb_cache_dir: &Path,
    gpu_context: Option<&GpuContext>,
    force_regenerate: bool,
    app_handle: &AppHandle,
    settings: &AppSettings,
) -> Option<(String, String, u8, bool)> {
    let project_path = Path::new(path_str);
    let fingerprint = ThumbnailSourceFingerprint::read(project_path)?;
    let cover = crate::video::project_files::project_cover(project_path)
        .filter(|cover| !is_video_project_file(cover))?;
    let cover_hash = get_cache_key_hash(&cover, settings)?;
    let cache_hash = rapidroom_thumbnails::thumbnail_cache_hash(
        path_str,
        fingerprint,
        cover_hash.as_bytes(),
        &thumbnail_render_key(settings, false),
    );
    let still_current = || {
        fingerprint.matches(project_path)
            && get_cache_key_hash(&cover, settings).as_ref() == Some(&cover_hash)
    };
    let small_path = thumb_cache_dir.join(format!("{}_small.jpg", cache_hash));
    let medium_path = thumb_cache_dir.join(format!("{}_medium.jpg", cache_hash));

    if !force_regenerate && cached_thumbnail(&small_path) && cached_thumbnail(&medium_path) {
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
        let small_data = fs::read(cover_small).ok()?;
        let medium_data = fs::read(cover_medium).ok()?;
        if !still_current() {
            return None;
        }
        write_thumbnail_pair(&small_path, &small_data, &medium_path, &medium_data).ok()?;
    }
    if !still_current() {
        return None;
    }
    Some((
        small_path.to_string_lossy().into_owned(),
        medium_path.to_string_lossy().into_owned(),
        0,
        false,
    ))
}

#[allow(clippy::too_many_arguments)]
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
                        // Asked for again while a worker is on it (the sidecar or the defaults may have
                        // changed since it started): run it once more when that worker is done.
                        manager_clone.rerun.lock().unwrap().insert(path);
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
                let hash_now = || {
                    // Reading a cloud placeholder's sidecar would download it: leave those alone.
                    if is_cloud_placeholder(&parse_virtual_path(&path_to_process).1) {
                        return None;
                    }
                    compute_thumbnail_cache_hash(
                        &path_to_process,
                        &rapidroom_thumbnails::thumbnail_adjustment_bytes(&path_to_process),
                        &current_settings,
                    )
                };
                // Taken only when a thumbnail is really generated: a cache hit has no window in which to go
                // stale, and the two extra sidecar reads would cost every cached thumbnail on a slow share.
                let hash_before: std::cell::RefCell<Option<Option<String>>> = Default::default();
                let mut requeue = false;

                let cache_dir = match resolve_thumbnail_cache_dir(&app_clone) {
                    Ok(dir) => Some(dir),
                    Err(error) => {
                        emit_thumbnail_cache_setup_error(&app_clone, &path_to_process, &error);
                        None
                    }
                };
                if let Some(cache_dir) = cache_dir {
                    let always_decode_raw = current_settings
                        .always_decode_raw_thumbnails
                        .unwrap_or(false);
                    let result = run_isolated(&path_to_process, || {
                        rapidroom_thumbnails::generate_single_thumbnail_and_cache_with(
                            &path_to_process,
                            &cache_dir,
                            gpu_context.as_ref(),
                            None,
                            false,
                            &app_clone,
                            &current_settings,
                            |is_edited| {
                                *hash_before.borrow_mut() = Some(hash_now());
                                if manager_clone.rotational_disk.load(Ordering::Relaxed) {
                                    let _io_permit = manager_clone.io_gate.lock().unwrap();
                                    rapidroom_thumbnails::prefetch_source_file(
                                        &path_to_process,
                                        is_edited,
                                        always_decode_raw,
                                    );
                                }
                            },
                            None,
                        )
                    })
                    .flatten();

                    if let Some((small_path, medium_path, rating, is_edited)) = result {
                        let already_retried = manager_clone
                            .retried
                            .lock()
                            .unwrap()
                            .remove(&path_to_process);
                        let verdict = match hash_before.take() {
                            Some(before) => thumbnail_result_verdict(
                                before.as_deref(),
                                hash_now().as_deref(),
                                already_retried,
                            ),
                            None => ThumbnailVerdict::Emit,
                        };
                        match verdict {
                            ThumbnailVerdict::Emit => emit_thumbnail_generated(
                                &app_clone,
                                &path_to_process,
                                &small_path,
                                &medium_path,
                                rating,
                                is_edited,
                            ),
                            ThumbnailVerdict::Requeue => {
                                manager_clone
                                    .retried
                                    .lock()
                                    .unwrap()
                                    .insert(path_to_process.clone());
                                requeue = true;
                            }
                        }
                    }
                }
                if !requeue {
                    increment_thumbnail_progress(&state, &app_clone);
                }
                manager_clone
                    .processing_now
                    .lock()
                    .unwrap()
                    .remove(&path_to_process);
                let asked_again = manager_clone.rerun.lock().unwrap().remove(&path_to_process);
                if requeue || asked_again {
                    manager_clone
                        .queue
                        .lock()
                        .unwrap()
                        .push_back(path_to_process.clone());
                    manager_clone.cvar.notify_one();
                }
            }
        });
    }
}

/// Run one file's thumbnail work so that a panic in it (a decoder or an allocation failing on a hostile file)
/// fails only that file. Without this the worker thread ends, the path stays in `processing_now` and the pool
/// is one worker short for the rest of the session.
fn run_isolated<T>(path: &str, work: impl FnOnce() -> T) -> Option<T> {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)) {
        Ok(value) => Some(value),
        Err(_) => {
            log::error!("Thumbnail generation panicked for '{path}'; skipping this file");
            None
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum ThumbnailVerdict {
    Emit,
    Requeue,
}

/// A worker's result is only current if the sidecar and source still hash the way they did when the work
/// began. If an edit landed meanwhile the newer render may already be on screen, so the old one is dropped
/// and the photo goes round again (once: a second stale result is kept rather than looping).
fn thumbnail_result_verdict(
    hash_before: Option<&str>,
    hash_after: Option<&str>,
    already_retried: bool,
) -> ThumbnailVerdict {
    if already_retried || hash_before == hash_after {
        ThumbnailVerdict::Emit
    } else {
        ThumbnailVerdict::Requeue
    }
}

#[cfg(test)]
mod verdict_tests {
    use super::*;

    #[test]
    fn a_result_from_before_an_edit_is_dropped_once() {
        assert_eq!(
            thumbnail_result_verdict(Some("a"), Some("a"), false),
            ThumbnailVerdict::Emit
        );
        assert_eq!(
            thumbnail_result_verdict(Some("a"), Some("b"), false),
            ThumbnailVerdict::Requeue
        );
        assert_eq!(
            thumbnail_result_verdict(Some("a"), None, false),
            ThumbnailVerdict::Requeue
        );
        assert_eq!(
            thumbnail_result_verdict(Some("a"), Some("b"), true),
            ThumbnailVerdict::Emit
        );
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
        // Asked-for-again paths are part of what was cleared.
        state.thumbnail_manager.rerun.lock().unwrap().clear();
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
    compute_thumbnail_cache_hash(
        path_str,
        &rapidroom_thumbnails::thumbnail_adjustment_bytes(path_str),
        settings,
    )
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

    let (source_path, _) = parse_virtual_path(path_str);
    let fingerprint = ThumbnailSourceFingerprint::read(&source_path)
        .ok_or_else(|| anyhow::anyhow!("Could not read thumbnail source identity"))?;
    let metadata = read_thumbnail_metadata(path_str, app_handle);
    let adjustments = metadata_adjustments_bytes(&metadata);
    let cache_hash = rapidroom_thumbnails::thumbnail_cache_hash(
        path_str,
        fingerprint,
        &adjustments,
        &thumbnail_render_key(&settings, is_raw_file(&source_path)),
    );
    let cache_path = thumb_cache_dir.join(format!("{cache_hash}_medium.jpg"));

    if cached_thumbnail(&cache_path)
        && let Ok(image) = image::open(&cache_path)
        && fingerprint.matches(&source_path)
    {
        crate::app::storage::mark_used(&cache_path);
        return Ok(image);
    }

    let thumb_image = generate_thumbnail_data_with_metadata(
        path_str,
        gpu_context,
        None,
        app_handle,
        metadata.as_ref(),
        &settings,
        None,
        fingerprint,
    )?;
    let encoded = (
        encode_thumbnail(&thumb_image, target_width_small),
        encode_thumbnail(&thumb_image, target_width_medium),
    );
    anyhow::ensure!(
        fingerprint.matches(&source_path),
        "Thumbnail source changed during generation"
    );
    if let (Ok(small_data), Ok(medium_data)) = encoded {
        let small_path = thumb_cache_dir.join(format!("{cache_hash}_small.jpg"));
        let _ = write_thumbnail_pair(&small_path, &small_data, &cache_path, &medium_data);
    }

    Ok(thumb_image)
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
mod render_key_tests {
    use super::*;

    #[test]
    fn size_and_pre_processing_settings_change_the_key_and_defaults_do_not() {
        let defaults = AppSettings::default();
        let key = |settings: &AppSettings| thumbnail_render_key(settings, true);
        // The default key keeps its old shape, so existing thumbnails stay valid.
        assert!(key(&defaults).ends_with(&format!("{:?}", defaults.always_decode_raw_thumbnails)));
        assert_eq!(key(&defaults), key(&AppSettings::default()));
        // A settings file written before these options existed holds `null` for them.
        let unset = AppSettings {
            small_thumbnail_resolution: None,
            medium_thumbnail_resolution: None,
            raw_highlight_compression: None,
            raw_preprocessing_color_nr: None,
            capture_sharpening: None,
            apply_preprocessing_to_non_raws: None,
            use_apple_raw9: None,
            remove_hot_pixels: None,
            ..AppSettings::default()
        };
        assert_eq!(key(&defaults), key(&unset));
        let changes: [fn(&mut AppSettings); 8] = [
            |s| s.medium_thumbnail_resolution = Some(1920),
            |s| s.small_thumbnail_resolution = Some(320),
            |s| s.raw_highlight_compression = Some(1.0),
            |s| s.raw_preprocessing_color_nr = Some(0.9),
            |s| s.capture_sharpening = Some(50.0),
            |s| s.apply_preprocessing_to_non_raws = Some(true),
            |s| s.use_apple_raw9 = Some(true),
            |s| s.remove_hot_pixels = Some(false),
        ];
        let mut seen = vec![key(&defaults)];
        for change in changes {
            let mut settings = AppSettings::default();
            change(&mut settings);
            let changed = key(&settings);
            assert!(!seen.contains(&changed), "{changed}");
            seen.push(changed);
        }
    }

    #[test]
    fn cache_hash_of_one_file_differs_between_thumbnail_sizes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("photo.png");
        image::DynamicImage::new_rgb8(4, 4).save(&path).unwrap();
        let path = path.to_string_lossy().to_string();
        let larger = AppSettings {
            medium_thumbnail_resolution: Some(1920),
            ..AppSettings::default()
        };
        let a = compute_thumbnail_cache_hash(&path, b"{}", &AppSettings::default()).unwrap();
        let b = compute_thumbnail_cache_hash(&path, b"{}", &larger).unwrap();
        assert_ne!(a, b);
    }
}

#[cfg(test)]
mod source_cache_tests {
    use super::*;
    use std::collections::HashMap;

    fn source(side: u32) -> Arc<ThumbnailSource> {
        Arc::new(ThumbnailSource {
            hash: 1,
            image: Arc::new(DynamicImage::new_rgb8(side, side)),
            original_dims: (side, side),
            full_max_dim: side,
            processing_dim: side,
            raw_scale_factor: 1.0,
        })
    }

    #[test]
    fn an_entry_larger_than_the_byte_bound_is_not_kept() {
        let mut cache = HashMap::new();
        remember_thumbnail_source(&mut cache, "small", &source(4), 8, 1000);
        // 20 x 20 x 3 bytes is above the bound on its own.
        let big = source(20);
        remember_thumbnail_source(&mut cache, "big", &big, 8, 1000);
        assert!(!cache.contains_key("big"));
        assert!(cache.len() <= 1);
    }

    #[test]
    fn the_entry_bound_still_holds() {
        let mut cache = HashMap::new();
        for index in 0..9 {
            remember_thumbnail_source(&mut cache, &format!("p{index}"), &source(2), 8, 1 << 20);
        }
        assert_eq!(cache.len(), 8);
        assert!(cache.contains_key("p8"));
    }
}

#[cfg(test)]
mod isolation_tests {
    use super::run_isolated;

    #[test]
    fn a_panicking_file_fails_alone_and_the_next_one_runs() {
        let first: Option<u32> = run_isolated("bad.jpg", || panic!("decoder blew up"));
        assert_eq!(first, None);
        assert_eq!(run_isolated("good.jpg", || 7), Some(7));
    }

    #[test]
    fn a_worker_thread_survives_a_panicking_file() {
        let worker = std::thread::spawn(|| {
            let mut done = Vec::new();
            for name in ["a.jpg", "bad.jpg", "b.jpg"] {
                let result = run_isolated(name, || {
                    if name == "bad.jpg" {
                        panic!("allocation failed");
                    }
                    name.len()
                });
                done.push(result);
            }
            done
        });
        assert_eq!(worker.join().unwrap(), vec![Some(5), None, Some(5)]);
    }
}
