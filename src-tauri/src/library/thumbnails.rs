use crate::adjustments::dcp::library as camera_profile;
use crate::app::settings::{AppSettings, load_settings};
use crate::app::state::{AppState, ThumbnailSource};
use crate::catalog::index::rows::Stamp;
use crate::decode::as_shot::as_shot_for;
use crate::decode::camera_match::CameraMatch;
use crate::decode::formats::{is_raw_file, is_video_file, is_video_project_file, may_have_alpha};
use crate::decode::image_loader;
use crate::library::file_ops::{is_cloud_placeholder, read_file_mapped, read_source_bytes};
use crate::library::listing::enqueue_metadata;
use crate::library::sidecars::{parse_virtual_path, run_batch_workers};
use crate::masks::generation::MaskDefinition;
use crate::metadata::sidecar::ImageMetadata;
use crate::metadata::sidecar::is_image_edited;
use crate::render::adjustment_utils::{BaseLook, base_look};
use crate::render::cache_utils::ThumbnailSourceFingerprint;
use crate::render::color_space::TransferCurve;
use crate::render::geometry::{
    Crop, apply_coarse_rotation, get_geometry_params_from_json, is_geometry_identity,
};
use crate::render::gpu::context::{GpuContext, get_or_init_gpu_context};
use crate::render::gpu::output::process_and_get_dynamic_image_oneshot;
use crate::render::gpu::processor::RenderRequest;
use crate::render::hdr::basic_raw_display;
use crate::render::image_processing::{
    apply_cpu_basic_raw_curve, apply_cpu_camera_match, apply_cpu_default_raw_processing,
    apply_exposure, blend_images, fitted_size,
};
use crate::render::options::resolve_render_options;
use crate::render::options::resolve_tonemapper_override;
use crate::render::preview::cached_base_image;
use crate::render::rapidroom_color_fit::has_only_defaults;
use crate::render::source::{Frame, RenderSource, SourceTransform};
use crate::render::uniforms::get_all_adjustments_from_json;
use crate::video::engine::transparency::transparent_still;
use anyhow::Result;
use image::{DynamicImage, GenericImageView, Rgb32FImage, Rgba32FImage};
use imgref::ImgRef;
use rayon::prelude::*;
use rgb::FromSlice;
use std::borrow::Cow;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use tauri::{AppHandle, Emitter, Manager};

use crate::library::{rapidroom_thumbnail_order, rapidroom_thumbnails};

use crate::library::rapidroom_thumbnails::{
    ThumbnailVerdict, remember_thumbnail_source, run_isolated, thumbnail_result_verdict,
    thumbnail_setting_overrides,
};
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
pub async fn cancel_thumbnail_generation(app_handle: tauri::AppHandle) -> Result<(), String> {
    update_thumbnail_queue(Vec::new(), app_handle).await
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

/// Ends the key of raws when unedited ones are always decoded.
pub(crate) const ALWAYS_DECODED_KEY: &str = "color fit 1";

pub fn thumbnail_render_key(settings: &AppSettings, is_raw: bool) -> String {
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
    ) + if is_raw && settings.always_decode_raw_thumbnails.unwrap_or(false) {
        // Unedited raws are drawn here instead of taken from the camera's preview.
        ALWAYS_DECODED_KEY
    } else {
        ""
    }
}

/// The recipe part of a thumbnail's cache key. An unedited raw's in-camera crop is left out: it
/// never changes for the same file, and reading it here would read every raw's header while
/// browsing, even for thumbnails that are cached (#714).
pub fn thumbnail_adjustments(metadata: Option<&ImageMetadata>, source_path: &Path) -> Vec<u8> {
    let adjustments = metadata.map(|metadata| &metadata.adjustments);
    match rapidroom_thumbnails::unedited_look(adjustments, source_path) {
        Some(defaults) => rapidroom_thumbnails::look_key(defaults, source_path),
        None => adjustments.map_or_else(Vec::new, |adjustments| {
            serde_json::to_vec(adjustments).unwrap_or_default()
        }),
    }
}

