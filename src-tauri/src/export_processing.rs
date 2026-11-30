use crate::adjustment_utils::apply_spatial_transformations;
use std::borrow::Cow;
use std::collections::HashMap;
use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use image::codecs::jpeg::{JpegEncoder, PixelDensity};
use image::codecs::png::PngEncoder;
use image::{
    DynamicImage, GenericImageView, GrayImage, ImageBuffer, ImageEncoder, ImageFormat, Luma,
    imageops,
};
use jxl_encoder::{
    LosslessConfig, LossyConfig, PixelLayout,
    api::{calibrated_jxl_quality, quality_to_distance},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tauri::Emitter;
use tauri::Manager;

use crate::AppState;
use crate::app_settings::AppSettings;
use crate::baseline_exposure::BaselineOptions;
use crate::exif_processing;
use crate::file_management::{
    generate_filename_from_template, parse_virtual_path, read_file_mapped,
};
use crate::formats::is_raw_file;
use crate::image_loader::{load_base_image_from_bytes, prepare_base_image_cow};
use crate::image_processing::{
    AllAdjustments, GpuContext, RenderOptions, RenderOutputPrecision, RenderRequest,
    get_all_adjustments_from_json, get_or_init_gpu_context, process_and_get_dynamic_image,
    process_and_get_dynamic_image_with_precision, resolve_render_options_from_handle,
};
use crate::lut_processing::{
    convert_image_to_cube_lut, generate_identity_lut_image, get_or_load_lut,
};
use crate::mask_generation::{MaskDefinition, build_warped_image_for_masks, generate_mask_bitmap};
use crate::output_sharpening::{OutputSharpening, apply_output_sharpening};
use crate::tiff_metadata::{TiffSamples, encode_tiff_with_metadata};

use crate::as_shot::as_shot;
use crate::cache_utils::{calculate_full_job_hash, calculate_transform_hash};
use crate::render_source::{RenderSource, fit_to_gpu, source_id};
use crate::{
    get_cached_or_generate_masks, hydrate_adjustments, load_settings, prepare_preview_source,
};

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Default)]
#[serde(try_from = "u8", into = "u8")]
pub enum TiffBitDepth {
    Eight = 8,
    #[default]
    Sixteen = 16,
}

impl TryFrom<u8> for TiffBitDepth {
    type Error = String;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match value {
            8 => Ok(Self::Eight),
            16 => Ok(Self::Sixteen),
            _ => Err(format!(
                "Invalid TIFF bit depth '{}'; expected 8 or 16.",
                value
            )),
        }
    }
}

impl From<TiffBitDepth> for u8 {
    fn from(value: TiffBitDepth) -> Self {
        value as u8
    }
}

