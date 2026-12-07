use crate::adjustments::capture_sharpening::Capture;
use crate::adjustments::rapidroom_lateral_ca as lateral_ca;
use crate::app::settings::{AppSettings, load_settings};
use crate::app::state::{AppState, LoadedImage};
use crate::decode::avif::ContainerColor;
use crate::decode::baseline_exposure::BaselineOptions;
use crate::decode::formats::{is_raw_file, is_video_file};
use crate::decode::hdr_source::{self, GainMap, HdrTransfer};
use crate::decode::rapidroom_image_loader as rapidroom;
pub use crate::decode::rapidroom_image_loader::{PristineCachePolicy, safe_embedded_preview};
use crate::decode::white_balance::WhiteBalance;

use crate::library::file_ops::read_file_mapped;
use crate::library::sidecars::parse_virtual_path;
use crate::masks::generation::{MaskDefinition, SubMask, generate_mask_bitmap};
use crate::metadata::sidecar::ImageMetadata;
use crate::metadata::{exif_processing, sidecar};
use crate::render::adjustment_utils::effective_baseline_exposure;
use crate::render::cache_utils::{
    DecodeFingerprint, DecodeFlights, DecodedImageCache, FlightRole, clear_source_caches,
};
use crate::render::color_space::{
    OutputColorSpace, fit_gamut, srgb_decode, srgb_encode, srgb_to_working, srgb_transfer,
    working_profile,
};
use crate::render::geometry::{apply_orientation, inverse_transform_mask};
use crate::render::hdr::Headroom;
use crate::render::image_processing::apply_working_display_to_srgb;
use anyhow::{Context, Result, anyhow};
use base64::{Engine as _, engine::general_purpose};
use exif::{Reader as ExifReader, Tag};
use glam::{DMat3, Mat3, Vec3};
use image::{
    DynamicImage, GenericImageView, ImageBuffer, ImageDecoder, ImageReader, Luma, Rgb32FImage,
    imageops,
};
use moxcms::{
    CicpColorPrimaries, CmsError, ColorProfile, DataColorSpace, Layout, RenderingIntent,
    ToneReprCurve, TransformF32Executor, TransformOptions,
};
use rawler::Orientation;
use rayon::prelude::*;
use serde::Deserialize;
use serde_json::Value;
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Cursor;
use std::panic;
use std::path::{Path, PathBuf};
use std::sync::{
    Arc, Mutex, OnceLock,
    atomic::{AtomicUsize, Ordering},
};

#[derive(serde::Serialize)]
pub struct LoadImageResult {
    pub load_generation: usize,
    pub width: u32,
    pub height: u32,
    pub metadata: ImageMetadata,
    pub exif: HashMap<String, String>,
    pub is_raw: bool,
    pub as_shot_white_balance: WhiteBalance,
    /// False when the returned buffer was expanded from an f16 cache entry.
    /// A later `decoded-source-ready` event carries the full decode.
    pub source_exact: bool,
    pub is_embedded_preview: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PatchMaskInfo {
    id: String,
    name: String,
    #[serde(default)]
    invert: bool,
    #[serde(default)]
    sub_masks: Vec<SubMask>,
}

pub const PATCH_PRIMARIES: &str = "rec2020";

fn srgb_to_linear_lut() -> &'static [f32; 256] {
    static LUT: OnceLock<[f32; 256]> = OnceLock::new();
    LUT.get_or_init(|| std::array::from_fn(|i| srgb_decode(i as f32 / 255.0)))
}

pub fn load_and_composite(
    bytes: &[u8],
    path: &str,
    adjustments: &Value,
    use_fast_raw_dev: bool,
    settings: &AppSettings,
    cancel_token: Option<(Arc<AtomicUsize>, usize)>,
) -> Result<(DynamicImage, f32)> {
    load_and_composite_inner(
        bytes,
        path,
        adjustments,
        use_fast_raw_dev,
        settings,
        cancel_token,
        true,
    )
}

pub(crate) fn load_and_composite_inner(
    bytes: &[u8],
    path: &str,
    adjustments: &Value,
    use_fast_raw_dev: bool,
    settings: &AppSettings,
    cancel_token: Option<(Arc<AtomicUsize>, usize)>,
    persist_exif: bool,
) -> Result<(DynamicImage, f32)> {
    let base_image = if is_video_file(path) {
        crate::video::poster_frame(Path::new(path), adjustments["video"]["thumbnail"].as_f64())
            .map_err(|e| anyhow!(e))?
    } else {
        load_base_image_from_bytes_inner(
            bytes,
            path,
            use_fast_raw_dev,
            &lateral_ca::settings_for(settings, path, adjustments),
            cancel_token,
            persist_exif,
        )?
    };
    let (base_w, base_h) = base_image.dimensions();
    let decode_scale = if use_fast_raw_dev && is_raw_file(path) {
        crate::decode::raw_processing::get_fast_demosaic_scale_factor(bytes, base_w, base_h)
    } else {
        1.0
    };
    let full_dims = (
        (base_w as f32 / decode_scale).round() as u32,
        (base_h as f32 / decode_scale).round() as u32,
    );
    let prepared = match prepare_reduced_base_image(&base_image, full_dims, path, adjustments)? {
        Cow::Owned(img) => Some(img),
        Cow::Borrowed(_) => None,
    };
    let scale = prepared.as_ref().map_or(1.0, |img| {
        crate::ai::upscale::scale_between(&base_image, img)
    });
    Ok((prepared.unwrap_or(base_image), scale * decode_scale))
}

pub fn prepare_base_image<'a>(
    base_image: &'a DynamicImage,
    path: &str,
    adjustments: &Value,
) -> Result<Cow<'a, DynamicImage>> {
    prepare_reduced_base_image(base_image, base_image.dimensions(), path, adjustments)
}

fn prepare_reduced_base_image<'a>(
    base_image: &'a DynamicImage,
    full_dims: (u32, u32),
    path: &str,
    adjustments: &Value,
) -> Result<Cow<'a, DynamicImage>> {
    let upscaled = if is_video_file(path) {
        Cow::Borrowed(base_image)
    } else {
        let denoised = crate::ai::denoise::apply_ai_denoise(base_image, path, adjustments);
        crate::ai::upscale::apply_ai_upscale(base_image, denoised, path, adjustments)
    };
    let sharpened = crate::adjustments::capture_sharpening::apply(upscaled, path, adjustments);
    let prepared = crate::adjustments::negative_conversion::apply_negative_conversion(
        sharpened,
        is_raw_file(path),
        adjustments,
    );
    composite_patches_cow(prepared, full_dims, path, adjustments)
}

pub fn load_base_image_from_bytes(
    bytes: &[u8],
    path_for_ext_check: &str,
    use_fast_raw_dev: bool,
    settings: &AppSettings,
    cancel_token: Option<(Arc<AtomicUsize>, usize)>,
) -> Result<DynamicImage> {
    load_base_image_from_bytes_inner(
        bytes,
        path_for_ext_check,
        use_fast_raw_dev,
        settings,
        cancel_token,
        true,
    )
}

fn load_base_image_from_bytes_inner(
    bytes: &[u8],
    path_for_ext_check: &str,
    use_fast_raw_dev: bool,
    settings: &AppSettings,
    cancel_token: Option<(Arc<AtomicUsize>, usize)>,
    persist_exif: bool,
) -> Result<DynamicImage> {
    let (image, capture) = decode_base_image(
        bytes,
        path_for_ext_check,
        use_fast_raw_dev,
        settings,
        cancel_token,
        persist_exif,
    )?;
    if !use_fast_raw_dev {
        crate::adjustments::capture_sharpening::remember(
            path_for_ext_check,
            image.dimensions(),
            capture,
            settings,
        );
    }
    Ok(image)
}

fn decode_base_image(
    bytes: &[u8],
    path_for_ext_check: &str,
    use_fast_raw_dev: bool,
    settings: &AppSettings,
    cancel_token: Option<(Arc<AtomicUsize>, usize)>,
    persist_exif: bool,
) -> Result<(DynamicImage, Option<Capture>)> {
    let highlight_compression = settings.raw_highlight_compression.unwrap_or(2.5);
    let color_nr_amount = settings
        .raw_preprocessing_color_nr
        .unwrap_or(0.5)
        .clamp(0.0, 1.0);
    let apply_to_non_raws = settings.apply_preprocessing_to_non_raws.unwrap_or(false);
    let remove_hot_pixels = settings.remove_hot_pixels.unwrap_or(true);

    if is_video_file(path_for_ext_check) {
        return crate::video::poster_frame(Path::new(path_for_ext_check), None)
            .map(|image| (image, None))
            .map_err(|e| anyhow!(e));
    }

    if persist_exif {
        crate::metadata::sidecar::persist_exif_if_missing(
            Path::new(path_for_ext_check),
            path_for_ext_check,
            bytes,
        );
    }

    let decode_as_raw = rapidroom::decode_as_raw(bytes, path_for_ext_check);

    let record_embedded_preview = |used: bool| {
        if !use_fast_raw_dev {
            set_embedded_preview(path_for_ext_check, used);
        }
    };

    // #672: Apple RAW 9 cannot align red and blue before its own noise reduction.
    if decode_as_raw
        && !use_fast_raw_dev
        && settings.use_apple_raw9.unwrap_or(false)
        && settings.decode_lateral_ca.is_none()
    {
        if let Some((tracker, generation)) = &cancel_token
            && tracker.load(Ordering::SeqCst) != *generation
        {
            return Err(anyhow!("Load cancelled"));
        }

        match crate::decode::apple_raw::develop_raw9(
            bytes,
            path_for_ext_check,
            &crate::decode::apple_raw::Raw9Options::for_loading(),
        ) {
            Ok(image) => {
                record_embedded_preview(false);
                return Ok((image, None));
            }
            Err(e) => log::warn!(
                "Apple RAW 9 unavailable for '{}', falling back to rawler: {}",
                path_for_ext_check,
                e
            ),
        }
    }

    if decode_as_raw {
        // #672: align red and blue before the develop pass's colour noise reduction.
        let aligned = settings.decode_lateral_ca;
        match panic::catch_unwind(move || {
            crate::decode::raw_processing::develop_raw_image(
                bytes,
                use_fast_raw_dev,
                highlight_compression,
                color_nr_amount,
                remove_hot_pixels,
                aligned,
                cancel_token,
            )
        }) {
            Ok(Ok((image, capture))) => {
                record_embedded_preview(false);
                lateral_ca::record_route(path_for_ext_check, aligned, true);
                Ok((image, Some(capture)))
            }
            Ok(Err(e)) => {
                let classified = classify_raw_develop_error(path_for_ext_check, e);

                if classified.to_string().contains("Load cancelled") {
                    return Err(classified);
                }

                log::warn!(
                    "Error developing RAW file '{}': {}",
                    path_for_ext_check,
                    classified
                );
                embedded_preview_instead(bytes, path_for_ext_check)
                    .inspect(|_| {
                        record_embedded_preview(true);
                        lateral_ca::record_route(
                            path_for_ext_check,
                            settings.decode_lateral_ca,
                            false,
                        );
                    })
                    .map(|image| (image, None))
                    .ok_or(classified)
            }
            Err(_) => {
                log::error!("Panic while processing RAW file: {}", path_for_ext_check);
                embedded_preview_instead(bytes, path_for_ext_check)
                    .inspect(|_| {
                        record_embedded_preview(true);
                        lateral_ca::record_route(
                            path_for_ext_check,
                            settings.decode_lateral_ca,
                            false,
                        );
                    })
                    .map(|image| (image, None))
                    .ok_or_else(|| anyhow!("Failed to process RAW file: {}", path_for_ext_check))
            }
        }
    } else {
        if is_raw_file(path_for_ext_check) {
            lateral_ca::record_route(path_for_ext_check, settings.decode_lateral_ca, false);
        }
        let (image, linear_peak) = load_image_with_orientation(bytes, cancel_token)?;
        if let Some(peak) = linear_peak {
            crate::decode::as_shot::record_source_peak(path_for_ext_check, peak);
        }
        let image = if apply_to_non_raws && !use_fast_raw_dev {
            crate::decode::develop::enhance(image, color_nr_amount)
        } else {
            image
        };
        Ok((image, None))
    }
}

