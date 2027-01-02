//! RapidRoom-only export pipeline extensions extracted from `export/mod.rs` (#512).
//!
//! Keeps RapidRoom's Instagram framing/recipes, source-view rendering for denoiser
//! baking, Card-mode destination guards, collision-safe paired-original/mask path
//! reservation, atomic `.cube` output, headless recipe resolution, and MCP export
//! entrypoints out of upstream's `export/mod.rs`.

use std::borrow::Cow;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use image::{DynamicImage, GenericImageView, ImageBuffer, Luma, imageops};
use serde::Serialize;
use serde_json::Value;
#[cfg(feature = "mcp")]
use tauri::Manager;

use crate::adjustments::lut_processing::Lut;
use crate::app::launch_request::HeadlessExportSession;
use crate::app::settings::{AppSettings, load_settings};
use crate::app::state::AppState;
use crate::decode::as_shot::AsShot;
#[cfg(any(not(target_os = "android"), test))]
use crate::export::encode::write_export_bytes;
use crate::export::export_framing::InstagramFraming;
use crate::export::original::original_output_path;
use crate::export::rapidroom_versions::ExportVersion;
#[cfg(feature = "mcp")]
use crate::export::settings::ExportRequest;
use crate::export::settings::{
    ConflictAction, ExportAdjustmentsMode, ExportSettings, TiffBitDepth, configure_instagram_output,
};
use crate::library::sidecars::parse_virtual_path;
use crate::masks::generation::{
    MaskContent, MaskDefinition, build_warped_image_for_masks, generate_mask_bitmap,
    parse_mask_definitions,
};
use crate::metadata::sidecar::ImageMetadata;
use crate::render::adjustment_utils::{apply_spatial_transformations, is_effect_enabled};
use crate::render::color_space::OutputColorSpace;
use crate::render::geometry::apply_geometry_warp;
use crate::render::gpu::context::GpuContext;
use crate::render::gpu::output::process_and_get_dynamic_image_with_precision;
use crate::render::gpu::processor::{RenderOutputPrecision, RenderRequest};
use crate::render::source::{RenderSource, fit_to_gpu};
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
        let retouched = if crate::retouch::live::patches_of(js_adjustments).is_empty() {
            None
        } else {
            // Repair the source before cropping. The CPU warp below applies the
            // lens vignette and chromatic correction to the baked pixels.
            let mut repair_adjustments = js_adjustments.clone();
            repair_adjustments["lensVignetteEnabled"] = false.into();
            repair_adjustments["lensTcaEnabled"] = false.into();
            repair_adjustments["autoLateralCa"] = false.into();
            crate::retouch::inpainting::retouched_base(
                context,
                base_image,
                path,
                &repair_adjustments,
                is_raw,
                None,
            )
            .map_err(|e| format!("Cannot composite source repairs: {e}"))?
        };
        let (cropped, offset) = match &retouched {
            Some(base) => {
                let (cropped, offset) =
                    prepare_source_view(base, path, js_adjustments, Some(limit))?;
                (Cow::Owned(cropped.into_owned()), offset)
            }
            None => prepare_source_view(base_image, path, js_adjustments, Some(limit))?,
        };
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
        let source =
            RenderSource::edited(&fitted, options.job_hash, path, js_adjustments).scaled(scale);
        let crop_offset = source.crop_offset();
        source.retouched(scale, crop_offset, is_raw)
    };
    let crop_offset = baked_crop.unwrap_or_else(|| source.crop_offset());
    let (img_w, img_h) = source.size();
    // The baked source carries no warp, but the motion-blur depth map still
    // needs the lens/transform warp, as `MotionBlurs::new(path, ..)` applied before.
    let blur_source = baked_crop
        .is_some()
        .then(|| RenderSource::edited(&fitted, options.job_hash, path, js_adjustments));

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
                MaskContent::of(js_adjustments, warped_image.as_ref()),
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
            camera_profile: crate::adjustments::dcp::library::table_lut(
                js_adjustments,
                is_raw,
                options.as_shot,
            ),
            roi: None,
            hsl_probe: false,
            motion_blur: crate::effects::motion_blur::MotionBlurs::new(
                blur_source.as_ref().unwrap_or(&source),
                (img_w, img_h),
                crop_offset,
                base_image.width().max(base_image.height()) as f32 * fit_scale,
            ),
        },
        debug_tag,
        options.output_precision,
    )
}