pub fn thumbnail_cache_key(
    path_str: &str,
    source: Stamp,
    adjustments_bytes: &[u8],
    render_key: &str,
) -> String {
    rapidroom_thumbnails::thumbnail_cache_hash(
        path_str,
        source.into(),
        adjustments_bytes,
        render_key,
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

const THUMBNAIL_SOURCE_CACHE_ENTRIES: usize = 8;

const THUMBNAIL_SOURCE_CACHE_BYTES: usize = 256 << 20;

fn reserve_thumbnail_decode(
    state: &AppState,
    source_path: &Path,
    file_bytes: &[u8],
    is_raw: bool,
) -> Option<crate::app::memory_budget::MemoryReservation> {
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
        fs::read_to_string(&sidecar_path)
            .ok()
            .and_then(|content| crate::metadata::sidecar::parse_sidecar(&content))
    }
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
    let stored = metadata.map_or(&null_adjustments, |m| &m.adjustments);
    let defaults = rapidroom_thumbnails::unedited_look(Some(stored), &source_path);
    if is_raw
        && preloaded_image.is_none()
        && let Some(preview) = rapidroom_thumbnails::untouched_thumbnail(
            defaults.as_ref().unwrap_or(stored),
            settings,
            &source_path,
        )
    {
        return Ok(preview);
    }
    // Only now is the header worth reading for an in-camera crop.
    let defaults = defaults.map(|mut defaults| {
        crate::decode::raw_processing::apply_camera_crop_default_from_path(
            &mut defaults,
            &source_path,
        );
        defaults
    });
    let has_recipe = metadata.is_some() || defaults.is_some();
    let adjustments = &*crate::adjustments::rapidroom_lateral_ca::for_thumbnail(
        path_str,
        defaults.as_ref().unwrap_or(stored),
    );
    let preloaded_image =
        rapidroom_thumbnails::checked_thumbnail_preload(preloaded_image, fingerprint);
    let prepared_base = preloaded_image
        .and_then(|img| cached_base_image(&app_handle.state::<AppState>(), img, adjustments));

    let thumbnail_size = settings.medium_thumbnail_resolution.unwrap_or(1280);

    let plain = adjustments.is_null()
        || (crate::adjustments::develop_defaults::only_matches_camera(&source_path)
            && has_only_defaults(adjustments, &source_path));

    if let Some(context) = gpu_context
        && has_recipe
        && !plain
    {
        let state = app_handle.state::<AppState>();

        let base_cache_hash = crate::render::cache_utils::calculate_thumbnail_source_hash(
            path_str,
            adjustments,
            Some(fingerprint),
        );

        let crop_data: Option<Crop> = serde_json::from_value(adjustments["crop"].clone()).ok();

        let thumbnail_transform = |base: &ThumbnailSource| {
            let geometry = get_geometry_params_from_json(path_str, adjustments);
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
            transform.frame = Frame::from_adjustments(adjustments).scale_crop(scale as f64);
            rapidroom_thumbnails::apply_percent_crop(&mut transform.frame, adjustments, w, h);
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
                let (img, upscale) = image_loader::load_and_prepare(
                    file_slice,
                    &source_path_str,
                    adjustments,
                    true,
                    settings,
                    None,
                )?;
                crate::decode::as_shot::as_shot_from_bytes(&source_path_str, file_slice);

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
                !is_geometry_identity(&get_geometry_params_from_json(path_str, adjustments));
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

        let adjustments = crate::masks::anchor::anchored(adjustments, path_str, base.original_dims);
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
            &adjustments,
            is_raw,
            as_shot_for(&source_path_str, &adjustments),
            resolve_render_options(settings, is_raw),
        );
        let lut_path = adjustments["lutPath"].as_str();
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
                camera_profile: crate::adjustments::dcp::library::table_lut(
                    &adjustments,
                    is_raw,
                    as_shot_for(&source_path_str, &adjustments),
                ),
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
        if !is_raw && display_only {
            return image_loader::load_display_image(
                file_slice,
                &source_path_str,
                Some(thumbnail_size),
            )
            .map(|image| checkered(image, &source_path, thumbnail_size));
        }
        let (image, _) = image_loader::load_and_prepare(
            file_slice,
            &source_path_str,
            adjustments,
            true,
            settings,
            None,
        )?;
        if plain {
            crate::decode::as_shot::as_shot_from_bytes(&source_path_str, file_slice);
        }
        Cow::Owned(image)
    };

    let mut owned_image = final_image.into_owned();
    if plain {
        owned_image = render_unedited(
            owned_image,
            &source_path_str,
            adjustments,
            settings,
            is_raw,
            RawCurve::Editor,
        );
    }
    crate::render::image_processing::apply_output_transform(
        &mut owned_image,
        &crate::render::rapidroom_color_fit::srgb_output(adjustments, is_raw),
    );
    let owned_image = checkered(owned_image, &source_path, thumbnail_size);

    let fallback_orientation_steps = adjustments["orientationSteps"].as_u64().unwrap_or(0) as u8;
    Ok(apply_coarse_rotation(Cow::Owned(owned_image), fallback_orientation_steps).into_owned())
}

/// The curve for a raw that has neither Match Camera nor a camera profile.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum RawCurve {
    /// As the editor and the export show it.
    Editor,
    /// Close to it. Auto's formulas are fitted to this one, and denoised copies and culling scores
    /// stay as they are.
    Simple,
}