fn classify_raw_develop_error(path: &str, err: anyhow::Error) -> anyhow::Error {
    let error_text = err.to_string();
    let lowered = error_text.to_ascii_lowercase();
    let unsupported_compression =
        lowered.contains("nef compression") && lowered.contains("not supported");

    if unsupported_compression {
        return anyhow!(
            "Unsupported RAW compression format for '{}'. Original error: {}",
            path,
            error_text
        );
    }

    err
}

fn largest_tiff_jpeg_preview(buf: &[u8]) -> Option<DynamicImage> {
    let le = match buf.get(..4)? {
        [0x49, 0x49, 0x2A, 0x00] => true,
        [0x4D, 0x4D, 0x00, 0x2A] => false,
        _ => return None,
    };
    let rd16 = |o: usize| -> Option<u64> {
        let b: [u8; 2] = buf.get(o..o + 2)?.try_into().ok()?;
        Some(if le {
            u16::from_le_bytes(b)
        } else {
            u16::from_be_bytes(b)
        } as u64)
    };
    let rd32 = |o: usize| -> Option<u64> {
        let b: [u8; 4] = buf.get(o..o + 4)?.try_into().ok()?;
        Some(if le {
            u32::from_le_bytes(b)
        } else {
            u32::from_be_bytes(b)
        } as u64)
    };

    let mut candidates: Vec<(u64, u64)> = Vec::new();
    let mut queue: Vec<u64> = vec![rd32(4)?];
    let mut seen = HashMap::new();

    while let Some(ifd) = queue.pop() {
        if seen.insert(ifd, ()).is_some() || seen.len() > 64 {
            continue;
        }
        let Some(n) = rd16(ifd as usize) else {
            continue;
        };

        let mut compression: u64 = 0;
        let mut strip: Option<(u64, u64)> = None;
        let mut old_jpeg: Option<(u64, u64)> = None;

        for i in 0..n {
            let e = ifd as usize + 2 + (i as usize) * 12;
            let (Some(tag), Some(count), Some(val)) = (rd16(e), rd32(e + 4), rd32(e + 8)) else {
                continue;
            };
            match tag {
                259 => compression = val,
                273 if count == 1 => strip = Some((val, strip.map_or(0, |s| s.1))),
                279 if count == 1 => strip = strip.map(|s| (s.0, val)).or(Some((0, val))),
                513 => old_jpeg = Some((val, old_jpeg.map_or(0, |s| s.1))),
                514 => old_jpeg = old_jpeg.map(|s| (s.0, val)).or(Some((0, val))),
                330 => {
                    if count == 1 {
                        queue.push(val);
                    } else {
                        for j in 0..count.min(8) {
                            if let Some(p) = rd32(val as usize + (j as usize) * 4) {
                                queue.push(p);
                            }
                        }
                    }
                }
                _ => {}
            }
        }

        if matches!(compression, 6 | 7)
            && let Some(s) = strip
        {
            candidates.push(s);
        }
        if let Some(oj) = old_jpeg {
            candidates.push(oj);
        }
        if let Some(next) = rd32(ifd as usize + 2 + (n as usize) * 12)
            && next != 0
        {
            queue.push(next);
        }
    }

    candidates.sort_by_key(|&(_, len)| std::cmp::Reverse(len));

    for (off, len) in candidates {
        if let Some(bytes) = buf.get(off as usize..(off + len) as usize)
            && let Ok(img) = image::load_from_memory_with_format(bytes, image::ImageFormat::Jpeg)
        {
            return Some(img);
        }
    }

    None
}

#[allow(dead_code)]
pub fn tiff_embedded_preview(bytes: &[u8]) -> Option<DynamicImage> {
    let img = largest_tiff_jpeg_preview(bytes)?;

    Some(
        match exif_orientation(exif_processing::read_exif(bytes).as_ref()) {
            Some(orientation) => apply_orientation(img, orientation),
            None => img,
        },
    )
}

fn embedded_preview_fallback(bytes: &[u8]) -> Option<DynamicImage> {
    rapidroom::embedded_preview(bytes, None)
}

pub fn safe_embedded_preview_fallback(bytes: &[u8], path: &str) -> Option<DynamicImage> {
    match panic::catch_unwind(panic::AssertUnwindSafe(|| embedded_preview_fallback(bytes))) {
        Ok(preview) => preview,
        Err(_) => {
            log::warn!("Embedded RAW preview extraction panicked for '{}'", path);
            None
        }
    }
}

fn embedded_preview_paths() -> &'static Mutex<HashSet<String>> {
    static PATHS: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    PATHS.get_or_init(|| Mutex::new(HashSet::new()))
}

fn set_embedded_preview(path: &str, used: bool) {
    let mut paths = embedded_preview_paths()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if used {
        paths.insert(path.to_string());
    } else {
        paths.remove(path);
    }
}

pub fn is_embedded_preview(path: &str) -> bool {
    embedded_preview_paths()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains(path)
}

fn embedded_preview_instead(bytes: &[u8], path: &str) -> Option<DynamicImage> {
    let preview = safe_embedded_preview_fallback(bytes, path)?;
    log::warn!(
        "Using embedded preview fallback for '{}' ({}x{})",
        path,
        preview.width(),
        preview.height()
    );
    Some(linearize_embedded_preview(preview))
}

fn linearize_embedded_preview(preview: DynamicImage) -> DynamicImage {
    const PREVIEW_GAIN: f32 = 0.4;
    let mut linear_preview = preview.to_rgb32f();
    let matrix = srgb_to_working() * PREVIEW_GAIN;
    for pixel in linear_preview.pixels_mut() {
        pixel.0 = (matrix * Vec3::from_array(pixel.0.map(|c| srgb_decode(c.max(0.0))))).to_array();
    }
    DynamicImage::ImageRgb32F(linear_preview)
}

enum HdrSource {
    Transfer {
        transfer: HdrTransfer,
        to_working: Mat3,
    },
    Linear {
        to_working: Mat3,
    },
}

struct Decoded {
    rgb: Rgb32FImage,
    profile: Option<ProfileToWorking>,
    hdr: Option<HdrSource>,
}

fn hdr_to_working(profile: &ColorProfile) -> Mat3 {
    match profile.cicp.as_ref().map(|cicp| cicp.color_primaries) {
        Some(CicpColorPrimaries::Bt709) => srgb_to_working(),
        Some(CicpColorPrimaries::Smpte432) => {
            OutputColorSpace::DisplayP3.working_matrix().inverse()
        }
        Some(CicpColorPrimaries::Bt2020) => OutputColorSpace::Rec2020.working_matrix().inverse(),
        _ if profile.is_matrix_shaper() => {
            (colorants(&working_profile()).inverse() * colorants(profile)).as_mat3()
        }
        _ => OutputColorSpace::Rec2020.working_matrix().inverse(),
    }
}

fn primaries_profile(primaries: zenavif::ColorPrimaries) -> Option<ColorProfile> {
    match primaries {
        zenavif::ColorPrimaries::SMPTE432 => Some(ColorProfile::new_display_p3()),
        zenavif::ColorPrimaries::BT2020 => Some(ColorProfile::new_bt2020()),
        _ => None,
    }
}

pub(crate) fn primaries_to_working(primaries: zenavif::ColorPrimaries) -> Mat3 {
    match primaries {
        zenavif::ColorPrimaries::SMPTE432 => OutputColorSpace::DisplayP3.working_matrix().inverse(),
        zenavif::ColorPrimaries::BT2020 => OutputColorSpace::Rec2020.working_matrix().inverse(),
        _ => srgb_to_working(),
    }
}