pub(crate) fn apply_instagram_framing(
    image: DynamicImage,
    path: &str,
    js_adjustments: &Value,
    framing: Option<&InstagramFraming>,
    export_settings: &ExportSettings,
) -> DynamicImage {
    if let Some(instagram) = &export_settings.instagram {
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
    }
}

pub(crate) fn ensure_export_destination_writable(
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

pub(crate) fn collect_source_paths(
    export_items: &[(usize, String, Option<usize>)],
) -> Arc<Vec<PathBuf>> {
    Arc::new(
        export_items
            .iter()
            .map(|(_, path, _)| parse_virtual_path(path).0)
            .collect(),
    )
}

pub(crate) fn prepare_instagram_settings(
    export_settings: &mut ExportSettings,
    extension: &str,
) -> Result<(), String> {
    if export_settings.instagram.is_some() {
        if !matches!(extension, "jpg" | "jpeg") {
            return Err("Instagram recipes require JPEG output".to_owned());
        }
        configure_instagram_output(export_settings);
    }
    Ok(())
}

pub(crate) fn validate_instagram_destination(
    export_settings: &ExportSettings,
    actual_output_format: &str,
) -> Result<(), String> {
    if export_settings.instagram.is_some()
        && !matches!(actual_output_format.to_lowercase().as_str(), "jpg" | "jpeg")
    {
        return Err("Instagram recipes require a .jpg or .jpeg destination".to_owned());
    }
    Ok(())
}

/// Where an export is written.
#[derive(Debug, PartialEq)]
pub(crate) struct ReservedPath {
    pub path: PathBuf,
    /// Whether a file of that name may be replaced.
    pub may_replace: bool,
    /// The name got a number although the preset does not keep both.
    pub is_numbered: bool,
}

/// `is_own_number` tells the numbered files of the same export done before from all others.
#[allow(clippy::too_many_arguments)]
pub(crate) fn reserve_item_output_paths(
    mut output_path: PathBuf,
    new_stem: &str,
    extension: &str,
    is_single_explicit_file: bool,
    on_conflict: ConflictAction,
    export_original: bool,
    source_paths: &[PathBuf],
    is_own_number: impl Fn(&Path) -> bool,
    used: &mut HashSet<PathBuf>,
) -> Result<ReservedPath, String> {
    let replaces = on_conflict.replaces();
    if is_single_explicit_file {
        if export_destination_is_source(&output_path, source_paths)
            || (export_original
                && export_destination_is_source(&original_output_path(&output_path), source_paths))
        {
            return Err("Export destination is a source photo. Choose another name.".into());
        }
        if export_original {
            used.insert(export_destination_identity(&original_output_path(
                &output_path,
            )));
        }
        used.insert(export_destination_identity(&output_path));
        return Ok(ReservedPath {
            path: output_path,
            may_replace: replaces,
            is_numbered: false,
        });
    }

    let parent_dir = output_path.parent().unwrap_or(Path::new("")).to_path_buf();
    let stem = output_path
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_else(|| new_stem.to_owned());
    let output_extension = output_path
        .extension()
        .map(|ext| ext.to_string_lossy().into_owned())
        .unwrap_or_else(|| extension.to_owned());
    let mut counter = 1;
    let exists = |path: &Path| path.symlink_metadata().is_ok();
    let is_taken = |path: &PathBuf, has_number: bool| {
        used.contains(&export_destination_identity(path))
            || (exists(path)
                && if has_number {
                    !is_own_number(path)
                } else {
                    on_conflict == ConflictAction::CreateUnique
                })
            || export_destination_is_source(path, source_paths)
            || path.is_dir()
    };

    while is_taken(&output_path, counter > 1)
        || (export_original && is_taken(&original_output_path(&output_path), counter > 1))
    {
        output_path = parent_dir.join(format!("{}_{}.{}", stem, counter, output_extension));
        counter += 1;
    }
    if export_original {
        used.insert(export_destination_identity(&original_output_path(
            &output_path,
        )));
    }
    used.insert(export_destination_identity(&output_path));
    let has_number = counter > 1;
    Ok(ReservedPath {
        may_replace: replaces
            && (!has_number
                || exists(&output_path)
                || (export_original && exists(&original_output_path(&output_path)))),
        is_numbered: has_number && on_conflict != ConflictAction::CreateUnique,
        path: output_path,
    })
}

pub(crate) fn load_export_sidecar(
    sidecar_path: &Path,
    source_path: &Path,
    settings: &AppSettings,
    adjustments_mode: &ExportAdjustmentsMode,
    is_current_edit: bool,
) -> Result<ImageMetadata, String> {
    let uses_fresh_sidecar = match adjustments_mode {
        ExportAdjustmentsMode::UseSidecars {
            active_adjustments, ..
        } => !is_current_edit || active_adjustments.is_none(),
        ExportAdjustmentsMode::GlobalOverride(_) => false,
    };
    // Never the photo without its edits because they can't be read (#1193).
    let mut metadata =
        crate::metadata::sidecar::try_load_sidecar(sidecar_path).map_err(|e| e.to_string())?;
    if uses_fresh_sidecar {
        crate::library::sidecars::apply_raw_defaults_and_resolve_auto_lens(
            &mut metadata,
            source_path,
            sidecar_path,
            settings,
            crate::adjustments::lens_correction::database(),
        );
    } else {
        metadata = crate::metadata::sidecar::with_camera_crop(metadata, source_path);
    }
    Ok(crate::metadata::xmp::rapidroom::with_shown_values(
        source_path,
        sidecar_path,
        metadata,
    ))
}

pub(crate) fn resolve_instagram_framing(
    export_settings: &ExportSettings,
    image_path_str: &str,
    sidecar: &ImageMetadata,
) -> Option<InstagramFraming> {
    export_settings.instagram.as_ref().and_then(|instagram| {
        instagram
            .frames_by_path
            .get(image_path_str)
            .cloned()
            .or_else(|| {
                sidecar
                    .export_framing
                    .as_ref()
                    .and_then(|v| serde_json::from_value(v["instagram"].clone()).ok())
            })
    })
}

#[cfg(not(target_os = "android"))]
pub(crate) fn write_cube_export(
    output_path: &Path,
    cube_bytes: &[u8],
    export_settings: &ExportSettings,
) -> Result<(), String> {
    write_export_bytes(output_path, cube_bytes, export_settings.allows_overwrite())
        .map_err(|e| e.to_string())
}

pub(crate) fn instagram_output_folder<'a>(
    export_settings: &ExportSettings,
    is_explicit_file_path: bool,
    output_folder_path: &'a Path,
) -> Option<&'a Path> {
    export_settings.instagram.as_ref().and_then(|_| {
        if export_settings.destination_type.as_deref() == Some("originalFolder") {
            None
        } else if is_explicit_file_path {
            output_folder_path.parent()
        } else {
            Some(output_folder_path)
        }
    })
}