#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub enum ResizeMode {
    LongEdge,
    ShortEdge,
    Width,
    Height,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct ResizeOptions {
    pub mode: ResizeMode,
    pub value: u32,
    pub dont_enlarge: bool,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
#[allow(clippy::enum_variant_names)]
pub enum BorderBasis {
    #[default]
    LongEdge,
    ShortEdge,
    EachEdge,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct BorderOptions {
    #[serde(default)]
    pub basis: BorderBasis,
    pub horizontal_percent: f32,
    pub vertical_percent: f32,
    pub color: String,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct PadOptions {
    pub ratio_width: f32,
    pub ratio_height: f32,
    pub color: String,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct ExportSettings {
    #[serde(default)]
    pub instagram: Option<crate::export_framing::InstagramExport>,
    #[serde(default, deserialize_with = "deserialize_export_dpi")]
    pub dpi: Option<u16>,
    pub jpeg_quality: u8,
    #[serde(default)]
    pub tiff_bit_depth: TiffBitDepth,
    pub resize: Option<ResizeOptions>,
    #[serde(default)]
    pub border: Option<BorderOptions>,
    #[serde(default)]
    pub pad: Option<PadOptions>,
    pub keep_metadata: bool,
    #[serde(default)]
    pub preserve_timestamps: bool,
    pub strip_gps: bool,
    pub filename_template: Option<String>,
    pub watermark: Option<WatermarkSettings>,
    #[serde(default)]
    pub export_masks: bool,
    #[serde(default)]
    pub preserve_folders: bool,
    #[serde(default)]
    pub destination_type: Option<String>,
    #[serde(default)]
    pub subfolder: Option<String>,
    #[serde(default)]
    pub export_original: Option<OriginalExportOptions>,
    #[serde(default)]
    pub output_sharpening: Option<OutputSharpening>,
    #[serde(default)]
    pub overwrite_existing: bool,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct OriginalExportOptions {
    pub crop: bool,
    pub keep_exposure: bool,
}

#[derive(Deserialize)]
struct OriginalAdjustmentKeys {
    preserved: Vec<String>,
    crop: Vec<String>,
}

fn original_adjustment_keys() -> &'static OriginalAdjustmentKeys {
    static KEYS: OnceLock<OriginalAdjustmentKeys> = OnceLock::new();
    KEYS.get_or_init(|| {
        serde_json::from_str(include_str!("../../src/utils/originalAdjustmentKeys.json"))
            .expect("originalAdjustmentKeys.json must be valid")
    })
}

fn original_export_adjustments(adjustments: &Value, options: &OriginalExportOptions) -> Value {
    let keys = original_adjustment_keys();
    let crop_keys: &[String] = if options.crop { &keys.crop } else { &[] };
    Value::Object(
        keys.preserved
            .iter()
            .chain(crop_keys)
            .map(String::as_str)
            .chain(options.keep_exposure.then_some("exposure"))
            .filter_map(|key| adjustments.get(key).map(|v| (key.to_string(), v.clone())))
            .collect(),
    )
}

fn original_output_path(output_path: &Path) -> PathBuf {
    let stem = output_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("export");
    let file_name = match output_path.extension().and_then(|e| e.to_str()) {
        Some(extension) => format!("{}_original.{}", stem, extension),
        None => format!("{}_original", stem),
    };
    output_path.with_file_name(file_name)
}

fn load_export_source_image(path: &str, settings: &AppSettings) -> Result<DynamicImage, String> {
    match read_file_mapped(Path::new(path)) {
        Ok(mmap) => load_base_image_from_bytes(&mmap, path, false, settings, None)
            .map_err(|e| format!("Failed to load from mmap: {}", e)),
        Err(_) => {
            let bytes = fs::read(path).map_err(|e| e.to_string())?;
            load_base_image_from_bytes(&bytes, path, false, settings, None)
                .map_err(|e| format!("Failed to load from bytes: {}", e))
        }
    }
}

fn configure_instagram_output(settings: &mut ExportSettings) {
    settings.jpeg_quality = 90;
    settings.strip_gps = true;
    settings.resize = None;
    settings.pad = None;
    settings.border = None;
    settings.watermark = None;
    settings.export_masks = false;
    settings.output_sharpening = Some(crate::output_sharpening::OutputSharpening {
        target: crate::output_sharpening::SharpenTarget::Screen,
        amount: crate::output_sharpening::SharpenAmount::Low,
    });
}

fn deserialize_export_dpi<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<u16>, D::Error> {
    let dpi = Option::<u16>::deserialize(deserializer)?;
    if dpi == Some(0) {
        return Err(serde::de::Error::custom("DPI must be between 1 and 65535"));
    }
    Ok(dpi)
}

#[cfg(feature = "mcp")]
pub(crate) struct ExportRequest {
    pub(crate) paths: Vec<String>,
    pub(crate) output_folder: String,
    pub(crate) base_origin_folders: Vec<String>,
    pub(crate) export_settings: ExportSettings,
    pub(crate) output_format: String,
    pub(crate) current_edit_path: Option<String>,
    pub(crate) current_edit_adjustments: Option<Value>,
}

#[derive(Clone)]
pub(crate) enum ExportAdjustmentsMode {
    UseSidecars {
        active_path: Option<String>,
        active_adjustments: Option<Value>,
    },
    GlobalOverride(Value),
}

#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub enum WatermarkAnchor {
    TopLeft,
    TopCenter,
    TopRight,
    CenterLeft,
    Center,
    CenterRight,
    BottomLeft,
    BottomCenter,
    BottomRight,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct WatermarkSettings {
    pub path: String,
    pub anchor: WatermarkAnchor,
    pub scale: f32,
    pub spacing: f32,
    pub opacity: f32,
}

struct WatermarkCacheEntry {
    path: String,
    modified: Option<std::time::SystemTime>,
    len: Option<u64>,
    image: Arc<DynamicImage>,
    scaled: Option<((u32, u32), Arc<DynamicImage>)>,
}

static WATERMARK_CACHE: Mutex<Option<WatermarkCacheEntry>> = Mutex::new(None);

struct WatermarkCacheGuard;

impl Drop for WatermarkCacheGuard {
    fn drop(&mut self) {
        *WATERMARK_CACHE.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
}

fn load_watermark_image(path: &str) -> Result<Arc<DynamicImage>, String> {
    let metadata = fs::metadata(path).ok();
    let modified = metadata.as_ref().and_then(|m| m.modified().ok());
    let len = metadata.as_ref().map(|m| m.len());
    let mut cache = WATERMARK_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(entry) = cache.as_ref()
        && entry.path == path
        && entry.modified.is_some()
        && entry.modified == modified
        && entry.len == len
    {
        return Ok(Arc::clone(&entry.image));
    }
    let image =
        Arc::new(image::open(path).map_err(|e| format!("Failed to open watermark image: {}", e))?);
    *cache = Some(WatermarkCacheEntry {
        path: path.to_string(),
        modified,
        len,
        image: Arc::clone(&image),
        scaled: None,
    });
    Ok(image)
}

fn scaled_watermark_image(
    path: &str,
    watermark_img: &Arc<DynamicImage>,
    new_wm_w: u32,
    new_wm_h: u32,
) -> Arc<DynamicImage> {
    {
        let cache = WATERMARK_CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = cache.as_ref()
            && entry.path == path
            && Arc::ptr_eq(&entry.image, watermark_img)
            && let Some((size, scaled)) = &entry.scaled
            && *size == (new_wm_w, new_wm_h)
        {
            return Arc::clone(scaled);
        }
    }
    let scaled = Arc::new(watermark_img.resize_exact(
        new_wm_w,
        new_wm_h,
        image::imageops::FilterType::Lanczos3,
    ));
    let mut cache = WATERMARK_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(entry) = cache.as_mut()
        && entry.path == path
        && Arc::ptr_eq(&entry.image, watermark_img)
    {
        entry.scaled = Some(((new_wm_w, new_wm_h), Arc::clone(&scaled)));
    }
    scaled
}

fn apply_watermark(
    base_image: &mut DynamicImage,
    watermark_settings: &WatermarkSettings,
) -> Result<(), String> {
    let watermark_img = load_watermark_image(&watermark_settings.path)?;

    let (base_w, base_h) = base_image.dimensions();
    let base_min_dim = base_w.min(base_h) as f32;

    let watermark_scale_factor =
        (base_min_dim * (watermark_settings.scale / 100.0)) / watermark_img.width().max(1) as f32;
    let new_wm_w = (watermark_img.width() as f32 * watermark_scale_factor).round() as u32;
    let new_wm_h = (watermark_img.height() as f32 * watermark_scale_factor).round() as u32;

    if new_wm_w == 0 || new_wm_h == 0 {
        return Ok(());
    }

    let scaled_watermark =
        scaled_watermark_image(&watermark_settings.path, &watermark_img, new_wm_w, new_wm_h);
    let opacity_factor = (watermark_settings.opacity / 100.0).clamp(0.0, 1.0);

    let spacing_pixels = (base_min_dim * (watermark_settings.spacing / 100.0)) as i64;
    let (wm_w, wm_h) = scaled_watermark.dimensions();

    let x = match watermark_settings.anchor {
        WatermarkAnchor::TopLeft | WatermarkAnchor::CenterLeft | WatermarkAnchor::BottomLeft => {
            spacing_pixels
        }
        WatermarkAnchor::TopCenter | WatermarkAnchor::Center | WatermarkAnchor::BottomCenter => {
            (base_w as i64 - wm_w as i64) / 2
        }
        WatermarkAnchor::TopRight | WatermarkAnchor::CenterRight | WatermarkAnchor::BottomRight => {
            base_w as i64 - wm_w as i64 - spacing_pixels
        }
    };

    let y = match watermark_settings.anchor {
        WatermarkAnchor::TopLeft | WatermarkAnchor::TopCenter | WatermarkAnchor::TopRight => {
            spacing_pixels
        }
        WatermarkAnchor::CenterLeft | WatermarkAnchor::Center | WatermarkAnchor::CenterRight => {
            (base_h as i64 - wm_h as i64) / 2
        }
        WatermarkAnchor::BottomLeft
        | WatermarkAnchor::BottomCenter
        | WatermarkAnchor::BottomRight => base_h as i64 - wm_h as i64 - spacing_pixels,
    };

    if matches!(
        base_image,
        DynamicImage::ImageRgb16(_) | DynamicImage::ImageRgba16(_)
    ) {
        let mut base_rgba = base_image.to_rgba16();
        let mut watermark_rgba = scaled_watermark.to_rgba16();
        for pixel in watermark_rgba.pixels_mut() {
            pixel[3] = (pixel[3] as f32 * opacity_factor).round() as u16;
        }
        image::imageops::overlay(&mut base_rgba, &watermark_rgba, x, y);
        *base_image = DynamicImage::ImageRgba16(base_rgba);
    } else if matches!(
        base_image,
        DynamicImage::ImageRgb32F(_) | DynamicImage::ImageRgba32F(_)
    ) {
        let mut base_rgba = base_image.to_rgba32f();
        let mut watermark_rgba = scaled_watermark.to_rgba32f();
        for pixel in watermark_rgba.pixels_mut() {
            pixel[3] *= opacity_factor;
        }
        image::imageops::overlay(&mut base_rgba, &watermark_rgba, x, y);
        *base_image = DynamicImage::ImageRgba32F(base_rgba);
    } else {
        let mut watermark_rgba = scaled_watermark.to_rgba8();
        for pixel in watermark_rgba.pixels_mut() {
            pixel[3] = (pixel[3] as f32 * opacity_factor).round() as u8;
        }
        if let DynamicImage::ImageRgba8(base_rgba) = base_image {
            image::imageops::overlay(base_rgba, &watermark_rgba, x, y);
        } else {
            let mut base_rgba = base_image.to_rgba8();
            image::imageops::overlay(&mut base_rgba, &watermark_rgba, x, y);
            *base_image = DynamicImage::ImageRgba8(base_rgba);
        }
    }

    Ok(())
}

const PAD_RATIO_EPSILON: f64 = 0.001;
const MAX_PAD_DIMENSION: u32 = 65_535;
const MAX_BORDER_PERCENT: f64 = 100.0;

#[derive(Debug, Clone, Copy)]
pub(crate) struct ExportGeometry {
    pub canvas_w: u32,
    pub canvas_h: u32,
    pub photo_w: u32,
    pub photo_h: u32,
    pub offset_x: u32,
    pub offset_y: u32,
    pub border_x: u32,
    pub border_y: u32,
}

impl ExportGeometry {
    fn has_border(&self) -> bool {
        self.border_x > 0 || self.border_y > 0
    }

    fn is_identity(&self) -> bool {
        self.canvas_w == self.photo_w && self.canvas_h == self.photo_h
    }
}

fn resize_fixes_width(mode: &ResizeMode, width: u32, height: u32) -> bool {
    match mode {
        ResizeMode::LongEdge => width >= height,
        ResizeMode::ShortEdge => width <= height,
        ResizeMode::Width => true,
        ResizeMode::Height => false,
    }
}

fn calculate_resize_target(
    current_w: u32,
    current_h: u32,
    resize_opts: &ResizeOptions,
) -> (u32, u32) {
    if resize_opts.dont_enlarge {
        let exceeds = match resize_opts.mode {
            ResizeMode::LongEdge => current_w.max(current_h) > resize_opts.value,
            ResizeMode::ShortEdge => current_w.min(current_h) > resize_opts.value,
            ResizeMode::Width => current_w > resize_opts.value,
            ResizeMode::Height => current_h > resize_opts.value,
        };
        if !exceeds {
            return (current_w, current_h);
        }
    }

    let value = resize_opts.value;
    if resize_fixes_width(&resize_opts.mode, current_w, current_h) {
        let h = (value as f32 * (current_h as f32 / current_w as f32)).round() as u32;
        (value, h)
    } else {
        let w = (value as f32 * (current_w as f32 / current_h as f32)).round() as u32;
        (w, value)
    }
}

fn parse_hex_color(hex: &str) -> Option<[u8; 3]> {
    let raw = hex.trim().trim_start_matches('#');
    let normalized: String = match raw.len() {
        3 => raw.chars().flat_map(|c| [c, c]).collect(),
        6 => raw.to_string(),
        8 => raw[..6].to_string(),
        _ => return None,
    };
    Some([
        u8::from_str_radix(&normalized[0..2], 16).ok()?,
        u8::from_str_radix(&normalized[2..4], 16).ok()?,
        u8::from_str_radix(&normalized[4..6], 16).ok()?,
    ])
}

fn fill_color(hex: Option<&str>) -> [u8; 3] {
    hex.and_then(parse_hex_color).unwrap_or([0, 0, 0])
}

fn resize_target(width: u32, height: u32, resize_opts: Option<&ResizeOptions>) -> (u32, u32) {
    match resize_opts {
        Some(opts) => calculate_resize_target(width, height, opts),
        None => (width, height),
    }
}

fn bordered_size(width: u32, height: u32, border_x: u32, border_y: u32) -> (u32, u32) {
    (
        width.saturating_add(border_x.saturating_mul(2)),
        height.saturating_add(border_y.saturating_mul(2)),
    )
}

fn exceeds_max_dimension(label: &str, width: u32, height: u32) -> bool {
    let exceeds = width > MAX_PAD_DIMENSION || height > MAX_PAD_DIMENSION;
    if exceeds {
        log::warn!(
            "{} {}x{} exceeds the maximum supported dimension; skipping.",
            label,
            width,
            height
        );
    }
    exceeds
}

fn calculate_pad_target(current_w: u32, current_h: u32, pad: &PadOptions) -> Option<(u32, u32)> {
    let ratio_w = pad.ratio_width as f64;
    let ratio_h = pad.ratio_height as f64;
    if !ratio_w.is_finite() || !ratio_h.is_finite() || ratio_w <= 0.0 || ratio_h <= 0.0 {
        return None;
    }

    let target_ratio = ratio_w / ratio_h;
    let original_ratio = current_w as f64 / current_h as f64;
    if (original_ratio - target_ratio).abs() < PAD_RATIO_EPSILON {
        return None;
    }

    let (new_w, new_h) = if original_ratio > target_ratio {
        (current_w, (current_w as f64 / target_ratio).round() as u32)
    } else {
        ((current_h as f64 * target_ratio).round() as u32, current_h)
    };

    let new_w = new_w.max(current_w);
    let new_h = new_h.max(current_h);

    if exceeds_max_dimension("Pad target", new_w, new_h)
        || (new_w == current_w && new_h == current_h)
    {
        return None;
    }

    Some((new_w, new_h))
}

fn calculate_border_thickness(
    src_w: u32,
    src_h: u32,
    border: &BorderOptions,
) -> Option<(u32, u32)> {
    let horizontal = border.horizontal_percent as f64;
    let vertical = border.vertical_percent as f64;
    if !horizontal.is_finite() || !vertical.is_finite() {
        return None;
    }

    if horizontal < 0.0
        || vertical < 0.0
        || horizontal > MAX_BORDER_PERCENT
        || vertical > MAX_BORDER_PERCENT
    {
        log::warn!(
            "Border percentages {}/{} are outside 0..={}; skipping border.",
            horizontal,
            vertical,
            MAX_BORDER_PERCENT
        );
        return None;
    }

    let (basis_x, basis_y) = match border.basis {
        BorderBasis::LongEdge => {
            let edge = src_w.max(src_h) as f64;
            (edge, edge)
        }
        BorderBasis::ShortEdge => {
            let edge = src_w.min(src_h) as f64;
            (edge, edge)
        }
        BorderBasis::EachEdge => (src_w as f64, src_h as f64),
    };

    let border_x = (basis_x * horizontal / 100.0).round() as u32;
    let border_y = (basis_y * vertical / 100.0).round() as u32;

    if border_x == 0 && border_y == 0 {
        return None;
    }

    let (bordered_w, bordered_h) = bordered_size(src_w, src_h, border_x, border_y);
    if exceeds_max_dimension("Bordered size", bordered_w, bordered_h) {
        return None;
    }

    Some((border_x, border_y))
}

fn compute_export_geometry(
    src_w: u32,
    src_h: u32,
    settings: &ExportSettings,
) -> Option<ExportGeometry> {
    if src_w == 0 || src_h == 0 {
        return None;
    }

    let border = settings
        .border
        .as_ref()
        .and_then(|border| calculate_border_thickness(src_w, src_h, border));
    let (border_src_x, border_src_y) = border.unwrap_or((0, 0));
    let (bordered_w, bordered_h) = bordered_size(src_w, src_h, border_src_x, border_src_y);

    let pad_target = settings
        .pad
        .as_ref()
        .and_then(|pad| calculate_pad_target(bordered_w, bordered_h, pad));

    if border.is_none() && pad_target.is_none() {
        return None;
    }

    let (canvas_w, canvas_h) = pad_target.unwrap_or((bordered_w, bordered_h));
    let pad_ratio = pad_target
        .and(settings.pad.as_ref())
        .map(|pad| pad.ratio_width as f64 / pad.ratio_height as f64);

    Some(compute_fused_geometry(
        src_w,
        src_h,
        border_src_x,
        border_src_y,
        canvas_w,
        canvas_h,
        settings.resize.as_ref(),
        pad_ratio,
    ))
}

#[allow(clippy::too_many_arguments)]
fn compute_fused_geometry(
    src_w: u32,
    src_h: u32,
    border_src_x: u32,
    border_src_y: u32,
    canvas_w: u32,
    canvas_h: u32,
    resize_opts: Option<&ResizeOptions>,
    pad_ratio: Option<f64>,
) -> ExportGeometry {
    let (final_w, final_h) = resize_target(canvas_w, canvas_h, resize_opts);
    // The padded canvas only approximates the ratio in whole pixels; derive the
    // resized edge from the ratio itself so e.g. 4:5 at 1080 wide is always 1350.
    let (final_w, final_h) = match (pad_ratio, resize_opts) {
        (Some(ratio), Some(opts)) if (final_w, final_h) != (canvas_w, canvas_h) => {
            if resize_fixes_width(&opts.mode, canvas_w, canvas_h) {
                (final_w, (final_w as f64 / ratio).round() as u32)
            } else {
                ((final_h as f64 * ratio).round() as u32, final_h)
            }
        }
        _ => (final_w, final_h),
    };
    let (final_w, final_h) = (final_w.max(1), final_h.max(1));

    let photo_w =
        ((src_w as f64 * final_w as f64 / canvas_w as f64).round() as u32).clamp(1, final_w);
    let photo_h =
        ((src_h as f64 * final_h as f64 / canvas_h as f64).round() as u32).clamp(1, final_h);

    let border_x = ((border_src_x as f64 * final_w as f64 / canvas_w as f64).round() as u32)
        .min(final_w.saturating_sub(photo_w) / 2);
    let border_y = ((border_src_y as f64 * final_h as f64 / canvas_h as f64).round() as u32)
        .min(final_h.saturating_sub(photo_h) / 2);

    ExportGeometry {
        canvas_w: final_w,
        canvas_h: final_h,
        photo_w,
        photo_h,
        offset_x: (final_w - photo_w) / 2,
        offset_y: (final_h - photo_h) / 2,
        border_x,
        border_y,
    }
}

pub(crate) fn compute_export_output_size(
    src_w: u32,
    src_h: u32,
    settings: &ExportSettings,
) -> (u32, u32) {
    if let Some(instagram) = &settings.instagram {
        return instagram.ratio.dimensions();
    }
    match compute_export_geometry(src_w, src_h, settings) {
        Some(geometry) => (geometry.canvas_w, geometry.canvas_h),
        None => resize_target(src_w, src_h, settings.resize.as_ref()),
    }
}

trait FillChannel: image::Primitive {
    fn from_u8(value: u8) -> Self;
}

impl FillChannel for u8 {
    fn from_u8(value: u8) -> Self {
        value
    }
}

impl FillChannel for u16 {
    fn from_u8(value: u8) -> Self {
        value as u16 * 257
    }
}

impl FillChannel for f32 {
    fn from_u8(value: u8) -> Self {
        value as f32 / 255.0
    }
}

trait SolidFill: image::Pixel + 'static {
    fn from_rgb8(color: [u8; 3]) -> Self;
}

impl<T: FillChannel> SolidFill for image::Rgb<T>
where
    image::Rgb<T>: image::Pixel<Subpixel = T> + 'static,
{
    fn from_rgb8([r, g, b]: [u8; 3]) -> Self {
        image::Rgb([T::from_u8(r), T::from_u8(g), T::from_u8(b)])
    }
}

impl<T: FillChannel> SolidFill for image::Rgba<T>
where
    image::Rgba<T>: image::Pixel<Subpixel = T> + 'static,
{
    fn from_rgb8([r, g, b]: [u8; 3]) -> Self {
        image::Rgba([
            T::from_u8(r),
            T::from_u8(g),
            T::from_u8(b),
            T::DEFAULT_MAX_VALUE,
        ])
    }
}

fn fill_border_frame<P>(
    canvas: &mut ImageBuffer<P, Vec<P::Subpixel>>,
    geometry: &ExportGeometry,
    fill: P,
) where
    P: image::Pixel + 'static,
    P::Subpixel: 'static,
{
    let box_x = geometry.offset_x.saturating_sub(geometry.border_x);
    let box_y = geometry.offset_y.saturating_sub(geometry.border_y);
    let box_w = geometry
        .photo_w
        .saturating_add(geometry.border_x.saturating_mul(2));
    let below_photo = geometry.offset_y.saturating_add(geometry.photo_h);
    let right_of_photo = geometry.offset_x.saturating_add(geometry.photo_w);

    let strips = [
        (box_x, box_y, box_w, geometry.border_y),
        (box_x, below_photo, box_w, geometry.border_y),
        (
            box_x,
            geometry.offset_y,
            geometry.border_x,
            geometry.photo_h,
        ),
        (
            right_of_photo,
            geometry.offset_y,
            geometry.border_x,
            geometry.photo_h,
        ),
    ];

    for (x, y, width, height) in strips {
        let x_end = x.saturating_add(width).min(canvas.width());
        let y_end = y.saturating_add(height).min(canvas.height());
        for row in y..y_end {
            for col in x..x_end {
                canvas.put_pixel(col, row, fill);
            }
        }
    }
}

fn place_photo_on_canvas<P>(
    src: &ImageBuffer<P, Vec<P::Subpixel>>,
    geometry: &ExportGeometry,
    outer_fill: P,
    border_fill: Option<P>,
) -> ImageBuffer<P, Vec<P::Subpixel>>
where
    P: image::Pixel + 'static,
    P::Subpixel: 'static,
{
    let mut canvas = ImageBuffer::from_pixel(geometry.canvas_w, geometry.canvas_h, outer_fill);

    if let Some(fill) = border_fill
        && geometry.has_border()
    {
        fill_border_frame(&mut canvas, geometry, fill);
    }

    imageops::replace(
        &mut canvas,
        src,
        geometry.offset_x as i64,
        geometry.offset_y as i64,
    );
    canvas
}

fn compose_image_on_canvas(
    image: &DynamicImage,
    geometry: &ExportGeometry,
    pad_color: [u8; 3],
    border_color: [u8; 3],
) -> DynamicImage {
    fn compose<P: SolidFill>(
        src: &ImageBuffer<P, Vec<P::Subpixel>>,
        geometry: &ExportGeometry,
        pad_color: [u8; 3],
        border_color: [u8; 3],
    ) -> ImageBuffer<P, Vec<P::Subpixel>>
    where
        P::Subpixel: 'static,
    {
        place_photo_on_canvas(
            src,
            geometry,
            P::from_rgb8(pad_color),
            Some(P::from_rgb8(border_color)),
        )
    }

    match image {
        DynamicImage::ImageRgb8(buffer) => {
            DynamicImage::ImageRgb8(compose(buffer, geometry, pad_color, border_color))
        }
        DynamicImage::ImageRgba8(buffer) => {
            DynamicImage::ImageRgba8(compose(buffer, geometry, pad_color, border_color))
        }
        DynamicImage::ImageRgb16(buffer) => {
            DynamicImage::ImageRgb16(compose(buffer, geometry, pad_color, border_color))
        }
        DynamicImage::ImageRgba16(buffer) => {
            DynamicImage::ImageRgba16(compose(buffer, geometry, pad_color, border_color))
        }
        DynamicImage::ImageRgb32F(buffer) => {
            DynamicImage::ImageRgb32F(compose(buffer, geometry, pad_color, border_color))
        }
        DynamicImage::ImageRgba32F(buffer) => {
            DynamicImage::ImageRgba32F(compose(buffer, geometry, pad_color, border_color))
        }
        other => DynamicImage::ImageRgba8(compose(
            &other.to_rgba8(),
            geometry,
            pad_color,
            border_color,
        )),
    }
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

fn apply_export_geometry(
    mut image: DynamicImage,
    export_settings: &ExportSettings,
) -> Result<(DynamicImage, ExportGeometry), String> {
    let (src_w, src_h) = image.dimensions();

    match compute_export_geometry(src_w, src_h, export_settings) {
        None => {
            let (target_w, target_h) = resize_target(src_w, src_h, export_settings.resize.as_ref());
            if target_w != src_w || target_h != src_h {
                image = image.resize(target_w, target_h, imageops::FilterType::Lanczos3);
            }
            if let Some(sharpening) = &export_settings.output_sharpening {
                apply_output_sharpening(&mut image, sharpening);
            }

            let (width, height) = image.dimensions();
            Ok((
                image,
                ExportGeometry {
                    canvas_w: width,
                    canvas_h: height,
                    photo_w: width,
                    photo_h: height,
                    offset_x: 0,
                    offset_y: 0,
                    border_x: 0,
                    border_y: 0,
                },
            ))
        }
        Some(geometry) => {
            if geometry.photo_w != src_w || geometry.photo_h != src_h {
                image = image.resize_exact(
                    geometry.photo_w,
                    geometry.photo_h,
                    imageops::FilterType::Lanczos3,
                );
            }
            if let Some(sharpening) = &export_settings.output_sharpening {
                apply_output_sharpening(&mut image, sharpening);
            }

            let pad_color = fill_color(export_settings.pad.as_ref().map(|pad| pad.color.as_str()));
            let border_color = fill_color(
                export_settings
                    .border
                    .as_ref()
                    .map(|border| border.color.as_str()),
            );

            Ok((
                compose_image_on_canvas(&image, &geometry, pad_color, border_color),
                geometry,
            ))
        }
    }
}

fn apply_export_geometry_and_watermark(
    image: DynamicImage,
    export_settings: &ExportSettings,
) -> Result<(DynamicImage, ExportGeometry), String> {
    let (mut image, geometry) = apply_export_geometry(image, export_settings)?;

    if let Some(watermark_settings) = &export_settings.watermark {
        apply_watermark(&mut image, watermark_settings)?;
    }
    Ok((image, geometry))
}

const FALLBACK_EXPORT_MEMORY: u64 = 4 * 1024 * 1024 * 1024;

fn estimate_export_memory(
    source_path: &str,
    is_raw: bool,
    loaded_dimensions: Option<(u32, u32)>,
    mask_count: usize,
    output_format: &str,
    jpeg_quality: u8,
) -> u64 {
    let pixels = loaded_dimensions
        .map(|(w, h)| w as u64 * h as u64)
        .or_else(|| crate::memory_budget::image_pixel_count(Path::new(source_path), is_raw));

    let Some(pixels) = pixels else {
        return FALLBACK_EXPORT_MEMORY;
    };

    let bytes_per_pixel = if is_raw { 48 } else { 40 }
        + 6 * mask_count.min(crate::image_processing::MAX_MASKS) as u64
        + encoder_bytes_per_pixel(output_format, jpeg_quality);
    pixels * bytes_per_pixel
}

fn encoder_bytes_per_pixel(output_format: &str, jpeg_quality: u8) -> u64 {
    match output_format.to_lowercase().as_str() {
        "jxl" if jpeg_quality == 100 => 90,
        "jxl" => 170,
        _ => 0,
    }
}

fn ensure_export_not_cancelled(cancellation_token: &AtomicBool) -> Result<(), String> {
    if cancellation_token.load(Ordering::SeqCst) {
        Err("Export cancelled".to_string())
    } else {
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ExportCancellationRequest {
    Requested,
    AlreadyRequested,
    NoActiveTask,
}

struct ExportTaskGuard {
    task_token: Arc<Mutex<Option<Arc<AtomicBool>>>>,
    cancellation_token: Arc<AtomicBool>,
    app_handle: Option<tauri::AppHandle>,
}

impl ExportTaskGuard {
    fn new(
        task_token: Arc<Mutex<Option<Arc<AtomicBool>>>>,
        cancellation_token: Arc<AtomicBool>,
    ) -> Self {
        Self {
            task_token,
            cancellation_token,
            app_handle: None,
        }
    }

    fn with_app_handle(
        task_token: Arc<Mutex<Option<Arc<AtomicBool>>>>,
        cancellation_token: Arc<AtomicBool>,
        app_handle: tauri::AppHandle,
    ) -> Self {
        let mut guard = Self::new(task_token, cancellation_token);
        guard.app_handle = Some(app_handle);
        guard
    }
}

fn register_export_task(
    task_token: &Mutex<Option<Arc<AtomicBool>>>,
) -> Result<Arc<AtomicBool>, String> {
    let mut active_token = task_token.lock().unwrap();
    if active_token.is_some() {
        return Err("An export is already in progress.".to_string());
    }

    let cancellation_token = Arc::new(AtomicBool::new(false));
    *active_token = Some(Arc::clone(&cancellation_token));
    Ok(cancellation_token)
}

fn request_export_cancellation<F>(
    task_token: &Mutex<Option<Arc<AtomicBool>>>,
    on_requested: F,
) -> ExportCancellationRequest
where
    F: FnOnce(),
{
    let active_token = task_token.lock().unwrap();
    let Some(cancellation_token) = active_token.as_ref() else {
        return ExportCancellationRequest::NoActiveTask;
    };

    if cancellation_token.swap(true, Ordering::SeqCst) {
        ExportCancellationRequest::AlreadyRequested
    } else {
        on_requested();
        ExportCancellationRequest::Requested
    }
}

fn finish_export_task<F>(
    task_token: &Mutex<Option<Arc<AtomicBool>>>,
    cancellation_token: &Arc<AtomicBool>,
    on_finish: F,
) -> bool
where
    F: FnOnce(bool),
{
    let mut active_token = task_token.lock().unwrap();
    let Some(current_token) = active_token.as_ref() else {
        return false;
    };
    if !Arc::ptr_eq(current_token, cancellation_token) {
        return false;
    }

    let cancelled = cancellation_token.load(Ordering::SeqCst);
    *active_token = None;

    on_finish(cancelled);
    true
}

impl Drop for ExportTaskGuard {
    fn drop(&mut self) {
        let app_handle = self.app_handle.clone();
        let _ = finish_export_task(
            &self.task_token,
            &self.cancellation_token,
            |cancelled| match (cancelled, app_handle) {
                (true, Some(app_handle)) => {
                    let _ = app_handle.emit("export-cancelled", ());
                }
                (false, Some(app_handle)) => {
                    let _ = app_handle.emit("export-error", "Export task terminated unexpectedly");
                }
                _ => {}
            },
        );
    }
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
    app_handle: &tauri::AppHandle,
    output_precision: RenderOutputPrecision,
) -> Result<DynamicImage, String> {
    let options = SourceViewOptions {
        render: resolve_render_options_from_handle(app_handle, is_raw),
        as_shot: as_shot(path),
        lut: js_adjustments["lutPath"]
            .as_str()
            .and_then(|path| get_or_load_lut(state, path).ok()),
        job_hash: calculate_full_job_hash(path, js_adjustments),
        output_precision,
        require_gpu_render: false,
    };
    process_source_view(
        path,
        base_image,
        base_scale,
        js_adjustments,
        context,
        state,
        is_raw,
        debug_tag,
        &options,
    )
}

pub(crate) struct SourceViewOptions {
    pub render: RenderOptions,
    pub as_shot: crate::as_shot::AsShot,
    pub lut: Option<Arc<crate::lut_processing::Lut>>,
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
    let geometry = crate::image_processing::apply_geometry_warp(base_image, path, js_adjustments);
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
    let (fitted, fit_scale, baked_crop) =
        if options.require_gpu_render && width.max(height) > limit {
            let source_effects = [
                ("relight", "relightEnabled"),
                ("fog", "fogEnabled"),
                ("lensBlur", "lensBlurEnabled"),
            ];
            if source_effects.iter().any(|(tool, enabled)| {
                crate::image_processing::is_effect_enabled(js_adjustments, tool, enabled)
            }) {
                return Err(format!(
                    "Rendered RAW denoise source {width}x{height} exceeds GPU image limit {limit} for depth effects"
                ));
            }
            let (cropped, offset) =
                prepare_source_view(base_image, path, js_adjustments, Some(limit))?;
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

    let mask_definitions: Vec<MaskDefinition> =
        crate::mask_generation::parse_mask_definitions(js_adjustments);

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
            motion_blur: crate::motion_blur::MotionBlurs::new(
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

fn upscale_factor(adjustments: &Value) -> u32 {
    if crate::ai_upscale::is_enabled(adjustments) {
        crate::ai_upscale::FACTOR
    } else {
        1
    }
}

fn render_output_precision(
    output_format: &str,
    export_settings: &ExportSettings,
) -> RenderOutputPrecision {
    if matches!(output_format.to_lowercase().as_str(), "tif" | "tiff")
        && export_settings.tiff_bit_depth == TiffBitDepth::Sixteen
    {
        RenderOutputPrecision::SixteenBit
    } else {
        RenderOutputPrecision::EightBit
    }
}

fn set_timestamps_from_exif(src: &Path, dst: &Path) {
    let capture_dt = exif_processing::get_creation_date_from_path(src);

    if capture_dt.timestamp() <= 0 {
        let now = filetime::FileTime::now();
        if let Err(e) = filetime::set_file_times(dst, now, now) {
            log::warn!("Could not set timestamps on '{}': {}", dst.display(), e);
        }
        return;
    }

    let ft = filetime::FileTime::from_unix_time(
        capture_dt.timestamp(),
        capture_dt.timestamp_subsec_nanos(),
    );
    if let Err(e) = filetime::set_file_times(dst, ft, ft) {
        log::warn!("Could not set timestamps on '{}': {}", dst.display(), e);
    }
}

fn save_image_with_metadata(
    image: &DynamicImage,
    output_path: &std::path::Path,
    source_path_str: &str,
    export_xmp: &exif_processing::ExportXmp,
    export_settings: &ExportSettings,
) -> Result<(), String> {
    let extension = output_path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_lowercase();

    let tiff_metadata =
        if export_settings.keep_metadata && matches!(extension.as_str(), "tif" | "tiff") {
            exif_processing::collect_metadata_from_source(
                source_path_str,
                export_settings.strip_gps,
                Some(image.dimensions()),
            )
        } else {
            None
        };

    let mut image_bytes =
        encode_image_to_bytes(image, &extension, export_settings, tiff_metadata.as_ref())?;

    exif_processing::write_image_with_metadata_and_resolution(
        &mut image_bytes,
        source_path_str,
        &extension,
        export_settings.keep_metadata,
        export_settings.strip_gps,
        export_xmp,
        export_settings.dpi,
    )?;

    #[cfg(target_os = "android")]
    {
        let file_name = output_path
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| "Missing Android export file name".to_string())?;
        crate::android_integration::save_image_bytes_to_android_gallery(
            file_name,
            mime_type_for_extension(&extension),
            &image_bytes,
        )?;
    }

    #[cfg(not(target_os = "android"))]
    {
        if let Some(parent) = output_path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("Failed to create folder '{}': {}", parent.display(), e))?;
        }
        write_export_bytes(
            output_path,
            &image_bytes,
            export_settings.overwrite_existing,
        )
        .map_err(|e| format!("Failed to write file to '{}': {}", output_path.display(), e))?;
    }

    Ok(())
}

#[cfg(target_os = "android")]
pub fn mime_type_for_extension(extension: &str) -> &'static str {
    match extension {
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        "gif" => "image/gif",
        "tif" | "tiff" => "image/tiff",
        "jxl" => "image/jxl",
        _ => "application/octet-stream",
    }
}

#[allow(clippy::too_many_arguments)]
fn process_image_for_export(
    path: &str,
    framing: Option<&crate::export_framing::InstagramFraming>,
    base_image: &DynamicImage,
    base_scale: f32,
    js_adjustments: &Value,
    export_settings: &ExportSettings,
    context: &GpuContext,
    state: &tauri::State<AppState>,
    is_raw: bool,
    app_handle: &tauri::AppHandle,
    output_format: &str,
) -> Result<DynamicImage, String> {
    crate::ai_denoise::require_result(path, js_adjustments)?;
    let processed_image = process_image_for_export_pipeline(
        path,
        base_image,
        base_scale,
        js_adjustments,
        context,
        state,
        is_raw,
        "process_image_for_export",
        app_handle,
        render_output_precision(output_format, export_settings),
    )?;

    let processed_image = if let Some(instagram) = &export_settings.instagram {
        let cropped = crate::export_framing::apply_instagram_crop(
            processed_image,
            framing,
            instagram.ratio,
            &crate::export_framing::geometry_signature(js_adjustments),
        );
        let (width, height) = instagram.ratio.dimensions();
        cropped.resize_exact(width, height, imageops::FilterType::Lanczos3)
    } else {
        processed_image
    };
    apply_export_geometry_and_watermark(processed_image, export_settings).map(|(image, _)| image)
}

fn build_single_mask_adjustments(all: &AllAdjustments, mask_index: usize) -> AllAdjustments {
    let mut single = AllAdjustments {
        global: all.global,
        mask_adjustments: all.mask_adjustments,
        mask_count: 1,
        tile_offset_x: all.tile_offset_x,
        tile_offset_y: all.tile_offset_y,
        mask_atlas_cols: all.mask_atlas_cols,
    };
    single.mask_adjustments[0] = all.mask_adjustments[mask_index];
    for i in 1..single.mask_adjustments.len() {
        single.mask_adjustments[i] = Default::default();
    }
    single
}

fn encode_grayscale_to_png(bitmap: &GrayImage) -> Result<Vec<u8>, String> {
    let mut buf = Vec::new();
    let mut cursor = Cursor::new(&mut buf);
    bitmap
        .write_to(&mut cursor, ImageFormat::Png)
        .map_err(|e| e.to_string())?;
    Ok(buf)
}

pub(crate) const SRGB_ICC_PROFILE: &[u8] = include_bytes!("../icc/sRGB-v2-magic.icc");

fn encode_image_to_bytes(
    image: &DynamicImage,
    output_format: &str,
    export_settings: &ExportSettings,
    tiff_metadata: Option<&little_exif::metadata::Metadata>,
) -> Result<Vec<u8>, String> {
    let jpeg_quality = export_settings.jpeg_quality;
    let tiff_bit_depth = export_settings.tiff_bit_depth;
    let dpi = export_settings.dpi;
    if dpi == Some(0) {
        return Err("DPI must be between 1 and 65535".to_string());
    }
    let mut image_bytes = Vec::new();
    let mut cursor = Cursor::new(&mut image_bytes);

    match output_format.to_lowercase().as_str() {
        "jxl" => {
            let (width, height) = image.dimensions();
            let has_alpha = image.color().has_alpha();

            let jxl_data = if jpeg_quality == 100 {
                let config = LosslessConfig::new().with_tree_learning(false);
                if has_alpha {
                    let rgba = image.to_rgba8();
                    config
                        .encode(rgba.as_raw(), width, height, PixelLayout::Rgba8)
                        .map_err(|e| format!("Failed to encode lossless JXL: {}", e))?
                } else {
                    let rgb = image.to_rgb8();
                    config
                        .encode(rgb.as_raw(), width, height, PixelLayout::Rgb8)
                        .map_err(|e| format!("Failed to encode lossless JXL: {}", e))?
                }
            } else {
                let jxl_quality = calibrated_jxl_quality(jpeg_quality as f32);
                let distance = quality_to_distance(jxl_quality);

                if has_alpha {
                    let rgba = image.to_rgba8();
                    LossyConfig::new(distance)
                        .encode(rgba.as_raw(), width, height, PixelLayout::Rgba8)
                        .map_err(|e| format!("Failed to encode lossy JXL: {}", e))?
                } else {
                    let rgb = image.to_rgb8();
                    LossyConfig::new(distance)
                        .encode(rgb.as_raw(), width, height, PixelLayout::Rgb8)
                        .map_err(|e| format!("Failed to encode lossy JXL: {}", e))?
                }
            };

            return Ok(jxl_data);
        }
        "webp" => {
            let encoder = webp::Encoder::from_image(image)
                .map_err(|_| "Failed to create WebP encoder".to_string())?;
            let webp_mem = encoder.encode(jpeg_quality as f32);
            return Ok(webp_mem.to_vec());
        }
        "jpg" | "jpeg" => {
            let rgb_image = image
                .as_rgb8()
                .map_or_else(|| Cow::Owned(image.to_rgb8()), Cow::Borrowed);
            let mut encoder = JpegEncoder::new_with_quality(&mut cursor, jpeg_quality);
            encoder
                .set_icc_profile(SRGB_ICC_PROFILE.to_vec())
                .map_err(|e| e.to_string())?;
            if let Some(dpi) = dpi {
                encoder.set_pixel_density(PixelDensity::dpi(dpi));
            }
            rgb_image
                .write_with_encoder(encoder)
                .map_err(|e| e.to_string())?;
        }
        "png" => {
            let converted;
            let image_to_encode = if image.as_rgb32f().is_some() {
                converted = DynamicImage::ImageRgb16(image.to_rgb16());
                &converted
            } else {
                image
            };

            let mut encoder = PngEncoder::new(&mut cursor);
            encoder
                .set_icc_profile(SRGB_ICC_PROFILE.to_vec())
                .map_err(|e| e.to_string())?;
            image_to_encode
                .write_with_encoder(encoder)
                .map_err(|e| e.to_string())?;
        }
        "tif" | "tiff" => {
            let samples = match tiff_bit_depth {
                TiffBitDepth::Eight => TiffSamples::Eight,
                TiffBitDepth::Sixteen => TiffSamples::Sixteen,
            };
            return encode_tiff_with_metadata(
                image,
                samples,
                tiff_metadata,
                Some(SRGB_ICC_PROFILE),
                export_settings.dpi,
            );
        }
        "avif" => {
            image
                .write_to(&mut cursor, image::ImageFormat::Avif)
                .map_err(|e| e.to_string())?;
        }
        _ => return Err(format!("Unsupported file format: {}", output_format)),
    };
    if output_format.eq_ignore_ascii_case("png")
        && let Some(dpi) = dpi
    {
        insert_png_phys_chunk(&mut image_bytes, dpi);
    }
    Ok(image_bytes)
}

fn encode_mask_alpha_to_png(image: &GrayImage, dpi: Option<u16>) -> Result<Vec<u8>, String> {
    if dpi == Some(0) {
        return Err("DPI must be between 1 and 65535".to_string());
    }
    let mut bytes = encode_grayscale_to_png(image)?;
    if let Some(dpi) = dpi {
        insert_png_phys_chunk(&mut bytes, dpi);
    }
    Ok(bytes)
}

fn insert_png_phys_chunk(image_bytes: &mut Vec<u8>, dpi: u16) {
    const IHDR_END: usize = 33;
    if image_bytes.len() < IHDR_END
        || &image_bytes[..8] != b"\x89PNG\r\n\x1a\n"
        || &image_bytes[12..16] != b"IHDR"
    {
        return;
    }
    let pixels_per_meter = (f64::from(dpi) / 0.0254).round() as u32;
    let mut data = Vec::with_capacity(9);
    data.extend_from_slice(&pixels_per_meter.to_be_bytes());
    data.extend_from_slice(&pixels_per_meter.to_be_bytes());
    data.push(1);
    let mut chunk = Vec::with_capacity(21);
    chunk.extend_from_slice(&9u32.to_be_bytes());
    chunk.extend_from_slice(b"pHYs");
    chunk.extend_from_slice(&data);
    let crc = exif_processing::crc32_ieee(&chunk[4..]);
    chunk.extend_from_slice(&crc.to_be_bytes());
    image_bytes.splice(IHDR_END..IHDR_END, chunk);
}

#[allow(clippy::too_many_arguments)]
fn export_masks_for_image(
    base_image: &DynamicImage,
    base_scale: f32,
    js_adjustments: &Value,
    export_settings: &ExportSettings,
    output_path_obj: &std::path::Path,
    source_path_str: &str,
    export_xmp: &exif_processing::ExportXmp,
    context: &Arc<GpuContext>,
    state: &tauri::State<AppState>,
    is_raw: bool,
    app_handle: &tauri::AppHandle,
    cancellation_token: &AtomicBool,
    source_paths: &[PathBuf],
    used_paths: &Mutex<std::collections::HashSet<PathBuf>>,
) -> Result<(), String> {
    ensure_export_not_cancelled(cancellation_token)?;
    let (fitted, fit_scale) = fit_to_gpu(context, base_image);
    let scale = fit_scale * base_scale;
    let source = RenderSource::edited(
        &fitted,
        source_id("export", source_path_str, js_adjustments),
        source_path_str,
        js_adjustments,
    )
    .scaled(scale);
    let crop_offset = source.crop_offset();
    let (img_w, img_h) = source.size();
    ensure_export_not_cancelled(cancellation_token)?;
    let mask_definitions = crate::mask_generation::parse_mask_definitions(js_adjustments);

    let warped_image = build_warped_image_for_masks(
        base_image,
        base_scale,
        is_raw,
        source_path_str,
        js_adjustments,
        &mask_definitions,
    );
    let mut mask_bitmaps = Vec::with_capacity(mask_definitions.len());
    for definition in &mask_definitions {
        ensure_export_not_cancelled(cancellation_token)?;
        if let Some(bitmap) = generate_mask_bitmap(
            definition,
            img_w,
            img_h,
            scale,
            crop_offset,
            warped_image.as_deref(),
        ) {
            mask_bitmaps.push(bitmap);
        }
        ensure_export_not_cancelled(cancellation_token)?;
    }

    if !mask_bitmaps.is_empty() {
        let render = resolve_render_options_from_handle(app_handle, is_raw);
        let all_adjustments =
            get_all_adjustments_from_json(js_adjustments, is_raw, as_shot(source_path_str), render);
        let lut_path = js_adjustments["lutPath"].as_str();
        let lut = lut_path.and_then(|p| get_or_load_lut(state, p).ok());
        let output_dir = output_path_obj.parent().unwrap_or(output_path_obj);
        let stem = output_path_obj
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("export");
        let extension = output_path_obj
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or("jpg");

        for (i, _) in mask_bitmaps.iter().enumerate() {
            ensure_export_not_cancelled(cancellation_token)?;
            let single_adjustments = build_single_mask_adjustments(&all_adjustments, i);
            let full_white_mask = ImageBuffer::from_fn(img_w, img_h, |_, _| Luma([255u8]));
            let single_bitmaps: Vec<ImageBuffer<Luma<u8>, Vec<u8>>> = vec![full_white_mask];

            let processed = process_and_get_dynamic_image_with_precision(
                context,
                state,
                &source,
                RenderRequest {
                    adjustments: single_adjustments,
                    mask_bitmaps: &single_bitmaps,
                    mask_cache_key: None,
                    lut: lut.clone(),
                    roi: None,
                    hsl_probe: false,
                    motion_blur: Default::default(),
                },
                "export_mask_image",
                render_output_precision(extension, export_settings),
            )?;
            ensure_export_not_cancelled(cancellation_token)?;

            let (with_options, geometry) =
                apply_export_geometry_and_watermark(processed, export_settings)?;

            let alpha_scaled = imageops::resize(
                &mask_bitmaps[i],
                geometry.photo_w,
                geometry.photo_h,
                imageops::FilterType::Lanczos3,
            );

            let alpha_resized: GrayImage = if geometry.is_identity() {
                alpha_scaled
            } else {
                place_photo_on_canvas(&alpha_scaled, &geometry, Luma([0u8]), None)
            };
            ensure_export_not_cancelled(cancellation_token)?;

            let (mask_image_path, mask_alpha_path) = reserve_mask_export_paths(
                output_dir,
                stem,
                i,
                extension,
                export_settings.overwrite_existing,
                source_paths,
                &mut used_paths.lock().unwrap(),
            );

            save_image_with_metadata(
                &with_options,
                &mask_image_path,
                source_path_str,
                export_xmp,
                export_settings,
            )?;
            ensure_export_not_cancelled(cancellation_token)?;

            if export_settings.preserve_timestamps {
                set_timestamps_from_exif(Path::new(source_path_str), &mask_image_path);
            }

            let alpha_bytes = encode_mask_alpha_to_png(&alpha_resized, export_settings.dpi)?;
            ensure_export_not_cancelled(cancellation_token)?;
            #[cfg(target_os = "android")]
            {
                let file_name = mask_alpha_path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .ok_or_else(|| "Missing Android mask export file name".to_string())?;
                crate::android_integration::save_image_bytes_to_android_gallery(
                    file_name,
                    "image/png",
                    &alpha_bytes,
                )?;
            }

            #[cfg(not(target_os = "android"))]
            write_export_bytes(
                &mask_alpha_path,
                &alpha_bytes,
                export_settings.overwrite_existing,
            )
            .map_err(|e| e.to_string())?;
            ensure_export_not_cancelled(cancellation_token)?;
        }
    }
    Ok(())
}

fn export_adjustments_as_lut(
    js_adjustments: &Value,
    source_path_str: &str,
    context: &Arc<GpuContext>,
    state: &tauri::State<AppState>,
    app_handle: &tauri::AppHandle,
    cancellation_token: &AtomicBool,
) -> Result<Vec<u8>, String> {
    ensure_export_not_cancelled(cancellation_token)?;
    let lut_size = 33;
    let identity_image = generate_identity_lut_image(lut_size);

    let render = RenderOptions {
        baseline: BaselineOptions::default(),
        ..resolve_render_options_from_handle(app_handle, false)
    };
    let mut all_adjustments =
        get_all_adjustments_from_json(js_adjustments, false, as_shot(source_path_str), render);

    all_adjustments.global.show_clipping = 0;
    all_adjustments.global.vignette_amount = 0.0;
    all_adjustments.global.grain_amount = 0.0;
    all_adjustments.global.grain_softness = 0.0;
    all_adjustments.global.sharpness = 0.0;
    all_adjustments.global.clarity = 0.0;
    all_adjustments.global.dehaze = 0.0;
    all_adjustments.global.structure = 0.0;
    all_adjustments.global.centré = 0.0;
    all_adjustments.global.glow_amount = 0.0;
    all_adjustments.global.halation_amount = 0.0;
    all_adjustments.global.flare_amount = 0.0;
    all_adjustments.global.luma_noise_reduction = 0.0;
    all_adjustments.global.color_noise_reduction = 0.0;
    all_adjustments.global.chromatic_aberration_red_cyan = 0.0;
    all_adjustments.global.chromatic_aberration_blue_yellow = 0.0;

    let lut_path = js_adjustments["lutPath"].as_str();
    let lut = lut_path.and_then(|p| get_or_load_lut(state, p).ok());
    let processed_lut = process_and_get_dynamic_image(
        context,
        state,
        &RenderSource::plain(&identity_image),
        RenderRequest {
            adjustments: all_adjustments,
            mask_bitmaps: &[],
            mask_cache_key: None,
            lut,
            roi: None,
            hsl_probe: false,
            motion_blur: Default::default(),
        },
        "export_lut",
    )?;
    ensure_export_not_cancelled(cancellation_token)?;

    let cube_lut = convert_image_to_cube_lut(&processed_lut, lut_size)?;
    ensure_export_not_cancelled(cancellation_token)?;
    Ok(cube_lut)
}

fn ensure_export_destination_writable(
    paths: &[String],
    output_folder_or_file: &str,
    destination_type: Option<&str>,
) -> Result<(), String> {
    if destination_type == Some("originalFolder") {
        crate::file_management::ensure_card_writable_for_paths(paths)
    } else {
        crate::file_management::ensure_card_writable(std::path::Path::new(output_folder_or_file))
    }
}

#[allow(clippy::too_many_arguments)]
fn reserve_mask_export_paths(
    directory: &Path,
    stem: &str,
    index: usize,
    extension: &str,
    overwrite: bool,
    sources: &[PathBuf],
    used: &mut std::collections::HashSet<PathBuf>,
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

fn write_export_bytes(path: &Path, bytes: &[u8], overwrite: bool) -> std::io::Result<()> {
    crate::atomic_export::write(path, bytes, overwrite)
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
    used: &mut std::collections::HashSet<PathBuf>,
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
    completion_tx: Option<tokio::sync::oneshot::Sender<Result<(), Vec<String>>>>,
) -> Result<(), String> {
    ensure_export_destination_writable(
        &paths,
        &output_folder_or_file,
        export_settings.destination_type.as_deref(),
    )?;
    let cancellation_token = register_export_task(&state.export_task_token)?;
    *WATERMARK_CACHE.lock().unwrap_or_else(|e| e.into_inner()) = None;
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

    let available_cores = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1);

    let mut sys = sysinfo::System::new();
    sys.refresh_memory();

    let app_settings = load_settings(app_handle.clone()).unwrap_or_default();
    let memory_limit = app_settings.export_memory_limit.unwrap_or(80).clamp(25, 95);

    let available_ram = sys.available_memory();
    let available_ram_gb = available_ram as f64 / 1024.0 / 1024.0 / 1024.0;
    let memory_budget = crate::memory_budget::MemoryBudget::new(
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

        let mut base_path_counts: HashMap<String, usize> = HashMap::new();
        let mut export_items = Vec::with_capacity(total_paths);

        for (i, path_str) in paths.into_iter().enumerate() {
            let (source_path, _) = parse_virtual_path(&path_str);
            let source_str = source_path.to_string_lossy().to_string();
            let count = base_path_counts.entry(source_str.clone()).or_insert(0);
            *count += 1;

            let mut explicit_vc = None;
            if let Some(idx) = path_str.rfind("vc=") {
                let id_str = path_str[idx + 3..].split('&').next().unwrap_or("");
                if let Ok(id) = id_str.parse::<u32>() {
                    explicit_vc = Some(id);
                }
            }
            if explicit_vc.is_none() {
                let lower = path_str.to_lowercase();
                if let Some(idx) = lower.rfind("_vc") {
                    let id_str: String = lower[idx + 3..]
                        .chars()
                        .take_while(|c| c.is_ascii_digit())
                        .collect();
                    if let Ok(id) = id_str.parse::<u32>() {
                        explicit_vc = Some(id);
                    }
                }
            }
            export_items.push((i, path_str, *count, explicit_vc));
        }

        let source_paths: Arc<Vec<PathBuf>> = Arc::new(
            export_items
                .iter()
                .map(|(_, path, _, _)| parse_virtual_path(path).0)
                .collect(),
        );
        let used_paths = Arc::new(Mutex::new(std::collections::HashSet::new()));
        let semaphore = Arc::new(tokio::sync::Semaphore::new(num_threads));
        let mut join_handles = Vec::new();

        for (global_index, image_path_str, appearance_count, explicit_vc) in export_items {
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
            let output_folder_path = output_folder_path.to_path_buf();
            let base_origin_folders = base_origin_folders.clone();
            let mut export_settings = export_settings.clone();
            let output_format = output_format.clone();
            let settings = settings.clone();
            let cancellation_token_clone = Arc::clone(&cancellation_token);
            let adjustments_mode = adjustments_mode.clone();
            let used_paths_clone = Arc::clone(&used_paths);
            let source_paths = Arc::clone(&source_paths);
            let memory_budget = Arc::clone(&memory_budget);

            let handle = tokio::task::spawn_blocking(move || {
                ensure_export_not_cancelled(&cancellation_token_clone)?;

                let state = app_handle_clone.state::<AppState>();
                let (source_path, sidecar_path) = parse_virtual_path(&image_path_str);
                let source_path_str = source_path.to_string_lossy().to_string();
                tauri::async_runtime::block_on(crate::immich::ensure_local(
                    &app_handle_clone,
                    &source_path,
                ))?;

                let is_current_edit = match &adjustments_mode {
                    ExportAdjustmentsMode::UseSidecars { active_path, .. } => {
                        Some(&image_path_str) == active_path.as_ref()
                    }
                    ExportAdjustmentsMode::GlobalOverride(_) => false,
                };

                if !is_current_edit
                    && matches!(adjustments_mode, ExportAdjustmentsMode::UseSidecars { .. })
                {
                    crate::ai_jobs::ensure_ready(&app_handle_clone, &image_path_str)
                        .map_err(|e| format!("Failed to generate AI results for export: {}", e))?;
                }

                let uses_fresh_sidecar = match &adjustments_mode {
                    ExportAdjustmentsMode::UseSidecars {
                        active_adjustments, ..
                    } => !is_current_edit || active_adjustments.is_none(),
                    ExportAdjustmentsMode::GlobalOverride(_) => false,
                };
                let sidecar = if uses_fresh_sidecar {
                    let lens_db = crate::lens_correction::database();
                    crate::file_management::load_sidecar_with_raw_defaults(
                        &sidecar_path,
                        &source_path,
                        &settings,
                        lens_db,
                    )
                } else {
                    crate::exif_processing::load_sidecar_with_camera_crop(
                        &sidecar_path,
                        &source_path,
                    )
                };
                let export_xmp = crate::exif_processing::ExportXmp::from_metadata(&sidecar);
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
                if export_settings.instagram.is_some() {
                    if !matches!(output_format.to_lowercase().as_str(), "jpg" | "jpeg") {
                        return Err("Instagram recipes require JPEG output".to_owned());
                    }
                    configure_instagram_output(&mut export_settings);
                }

                let mut js_adjustments = match &adjustments_mode {
                    ExportAdjustmentsMode::UseSidecars {
                        active_adjustments, ..
                    } => {
                        if is_current_edit {
                            if let Some(adj) = active_adjustments {
                                adj.clone()
                            } else {
                                sidecar.adjustments
                            }
                        } else {
                            sidecar.adjustments
                        }
                    }
                    ExportAdjustmentsMode::GlobalOverride(adj) => {
                        let mut adj = adj.clone();
                        crate::ai_jobs::resolve_detached(
                            &app_handle_clone,
                            &image_path_str,
                            &mut adj,
                        )
                        .map_err(|e| format!("Failed to generate AI results for export: {}", e))?;
                        adj
                    }
                };

                if matches!(adjustments_mode, ExportAdjustmentsMode::GlobalOverride(_)) {
                    crate::raw_processing::apply_camera_crop_default_from_path(
                        &mut js_adjustments,
                        &source_path,
                    );
                }
                hydrate_adjustments(&state, &mut js_adjustments);
                let is_raw = is_raw_file(&source_path_str);
                let original_path = std::path::Path::new(&source_path_str);
                let file_date = exif_processing::get_creation_date_from_path(original_path);

                let filename_template = export_settings
                    .filename_template
                    .as_deref()
                    .unwrap_or("{original_filename}_edited");

                let mut new_stem = generate_filename_from_template(
                    filename_template,
                    original_path,
                    global_index + 1,
                    total_paths,
                    &file_date,
                );

                if let Some(vc_id) = explicit_vc {
                    new_stem = format!("{}_VC{:02}", new_stem, vc_id);
                } else if appearance_count > 1 {
                    new_stem = format!("{}_VC{:02}", new_stem, appearance_count - 1);
                }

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

                if is_explicit_file_path && total_paths == 1 {
                    let writes_original =
                        export_settings.export_original.is_some() && extension != "cube";
                    if export_destination_is_source(&output_path, &source_paths)
                        || (writes_original && original_output_path(&output_path).exists())
                    {
                        return Err(
                            "Export destination is a source photo. Choose another name.".into()
                        );
                    }
                    used_paths_clone
                        .lock()
                        .unwrap()
                        .insert(export_destination_identity(&output_path));
                } else {
                    let mut used = used_paths_clone.lock().unwrap();
                    let writes_original =
                        export_settings.export_original.is_some() && extension != "cube";
                    let parent = output_path.parent().unwrap_or(Path::new("")).to_path_buf();
                    let mut pair_counter = 1;
                    loop {
                        output_path = reserve_export_path(
                            output_path,
                            &new_stem,
                            &extension,
                            export_settings.overwrite_existing,
                            &source_paths,
                            &mut used,
                        );
                        if !writes_original {
                            break;
                        }
                        let original = original_output_path(&output_path);
                        let original_id = export_destination_identity(&original);
                        if !original.exists()
                            && !used.contains(&original_id)
                            && !export_destination_is_source(&original, &source_paths)
                        {
                            used.insert(original_id);
                            break;
                        }
                        output_path = parent.join(format!("{new_stem}_{pair_counter}.{extension}"));
                        pair_counter += 1;
                    }
                }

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
                            crate::android_integration::save_file_bytes_to_android_downloads(
                                file_name,
                                "application/octet-stream",
                                &cube_bytes,
                            )?;
                        }
                        #[cfg(not(target_os = "android"))]
                        write_export_bytes(
                            &output_path,
                            &cube_bytes,
                            export_settings.overwrite_existing,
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

                    let cached_patched = loaded_image.as_ref().and_then(|loaded_image| {
                        crate::cached_patched_image(&state, &loaded_image.image, &js_adjustments)
                    });

                    let (source_image, source_image_path) = match &loaded_image {
                        Some(loaded_image) => {
                            (Arc::clone(&loaded_image.image), loaded_image.path.as_str())
                        }
                        None => (
                            Arc::new(load_export_source_image(&source_path_str, &settings)?),
                            source_path_str.as_str(),
                        ),
                    };
                    let prepare_base = |adjustments: &Value| -> Result<Arc<DynamicImage>, String> {
                        match prepare_base_image_cow(&source_image, source_image_path, adjustments)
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
                    let base_scale = crate::ai_upscale::scale_between(&source_image, &base_image);
                    let original_render = export_settings
                        .export_original
                        .as_ref()
                        .map(|options| {
                            let adjustments = original_export_adjustments(&js_adjustments, options);
                            prepare_base(&adjustments).map(|base| {
                                let scale = crate::ai_upscale::scale_between(&source_image, &base);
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
                        &final_image,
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
                            &original_image,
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

                    crate::immich::on_exported(&app_handle_clone, &source_path_str, &output_path)
                })();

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

        let errors: Vec<String> = results.into_iter().filter_map(Result::err).collect();
        let error_count = errors.len();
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
                    let _ = app_handle.emit("export-complete", serde_json::json!({
                        "instagramOutputFolder": instagram_output_folder.map(|p| p.to_string_lossy())
                    }));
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
                let _ = tx.send(Ok(()));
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
) -> Result<(), String> {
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
        Ok(Ok(())) => Ok(()),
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

// The CLI keeps its own destination rules (folders preserved, timestamps kept);
// a preset supplies format, size, border, watermark, naming and sharpening.
fn headless_export_settings(
    session: &crate::launch_request::HeadlessExportSession,
    app_handle: &tauri::AppHandle,
) -> Result<(ExportSettings, String), String> {
    let (mut settings, preset_format) = match &session.preset {
        Some(query) => {
            let user_presets = load_settings(app_handle.clone())
                .map(|settings| settings.export_presets)
                .unwrap_or_default();
            let preset = crate::export_recipes::find_export_preset(&user_presets, query)?;
            cli_println!("Using export preset \"{}\".", preset.name);
            let settings = crate::export_recipes::preset_to_export_settings(&preset)?;
            (
                settings,
                Some(crate::export_recipes::preset_output_format(&preset)),
            )
        }
        None => (
            ExportSettings {
                instagram: None,
                dpi: None,
                jpeg_quality: 90,
                tiff_bit_depth: TiffBitDepth::default(),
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
                output_sharpening: None,
                overwrite_existing: false,
                export_original: None,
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
    if let Some(keep_metadata) = session.keep_metadata {
        settings.keep_metadata = keep_metadata;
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

pub async fn run_headless_export(
    session: crate::launch_request::HeadlessExportSession,
    app_handle: tauri::AppHandle,
) -> Result<(), String> {
    cli_println!("Starting headless export...");
    let state = app_handle.state::<crate::AppState>();
    let (export_settings, output_format) = headless_export_settings(&session, &app_handle)?;

    let source_path = std::path::Path::new(&session.source);
    if !source_path.exists() {
        return Err(format!("Source path does not exist: {}", session.source));
    }

    let mut paths = Vec::new();
    if source_path.is_dir() {
        let images = crate::file_management::list_images_recursive(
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

    export_images_and_wait(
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
    .await
}

#[cfg(feature = "mcp")]
pub(crate) async fn export_request_and_wait(
    request: ExportRequest,
    app_handle: tauri::AppHandle,
) -> Result<(), String> {
    let app_handle_for_state = app_handle.clone();
    let state = app_handle_for_state.state::<crate::AppState>();
    let (tx, rx) = tokio::sync::oneshot::channel();

    export_images_impl(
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
        Some(tx),
    )
    .await?;

    match rx.await {
        Ok(Ok(())) => Ok(()),
        Ok(Err(errors)) => Err(format!(
            "Export completed with {} errors:\n  {}",
            errors.len(),
            errors.join("\n  ")
        )),
        Err(_) => Err("Export task panicked or was cancelled.".to_string()),
    }
}

#[tauri::command]
pub fn cancel_export(
    state: tauri::State<AppState>,
    app_handle: tauri::AppHandle,
) -> Result<(), String> {
    match request_export_cancellation(&state.export_task_token, || {
        let _ = app_handle.emit("export-cancelling", ());
    }) {
        ExportCancellationRequest::Requested => {
            log::info!("Export cancellation requested; workers will stop at the next checkpoint");
        }
        ExportCancellationRequest::AlreadyRequested => {
            log::info!("Export cancellation was already requested");
        }
        ExportCancellationRequest::NoActiveTask => {
            return Err("No export task is currently running.".to_string());
        }
    }
    Ok(())
}

#[tauri::command]
pub async fn estimate_export_sizes(
    paths: Vec<String>,
    export_settings: ExportSettings,
    output_format: String,
    current_edit_path: Option<String>,
    current_edit_adjustments: Option<Value>,
    state: tauri::State<'_, AppState>,
    app_handle: tauri::AppHandle,
) -> Result<Option<usize>, String> {
    if output_format.to_lowercase() == "cube" {
        return Ok(Some(1_050_000 * paths.len()));
    }

    if paths.is_empty() {
        return Ok(Some(0));
    }

    let first_path = &paths[0];
    let (source_path, sidecar_path) = parse_virtual_path(first_path);
    let source_path_str = source_path.to_string_lossy().to_string();

    if let Some(instagram) = &export_settings.instagram {
        let uses_fresh_sidecar =
            Some(first_path) != current_edit_path.as_ref() || current_edit_adjustments.is_none();
        let metadata = if uses_fresh_sidecar {
            let settings = load_settings(app_handle.clone()).unwrap_or_default();
            let lens_db = crate::lens_correction::database();
            crate::file_management::load_sidecar_with_raw_defaults(
                &sidecar_path,
                &source_path,
                &settings,
                lens_db,
            )
        } else {
            crate::exif_processing::load_sidecar_with_camera_crop(&sidecar_path, &source_path)
        };
        let adjustments = if Some(first_path) == current_edit_path.as_ref() {
            current_edit_adjustments.unwrap_or(metadata.adjustments)
        } else {
            metadata.adjustments
        };
        let signature = crate::export_framing::geometry_signature(&adjustments);
        let framing = instagram
            .frames_by_path
            .get(first_path)
            .cloned()
            .or_else(|| {
                metadata
                    .export_framing
                    .and_then(|value| serde_json::from_value(value["instagram"].clone()).ok())
            });
        let bytes = crate::generate_preview_bytes_for_path(
            first_path.clone(),
            adjustments,
            1280,
            app_handle,
        )
        .await?;
        let preview = image::load_from_memory(&bytes).map_err(|e| e.to_string())?;
        let preview = crate::export_framing::apply_instagram_crop(
            preview,
            framing.as_ref(),
            instagram.ratio,
            &signature,
        );
        let (width, height) = instagram.ratio.dimensions();
        let preview = preview.resize_exact(width, height, imageops::FilterType::Lanczos3);
        let mut settings = export_settings.clone();
        configure_instagram_output(&mut settings);
        let (preview, _) = apply_export_geometry_and_watermark(preview, &settings)?;
        return Ok(Some(
            encode_image_to_bytes(&preview, "jpg", &settings, None)?
                .len()
                .saturating_mul(paths.len()),
        ));
    }
    let current_edit = match current_edit_adjustments {
        Some(adjustments) if Some(first_path) == current_edit_path.as_ref() => {
            let loaded_image = state
                .original_image
                .lock()
                .unwrap()
                .clone()
                .filter(|image| image.path == *first_path);
            match loaded_image {
                Some(loaded_image) => Some((loaded_image, adjustments)),
                None => return Ok(None),
            }
        }
        _ => None,
    };

    let context = get_or_init_gpu_context(&state, &app_handle)?;
    let is_raw = is_raw_file(&source_path_str);
    let settings = load_settings(app_handle.clone()).unwrap_or_default();

    let single_image_extrapolated_size: usize = if let Some((loaded_image, mut adjustments_clone)) =
        current_edit
    {
        hydrate_adjustments(&state, &mut adjustments_clone);

        const ESTIMATE_DIM: u32 = 1920;

        let new_transform_hash = crate::loaded_image_cache_hash(
            &loaded_image,
            calculate_transform_hash(&adjustments_clone),
        );
        let cached_preview_lock = state.cached_preview.lock().unwrap();
        let cached = cached_preview_lock
            .as_ref()
            .filter(|c| c.transform_hash == new_transform_hash)
            .map(|c| c.preview.clone());
        drop(cached_preview_lock);
        let preview = match cached {
            Some(preview) => preview,
            None => prepare_preview_source(
                &state,
                &context,
                &loaded_image,
                &adjustments_clone,
                ESTIMATE_DIM,
            )?,
        };
        let unscaled_crop_offset = preview.unscaled_crop_offset;
        let mut source = preview.render_source(&adjustments_clone);
        let (source_w, _) = source.size();
        source.transform.output_fit = Some((ESTIMATE_DIM, ESTIMATE_DIM));
        let (img_w, img_h) = source.size();
        let scale = preview.scale * img_w as f32 / source_w.max(1) as f32;
        let mask_definitions: Vec<MaskDefinition> = adjustments_clone
            .get("masks")
            .and_then(|m| serde_json::from_value(m.clone()).ok())
            .unwrap_or_default();

        let scaled_crop_offset = (
            unscaled_crop_offset.0 * scale,
            unscaled_crop_offset.1 * scale,
        );

        let mask_bitmaps = get_cached_or_generate_masks(
            &state,
            &loaded_image.path,
            &mask_definitions,
            img_w,
            img_h,
            scale,
            scaled_crop_offset,
            &adjustments_clone,
        )
        .bitmaps;

        let render = resolve_render_options_from_handle(&app_handle, is_raw);
        let mut all_adjustments =
            get_all_adjustments_from_json(&adjustments_clone, is_raw, loaded_image.as_shot, render);
        all_adjustments.global.show_clipping = 0;

        let lut = adjustments_clone["lutPath"]
            .as_str()
            .and_then(|p| get_or_load_lut(&state, p).ok());
        let processed_preview = process_and_get_dynamic_image_with_precision(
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
                motion_blur: crate::motion_blur::MotionBlurs::new(
                    &loaded_image.path,
                    &adjustments_clone,
                    (img_w, img_h),
                    scaled_crop_offset,
                    loaded_image.image.width().max(loaded_image.image.height()) as f32 * scale,
                ),
            },
            "estimate_export_size",
            render_output_precision(&output_format, &export_settings),
        )?;

        let preview_bytes =
            encode_image_to_bytes(&processed_preview, &output_format, &export_settings, None)?;
        let preview_byte_size = preview_bytes.len();

        let (full_w, full_h) = crate::adjustment_utils::transformed_dimensions(
            loaded_image.image.width(),
            loaded_image.image.height(),
            &adjustments_clone,
        );
        let upscale = upscale_factor(&adjustments_clone);
        let (full_w, full_h) = (full_w * upscale, full_h * upscale);

        let (final_full_w, final_full_h) =
            compute_export_output_size(full_w, full_h, &export_settings);

        let (processed_preview_w, processed_preview_h) = processed_preview.dimensions();
        let pixel_ratio = if processed_preview_w > 0 && processed_preview_h > 0 {
            (final_full_w as f64 * final_full_h as f64)
                / (processed_preview_w as f64 * processed_preview_h as f64)
        } else {
            1.0
        };

        (preview_byte_size as f64 * pixel_ratio) as usize
    } else {
        let metadata =
            crate::exif_processing::load_sidecar_with_camera_crop(&sidecar_path, &source_path);
        let mut js_adjustments = metadata.adjustments;

        const ESTIMATE_DIM: u32 = 1280;

        let file_slice: Vec<u8>;
        let mmap_guard;
        let file_data: &[u8] = match read_file_mapped(Path::new(&source_path_str)) {
            Ok(mmap) => {
                mmap_guard = Some(mmap);
                mmap_guard.as_ref().unwrap()
            }
            Err(_) => {
                file_slice = fs::read(&source_path_str).map_err(|io_err| io_err.to_string())?;
                &file_slice
            }
        };

        let original_image =
            load_base_image_from_bytes(file_data, &source_path_str, true, &settings, None)
                .map_err(|e| e.to_string())?;

        let raw_scale_factor = if is_raw {
            crate::raw_processing::get_fast_demosaic_scale_factor(
                file_data,
                original_image.width(),
                original_image.height(),
            )
        } else {
            1.0
        };

        if let Some(crop_val) = js_adjustments.get_mut("crop") {
            *crop_val =
                crate::image_processing::scale_crop_value(crop_val, raw_scale_factor as f64);
        }

        let (fitted, fit_scale) = fit_to_gpu(&context, &original_image);
        let source = RenderSource::edited(
            &fitted,
            source_id("batch-estimate", &source_path_str, &js_adjustments),
            &source_path_str,
            &js_adjustments,
        );
        let unscaled_crop_offset = source.crop_offset();
        let mut source = source.scaled(fit_scale);
        let (fitted_w, fitted_h) = source.size();
        let (shrunk_w, shrunk_h) = (
            (fitted_w as f32 / fit_scale).round() as u32,
            (fitted_h as f32 / fit_scale).round() as u32,
        );
        source.transform.output_fit = Some((ESTIMATE_DIM, ESTIMATE_DIM));
        let (preview_w, preview_h) = source.size();
        let gpu_scale = if shrunk_w > 0 {
            preview_w as f32 / shrunk_w as f32
        } else {
            1.0
        };
        let total_scale = gpu_scale * raw_scale_factor;

        let mask_definitions: Vec<MaskDefinition> =
            crate::mask_generation::parse_mask_definitions(&js_adjustments);
        let scaled_crop_offset = (
            unscaled_crop_offset.0 * gpu_scale,
            unscaled_crop_offset.1 * gpu_scale,
        );

        let mask_bitmaps = get_cached_or_generate_masks(
            &state,
            &source_path_str,
            &mask_definitions,
            preview_w,
            preview_h,
            total_scale,
            scaled_crop_offset,
            &js_adjustments,
        )
        .bitmaps;

        let render = resolve_render_options_from_handle(&app_handle, is_raw);
        let mut all_adjustments = get_all_adjustments_from_json(
            &js_adjustments,
            is_raw,
            as_shot(&source_path_str),
            render,
        );
        all_adjustments.global.show_clipping = 0;

        let lut = js_adjustments["lutPath"]
            .as_str()
            .and_then(|p| get_or_load_lut(&state, p).ok());
        let processed_preview = process_and_get_dynamic_image_with_precision(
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
                motion_blur: crate::motion_blur::MotionBlurs::new(
                    &source_path_str,
                    &js_adjustments,
                    (preview_w, preview_h),
                    scaled_crop_offset,
                    original_image.width().max(original_image.height()) as f32 * gpu_scale,
                ),
            },
            "estimate_batch_export_size",
            render_output_precision(&output_format, &export_settings),
        )?;

        let preview_bytes =
            encode_image_to_bytes(&processed_preview, &output_format, &export_settings, None)?;
        let single_image_estimated_size = preview_bytes.len();

        let upscale = upscale_factor(&js_adjustments) as f32;
        let full_w = (shrunk_w as f32 / raw_scale_factor * upscale).round() as u32;
        let full_h = (shrunk_h as f32 / raw_scale_factor * upscale).round() as u32;

        let (final_full_w, final_full_h) =
            compute_export_output_size(full_w, full_h, &export_settings);

        let (processed_preview_w, processed_preview_h) = processed_preview.dimensions();
        let pixel_ratio = if processed_preview_w > 0 && processed_preview_h > 0 {
            (final_full_w as f64 * final_full_h as f64)
                / (processed_preview_w as f64 * processed_preview_h as f64)
        } else {
            1.0
        };

        (single_image_estimated_size as f64 * pixel_ratio) as usize
    };

    Ok(Some(single_image_extrapolated_size * paths.len()))
}

#[cfg(test)]
mod card_mode_tests {
    use super::ensure_export_destination_writable;
    use crate::file_management::CARD_READ_ONLY_ERROR;
    use crate::file_management::card_mode_test_support::{CardMode, folders, path_str};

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
        assert!(!settings.overwrite_existing);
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

#[cfg(test)]
mod dpi_tests {
    use super::*;
    use crate::image_processing::ImageMetadata;
    use image::ImageDecoder;
    use little_exif::{
        exif_tag::ExifTag, filetype::FileExtension, metadata::Metadata, rational::uR64,
    };
    use tiff::tags::Tag;

    fn settings(dpi: Option<u16>) -> ExportSettings {
        serde_json::from_value(serde_json::json!({
            "jpegQuality":100, "keepMetadata":false, "stripGps":true,
            "resize":null, "filenameTemplate":null, "watermark":null, "dpi":dpi,
        }))
        .unwrap()
    }

    fn photo() -> DynamicImage {
        DynamicImage::ImageRgb16(ImageBuffer::from_fn(7, 3, |x, y| {
            image::Rgb([
                (x * 9231) as u16,
                (y * 28713) as u16,
                ((x + y) * 7271) as u16,
            ])
        }))
    }

    fn png_density(bytes: &[u8]) -> Option<Vec<u8>> {
        let mut offset = 8;
        let mut density = None;
        while offset + 12 <= bytes.len() {
            let size = u32::from_be_bytes(bytes[offset..offset + 4].try_into().unwrap()) as usize;
            let kind = &bytes[offset + 4..offset + 8];
            if kind == b"pHYs" {
                assert!(density.is_none(), "Duplicate pHYs chunks");
                density = Some(bytes[offset + 8..offset + 8 + size].to_vec());
            }
            offset += size + 12;
        }
        density
    }

    #[test]
    fn jpeg_png_density_preserves_pixels_and_icc() {
        let image = photo();
        for format in ["jpeg", "png"] {
            let plain = encode_image_to_bytes(&image, format, &settings(None), None).unwrap();
            for dpi in [1, 300, 65535] {
                let bytes =
                    encode_image_to_bytes(&image, format, &settings(Some(dpi)), None).unwrap();
                assert_eq!(
                    image::load_from_memory(&bytes).unwrap(),
                    image::load_from_memory(&plain).unwrap()
                );
                let mut decoder = image::ImageReader::new(Cursor::new(&bytes))
                    .with_guessed_format()
                    .unwrap()
                    .into_decoder()
                    .unwrap();
                assert_eq!(decoder.icc_profile().unwrap().unwrap(), SRGB_ICC_PROFILE);
                if format == "jpeg" {
                    let offset = bytes.windows(5).position(|part| part == b"JFIF\0").unwrap();
                    assert_eq!(bytes[offset + 7], 1, "Density unit is inches");
                    assert_eq!(
                        u16::from_be_bytes(bytes[offset + 8..offset + 10].try_into().unwrap()),
                        dpi
                    );
                    assert_eq!(
                        u16::from_be_bytes(bytes[offset + 10..offset + 12].try_into().unwrap()),
                        dpi
                    );
                } else {
                    let density = png_density(&bytes).unwrap();
                    assert_eq!(density.len(), 9);
                    let expected = (f64::from(dpi) / 0.0254).round() as u32;
                    assert_eq!(
                        u32::from_be_bytes(density[..4].try_into().unwrap()),
                        expected
                    );
                    assert_eq!(
                        u32::from_be_bytes(density[4..8].try_into().unwrap()),
                        expected
                    );
                    assert_eq!(density[8], 1);
                    assert!(png_density(&plain).is_none());
                }
            }
        }
    }

    #[test]
    fn companion_mask_alpha_density_preserves_grayscale_pixels_and_omitted_bytes() {
        let image = GrayImage::from_raw(3, 2, vec![0, 17, 255, 63, 129, 200]).unwrap();
        let plain = encode_grayscale_to_png(&image).unwrap();
        assert_eq!(encode_mask_alpha_to_png(&image, None).unwrap(), plain);
        assert!(png_density(&plain).is_none());
        let bytes = encode_mask_alpha_to_png(&image, Some(600)).unwrap();
        assert_eq!(image::load_from_memory(&bytes).unwrap().to_luma8(), image);
        let density = png_density(&bytes).unwrap();
        assert_eq!(density.len(), 9);
        assert_eq!(u32::from_be_bytes(density[..4].try_into().unwrap()), 23622);
        assert_eq!(u32::from_be_bytes(density[4..8].try_into().unwrap()), 23622);
        assert_eq!(density[8], 1);
        assert!(encode_mask_alpha_to_png(&image, Some(0)).is_err());
    }

    #[test]
    fn tiff_resolution_preserves_eight_and_sixteen_bit_pixels_and_icc() {
        let image = photo();
        for depth in [TiffBitDepth::Eight, TiffBitDepth::Sixteen] {
            let mut settings = settings(Some(300));
            settings.tiff_bit_depth = depth;
            let bytes = encode_image_to_bytes(&image, "tiff", &settings, None).unwrap();
            let mut decoder = tiff::decoder::Decoder::new(Cursor::new(&bytes)).unwrap();
            assert_eq!(decoder.dimensions().unwrap(), (7, 3));
            assert!(matches!(
                decoder.get_tag(Tag::XResolution).unwrap(),
                tiff::decoder::ifd::Value::Rational(300, 1)
            ));
            assert!(matches!(
                decoder.get_tag(Tag::YResolution).unwrap(),
                tiff::decoder::ifd::Value::Rational(300, 1)
            ));
            assert_eq!(decoder.get_tag_u32(Tag::ResolutionUnit).unwrap(), 2);
            assert_eq!(
                decoder.get_tag_u8_vec(Tag::IccProfile).unwrap(),
                SRGB_ICC_PROFILE
            );
            let decoded = image::load_from_memory(&bytes).unwrap();
            match depth {
                TiffBitDepth::Eight => assert_eq!(decoded.to_rgb8(), image.to_rgb8()),
                TiffBitDepth::Sixteen => assert_eq!(decoded.to_rgb16(), image.to_rgb16()),
            }
        }
    }

    #[test]
    fn kept_exif_source_density_is_overridden_only_for_supported_formats() {
        let dir = tempfile::tempdir().unwrap();
        let source_path = dir.path().join("source.jpeg");
        let image = photo();
        let mut source = encode_image_to_bytes(&image, "jpeg", &settings(None), None).unwrap();
        let mut metadata = Metadata::new();
        metadata.set_tag(ExifTag::XResolution(vec![uR64 {
            nominator: 72,
            denominator: 1,
        }]));
        metadata.set_tag(ExifTag::YResolution(vec![uR64 {
            nominator: 72,
            denominator: 1,
        }]));
        metadata.set_tag(ExifTag::ResolutionUnit(vec![2]));
        metadata
            .write_to_vec(&mut source, FileExtension::JPEG)
            .unwrap();
        fs::write(&source_path, source).unwrap();
        for (format, file_type) in [
            ("jpeg", FileExtension::JPEG),
            (
                "png",
                FileExtension::PNG {
                    as_zTXt_chunk: true,
                },
            ),
            ("jxl", FileExtension::JXL),
        ] {
            let mut bytes =
                encode_image_to_bytes(&image, format, &settings(Some(300)), None).unwrap();
            let plain_pixels = if format != "jxl" {
                Some(image::load_from_memory(&bytes).unwrap())
            } else {
                None
            };
            exif_processing::write_image_with_metadata_and_resolution(
                &mut bytes,
                source_path.to_str().unwrap(),
                format,
                true,
                true,
                &exif_processing::ExportXmp::from_metadata(&ImageMetadata::default()),
                Some(300),
            )
            .unwrap();
            let metadata = Metadata::new_from_vec(&bytes, file_type).unwrap();
            let expected = if format == "jxl" { 72 } else { 300 };
            assert!(
                matches!(metadata.get_tag(&ExifTag::ResolutionUnit(Vec::new())).next(), Some(ExifTag::ResolutionUnit(value)) if value == &vec![2])
            );
            if format == "jpeg" {
                let offset = bytes.windows(5).position(|part| part == b"JFIF\0").unwrap();
                assert_eq!(bytes[offset + 7], 1);
                assert_eq!(
                    u16::from_be_bytes(bytes[offset + 8..offset + 10].try_into().unwrap()),
                    300
                );
                assert_eq!(
                    u16::from_be_bytes(bytes[offset + 10..offset + 12].try_into().unwrap()),
                    300
                );
            }
            assert!(
                matches!(metadata.get_tag(&ExifTag::XResolution(Vec::new())).next(), Some(ExifTag::XResolution(value)) if value[0].nominator == expected && value[0].denominator == 1)
            );
            assert!(
                matches!(metadata.get_tag(&ExifTag::YResolution(Vec::new())).next(), Some(ExifTag::YResolution(value)) if value[0].nominator == expected && value[0].denominator == 1)
            );
            if let Some(pixels) = plain_pixels {
                assert_eq!(image::load_from_memory(&bytes).unwrap(), pixels);
            }
            if format == "png" {
                assert!(png_density(&bytes).is_some());
            }
        }
    }

    #[test]
    fn file_export_keeps_explicit_xmp_and_requested_dpi_without_changing_pixels() {
        let _mode = crate::file_management::card_mode_test_support::CardMode::off();
        let dir = tempfile::tempdir().unwrap();
        let source_path = dir.path().join("source.jpeg");
        let image = photo();
        fs::write(
            &source_path,
            encode_image_to_bytes(&image, "jpeg", &settings(Some(72)), None).unwrap(),
        )
        .unwrap();
        let xmp = exif_processing::ExportXmp::from_metadata(&ImageMetadata {
            rating_is_explicit: true,
            tags: Some(vec!["Literal &amp; token".to_string()]),
            ..Default::default()
        });
        for (format, file_type) in [
            ("jpeg", FileExtension::JPEG),
            (
                "png",
                FileExtension::PNG {
                    as_zTXt_chunk: true,
                },
            ),
        ] {
            let mut settings = settings(Some(300));
            settings.keep_metadata = true;
            let expected = image::load_from_memory(
                &encode_image_to_bytes(&image, format, &settings, None).unwrap(),
            )
            .unwrap();
            let output = dir.path().join(format!("output.{format}"));
            save_image_with_metadata(
                &image,
                &output,
                source_path.to_str().unwrap(),
                &xmp,
                &settings,
            )
            .unwrap();
            let bytes = fs::read(&output).unwrap();
            assert_eq!(image::load_from_memory(&bytes).unwrap(), expected);
            let metadata = Metadata::new_from_vec(&bytes, file_type).unwrap();
            assert!(matches!(
                metadata.get_tag(&ExifTag::XResolution(Vec::new())).next(),
                Some(ExifTag::XResolution(value))
                    if value[0].nominator == 300 && value[0].denominator == 1
            ));
            let mut decoder = image::ImageReader::open(&output)
                .unwrap()
                .with_guessed_format()
                .unwrap()
                .into_decoder()
                .unwrap();
            let packet = String::from_utf8(decoder.xmp_metadata().unwrap().unwrap()).unwrap();
            assert_eq!(crate::xmp::metadata(&packet).rating, Some(0));
            assert_eq!(
                crate::file_management::extract_xmp_tags(&packet),
                vec!["Literal &amp; token"]
            );
        }
    }

    #[test]
    fn omitted_dpi_and_unsupported_formats_keep_existing_behavior_and_invalid_dpi_is_rejected() {
        let mut json = serde_json::to_value(settings(None)).unwrap();
        json.as_object_mut().unwrap().remove("dpi");
        assert!(
            serde_json::from_value::<ExportSettings>(json.clone())
                .unwrap()
                .dpi
                .is_none()
        );
        for invalid in [
            serde_json::json!(0),
            serde_json::json!(-1),
            serde_json::json!(65536),
            serde_json::json!(300.5),
        ] {
            json["dpi"] = invalid;
            assert!(serde_json::from_value::<ExportSettings>(json.clone()).is_err());
        }
        let mut invalid = settings(None);
        invalid.dpi = Some(0);
        assert!(encode_image_to_bytes(&photo(), "png", &invalid, None).is_err());
        let image = DynamicImage::ImageRgb8(photo().to_rgb8());
        for format in ["jxl", "webp"] {
            assert_eq!(
                encode_image_to_bytes(&image, format, &settings(None), None).unwrap(),
                encode_image_to_bytes(&image, format, &settings(Some(300)), None).unwrap()
            );
        }
    }
}