fn decode_container(rgb: Rgb32FImage, color: ContainerColor) -> Decoded {
    let (profile, transfer) = match color {
        ContainerColor::Icc {
            icc,
            transfer: container_transfer,
        } => {
            let profile = ColorProfile::new_from_slice(&icc).ok();
            let transfer = profile
                .as_ref()
                .and_then(hdr_source::hdr_transfer)
                .or(container_transfer);
            let to_working = profile.as_ref().map(hdr_to_working);
            (
                profile.as_ref().and_then(ProfileToWorking::new),
                transfer.zip(to_working),
            )
        }
        ContainerColor::Cicp {
            primaries,
            transfer,
        } => (
            primaries_profile(primaries)
                .as_ref()
                .and_then(ProfileToWorking::new),
            transfer.map(|transfer| (transfer, primaries_to_working(primaries))),
        ),
    };
    match transfer {
        Some((transfer, to_working)) => Decoded {
            rgb,
            profile: None,
            hdr: Some(HdrSource::Transfer {
                transfer,
                to_working,
            }),
        },
        None => Decoded {
            rgb,
            profile,
            hdr: None,
        },
    }
}

fn exif_orientation(exif: Option<&exif::Exif>) -> Option<Orientation> {
    exif.and_then(|exif| {
        exif.get_field(Tag::Orientation, exif::In::PRIMARY)?
            .value
            .get_uint(0)
    })
    .and_then(|orientation| Orientation::from_u16(orientation as u16))
}

pub fn still_dimensions(source_path: &Path, settings: &AppSettings) -> Option<(u32, u32)> {
    if crate::library::file_ops::is_cloud_placeholder(source_path) {
        return None;
    }
    if is_raw_file(source_path) {
        if settings.use_apple_raw9.unwrap_or(false) {
            return None;
        }
        return crate::decode::raw_processing::read_raw_header(source_path, |bytes| {
            panic::catch_unwind(|| crate::decode::raw_processing::developed_dimensions(bytes))
                .ok()
                .flatten()
        });
    }
    let bytes = read_file_mapped(source_path).ok()?;
    if crate::decode::avif::is_avif(&bytes) || crate::decode::heic::is_heif(&bytes) {
        return None;
    }
    let mut reader = ImageReader::new(Cursor::new(&bytes[..]))
        .with_guessed_format()
        .ok()?;
    reader.no_limits();
    let (width, height) = reader.into_dimensions().ok()?;
    let exif = ExifReader::new()
        .read_from_container(&mut Cursor::new(&bytes[..]))
        .ok();
    Some(match exif_orientation(exif.as_ref()) {
        Some(orientation) if crate::decode::develop::swaps_axes(orientation) => (height, width),
        _ => (width, height),
    })
}

fn source_profile(icc: Option<Vec<u8>>, exif: Option<&exif::Exif>) -> Option<ColorProfile> {
    match icc {
        Some(icc) => ColorProfile::new_from_slice(&icc).ok(),
        None => exif
            .is_some_and(is_exif_adobe_rgb)
            .then(ColorProfile::new_adobe_rgb),
    }
}

/// Longest side the `image` decoders accept. JPEG tops out at 65535; stitched panoramas and scans stay far
/// below 100000.
const MAX_DECODE_SIDE: u32 = 100_000;

/// Most pixels one still may claim: 2^30, about 1.07 gigapixels. Real files stay well under it (a 151 MP
/// medium-format back, a 400 MP multi-shot, a stitched panorama of a few hundred MP). The decode needs 12 bytes
/// per pixel for the float working copy plus the decoder's own buffer, so this is the point where one image
/// alone no longer fits a normal machine. It is a ceiling for headers that cannot be true, not a size policy.
const MAX_DECODE_PIXELS: u64 = 1 << 30;

/// Largest pixel count per file byte a real image reaches. Deflate and LZW stop near 1000 pixels per byte for
/// 8-bit samples (8000 for 1-bit), JPEG near 250. A header past this ratio is a decompression bomb: a 1 KB
/// JPEG claiming 20000x20000 would otherwise be decoded into gigabytes of grey.
const MAX_PIXELS_PER_BYTE: u64 = 1 << 16;

/// Small files may claim this many pixels whatever their size, so tiny honest images are never in question.
const PIXELS_ALWAYS_ALLOWED: u64 = 64 << 20;

/// Limits for decoding a still through the `image` crate (never RAW): bounded sides and allocation, in place
/// of `no_limits()`.
fn decode_limits() -> image::Limits {
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_DECODE_SIDE);
    limits.max_image_height = Some(MAX_DECODE_SIDE);
    limits.max_alloc = Some(MAX_DECODE_PIXELS * 8);
    limits
}

/// Reject a header whose claimed size cannot be real for a file this small, before anything is allocated.
fn check_plausible_size(width: u32, height: u32, file_len: usize) -> Result<()> {
    let pixels = width as u64 * height as u64;
    let plausible = (file_len as u64)
        .saturating_mul(MAX_PIXELS_PER_BYTE)
        .clamp(PIXELS_ALWAYS_ALLOWED, MAX_DECODE_PIXELS);
    if pixels > plausible {
        return Err(anyhow!(
            "Image claims {width}x{height} pixels, which is too large for a {file_len} byte file"
        ));
    }
    Ok(())
}

fn decode_with_orientation(
    bytes: &[u8],
    cancel_token: &Option<(Arc<AtomicUsize>, usize)>,
) -> Result<Decoded> {
    let check_cancel = || -> Result<()> {
        if let Some((tracker, generation)) = cancel_token
            && tracker.load(Ordering::SeqCst) != *generation
        {
            return Err(anyhow!("Load cancelled"));
        }
        Ok(())
    };

    if crate::decode::avif::is_avif(bytes) {
        check_cancel()?;
        if let Some((width, height)) = crate::decode::avif::dimensions(bytes) {
            check_plausible_size(width, height, bytes.len())?;
        }
        let avif = crate::decode::avif::decode(bytes)?;
        check_cancel()?;
        return Ok(decode_container(avif.rgb, avif.color));
    }

    if crate::decode::heic::is_heif(bytes) {
        check_cancel()?;
        if let Some((width, height)) = crate::decode::heic::dimensions(bytes) {
            check_plausible_size(width, height, bytes.len())?;
        }
        let heif = crate::decode::heic::decode(bytes)?;
        check_cancel()?;
        return Ok(decode_container(heif.rgb, heif.color));
    }

    let cursor = Cursor::new(bytes);
    let mut reader = ImageReader::new(cursor.clone())
        .with_guessed_format()
        .context("Failed to guess image format")?;

    reader.limits(decode_limits());

    check_cancel()?;

    let mut decoder = reader.into_decoder().context("Failed to decode image")?;
    let (claimed_width, claimed_height) = decoder.dimensions();
    check_plausible_size(claimed_width, claimed_height, bytes.len())?;
    let icc_profile = decoder.icc_profile().ok().flatten();
    let source_color = decoder.color_type();
    let image = DynamicImage::from_decoder(decoder).context("Failed to decode image")?;
    check_cancel()?;

    let exif = ExifReader::new()
        .read_from_container(&mut cursor.clone())
        .ok();
    let oriented_image = match exif_orientation(exif.as_ref()) {
        Some(orientation) => apply_orientation(image, orientation),
        None => image,
    };

    let rgb = oriented_image.to_rgb32f();
    let source_profile = source_profile(icc_profile, exif.as_ref());
    check_cancel()?;

    let transfer = source_profile.as_ref().and_then(hdr_source::hdr_transfer);
    let hdr = if let (Some(transfer), Some(profile)) = (transfer, &source_profile) {
        Some(HdrSource::Transfer {
            transfer,
            to_working: hdr_to_working(profile),
        })
    } else if hdr_source::is_linear_float(source_color, source_profile.as_ref()) {
        Some(HdrSource::Linear {
            to_working: source_profile
                .as_ref()
                .map_or_else(srgb_to_working, hdr_to_working),
        })
    } else {
        None
    };
    let profile = match hdr {
        Some(_) => None,
        None => source_profile.as_ref().and_then(ProfileToWorking::new),
    };

    Ok(Decoded { rgb, profile, hdr })
}

fn convert_hdr_to_working(image: &mut Rgb32FImage, hdr: &HdrSource) {
    let row_len = image.width() as usize * 3;
    if row_len == 0 {
        return;
    }
    let transfer = srgb_transfer();
    let (HdrSource::Transfer { to_working, .. } | HdrSource::Linear { to_working }) = hdr;

    image.par_chunks_mut(row_len).for_each_init(
        || vec![0.0f32; row_len],
        |linear, row| {
            match hdr {
                HdrSource::Transfer { transfer, .. } => {
                    for (linear, encoded) in linear
                        .as_chunks_mut::<3>()
                        .0
                        .iter_mut()
                        .zip(row.as_chunks::<3>().0)
                    {
                        *linear = transfer.to_relative(*encoded);
                    }
                }
                HdrSource::Linear { .. } => {
                    for (linear, value) in linear.iter_mut().zip(row.iter()) {
                        *linear = if value.is_finite() {
                            value.max(0.0)
                        } else {
                            0.0
                        };
                    }
                }
            }
            for (out, rgb) in row
                .as_chunks_mut::<3>()
                .0
                .iter_mut()
                .zip(linear.as_chunks::<3>().0)
            {
                let working = (*to_working * Vec3::from_array(*rgb)).to_array();
                *out = fit_gamut(working, &[None; 3]).map(|c| transfer.encode(c.max(0.0)));
            }
        },
    );
}

fn working_image(
    Decoded {
        mut rgb,
        profile,
        hdr,
    }: Decoded,
) -> (DynamicImage, Option<f32>) {
    let linear_peak = matches!(hdr, Some(HdrSource::Linear { .. }))
        .then(|| hdr_source::linear_peak(rgb.as_raw()));
    match &hdr {
        Some(hdr) => convert_hdr_to_working(&mut rgb, hdr),
        None => convert_to_working(&mut rgb, profile.as_ref()),
    }
    (DynamicImage::ImageRgb32F(rgb), linear_peak)
}

pub fn container_image_to_working(rgb: Rgb32FImage, color: ContainerColor) -> DynamicImage {
    working_image(decode_container(rgb, color)).0
}