pub(crate) fn render_unedited(
    image: DynamicImage,
    source_path: &str,
    adjustments: &serde_json::Value,
    settings: &AppSettings,
    is_raw: bool,
    curve: RawCurve,
) -> DynamicImage {
    let as_shot = as_shot_for(source_path, adjustments);
    let render = resolve_render_options(settings, is_raw);
    let base = base_look(adjustments, is_raw, as_shot, render);
    let profile = camera_profile::table_and_amount(adjustments, is_raw, as_shot);
    show_unedited(image, is_raw, &base, as_shot.source_peak, profile, curve)
}

/// `image` as the renderer shows it with every slider at 0, in the working space.
pub(crate) fn show_unedited(
    image: DynamicImage,
    is_raw: bool,
    base: &BaseLook,
    source_peak: f32,
    profile: Option<(Arc<camera_profile::ProfileTable>, f32)>,
    curve: RawCurve,
) -> DynamicImage {
    let image = apply_exposure(image, base.exposure);
    if let Some((table, amount)) = profile {
        if amount >= 1.0 {
            return apply_camera_profile(image, &table);
        }
        // The shader's own curve: `apply_cpu_default_raw_processing` is only close to it.
        let mut neutral = image.clone().into_rgb32f();
        neutral.par_iter_mut().for_each(|value| {
            *value = TransferCurve::SRGB.encode(basic_raw_display(*value));
        });
        let shown = apply_camera_profile(image, &table);
        return blend_images(DynamicImage::ImageRgb32F(neutral), shown, amount);
    }
    let tone = |mut image: DynamicImage, camera_match: Option<&CameraMatch>| {
        if let Some(camera_match) = camera_match {
            apply_cpu_camera_match(&mut image, camera_match, base.agx);
        }
        if base.agx && camera_match.is_some() {
            return image;
        }
        if base.agx {
            if !is_raw {
                image = crate::render::image_processing::apply_srgb_to_linear(image);
            }
            crate::render::image_processing::apply_cpu_agx_tonemap(&mut image);
        } else if is_raw && camera_match.is_none() {
            match curve {
                RawCurve::Editor => apply_cpu_basic_raw_curve(&mut image),
                RawCurve::Simple => apply_cpu_default_raw_processing(&mut image),
            }
        } else if !is_raw {
            crate::decode::hdr_source::roll_off_encoded(&mut image, source_peak);
        }
        image
    };
    match &base.camera_match {
        Some(camera_match) if base.camera_amount < 1.0 => {
            let unmatched = tone(image.clone(), None);
            blend_images(
                unmatched,
                tone(image, Some(camera_match)),
                base.camera_amount,
            )
        }
        camera_match => tone(image, camera_match.as_ref()),
    }
}