pub(crate) fn format_export_errors(errors: &[String]) -> String {
    match errors {
        [error] => error.clone(),
        _ => format!(
            "{} exports failed:\n  {}",
            errors.len(),
            errors.join("\n  ")
        ),
    }
}

/// One version per `--preset`, or one from the flags alone.
pub(crate) fn headless_export_versions(
    session: &HeadlessExportSession,
    app_handle: &tauri::AppHandle,
) -> Result<Vec<ExportVersion>, String> {
    if session.presets.is_empty() {
        return Ok(vec![headless_export_version(session, None, app_handle)?]);
    }
    session
        .presets
        .iter()
        .map(|preset| headless_export_version(session, Some(preset), app_handle))
        .collect()
}

fn headless_export_version(
    session: &HeadlessExportSession,
    preset: Option<&String>,
    app_handle: &tauri::AppHandle,
) -> Result<ExportVersion, String> {
    let mut name = String::new();
    let (mut settings, preset_format) = match preset {
        Some(query) => {
            let user_presets = load_settings(app_handle.clone())
                .map(|settings| settings.export_presets)
                .unwrap_or_default();
            let preset = crate::export::export_recipes::find_export_preset(&user_presets, query)?;
            cli_println!("Using export preset \"{}\".", preset.name);
            name.clone_from(&preset.name);
            let settings = crate::export::export_recipes::preset_to_export_settings(&preset)?;
            (
                settings,
                Some(crate::export::export_recipes::preset_output_format(&preset)),
            )
        }
        None => (
            ExportSettings {
                print_profile: None,
                instagram: None,
                dpi: None,
                jpeg_quality: 90,
                tiff_bit_depth: TiffBitDepth::default(),
                jxl_bit_depth: Default::default(),
                color_space: OutputColorSpace::default(),
                hdr: false,
                hdr_headroom: crate::render::hdr::Headroom::DEFAULT_STOPS,
                resize: None,
                border: None,
                pad: None,
                keep_metadata: false,
                preserve_timestamps: true,
                strip_gps: false,
                strip_private_metadata: true,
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
    if let Some(depth) = session.jxl_bit_depth {
        settings.jxl_bit_depth = depth;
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
    settings.print_profile = session.print_profile.clone();
    if settings.keep_metadata
        && let Err(e) = crate::catalog::keywords::read_tree()
    {
        cli_eprintln!(
            "Warning: exporting without keywords, because private ones can't be told apart. {e}"
        );
    }

    let format = session
        .format
        .clone()
        .or(preset_format)
        .unwrap_or_else(|| "jpeg".to_string());
    Ok(ExportVersion {
        name,
        ..ExportVersion::single(session.output.clone(), settings, format)
    })
}

#[cfg(feature = "mcp")]
pub(crate) async fn export_request_and_wait(
    request: ExportRequest,
    app_handle: tauri::AppHandle,
) -> Result<ExportRunResult, String> {
    let app_handle_for_state = app_handle.clone();
    let state = app_handle_for_state.state::<AppState>();
    let result = super::export_images_and_wait(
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
    if result.skipped > 0 {
        log::info!("Export skipped {} existing files", result.skipped);
    }
    Ok(result)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportSizeClamp {
    pub requested_width: u32,
    pub requested_height: u32,
    pub actual_width: u32,
    pub actual_height: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportClampedItem {
    pub path: String,
    pub requested_width: u32,
    pub requested_height: u32,
    pub actual_width: u32,
    pub actual_height: u32,
    pub max_texture_dimension: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportClampPreflight {
    pub max_texture_dimension: u32,
    pub clamped: Vec<ExportClampedItem>,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct ExportRunResult {
    pub skipped: usize,
    pub clamped: Vec<ExportClampedItem>,
}

pub(super) fn rendered_dimensions_for_base(
    base_size: (u32, u32),
    scale: f32,
    adjustments: &Value,
) -> (u32, u32) {
    let mut frame = crate::render::source::Frame::from_adjustments(adjustments);
    if adjustments["crop"]["unit"].as_str() == Some("%") {
        let (width, height) = frame.oriented_size(base_size);
        frame.crop = crate::render::geometry::crop_in_pixels(
            &adjustments["crop"],
            f64::from(width),
            f64::from(height),
        );
    } else {
        frame = frame.scale_crop(scale as f64);
    }
    frame.size(base_size)
}

fn resize_dictates_output(src_w: u32, src_h: u32, settings: &ExportSettings) -> bool {
    if settings.instagram.is_some() {
        return true;
    }
    let Some(resize_opts) = &settings.resize else {
        return false;
    };
    if !resize_opts.dont_enlarge {
        return true;
    }
    let pre = crate::export::geometry::pre_resize_canvas_size(src_w, src_h, settings);
    match resize_opts.mode {
        crate::export::settings::ResizeMode::LongEdge => {
            pre.canvas_w.max(pre.canvas_h) > resize_opts.value
        }
        crate::export::settings::ResizeMode::ShortEdge => {
            pre.canvas_w.min(pre.canvas_h) > resize_opts.value
        }
        crate::export::settings::ResizeMode::Width => pre.canvas_w > resize_opts.value,
        crate::export::settings::ResizeMode::Height => pre.canvas_h > resize_opts.value,
    }
}

pub(crate) fn compute_export_size_clamp_for_base(
    base_size: (u32, u32),
    base_scale: f32,
    adjustments: &Value,
    export_settings: &ExportSettings,
    output_format: &str,
    max_texture_dimension: u32,
) -> Option<ExportSizeClamp> {
    if output_format.eq_ignore_ascii_case("cube")
        || export_settings.instagram.is_some()
        || base_size.0 == 0
        || base_size.1 == 0
        || max_texture_dimension == 0
    {
        return None;
    }

    let fitted_base = crate::render::image_processing::fitted_size(
        base_size,
        (max_texture_dimension, max_texture_dimension),
    )?;
    let fit_scale = fitted_base.0 as f32 / base_size.0 as f32;

    let unclamped_render = rendered_dimensions_for_base(base_size, base_scale, adjustments);
    let clamped_render =
        rendered_dimensions_for_base(fitted_base, fit_scale * base_scale, adjustments);

    if resize_dictates_output(clamped_render.0, clamped_render.1, export_settings) {
        return None;
    }

    let (requested_width, requested_height) = crate::export::geometry::compute_export_output_size(
        unclamped_render.0,
        unclamped_render.1,
        export_settings,
    );
    let (actual_width, actual_height) = crate::export::geometry::compute_export_output_size(
        clamped_render.0,
        clamped_render.1,
        export_settings,
    );

    (actual_width < requested_width || actual_height < requested_height).then_some(
        ExportSizeClamp {
            requested_width,
            requested_height,
            actual_width,
            actual_height,
        },
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn report_export_clamp(
    path: &str,
    base_size: (u32, u32),
    base_scale: f32,
    adjustments: &Value,
    export_settings: &ExportSettings,
    output_format: &str,
    max_texture_dimension: u32,
    actual: (u32, u32),
) -> Option<ExportClampedItem> {
    let clamp = compute_export_size_clamp_for_base(
        base_size,
        base_scale,
        adjustments,
        export_settings,
        output_format,
        max_texture_dimension,
    )?;
    log::warn!(
        "Export for '{}' shrunk to GPU texture limit ({} px): requested {}x{}, actual {}x{}",
        path,
        max_texture_dimension,
        clamp.requested_width,
        clamp.requested_height,
        actual.0,
        actual.1,
    );
    Some(ExportClampedItem {
        path: path.to_string(),
        requested_width: clamp.requested_width,
        requested_height: clamp.requested_height,
        actual_width: actual.0,
        actual_height: actual.1,
        max_texture_dimension,
    })
}

pub(crate) fn compute_export_size_clamp_for_source(
    source_size: (u32, u32),
    adjustments: &Value,
    export_settings: &ExportSettings,
    output_format: &str,
    max_texture_dimension: u32,
) -> Option<ExportSizeClamp> {
    let upscale = crate::export::geometry::upscale_factor(adjustments);
    let base_size = (
        source_size.0.saturating_mul(upscale),
        source_size.1.saturating_mul(upscale),
    );
    compute_export_size_clamp_for_base(
        base_size,
        upscale as f32,
        adjustments,
        export_settings,
        output_format,
        max_texture_dimension,
    )
}

#[tauri::command]
pub async fn check_export_gpu_limit(
    paths: Vec<String>,
    export_settings: ExportSettings,
    output_format: String,
    current_edit_path: Option<String>,
    current_edit_adjustments: Option<Value>,
    state: tauri::State<'_, AppState>,
    app_handle: tauri::AppHandle,
) -> Result<ExportClampPreflight, String> {
    if paths.is_empty()
        || output_format.eq_ignore_ascii_case("cube")
        || export_settings.instagram.is_some()
        || export_settings
            .resize
            .as_ref()
            .is_some_and(|resize| !resize.dont_enlarge)
    {
        return Ok(ExportClampPreflight {
            max_texture_dimension: 0,
            clamped: Vec::new(),
        });
    }

    let context = crate::render::gpu::context::get_or_init_gpu_context(&state, &app_handle)?;
    let max_texture_dimension = context.limits.max_texture_dimension_2d;
    let loaded_original = state
        .original_image
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .map(|loaded| {
            (
                parse_virtual_path(&loaded.path).0,
                loaded.image.dimensions(),
            )
        });
    let app_settings = load_settings(app_handle).unwrap_or_default();

    let clamped = tokio::task::spawn_blocking(move || {
        let mut clamped = Vec::new();
        for image_path_str in paths {
            let (source_path, sidecar_path) = parse_virtual_path(&image_path_str);
            let is_current_edit = Some(&image_path_str) == current_edit_path.as_ref();
            let source_size = loaded_original
                .as_ref()
                .filter(|(loaded_path, _)| *loaded_path == source_path)
                .map(|(_, dims)| *dims)
                .or_else(|| {
                    crate::decode::image_loader::still_frame(&source_path, &app_settings)
                        .map(|(size, _)| size)
                });
            let Some(source_size) = source_size else {
                continue;
            };

            let adjustments = match (is_current_edit, current_edit_adjustments.as_ref()) {
                (true, Some(adj)) => adj.clone(),
                _ => {
                    let sidecar = crate::metadata::sidecar::load_sidecar_with_camera_crop(
                        &sidecar_path,
                        &source_path,
                    );
                    crate::adjustments::develop_defaults::resolve(
                        &sidecar.adjustments,
                        &source_path,
                    )
                    .into_owned()
                }
            };

            if let Some(clamp) = compute_export_size_clamp_for_source(
                source_size,
                &adjustments,
                &export_settings,
                &output_format,
                max_texture_dimension,
            ) {
                clamped.push(ExportClampedItem {
                    path: image_path_str,
                    requested_width: clamp.requested_width,
                    requested_height: clamp.requested_height,
                    actual_width: clamp.actual_width,
                    actual_height: clamp.actual_height,
                    max_texture_dimension,
                });
            }
        }
        clamped
    })
    .await
    .map_err(|e| format!("Failed to check export GPU size limit: {e}"))?;

    Ok(ExportClampPreflight {
        max_texture_dimension,
        clamped,
    })
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn reserve_mask_export_paths(
    directory: &Path,
    stem: &str,
    index: usize,
    extension: &str,
    overwrite: bool,
    sources: &[PathBuf],
    is_own_number: impl Fn(&Path) -> bool,
    used: &mut HashSet<PathBuf>,
) -> (ReservedPath, ReservedPath) {
    let mut reserve = |name: String, ext: &str| {
        reserve_export_path(
            directory.join(format!("{name}.{ext}")),
            &name,
            ext,
            overwrite,
            sources,
            &is_own_number,
            used,
        )
    };
    let image = reserve(format!("{stem}_mask_{index}_image"), extension);
    let alpha = reserve(format!("{stem}_mask_{index}_alpha"), "png");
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
    is_own_number: impl Fn(&Path) -> bool,
    used: &mut HashSet<PathBuf>,
) -> ReservedPath {
    let exists = |path: &Path| path.symlink_metadata().is_ok();
    let parent = output.parent().unwrap_or(Path::new("")).to_path_buf();
    let mut counter = 1;
    while used.contains(&export_destination_identity(&output))
        || (exists(&output) && !(overwrite_existing && (counter == 1 || is_own_number(&output))))
        || export_destination_is_source(&output, sources)
        || output.is_dir()
    {
        output = parent.join(format!("{stem}_{counter}.{extension}"));
        counter += 1;
    }
    used.insert(export_destination_identity(&output));
    ReservedPath {
        may_replace: overwrite_existing && (counter == 1 || exists(&output)),
        is_numbered: overwrite_existing && counter > 1,
        path: output,
    }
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

    // No earlier export wrote a numbered file here. `rapidroom_records_tests.rs` has those.
    fn reserve_export_path(
        output: PathBuf,
        stem: &str,
        extension: &str,
        overwrite: bool,
        sources: &[PathBuf],
        used: &mut HashSet<PathBuf>,
    ) -> PathBuf {
        super::reserve_export_path(output, stem, extension, overwrite, sources, |_| false, used)
            .path
    }

    #[test]
    fn overwrite_applies_only_to_the_name_requested_by_the_preset() {
        for action in [
            ConflictAction::CreateUnique,
            ConflictAction::Overwrite,
            ConflictAction::OverwriteIfChanged,
            ConflictAction::Skip,
        ] {
            let dir = tempfile::tempdir().unwrap();
            let file = |name: &str| dir.path().join(name);
            fs::write(file("A_1.jpg"), b"unrelated").unwrap();
            let mut used = HashSet::new();
            let mut reserve = |action| {
                reserve_item_output_paths(
                    file("A.jpg"),
                    "A",
                    "jpg",
                    false,
                    action,
                    false,
                    &[],
                    |_| false,
                    &mut used,
                )
                .unwrap()
            };
            let first = reserve(ConflictAction::CreateUnique).path;
            assert_eq!(first, file("A.jpg"));
            write_export_bytes(&first, b"first", false).unwrap();
            let second = reserve(action);
            assert_eq!(second.path, file("A_2.jpg"));
            assert_eq!(
                second.is_numbered,
                action != ConflictAction::CreateUnique,
                "{action:?}"
            );
            write_export_bytes(&second.path, b"second", second.may_replace).unwrap();
            assert_eq!(fs::read(file("A_1.jpg")).unwrap(), b"unrelated");
            assert!(write_export_bytes(&second.path, b"late", second.may_replace).is_err());
            assert_eq!(fs::read(second.path).unwrap(), b"second");
        }
    }

    #[test]
    fn numbering_avoids_sources_and_their_paired_originals() {
        let dir = tempfile::tempdir().unwrap();
        let file = |name: &str| dir.path().join(name);
        fs::write(file("A.jpg"), b"selected").unwrap();
        fs::write(file("A_1_original.jpg"), b"unrelated").unwrap();
        let reserve = |sources: &[PathBuf]| {
            let reserved = reserve_item_output_paths(
                file("A.jpg"),
                "A",
                "jpg",
                false,
                ConflictAction::Overwrite,
                true,
                sources,
                |_| false,
                &mut HashSet::new(),
            )
            .unwrap();
            (reserved.path, reserved.may_replace)
        };
        assert_eq!(reserve(&[]), (file("A.jpg"), true));
        assert_eq!(reserve(&[file("A.jpg")]), (file("A_2.jpg"), false));
    }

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
        let (image, alpha) = reserve_mask_export_paths(
            dir.path(),
            "photo",
            0,
            "jpeg",
            true,
            &sources,
            |_| false,
            &mut used,
        );
        let (replace_image, replace_alpha) = (image.may_replace, alpha.may_replace);
        let (image, alpha) = (image.path, alpha.path);
        assert_eq!(image, dir.path().join("photo_mask_0_image_1.jpeg"));
        assert_eq!(alpha, dir.path().join("photo_mask_0_alpha_1.png"));
        write_export_bytes(&image, b"new mask image", replace_image).unwrap();
        write_export_bytes(&alpha, b"new mask alpha", replace_alpha).unwrap();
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
        fs::write(dir.path().join("photo_mask_0_image_1.jpeg"), b"unrelated").unwrap();
        let (image, alpha) = reserve_mask_export_paths(
            dir.path(),
            "photo",
            0,
            "jpeg",
            true,
            &[],
            |_| false,
            &mut used,
        );
        assert!(!image.may_replace && !alpha.may_replace);
        assert_eq!(image.path, dir.path().join("photo_mask_0_image_2.jpeg"));
        assert_eq!(alpha.path, dir.path().join("photo_mask_0_alpha_1.png"));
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
            let (image, _) = reserve_mask_export_paths(
                &real,
                "triage",
                0,
                "jpeg",
                true,
                &[],
                |_| false,
                &mut used,
            );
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
            assert!(used.contains(&export_destination_identity(&image.path)));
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

#[cfg(test)]
mod export_gpu_limit_tests {
    use super::*;
    use crate::export::export_framing::{InstagramExport, InstagramRatio};
    use crate::export::settings::{ResizeMode, ResizeOptions};
    use serde_json::json;
    use std::collections::HashMap;

    fn default_export_settings() -> ExportSettings {
        serde_json::from_value(json!({
            "jpegQuality": 90,
            "resize": null,
            "keepMetadata": true,
            "stripGps": false,
            "filenameTemplate": null,
            "watermark": null
        }))
        .unwrap()
    }

    #[test]
    fn panorama_exceeding_gpu_limit_reports_requested_and_clamped_sizes() {
        let settings = default_export_settings();
        assert_eq!(
            compute_export_size_clamp_for_source(
                (24_000, 8_000),
                &json!({}),
                &settings,
                "tiff",
                16_384,
            ),
            Some(ExportSizeClamp {
                requested_width: 24_000,
                requested_height: 8_000,
                actual_width: 16_384,
                actual_height: 5_461,
            })
        );
    }

    #[test]
    fn exact_gpu_limit_boundary_does_not_clamp_and_one_pixel_over_does() {
        let settings = default_export_settings();
        assert_eq!(
            compute_export_size_clamp_for_source(
                (16_384, 9_216),
                &json!({}),
                &settings,
                "tiff",
                16_384,
            ),
            None
        );
        assert_eq!(
            compute_export_size_clamp_for_source(
                (16_385, 10_000),
                &json!({}),
                &settings,
                "tiff",
                16_384,
            ),
            Some(ExportSizeClamp {
                requested_width: 16_385,
                requested_height: 10_000,
                actual_width: 16_384,
                actual_height: 9_999,
            })
        );
    }

    #[test]
    fn uses_device_limit_rather_than_hardcoded_16384() {
        let settings = default_export_settings();
        assert_eq!(
            compute_export_size_clamp_for_source(
                (10_000, 4_000),
                &json!({}),
                &settings,
                "jpeg",
                8_192,
            ),
            Some(ExportSizeClamp {
                requested_width: 10_000,
                requested_height: 4_000,
                actual_width: 8_192,
                actual_height: 3_277,
            })
        );
    }

    #[test]
    fn resize_below_limit_does_not_warn_while_dont_enlarge_above_limit_does() {
        let mut down_settings = default_export_settings();
        down_settings.resize = Some(ResizeOptions {
            mode: ResizeMode::LongEdge,
            value: 4_000,
            dont_enlarge: true,
        });
        assert_eq!(
            compute_export_size_clamp_for_source(
                (24_000, 8_000),
                &json!({}),
                &down_settings,
                "jpeg",
                16_384,
            ),
            None
        );

        let mut large_dont_enlarge = default_export_settings();
        large_dont_enlarge.resize = Some(ResizeOptions {
            mode: ResizeMode::LongEdge,
            value: 20_000,
            dont_enlarge: true,
        });
        assert_eq!(
            compute_export_size_clamp_for_source(
                (24_000, 8_000),
                &json!({}),
                &large_dont_enlarge,
                "jpeg",
                16_384,
            ),
            Some(ExportSizeClamp {
                requested_width: 20_000,
                requested_height: 6_667,
                actual_width: 16_384,
                actual_height: 5_461,
            })
        );

        let mut large_allow_enlarge = large_dont_enlarge;
        large_allow_enlarge.resize.as_mut().unwrap().dont_enlarge = false;
        assert_eq!(
            compute_export_size_clamp_for_source(
                (24_000, 8_000),
                &json!({}),
                &large_allow_enlarge,
                "jpeg",
                16_384,
            ),
            None
        );
    }

    #[test]
    fn respects_orientation_crop_and_ai_upscale() {
        let settings = default_export_settings();
        assert_eq!(
            compute_export_size_clamp_for_source(
                (24_000, 8_000),
                &json!({ "orientationSteps": 1 }),
                &settings,
                "tiff",
                16_384,
            ),
            Some(ExportSizeClamp {
                requested_width: 8_000,
                requested_height: 24_000,
                actual_width: 5_461,
                actual_height: 16_384,
            })
        );

        assert_eq!(
            compute_export_size_clamp_for_source(
                (24_000, 8_000),
                &json!({
                    "crop": { "unit": "%", "x": 0.0, "y": 0.0, "width": 50.0, "height": 100.0 }
                }),
                &settings,
                "tiff",
                16_384,
            ),
            Some(ExportSizeClamp {
                requested_width: 12_000,
                requested_height: 8_000,
                actual_width: 8_192,
                actual_height: 5_461,
            })
        );

        assert_eq!(
            compute_export_size_clamp_for_source(
                (9_504, 6_336),
                &json!({ "aiUpscaleEnabled": true }),
                &settings,
                "tiff",
                16_384,
            ),
            Some(ExportSizeClamp {
                requested_width: 19_008,
                requested_height: 12_672,
                actual_width: 16_384,
                actual_height: 10_923,
            })
        );
    }

    #[test]
    fn cube_lut_and_instagram_exports_never_clamp() {
        let mut settings = default_export_settings();
        assert_eq!(
            compute_export_size_clamp_for_source(
                (24_000, 8_000),
                &json!({}),
                &settings,
                "cube",
                16_384,
            ),
            None
        );

        settings.instagram = Some(InstagramExport {
            ratio: InstagramRatio::Portrait,
            frames_by_path: HashMap::new(),
        });
        assert_eq!(
            compute_export_size_clamp_for_source(
                (24_000, 8_000),
                &json!({}),
                &settings,
                "jpeg",
                16_384,
            ),
            None
        );
    }
}