pub fn load_image_with_orientation(
    bytes: &[u8],
    cancel_token: Option<(Arc<AtomicUsize>, usize)>,
) -> Result<(DynamicImage, Option<f32>)> {
    Ok(working_image(decode_with_orientation(
        bytes,
        &cancel_token,
    )?))
}

pub fn decode_alpha(bytes: &[u8]) -> Option<ImageBuffer<Luma<f32>, Vec<f32>>> {
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    reader.limits(decode_limits());
    let decoder = reader.into_decoder().ok()?;
    let (width, height) = decoder.dimensions();
    check_plausible_size(width, height, bytes.len()).ok()?;
    if !decoder.color_type().has_alpha() {
        return None;
    }
    let image = DynamicImage::from_decoder(decoder).ok()?;
    let exif = ExifReader::new()
        .read_from_container(&mut Cursor::new(bytes))
        .ok();
    let image = match exif_orientation(exif.as_ref()) {
        Some(orientation) => apply_orientation(image, orientation),
        None => image,
    };
    let (width, height) = image.dimensions();
    let mut alpha = vec![0.0f32; width as usize * height as usize];
    alpha
        .par_chunks_exact_mut(width.max(1) as usize)
        .enumerate()
        .for_each(|(y, line)| {
            let row = image.crop_imm(0, y as u32, width, 1).to_luma_alpha32f();
            for (value, pixel) in line.iter_mut().zip(row.pixels()) {
                *value = pixel[1].clamp(0.0, 1.0);
            }
        });
    if alpha.iter().all(|value| *value >= 1.0) {
        return None;
    }
    ImageBuffer::from_raw(width, height, alpha)
}

pub struct GainLayer {
    gain_map: GainMap,
    to_working: Mat3,
}

impl GainLayer {
    pub fn weight(&self, headroom: Headroom) -> f32 {
        self.gain_map.weight(headroom.ratio())
    }

    pub fn apply(&self, image: &DynamicImage, weight: f32) -> Option<DynamicImage> {
        if weight <= 0.0 {
            return None;
        }
        if !self.gain_map.fits(image.dimensions()) {
            log::warn!("Ignoring a gain map whose shape does not match the image");
            return None;
        }
        let mut rgb = image.to_rgb32f();
        let (width, height) = rgb.dimensions();
        let row_len = width as usize * 3;
        let transfer = srgb_transfer();
        let from_working = self.to_working.inverse();
        let apply_gain = self.gain_map.row_applier(width, height, weight);
        rgb.par_chunks_mut(row_len.max(1))
            .enumerate()
            .for_each_init(
                || vec![0.0f32; row_len],
                |linear, (y, row)| {
                    for (linear, encoded) in linear
                        .as_chunks_mut::<3>()
                        .0
                        .iter_mut()
                        .zip(row.as_chunks::<3>().0)
                    {
                        let decoded = encoded.map(|c| transfer.decode(c.max(0.0)));
                        *linear = (from_working * Vec3::from_array(decoded)).to_array();
                    }
                    apply_gain(y as u32, linear);
                    for (out, linear) in row
                        .as_chunks_mut::<3>()
                        .0
                        .iter_mut()
                        .zip(linear.as_chunks::<3>().0)
                    {
                        let working = (self.to_working * Vec3::from_array(*linear)).to_array();
                        *out = fit_gamut(working, &[None; 3]).map(|c| transfer.encode(c.max(0.0)));
                    }
                },
            );
        Some(DynamicImage::ImageRgb32F(rgb))
    }
}

fn profile_to_working(profile: Option<&ColorProfile>) -> Mat3 {
    profile
        .and_then(ProfileToWorking::new)
        .map_or_else(srgb_to_working, |profile| profile.matrix)
}

fn container_to_working(color: &ContainerColor) -> Mat3 {
    match color {
        ContainerColor::Icc { icc, .. } => {
            profile_to_working(ColorProfile::new_from_slice(icc).ok().as_ref())
        }
        ContainerColor::Cicp { primaries, .. } => {
            profile_to_working(primaries_profile(*primaries).as_ref())
        }
    }
}

fn read_gain_layer(bytes: &[u8]) -> Option<GainLayer> {
    let (gain_map, to_working) = if crate::decode::avif::is_avif(bytes) {
        let (gain_map, color) = crate::decode::avif::gain_map(bytes)?;
        (gain_map, container_to_working(&color))
    } else if crate::decode::heic::is_heif(bytes) {
        let (gain_map, color) = crate::decode::heic::gain_map(bytes)?;
        (gain_map, container_to_working(&color))
    } else if bytes.starts_with(&[0xFF, 0xD8]) {
        let mut decoder = ImageReader::with_format(Cursor::new(bytes), image::ImageFormat::Jpeg)
            .into_decoder()
            .ok()?;
        let base_size = decoder.dimensions();
        let icc = decoder.icc_profile().ok().flatten();
        let exif = ExifReader::new()
            .read_from_container(&mut Cursor::new(bytes))
            .ok();
        let profile = source_profile(icc, exif.as_ref());
        if profile
            .as_ref()
            .and_then(hdr_source::hdr_transfer)
            .is_some()
        {
            return None;
        }
        let gain_map =
            hdr_source::read_gain_map(bytes, base_size)?.oriented(exif_orientation(exif.as_ref()));
        (gain_map, profile_to_working(profile.as_ref()))
    } else {
        return None;
    };
    Some(GainLayer {
        gain_map,
        to_working,
    })
}

fn gain_layer(source_path: &Path) -> Option<Arc<GainLayer>> {
    type Key = (PathBuf, u64, Option<std::time::SystemTime>);
    type Entries = Vec<(Key, Option<Arc<GainLayer>>)>;
    const CAPACITY: usize = 4;
    static CACHE: OnceLock<Mutex<Entries>> = OnceLock::new();
    if is_raw_file(source_path) {
        return None;
    }
    let metadata = fs::metadata(source_path).ok()?;
    let key = (
        source_path.to_path_buf(),
        metadata.len(),
        metadata.modified().ok(),
    );
    let cache = CACHE.get_or_init(|| Mutex::new(Vec::new()));
    if let Some((_, layer)) = cache
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .find(|(cached, _)| *cached == key)
    {
        return layer.clone();
    }
    let layer = read_file_mapped(source_path)
        .ok()
        .and_then(|bytes| read_gain_layer(&bytes))
        .map(Arc::new);
    let mut cache = cache.lock().unwrap_or_else(|e| e.into_inner());
    cache.retain(|(cached, _)| cached.0 != key.0);
    cache.push((key, layer.clone()));
    if cache.len() > CAPACITY {
        cache.remove(0);
    }
    layer
}

pub fn gain_layer_for(
    path: &str,
    settings: &AppSettings,
    headroom: Headroom,
) -> Option<(Arc<GainLayer>, f32)> {
    if !settings.use_gain_maps() || !headroom.is_hdr() {
        return None;
    }
    let layer = gain_layer(&parse_virtual_path(path).0)?;
    let weight = layer.weight(headroom);
    (weight > 0.0).then_some((layer, weight))
}

pub fn load_display_image(bytes: &[u8], path: &str) -> Result<DynamicImage> {
    if is_video_file(path) {
        let mut image =
            crate::video::poster_frame(Path::new(path), None).map_err(|e| anyhow!(e))?;
        apply_working_display_to_srgb(&mut image, false);
        return Ok(image);
    }
    crate::metadata::sidecar::persist_exif_if_missing(Path::new(path), path, bytes);
    let Decoded {
        mut rgb,
        profile,
        hdr,
    } = decode_with_orientation(bytes, &None)?;
    let mut image = match &hdr {
        Some(hdr) => {
            let peak = match hdr {
                HdrSource::Linear { .. } => {
                    let peak = hdr_source::linear_peak(rgb.as_raw());
                    crate::decode::as_shot::record_source_peak(path, peak);
                    peak
                }
                _ => hdr_source::source_peak(bytes),
            };
            convert_hdr_to_working(&mut rgb, hdr);
            let mut image = DynamicImage::ImageRgb32F(rgb);
            hdr_source::roll_off_encoded(&mut image, peak);
            image
        }
        None if profile.is_none() => return Ok(DynamicImage::ImageRgb32F(rgb)),
        None => {
            convert_to_working(&mut rgb, profile.as_ref());
            DynamicImage::ImageRgb32F(rgb)
        }
    };
    apply_working_display_to_srgb(&mut image, false);
    Ok(image)
}

fn is_exif_adobe_rgb(exif: &exif::Exif) -> bool {
    let uncalibrated = exif
        .get_field(Tag::ColorSpace, exif::In::PRIMARY)
        .and_then(|f| f.value.get_uint(0))
        == Some(0xFFFF);
    let interop_r03 = exif
        .get_field(Tag::InteroperabilityIndex, exif::In::PRIMARY)
        .is_some_and(|f| f.display_value().to_string().contains("R03"));
    uncalibrated && interop_r03
}

fn with_linear_trc(mut profile: ColorProfile) -> ColorProfile {
    let identity = ToneReprCurve::Lut(Vec::new());
    profile.red_trc = Some(identity.clone());
    profile.green_trc = Some(identity.clone());
    profile.blue_trc = Some(identity);
    profile.cicp = None;
    profile
}

fn colorants(profile: &ColorProfile) -> DMat3 {
    DMat3::from_cols_array_2d(&profile.colorant_matrix().v).transpose()
}

fn srgb_to_linear_working(src: &[f32], dst: &mut [f32]) {
    let transfer = srgb_transfer();
    let matrix = srgb_to_working();
    for (out, rgb) in dst
        .as_chunks_mut::<3>()
        .0
        .iter_mut()
        .zip(src.as_chunks::<3>().0)
    {
        *out = (matrix * Vec3::from_array(rgb.map(|c| transfer.decode(c.max(0.0))))).to_array();
    }
}

struct ProfileToWorking {
    linearize: Arc<TransformF32Executor>,
    matrix: Mat3,
}