fn apply_camera_profile(image: DynamicImage, table: &camera_profile::ProfileTable) -> DynamicImage {
    let mut image = image.into_rgb32f();
    image
        .as_chunks_mut::<3>()
        .0
        .par_iter_mut()
        .for_each(|pixel| {
            *pixel = table
                .lut
                .sample_tetrahedral(pixel.map(crate::adjustments::dcp::render::table_position));
        });
    DynamicImage::ImageRgb32F(image)
}

pub(crate) fn encode_thumbnail(image: &DynamicImage, target_width: u32) -> Result<Vec<u8>> {
    let downscaled = crate::render::image_processing::downscale_f32_image_if_needed(
        image,
        target_width,
        target_width,
    );
    let thumbnail = downscaled.as_ref().unwrap_or(image).to_rgba8();
    let (width, height) = thumbnail.dimensions();
    let pixels = ImgRef::new(
        thumbnail.as_raw().as_rgba(),
        width as usize,
        height as usize,
    );
    crate::render::preview_jpeg::encode_rgba(pixels, 75, false)
        .map_err(|e| anyhow::anyhow!("Failed to encode thumbnail: {}", e))
}

pub(crate) fn generate_project_thumbnail(
    path_str: &str,
    thumb_cache_dir: &Path,
    gpu_context: Option<&GpuContext>,
    force_regenerate: bool,
    app_handle: &AppHandle,
    settings: &AppSettings,
) -> Option<(String, String, u8, bool)> {
    let project = Path::new(path_str);
    let project_thumbnail =
        || crate::catalog::index::project_thumbnail(project, Stamp::read(project)?);
    let (cover, cache_hash) = project_thumbnail()?;
    let still_current =
        || project_thumbnail().is_some_and(|(now, hash)| now == cover && hash == cache_hash);
    let (small_path, medium_path) = cache_files(thumb_cache_dir, &cache_hash);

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
        write_thumbnail_pair(&small_path, &small_data, &medium_path, &medium_data)
            .inspect_err(|error| {
                rapidroom_thumbnails::report_thumbnail_write_error(app_handle, path_str, error)
            })
            .ok()?;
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

fn read_thumbnail_sidecar(
    path_str: &str,
    app_handle: &AppHandle,
    settings: &AppSettings,
) -> (Option<ImageMetadata>, u8, bool, Vec<u8>) {
    let (source_path, sidecar_path) = parse_virtual_path(path_str);
    if is_cloud_placeholder(&sidecar_path) {
        enqueue_metadata(app_handle, path_str.to_string(), source_path, sidecar_path);
        return (None, 0, false, Vec::new());
    }
    let metadata = fs::read_to_string(&sidecar_path)
        .ok()
        .and_then(|content| crate::metadata::sidecar::parse_sidecar(&content));
    let adjustments_bytes = thumbnail_adjustments(metadata.as_ref(), &source_path);
    let (rating, is_edited) = match &metadata {
        Some(meta) => {
            let is_raw = crate::decode::formats::is_raw_file(path_str);
            let tm = resolve_tonemapper_override(settings, is_raw);
            (
                meta.meta.rating,
                is_image_edited(&meta.adjustments, &source_path, is_raw, tm),
            )
        }
        None => (0, false),
    };
    (metadata, rating, is_edited, adjustments_bytes)
}

fn thumbnail_cache_paths(
    path_str: &str,
    thumb_cache_dir: &Path,
    adjustments_bytes: &[u8],
    settings: &AppSettings,
) -> Option<(PathBuf, PathBuf)> {
    let cache_hash = compute_thumbnail_cache_hash(path_str, adjustments_bytes, settings)?;
    Some(cache_files(thumb_cache_dir, &cache_hash))
}

fn cache_files(thumb_cache_dir: &Path, cache_hash: &str) -> (PathBuf, PathBuf) {
    (
        thumb_cache_dir.join(format!("{}_small.jpg", cache_hash)),
        thumb_cache_dir.join(format!("{}_medium.jpg", cache_hash)),
    )
}

fn cached_payload(
    path_str: &str,
    (small_path, medium_path): (PathBuf, PathBuf),
    rating: u8,
    is_edited: bool,
) -> Option<serde_json::Value> {
    if !(cached_thumbnail(&small_path) && cached_thumbnail(&medium_path)) {
        return None;
    }
    crate::app::storage::mark_used(&small_path);
    Some(thumbnail_payload(
        path_str,
        &small_path.to_string_lossy(),
        &medium_path.to_string_lossy(),
        rating,
        is_edited,
    ))
}

fn cached_thumbnail_for_photo(
    path_str: &str,
    thumb_cache_dir: &Path,
    app_handle: &AppHandle,
    settings: &AppSettings,
) -> Option<serde_json::Value> {
    let processing = &app_handle
        .state::<AppState>()
        .thumbnail_manager
        .processing_now;
    if is_video_project_file(path_str) || processing.lock().unwrap().contains(path_str) {
        return None;
    }
    let (_, rating, is_edited, adjustments_bytes) =
        read_thumbnail_sidecar(path_str, app_handle, settings);
    let files = thumbnail_cache_paths(path_str, thumb_cache_dir, &adjustments_bytes, settings)?;
    crate::library::offline::note_thumbnail(app_handle, path_str, &files.0.to_string_lossy());
    cached_payload(path_str, files, rating, is_edited)
}

fn offline_thumbnails(paths: &[String], thumb_cache_dir: &Path) -> Vec<serde_json::Value> {
    let Some(index) = crate::catalog::index::get() else {
        return Vec::new();
    };
    let stored = index
        .read(|conn| {
            paths
                .iter()
                .map(|path| crate::catalog::query::stored_thumbnail(conn, path))
                .collect::<rusqlite::Result<Vec<_>>>()
        })
        .unwrap_or_default();
    paths
        .iter()
        .zip(stored)
        .filter_map(|(path, stored)| {
            let (key, rating, is_edited) = stored?;
            cached_payload(path, cache_files(thumb_cache_dir, &key), rating, is_edited)
        })
        .collect()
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

#[cfg(test)]
#[path = "rapidroom_thumbnails_verdict_tests.rs"]
mod verdict_tests;

const MAX_QUEUED_THUMBNAILS: usize = 500;

#[tauri::command]
pub async fn update_thumbnail_queue(
    paths: Vec<String>,
    app_handle: tauri::AppHandle,
) -> Result<(), String> {
    let state = app_handle.state::<AppState>();
    let manager = &state.thumbnail_manager;

    if paths.is_empty() {
        manager.cleared.fetch_add(1, Ordering::SeqCst);
        manager.queue.lock().unwrap().clear();
        manager.rerun.lock().unwrap().clear();
        let mut tracker = state.thumbnail_progress.lock().unwrap();
        tracker.total = 0;
        tracker.completed = 0;
        drop(tracker);

        let _ = app_handle.emit(
            "thumbnail-progress",
            serde_json::json!({ "current": 0, "total": 0 }),
        );
        manager.cvar.notify_all();
        return Ok(());
    }

    let cleared = manager.cleared.load(Ordering::SeqCst);
    let request = manager.requests.fetch_add(1, Ordering::SeqCst) + 1;
    let rotational = manager.rotational_disk.load(Ordering::Relaxed);
    let lookup_handle = app_handle.clone();
    // Until its photos are in the queue.
    let _looking_up = rapidroom_thumbnail_order::LookingUp::start(manager);
    let (cached, mut missing) = tauri::async_runtime::spawn_blocking(move || {
        let mut seen = std::collections::HashSet::new();
        let (offline, unique_paths): (Vec<String>, Vec<String>) = paths
            .into_iter()
            .filter(|path| seen.insert(path.clone()))
            .take(MAX_QUEUED_THUMBNAILS)
            .partition(|path| {
                crate::catalog::index::roots::unavailable_source(&parse_virtual_path(path).0)
                    .is_some()
            });
        let settings = load_settings(lookup_handle.clone()).unwrap_or_default();
        let Ok(cache_dir) = resolve_thumbnail_cache_dir(&lookup_handle) else {
            return (Vec::new(), unique_paths);
        };
        let queued: std::collections::HashSet<String> = lookup_handle
            .state::<AppState>()
            .thumbnail_manager
            .queue
            .lock()
            .unwrap()
            .iter()
            .cloned()
            .collect();
        let lookup_one = |path: &String| {
            if queued.contains(path) {
                return None;
            }
            cached_thumbnail_for_photo(path, &cache_dir, &lookup_handle, &settings)
        };
        let lookup = || -> Vec<Option<serde_json::Value>> {
            unique_paths.par_iter().map(lookup_one).collect()
        };
        let found = if rotational {
            unique_paths.iter().map(lookup_one).collect()
        } else {
            rapidroom_thumbnail_order::look_up(lookup)
        };
        let mut cached = offline_thumbnails(&offline, &cache_dir);
        let mut missing = Vec::new();
        for (path, hit) in unique_paths.into_iter().zip(found) {
            match hit {
                Some(hit) => cached.push(hit),
                None => missing.push(path),
            }
        }
        (cached, missing)
    })
    .await
    .map_err(|e| e.to_string())?;

    if manager.cleared.load(Ordering::SeqCst) != cleared {
        return Ok(());
    }
    if !cached.is_empty() {
        let _ = app_handle.emit("thumbnails-cached", cached);
    }
    if missing.is_empty() {
        return Ok(());
    }

    if rotational {
        missing.sort();
    }
    let mut queue = manager.queue.lock().unwrap();
    if manager.cleared.load(Ordering::SeqCst) != cleared {
        return Ok(());
    }
    if manager.newest_queued.load(Ordering::SeqCst) > request {
        let queued: std::collections::HashSet<&String> = queue.iter().collect();
        missing.retain(|path| !queued.contains(path));
        drop(queued);
        missing.truncate(MAX_QUEUED_THUMBNAILS.saturating_sub(queue.len()));
        for path in missing {
            queue.push_front(path);
        }
    } else {
        manager.newest_queued.store(request, Ordering::SeqCst);
        let requested: std::collections::HashSet<&String> = missing.iter().collect();
        queue.retain(|p| !requested.contains(p));
        drop(requested);
        while queue.len() + missing.len() > MAX_QUEUED_THUMBNAILS && queue.pop_front().is_some() {}
        for path in missing.into_iter().rev() {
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

    manager.cvar.notify_all();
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

fn thumbnail_payload(
    path: &str,
    small_thumbnail_path: &str,
    medium_thumbnail_path: &str,
    rating: u8,
    is_edited: bool,
) -> serde_json::Value {
    let ratio = image::image_dimensions(small_thumbnail_path)
        .ok()
        .filter(|(width, height)| *width > 0 && *height > 0)
        .map(|(width, height)| width as f64 / height as f64);
    serde_json::json!({
        "path": path,
        "thumbnailPath": small_thumbnail_path,
        "previewPath": medium_thumbnail_path,
        "rating": rating,
        "is_edited": is_edited,
        "ratio": ratio
    })
}

pub fn emit_thumbnail_generated(
    app_handle: &AppHandle,
    path: &str,
    small_thumbnail_path: &str,
    medium_thumbnail_path: &str,
    rating: u8,
    is_edited: bool,
) {
    crate::library::offline::note_thumbnail(app_handle, path, small_thumbnail_path);
    let _ = app_handle.emit(
        "thumbnail-generated",
        thumbnail_payload(
            path,
            small_thumbnail_path,
            medium_thumbnail_path,
            rating,
            is_edited,
        ),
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

#[cfg(test)]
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
    let adjustments = rapidroom_thumbnails::thumbnail_adjustment_bytes(path_str);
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
        let _ = write_thumbnail_pair(&small_path, &small_data, &cache_path, &medium_data)
            .inspect_err(|error| {
                rapidroom_thumbnails::report_thumbnail_write_error(app_handle, path_str, error)
            });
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
#[path = "rapidroom_thumbnails_render_key_tests.rs"]
mod render_key_tests;

#[cfg(test)]
#[path = "rapidroom_thumbnails_source_cache_tests.rs"]
mod source_cache_tests;

#[cfg(test)]
#[path = "rapidroom_thumbnails_isolation_tests.rs"]
mod isolation_tests;