impl ProfileToWorking {
    fn new(source: &ColorProfile) -> Option<Self> {
        if source.color_space != DataColorSpace::Rgb {
            return None;
        }
        let working = working_profile();
        let (target, matrix) = if source.is_matrix_shaper() {
            let matrix = (colorants(&working).inverse() * colorants(source)).as_mat3();
            (with_linear_trc(source.clone()), matrix)
        } else {
            (with_linear_trc(working), Mat3::IDENTITY)
        };

        let options = TransformOptions {
            rendering_intent: RenderingIntent::RelativeColorimetric,
            ..TransformOptions::default()
        };
        let Ok(linearize) = source.create_transform_f32(Layout::Rgb, &target, Layout::Rgb, options)
        else {
            log::warn!("Unsupported embedded color profile, assuming sRGB");
            return None;
        };
        let transform = Self { linearize, matrix };

        const STEPS: usize = 16;
        let probe: Vec<f32> = (0..(STEPS + 1).pow(3))
            .flat_map(|i| {
                [
                    i % (STEPS + 1),
                    i / (STEPS + 1) % (STEPS + 1),
                    i / (STEPS + 1).pow(2),
                ]
                .map(|c| c as f32 / STEPS as f32)
            })
            .collect();
        let mut from_profile = vec![0.0f32; probe.len()];
        if transform.apply(&probe, &mut from_profile).is_err() {
            log::warn!("Failed to apply embedded color profile, assuming sRGB");
            return None;
        }
        let mut from_srgb = vec![0.0f32; probe.len()];
        srgb_to_linear_working(&probe, &mut from_srgb);
        let is_srgb = from_profile
            .iter()
            .zip(&from_srgb)
            .all(|(a, b)| (srgb_encode(*a) - srgb_encode(*b)).abs() < 2.0 / 255.0);
        (!is_srgb).then_some(transform)
    }

    fn apply(&self, src: &[f32], dst: &mut [f32]) -> Result<(), CmsError> {
        self.linearize.transform(src, dst)?;
        for rgb in dst.as_chunks_mut::<3>().0 {
            *rgb = (self.matrix * Vec3::from_array(*rgb)).to_array();
        }
        Ok(())
    }
}

fn convert_to_working(image: &mut Rgb32FImage, from_profile: Option<&ProfileToWorking>) {
    let row_len = image.width() as usize * 3;
    if row_len == 0 {
        return;
    }
    let transfer = srgb_transfer();

    image.par_chunks_mut(row_len).for_each_init(
        || vec![0.0f32; row_len],
        |linear, row| {
            let converted =
                from_profile.is_some_and(|transform| transform.apply(row, linear).is_ok());
            if !converted {
                srgb_to_linear_working(row, linear);
            }
            for (out, rgb) in row
                .as_chunks_mut::<3>()
                .0
                .iter_mut()
                .zip(linear.as_chunks::<3>().0)
            {
                let fitted = fit_gamut(*rgb, &[None; 3]);
                let scale = fitted[0].max(fitted[1]).max(fitted[2]).max(1.0);
                *out = fitted.map(|c| transfer.encode(c / scale));
            }
        },
    );
}

pub(crate) fn composite_patches_cow<'a>(
    base_image: Cow<'a, DynamicImage>,
    (canon_w, canon_h): (u32, u32),
    path: &str,
    current_adjustments: &Value,
) -> Result<Cow<'a, DynamicImage>> {
    let patches_val = match current_adjustments.get("aiPatches") {
        Some(val) => val,
        None => return Ok(base_image),
    };

    let patches_arr = match patches_val.as_array() {
        Some(arr) if !arr.is_empty() => arr,
        _ => return Ok(base_image),
    };

    let visible_patches: Vec<&Value> = patches_arr
        .par_iter()
        .filter(|patch_obj| {
            let is_visible = patch_obj
                .get("visible")
                .and_then(|v| v.as_bool())
                .unwrap_or(true);
            if !is_visible {
                return false;
            }
            patch_obj
                .get("patchData")
                .and_then(|data| data.get("color"))
                .and_then(|color| color.as_str())
                .is_some_and(|s| !s.is_empty())
        })
        .collect();

    if visible_patches.is_empty() {
        return Ok(base_image);
    }

    let (base_w, base_h) = base_image.dimensions();
    let scale = base_w as f64 / canon_w.max(1) as f64;
    let scaled = |v: u32| (v as f64 * scale).round() as u32;

    struct DecodedPatch {
        offset_x: Option<u32>,
        offset_y: Option<u32>,
        mask: image::GrayImage,
        color: image::RgbImage,
        is_srgb_encoded: bool,
        is_working_space: bool,
    }

    let decoded_patches: Result<Vec<DecodedPatch>> = visible_patches
        .par_iter()
        .map(|patch_obj| {
            let patch_data = patch_obj.get("patchData").context("Missing patchData")?;
            let offset_x = patch_data
                .get("offsetX")
                .and_then(|v| v.as_u64())
                .map(|v| v as u32);
            let offset_y = patch_data
                .get("offsetY")
                .and_then(|v| v.as_u64())
                .map(|v| v as u32);
            let is_cropped = offset_x.is_some() && offset_y.is_some();

            let is_srgb_encoded = patch_data
                .get("isSrgbEncoded")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let is_working_space =
                patch_data.get("primaries").and_then(|v| v.as_str()) == Some(PATCH_PRIMARIES);

            let mask_bitmap = if let Some(mask_b64) = patch_data
                .get("mask")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
            {
                let mask_bytes = general_purpose::STANDARD.decode(mask_b64)?;
                let mask_img = image::load_from_memory(&mask_bytes)?.into_luma8();
                if !is_cropped && (mask_img.width() != canon_w || mask_img.height() != canon_h) {
                    imageops::resize(&mask_img, canon_w, canon_h, imageops::FilterType::Lanczos3)
                } else {
                    mask_img
                }
            } else {
                let patch_info = PatchMaskInfo::deserialize(*patch_obj)
                    .context("Failed to deserialize patch info for mask generation")?;

                let mask_def = MaskDefinition {
                    id: patch_info.id,
                    name: patch_info.name,
                    visible: true,
                    invert: patch_info.invert,
                    opacity: 100.0,
                    adjustments: Value::Null,
                    sub_masks: patch_info.sub_masks,
                };

                let orientation_steps = current_adjustments
                    .get("orientationSteps")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0) as u8;
                let (trans_w, trans_h) = if orientation_steps % 2 == 1 {
                    (canon_h, canon_w)
                } else {
                    (canon_w, canon_h)
                };

                let mut gen_mask =
                    generate_mask_bitmap(&mask_def, trans_w, trans_h, 1.0, (0.0, 0.0), None)
                        .context("Failed to generate mask from sub_masks for compositing")?;

                gen_mask = inverse_transform_mask(gen_mask, path, current_adjustments);

                if let (Some(ox), Some(oy)) = (offset_x, offset_y) {
                    let w = patch_data
                        .get("width")
                        .and_then(|v| v.as_u64())
                        .map(|v| v as u32)
                        .unwrap_or(canon_w);
                    let h = patch_data
                        .get("height")
                        .and_then(|v| v.as_u64())
                        .map(|v| v as u32)
                        .unwrap_or(canon_h);
                    let crop_w = w.min(canon_w.saturating_sub(ox));
                    let crop_h = h.min(canon_h.saturating_sub(oy));
                    gen_mask = imageops::crop_imm(&gen_mask, ox, oy, crop_w, crop_h).to_image();
                }
                gen_mask
            };

            let color_b64 = patch_data
                .get("color")
                .and_then(|v| v.as_str())
                .context("Missing color data")?;
            let color_bytes = general_purpose::STANDARD.decode(color_b64)?;
            let color_image_u8 = image::load_from_memory(&color_bytes)?.into_rgb8();

            let (patch_w, patch_h) = color_image_u8.dimensions();
            let final_color = if !is_cropped && (canon_w != patch_w || canon_h != patch_h) {
                imageops::resize(
                    &color_image_u8,
                    canon_w,
                    canon_h,
                    imageops::FilterType::Lanczos3,
                )
            } else {
                color_image_u8
            };

            let (mask_bitmap, final_color) = if scale == 1.0 {
                // The compositing loops index the colour image with the mask's width: bring them to one size
                // (the reduced path below already does) so a damaged patch cannot panic or shear.
                let (mask_w, mask_h) = mask_bitmap.dimensions();
                if final_color.dimensions() == (mask_w, mask_h) {
                    (mask_bitmap, final_color)
                } else {
                    let color = imageops::resize(
                        &final_color,
                        mask_w,
                        mask_h,
                        imageops::FilterType::Lanczos3,
                    );
                    (mask_bitmap, color)
                }
            } else {
                let (w, h) = mask_bitmap.dimensions();
                let (sw, sh) = (scaled(w).max(1), scaled(h).max(1));
                (
                    imageops::resize(&mask_bitmap, sw, sh, imageops::FilterType::Triangle),
                    imageops::resize(&final_color, sw, sh, imageops::FilterType::CatmullRom),
                )
            };

            Ok(DecodedPatch {
                offset_x: offset_x.map(scaled),
                offset_y: offset_y.map(scaled),
                mask: mask_bitmap,
                color: final_color,
                is_srgb_encoded,
                is_working_space,
            })
        })
        .collect();

    let decoded_patches = decoded_patches?;

    let mut composited_image = base_image.into_owned();
    let lut = srgb_to_linear_lut();

    let from_srgb = srgb_to_working();

    let get_color = |patch: &DecodedPatch, r: u8, g: u8, b: u8| -> (f32, f32, f32) {
        let linear = || Vec3::new(lut[r as usize], lut[g as usize], lut[b as usize]);
        match (patch.is_working_space, patch.is_srgb_encoded) {
            (true, true) => linear().into(),
            (true, false) => (r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0),
            (false, true) => (from_srgb * linear()).into(),
            (false, false) => (from_srgb * linear()).map(srgb_encode).into(),
        }
    };

    match &mut composited_image {
        DynamicImage::ImageRgb32F(img_buf) => {
            for patch in decoded_patches {
                let mask_raw = patch.mask.as_raw();
                let color_raw = patch.color.as_raw();
                let patch_w = patch.mask.width() as usize;

                if let (Some(ox), Some(oy)) = (patch.offset_x, patch.offset_y) {
                    let max_x = (ox + patch.mask.width()).min(base_w);
                    let max_y = (oy + patch.mask.height()).min(base_h);

                    let crop_w = max_x.saturating_sub(ox) as usize;
                    let crop_h = max_y.saturating_sub(oy) as usize;

                    if crop_w == 0 || crop_h == 0 {
                        continue;
                    }

                    let base_w_usize = base_w as usize;
                    let ox_usize = ox as usize;
                    let oy_usize = oy as usize;

                    img_buf
                        .par_chunks_mut(base_w_usize * 3)
                        .enumerate()
                        .skip(oy_usize)
                        .take(crop_h)
                        .for_each(|(y, row)| {
                            let py = y - oy_usize;
                            let patch_row_start = py * patch_w;

                            for x in ox_usize..(ox_usize + crop_w) {
                                let px = x - ox_usize;
                                let mask_idx = patch_row_start + px;
                                let mask_value = mask_raw[mask_idx];

                                if mask_value > 0 {
                                    let color_idx = mask_idx * 3;
                                    let pr_u8 = color_raw[color_idx];
                                    let pg_u8 = color_raw[color_idx + 1];
                                    let pb_u8 = color_raw[color_idx + 2];

                                    let (pr, pg, pb) = get_color(&patch, pr_u8, pg_u8, pb_u8);

                                    let alpha = mask_value as f32 / 255.0;
                                    let one_minus_alpha = 1.0 - alpha;

                                    let base_idx = x * 3;
                                    row[base_idx] = pr * alpha + row[base_idx] * one_minus_alpha;
                                    row[base_idx + 1] =
                                        pg * alpha + row[base_idx + 1] * one_minus_alpha;
                                    row[base_idx + 2] =
                                        pb * alpha + row[base_idx + 2] * one_minus_alpha;
                                }
                            }
                        });
                } else {
                    img_buf
                        .par_chunks_mut((base_w * 3) as usize)
                        .enumerate()
                        .for_each(|(y, row)| {
                            let patch_row_start = y * patch_w;
                            for x in 0..base_w as usize {
                                let mask_idx = patch_row_start + x;
                                let mask_value = mask_raw[mask_idx];
                                if mask_value > 0 {
                                    let color_idx = mask_idx * 3;
                                    let pr_u8 = color_raw[color_idx];
                                    let pg_u8 = color_raw[color_idx + 1];
                                    let pb_u8 = color_raw[color_idx + 2];

                                    let (pr, pg, pb) = get_color(&patch, pr_u8, pg_u8, pb_u8);

                                    let alpha = mask_value as f32 / 255.0;
                                    let one_minus_alpha = 1.0 - alpha;

                                    row[x * 3] = pr * alpha + row[x * 3] * one_minus_alpha;
                                    row[x * 3 + 1] = pg * alpha + row[x * 3 + 1] * one_minus_alpha;
                                    row[x * 3 + 2] = pb * alpha + row[x * 3 + 2] * one_minus_alpha;
                                }
                            }
                        });
                }
            }
        }
        DynamicImage::ImageRgba32F(img_buf) => {
            for patch in decoded_patches {
                let mask_raw = patch.mask.as_raw();
                let color_raw = patch.color.as_raw();
                let patch_w = patch.mask.width() as usize;

                if let (Some(ox), Some(oy)) = (patch.offset_x, patch.offset_y) {
                    let max_x = (ox + patch.mask.width()).min(base_w);
                    let max_y = (oy + patch.mask.height()).min(base_h);

                    let crop_w = max_x.saturating_sub(ox) as usize;
                    let crop_h = max_y.saturating_sub(oy) as usize;

                    if crop_w == 0 || crop_h == 0 {
                        continue;
                    }

                    let base_w_usize = base_w as usize;
                    let ox_usize = ox as usize;
                    let oy_usize = oy as usize;

                    img_buf
                        .par_chunks_mut(base_w_usize * 4)
                        .enumerate()
                        .skip(oy_usize)
                        .take(crop_h)
                        .for_each(|(y, row)| {
                            let py = y - oy_usize;
                            let patch_row_start = py * patch_w;

                            for x in ox_usize..(ox_usize + crop_w) {
                                let px = x - ox_usize;
                                let mask_idx = patch_row_start + px;
                                let mask_value = mask_raw[mask_idx];

                                if mask_value > 0 {
                                    let color_idx = mask_idx * 3;
                                    let pr_u8 = color_raw[color_idx];
                                    let pg_u8 = color_raw[color_idx + 1];
                                    let pb_u8 = color_raw[color_idx + 2];

                                    let (pr, pg, pb) = get_color(&patch, pr_u8, pg_u8, pb_u8);
                                    let alpha = mask_value as f32 / 255.0;
                                    let one_minus_alpha = 1.0 - alpha;

                                    let base_idx = x * 4;
                                    row[base_idx] = pr * alpha + row[base_idx] * one_minus_alpha;
                                    row[base_idx + 1] =
                                        pg * alpha + row[base_idx + 1] * one_minus_alpha;
                                    row[base_idx + 2] =
                                        pb * alpha + row[base_idx + 2] * one_minus_alpha;
                                }
                            }
                        });
                } else {
                    img_buf
                        .par_chunks_mut((base_w * 4) as usize)
                        .enumerate()
                        .for_each(|(y, row)| {
                            let patch_row_start = y * patch_w;
                            for x in 0..base_w as usize {
                                let mask_idx = patch_row_start + x;
                                let mask_value = mask_raw[mask_idx];
                                if mask_value > 0 {
                                    let color_idx = mask_idx * 3;
                                    let pr_u8 = color_raw[color_idx];
                                    let pg_u8 = color_raw[color_idx + 1];
                                    let pb_u8 = color_raw[color_idx + 2];

                                    let (pr, pg, pb) = get_color(&patch, pr_u8, pg_u8, pb_u8);

                                    let alpha = mask_value as f32 / 255.0;
                                    let one_minus_alpha = 1.0 - alpha;

                                    row[x * 4] = pr * alpha + row[x * 4] * one_minus_alpha;
                                    row[x * 4 + 1] = pg * alpha + row[x * 4 + 1] * one_minus_alpha;
                                    row[x * 4 + 2] = pb * alpha + row[x * 4 + 2] * one_minus_alpha;
                                }
                            }
                        });
                }
            }
        }
        _ => {
            let mut rgba32_img = composited_image.to_rgba32f();
            for patch in decoded_patches {
                let mask_raw = patch.mask.as_raw();
                let color_raw = patch.color.as_raw();
                let patch_w = patch.mask.width() as usize;

                if let (Some(ox), Some(oy)) = (patch.offset_x, patch.offset_y) {
                    let max_x = (ox + patch.mask.width()).min(base_w);
                    let max_y = (oy + patch.mask.height()).min(base_h);

                    let crop_w = max_x.saturating_sub(ox) as usize;
                    let crop_h = max_y.saturating_sub(oy) as usize;

                    if crop_w == 0 || crop_h == 0 {
                        continue;
                    }

                    let base_w_usize = base_w as usize;
                    let ox_usize = ox as usize;
                    let oy_usize = oy as usize;

                    rgba32_img
                        .par_chunks_mut(base_w_usize * 4)
                        .enumerate()
                        .skip(oy_usize)
                        .take(crop_h)
                        .for_each(|(y, row)| {
                            let py = y - oy_usize;
                            let patch_row_start = py * patch_w;

                            for x in ox_usize..(ox_usize + crop_w) {
                                let px = x - ox_usize;
                                let mask_idx = patch_row_start + px;
                                let mask_value = mask_raw[mask_idx];

                                if mask_value > 0 {
                                    let color_idx = mask_idx * 3;
                                    let pr_u8 = color_raw[color_idx];
                                    let pg_u8 = color_raw[color_idx + 1];
                                    let pb_u8 = color_raw[color_idx + 2];

                                    let (pr, pg, pb) = get_color(&patch, pr_u8, pg_u8, pb_u8);
                                    let alpha = mask_value as f32 / 255.0;
                                    let one_minus_alpha = 1.0 - alpha;

                                    let base_idx = x * 4;
                                    row[base_idx] = pr * alpha + row[base_idx] * one_minus_alpha;
                                    row[base_idx + 1] =
                                        pg * alpha + row[base_idx + 1] * one_minus_alpha;
                                    row[base_idx + 2] =
                                        pb * alpha + row[base_idx + 2] * one_minus_alpha;
                                }
                            }
                        });
                } else {
                    rgba32_img
                        .par_chunks_mut((base_w * 4) as usize)
                        .enumerate()
                        .for_each(|(y, row)| {
                            let patch_row_start = y * patch_w;
                            for x in 0..base_w as usize {
                                let mask_idx = patch_row_start + x;
                                let mask_value = mask_raw[mask_idx];
                                if mask_value > 0 {
                                    let color_idx = mask_idx * 3;
                                    let pr_u8 = color_raw[color_idx];
                                    let pg_u8 = color_raw[color_idx + 1];
                                    let pb_u8 = color_raw[color_idx + 2];

                                    let (pr, pg, pb) = get_color(&patch, pr_u8, pg_u8, pb_u8);
                                    let alpha = mask_value as f32 / 255.0;
                                    let one_minus_alpha = 1.0 - alpha;

                                    row[x * 4] = pr * alpha + row[x * 4] * one_minus_alpha;
                                    row[x * 4 + 1] = pg * alpha + row[x * 4 + 1] * one_minus_alpha;
                                    row[x * 4 + 2] = pb * alpha + row[x * 4 + 2] * one_minus_alpha;
                                }
                            }
                        });
                }
            }
            composited_image = DynamicImage::ImageRgba32F(rgba32_img);
        }
    }

    Ok(Cow::Owned(composited_image))
}

fn is_cancelled(cancel_token: &Option<(Arc<AtomicUsize>, usize)>) -> bool {
    cancel_token
        .as_ref()
        .is_some_and(|(tracker, generation)| tracker.load(Ordering::SeqCst) != *generation)
}

pub fn decode_pristine(
    source_path: &Path,
    path_str: &str,
    settings: &AppSettings,
    cancel_token: Option<(Arc<AtomicUsize>, usize)>,
) -> Result<(DynamicImage, HashMap<String, String>), String> {
    if crate::library::file_ops::is_cloud_placeholder(source_path) {
        return Err(format!(
            "'{}' is stored in iCloud and hasn't been downloaded yet. Download it in Finder, then try again.",
            path_str
        ));
    }
    if is_video_file(source_path) {
        return crate::video::decode_pristine(source_path);
    }
    let decode = |bytes: &[u8]| -> Result<(DynamicImage, HashMap<String, String>), String> {
        if is_cancelled(&cancel_token) {
            return Err("Load cancelled".to_string());
        }
        let image =
            load_base_image_from_bytes(bytes, path_str, false, settings, cancel_token.clone())
                .map_err(|e| e.to_string())?;
        crate::decode::as_shot::as_shot_from_bytes(path_str, bytes);
        Ok((image, sidecar::read_exif_data(path_str, bytes)))
    };
    match read_file_mapped(source_path) {
        Ok(mmap) => decode(&mmap),
        Err(e) => {
            log::warn!(
                "Failed to memory-map file '{}': {}. Falling back to standard read.",
                path_str,
                e
            );
            let bytes = fs::read(source_path)
                .map_err(|io_err| format!("Fallback read failed for {}: {}", path_str, io_err))?;
            decode(&bytes)
        }
    }
}

pub fn cache_pristine(
    state: &AppState,
    path_str: String,
    fingerprint: Option<DecodeFingerprint>,
    image: DynamicImage,
    exif: HashMap<String, String>,
) -> (Arc<DynamicImage>, HashMap<String, String>) {
    let image = Arc::new(image);
    if let Some(fp) = fingerprint {
        state.decoded_image_cache.lock().unwrap().insert(
            path_str,
            fp,
            Arc::clone(&image),
            exif.clone(),
        );
    }
    (image, exif)
}

pub fn get_or_decode_pristine(
    state: &AppState,
    source_path: &Path,
    settings: &AppSettings,
    cancel_token: Option<(Arc<AtomicUsize>, usize)>,
    policy: PristineCachePolicy,
) -> Result<crate::render::cache_utils::DecodedImageCacheHit, String> {
    get_or_decode_pristine_in(
        &state.decoded_image_cache,
        &state.decode_flights,
        source_path,
        settings,
        cancel_token,
        policy,
    )
}

pub(crate) fn get_or_decode_pristine_in(
    decoded_cache: &std::sync::Mutex<DecodedImageCache>,
    decode_flights: &DecodeFlights,
    source_path: &Path,
    settings: &AppSettings,
    cancel_token: Option<(Arc<AtomicUsize>, usize)>,
    policy: PristineCachePolicy,
) -> Result<crate::render::cache_utils::DecodedImageCacheHit, String> {
    let path_str = source_path.to_string_lossy().to_string();
    let fingerprint = DecodeFingerprint::for_file(source_path, settings);
    let cached = || {
        fingerprint
            .as_ref()
            .and_then(|fp| rapidroom::lookup_pristine(decoded_cache, &path_str, fp, policy))
    };
    loop {
        if let Some(hit) = cached() {
            return Ok(hit);
        }
        if is_cancelled(&cancel_token) {
            return Err("Load cancelled".to_string());
        }
        let flight = match decode_flights.begin(&path_str) {
            FlightRole::Follower(flight) => {
                flight.wait();
                if let Some(hit) =
                    rapidroom::follower_hit(decoded_cache, &flight, &fingerprint, policy, &path_str)
                {
                    return Ok(hit);
                }
                continue;
            }
            FlightRole::Leader(guard) => guard,
        };
        if let Some(hit) = cached() {
            return Ok(hit);
        }

        let (image, exif) = decode_pristine(source_path, &path_str, settings, cancel_token)?;
        return Ok(rapidroom::publish_decode(
            decoded_cache,
            &flight,
            path_str,
            fingerprint,
            image,
            exif,
            policy,
        ));
    }
}

#[tauri::command]
pub fn is_image_cached(
    path: String,
    state: tauri::State<'_, AppState>,
    app_handle: tauri::AppHandle,
) -> bool {
    let (source_path, _) = parse_virtual_path(&path);
    let settings =
        lateral_ca::editor_settings(&load_settings(app_handle).unwrap_or_default(), &path);
    let Some(fingerprint) = DecodeFingerprint::for_file(&source_path, &settings) else {
        return false;
    };
    state
        .decoded_image_cache
        .lock()
        .unwrap()
        .contains(&source_path.to_string_lossy(), &fingerprint)
}

fn file_has_gain_map(source_path: &Path) -> bool {
    read_file_mapped(source_path).is_ok_and(|bytes| hdr_source::has_gain_map(&bytes))
}

#[tauri::command]
pub async fn load_image(
    path: String,
    state: tauri::State<'_, AppState>,
    app_handle: tauri::AppHandle,
) -> Result<LoadImageResult, String> {
    let (source_path, sidecar_path) = parse_virtual_path(&path);
    let source_path_str = source_path.to_string_lossy().to_string();
    let _preload_guard = state.image_preloader.begin_load(&source_path_str);

    state.image_load_epoch.fetch_add(1, Ordering::SeqCst);
    let my_generation = {
        let mut image = state
            .original_image
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let generation = state.load_image_generation.fetch_add(1, Ordering::SeqCst) + 1;
        *image = None;
        generation
    };
    let cancel_token = Some((state.load_image_generation.clone(), my_generation));

    {
        state
            .decoded_image_cache
            .lock()
            .unwrap()
            .set_pinned_path(None);
        clear_source_caches(&state);
        state
            .ai_bitmap_cache
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clear();
        state
            .patch_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }

    crate::integrations::immich::ensure_local(&app_handle, &source_path).await?;

    let metadata: ImageMetadata =
        crate::metadata::sidecar::load_sidecar_with_camera_crop(&sidecar_path, &source_path);

    // #672: decode with the alignment this photo's recipe asks for.
    let settings = lateral_ca::editor_settings(
        &load_settings(app_handle.clone()).unwrap_or_default(),
        &path,
    );
    let baseline_options = BaselineOptions::from_settings(&settings);

    state
        .decoded_image_cache
        .lock()
        .unwrap()
        .promote(&source_path_str);

    let ((pristine_arc, exif_data, source_exact), lookup_fingerprint) = rapidroom::load_pristine(
        &app_handle,
        &state,
        &source_path,
        &source_path_str,
        &settings,
        my_generation,
        cancel_token,
    )
    .await?;

    if state.load_image_generation.load(Ordering::SeqCst) != my_generation {
        return Err("Load cancelled".to_string());
    }

    let is_raw = is_raw_file(&source_path_str);

    if state.load_image_generation.load(Ordering::SeqCst) != my_generation {
        return Err("Load cancelled".to_string());
    }

    let (orig_width, orig_height) = pristine_arc.dimensions();
    let as_shot = crate::decode::as_shot::as_shot(&source_path_str);
    if is_raw {
        log::info!(
            "Baseline exposure for '{}': {:+.2} EV (DNG baseline {:+.2} EV, highlight preservation {:+.2} EV)",
            source_path_str,
            effective_baseline_exposure(&metadata.adjustments, as_shot, baseline_options),
            as_shot.exposure.dng_baseline.unwrap_or(0.0),
            as_shot.exposure.highlight_preservation
        );
    }

    let mut image = state
        .original_image
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if state.load_image_generation.load(Ordering::SeqCst) != my_generation {
        return Err("Load cancelled".to_string());
    }
    *image = Some(LoadedImage {
        generation: my_generation,
        path: path.clone(),
        image: pristine_arc,
        is_raw,
        as_shot,
        source_epoch: state.decoded_source_epoch.load(Ordering::SeqCst),
        has_gain_map: !is_raw && file_has_gain_map(&source_path),
        source_time: None,
        footage: false,
        lens_source: None,
        lateral_ca: lateral_ca::applied(&source_path_str, settings.decode_lateral_ca),
    });
    state
        .decoded_image_cache
        .lock()
        .unwrap()
        .set_pinned_path(Some(source_path_str.clone()));

    if !source_exact {
        // The flip already has the expanded f16 buffer. Re-decode off the
        // navigation path and swap the preview once the original pixels are back.
        rapidroom::spawn_exact_redecode(
            app_handle.clone(),
            source_path,
            path.clone(),
            my_generation,
            settings,
            lookup_fingerprint,
        );
    }

    drop(image);
    crate::ai::jobs::prioritize(&app_handle, &path);

    Ok(LoadImageResult {
        load_generation: my_generation,
        width: orig_width,
        height: orig_height,
        metadata,
        exif: exif_data,
        is_raw,
        as_shot_white_balance: as_shot.white_balance,
        source_exact,
        is_embedded_preview: is_embedded_preview(&source_path_str),
    })
}

#[cfg(test)]
mod patch_size_tests {
    use super::*;
    use image::{Luma, Rgb, Rgb32FImage, RgbImage};
    use std::io::Cursor;

    fn png_base64(image: &DynamicImage) -> String {
        let mut bytes = Cursor::new(Vec::new());
        image.write_to(&mut bytes, image::ImageFormat::Png).unwrap();
        general_purpose::STANDARD.encode(bytes.get_ref())
    }

    fn composite(color: RgbImage, mask_size: (u32, u32)) -> Rgb32FImage {
        let mask = image::GrayImage::from_pixel(mask_size.0, mask_size.1, Luma([255]));
        let adjustments = serde_json::json!({
            "aiPatches": [{
                "visible": true,
                "patchData": {
                    "color": png_base64(&DynamicImage::ImageRgb8(color)),
                    "mask": png_base64(&DynamicImage::ImageLuma8(mask)),
                    "offsetX": 0,
                    "offsetY": 0,
                    "isSrgbEncoded": true,
                    "primaries": PATCH_PRIMARIES,
                }
            }]
        });
        let base = DynamicImage::ImageRgb32F(Rgb32FImage::new(4, 4));
        composite_patches_cow(Cow::Owned(base), (4, 4), "photo.raw", &adjustments)
            .unwrap()
            .to_rgb32f()
    }

    #[test]
    fn colour_smaller_than_mask_does_not_panic() {
        let out = composite(RgbImage::from_pixel(2, 2, Rgb([255, 0, 0])), (4, 4));
        assert!((out.get_pixel(3, 3)[0] - 1.0).abs() < 0.01);
    }

    #[test]
    fn colour_wider_than_mask_is_not_sheared() {
        // Row 0 red, row 1 blue: reading with the mask's stride would show red in row 1.
        let color = RgbImage::from_fn(4, 2, |_, y| {
            if y == 0 {
                Rgb([255, 0, 0])
            } else {
                Rgb([0, 0, 255])
            }
        });
        let out = composite(color, (2, 2));
        assert!(out.get_pixel(0, 1)[2] > 0.9 && out.get_pixel(0, 1)[0] < 0.1);
        assert!(out.get_pixel(1, 0)[0] > 0.9 && out.get_pixel(1, 0)[2] < 0.1);
    }

    fn jpeg_claiming(width: u16, height: u16) -> Vec<u8> {
        let mut bytes = Vec::new();
        image::codecs::jpeg::JpegEncoder::new(&mut bytes)
            .encode_image(&RgbImage::from_pixel(16, 16, Rgb([90, 120, 200])))
            .unwrap();
        let sof = bytes
            .windows(2)
            .position(|marker| marker == [0xFF, 0xC0])
            .expect("baseline SOF marker");
        bytes[sof + 5..sof + 7].copy_from_slice(&height.to_be_bytes());
        bytes[sof + 7..sof + 9].copy_from_slice(&width.to_be_bytes());
        bytes
    }

    #[cfg(target_os = "linux")]
    fn peak_rss_kb() -> u64 {
        std::fs::read_to_string("/proc/self/status")
            .unwrap()
            .lines()
            .find_map(|line| line.strip_prefix("VmHWM:"))
            .and_then(|rest| rest.trim().trim_end_matches("kB").trim().parse().ok())
            .unwrap()
    }

    #[test]
    fn header_only_bomb_is_refused_without_allocating() {
        #[cfg(target_os = "linux")]
        let before = peak_rss_kb();
        for side in [20_000u16, 65_535] {
            let bomb = jpeg_claiming(side, side);
            assert!(bomb.len() < 2048);
            let started = std::time::Instant::now();
            let result = load_image_with_orientation(&bomb, None);
            assert!(result.is_err(), "{side}x{side} header must be refused");
            assert!(started.elapsed() < std::time::Duration::from_secs(2));
            assert!(decode_alpha(&bomb).is_none());
        }
        #[cfg(target_os = "linux")]
        assert!(
            peak_rss_kb().saturating_sub(before) < 1_500_000,
            "a 20000x20000 claim used gigabytes"
        );
    }

    #[test]
    fn ordinary_and_large_honest_sizes_still_pass_the_size_check() {
        // 100 MP and 400 MP stills in files of plausible size, a stitched panorama, a tiny image.
        assert!(check_plausible_size(11_648, 8_736, 60 << 20).is_ok());
        assert!(check_plausible_size(23_200, 17_400, 200 << 20).is_ok());
        assert!(check_plausible_size(60_000, 12_000, 100 << 20).is_ok());
        assert!(check_plausible_size(16, 16, 300).is_ok());
        // A blank 400 MP PNG is about 390 KB: highly compressed, still real.
        assert!(check_plausible_size(20_000, 20_000, 388_871).is_ok());
        // The bombs.
        assert!(check_plausible_size(20_000, 20_000, 1_086).is_err());
        assert!(check_plausible_size(65_535, 65_535, 50 << 20).is_err());
    }

    #[test]
    fn a_normal_jpeg_still_decodes() {
        let mut bytes = Vec::new();
        image::codecs::jpeg::JpegEncoder::new(&mut bytes)
            .encode_image(&RgbImage::from_pixel(64, 48, Rgb([10, 200, 30])))
            .unwrap();
        let (image, _) = load_image_with_orientation(&bytes, None).unwrap();
        assert_eq!(image.dimensions(), (64, 48));
    }

    fn avif_bomb(side: u32) -> Vec<u8> {
        let encoded = match side {
            30_000 => {
                "AAAAIGZ0eXBhdmlmAAAAAGF2aWZtaWYxbWlhZk1BMUIAAAD5bWV0YQAAAAAAAAAvaGRscgAAAAAAAAAAcGljdAAAAAAAAAAAAAAAAFBpY3R1cmVIYW5kbGVyAAAAAA5waXRtAAAAAAABAAAAHmlsb2MAAAAARAAAAQABAAAAAQAAASEAAAAfAAAAKGlpbmYAAAAAAAEAAAAaaW5mZQIAAAAAAQAAYXYwMUNvbG9yAAAAAGppcHJwAAAAS2lwY28AAAAUaXNwZQAAAAAAAHUwAAB1MAAAABBwaXhpAAAAAAMICAgAAAAMYXYxQ4EADAAAAAATY29scm5jbHgAAgACAAIAAAAAF2lwbWEAAAAAAAAAAQABBAECgwQAAAAnbWRhdAoJGDu6l/UvaAIAMhIYAAAAUAAACeq401IFGveH5VA="
            }
            65_535 => {
                "AAAAIGZ0eXBhdmlmAAAAAGF2aWZtaWYxbWlhZk1BMUIAAAD5bWV0YQAAAAAAAAAvaGRscgAAAAAAAAAAcGljdAAAAAAAAAAAAAAAAFBpY3R1cmVIYW5kbGVyAAAAAA5waXRtAAAAAAABAAAAHmlsb2MAAAAARAAAAQABAAAAAQAAASEAAAAfAAAAKGlpbmYAAAAAAAEAAAAaaW5mZQIAAAAAAQAAYXYwMUNvbG9yAAAAAGppcHJwAAAAS2lwY28AAAAUaXNwZQAAAAAAAP//AAD//wAAABBwaXhpAAAAAAMICAgAAAAMYXYxQ4EADAAAAAATY29scm5jbHgAAgACAAIAAAAAF2lwbWEAAAAAAAAAAQABBAECgwQAAAAnbWRhdAoJGD///7//mgCAMhIYAAAAUAAACeq401IFGveH5VA="
            }
            _ => panic!("unknown fixture"),
        };
        general_purpose::STANDARD.decode(encoded).unwrap()
    }

    fn assert_container_bomb_refused(bytes: &[u8], path: &str) {
        assert!(bytes.len() < 1024);
        for result in [
            load_image_with_orientation(bytes, None).map(|_| ()),
            load_display_image(bytes, path).map(|_| ()),
        ] {
            let error = result.unwrap_err();
            assert!(
                error.to_string().contains("too large for a"),
                "unexpected error for {path}: {error:#}"
            );
        }
    }

    #[test]
    fn avif_header_bombs_are_refused_before_decoding() {
        for side in [65_535, 30_000] {
            let bytes = avif_bomb(side);
            assert_eq!(crate::decode::avif::dimensions(&bytes), Some((side, side)));
            assert_container_bomb_refused(&bytes, "bomb.avif");
        }
    }

    #[test]
    fn heif_header_bombs_are_refused_before_decoding() {
        for side in [65_535, 30_000] {
            let mut bytes = avif_bomb(side);
            bytes[8..12].copy_from_slice(b"heic");
            bytes[16..20].copy_from_slice(b"heic");
            assert_eq!(crate::decode::heic::dimensions(&bytes), Some((side, side)));
            assert_container_bomb_refused(&bytes, "bomb.heic");
        }
    }

    #[test]
    fn a_normal_avif_still_decodes() {
        let bytes = general_purpose::STANDARD.decode("AAAAIGZ0eXBhdmlmAAAAAGF2aWZtaWYxbWlhZk1BMUIAAAD5bWV0YQAAAAAAAAAvaGRscgAAAAAAAAAAcGljdAAAAAAAAAAAAAAAAFBpY3R1cmVIYW5kbGVyAAAAAA5waXRtAAAAAAABAAAAHmlsb2MAAAAARAAAAQABAAAAAQAAASEAAAAcAAAAKGlpbmYAAAAAAAEAAAAaaW5mZQIAAAAAAQAAYXYwMUNvbG9yAAAAAGppcHJwAAAAS2lwY28AAAAUaXNwZQAAAAAAAAAQAAAAEAAAABBwaXhpAAAAAAMICAgAAAAMYXYxQ4EADAAAAAATY29scm5jbHgAAgACAAIAAAAAF2lwbWEAAAAAAAAAAQABBAECgwQAAAAkbWRhdAoGGAz/2gCAMhIYAAAAUAAACeq401IFGveH5VA=").unwrap();
        let (image, _) = load_image_with_orientation(&bytes, None).unwrap();
        assert_eq!(image.dimensions(), (16, 16));
    }

    #[ignore]
    #[test]
    fn avif_heif_bomb_probe() {
        let path = std::env::var("PROBE_FILE").unwrap();
        let kind = std::env::var("PROBE_KIND").unwrap();
        let bytes = std::fs::read(&path).unwrap();
        #[cfg(target_os = "linux")]
        let before = peak_rss_kb();
        let started = std::time::Instant::now();
        let result = match kind.as_str() {
            "open" => load_image_with_orientation(&bytes, None).map(|_| ()),
            "thumbnail" => load_display_image(&bytes, &path).map(|_| ()),
            _ => panic!("unknown probe kind"),
        };
        println!(
            "PROBE path={path} kind={kind} bytes={} elapsed={:?} result={result:?}",
            bytes.len(),
            started.elapsed()
        );
        #[cfg(target_os = "linux")]
        println!(
            "PROBE RSS before={before}kB after={}kB delta={}kB",
            peak_rss_kb(),
            peak_rss_kb().saturating_sub(before)
        );
    }
}
