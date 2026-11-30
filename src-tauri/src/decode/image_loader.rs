use crate::adjustments::capture_sharpening::Capture;
use crate::app::settings::{AppSettings, load_settings};
use crate::app::state::{AppState, LoadedImage, PreviewTarget};
use crate::decode::avif::ContainerColor;
use crate::decode::baseline_exposure::BaselineOptions;
use crate::decode::formats::{has_non_raw_image_signature, is_raw_file, is_video_file};
use crate::decode::hdr_source::{self, GainMap, HdrTransfer};
use crate::decode::white_balance::WhiteBalance;
use crate::library::file_ops::read_file_mapped;
use crate::library::sidecars::parse_virtual_path;
use crate::masks::generation::{MaskDefinition, SubMask, generate_mask_bitmap};
use crate::metadata::sidecar;
use crate::metadata::sidecar::ImageMetadata;
use crate::render::adjustment_utils::effective_baseline_exposure;
use crate::render::cache_utils::{DecodeFingerprint, FlightRole, SharedDecode, clear_preview_slot, clear_source_caches};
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
use std::time::Instant;
use tauri::{Emitter, Manager};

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

/// Decode a render source without persisting EXIF or migrating any legacy cache.
/// Comparison rendering calls this so merely looking at a photo cannot edit it.
pub fn load_and_composite_read_only(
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
        false,
    )
}

fn load_and_composite_inner(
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
            settings,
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

    let mut decode_as_raw = is_raw_file(path_for_ext_check);
    if decode_as_raw && has_non_raw_image_signature(bytes) {
        log::info!(
            "'{}' has a RAW extension but contains a standard image, decoding it as such",
            path_for_ext_check
        );
        decode_as_raw = false;
    }

    let record_embedded_preview = |used: bool| {
        if !use_fast_raw_dev {
            set_embedded_preview(path_for_ext_check, used);
        }
    };

    if decode_as_raw && !use_fast_raw_dev && settings.use_apple_raw9.unwrap_or(false) {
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
        match panic::catch_unwind(move || {
            crate::decode::raw_processing::develop_raw_image(
                bytes,
                use_fast_raw_dev,
                highlight_compression,
                color_nr_amount,
                remove_hot_pixels,
                cancel_token,
            )
        }) {
            Ok(Ok((image, capture))) => {
                record_embedded_preview(false);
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
                    .inspect(|_| record_embedded_preview(true))
                    .map(|image| (image, None))
                    .ok_or(classified)
            }
            Err(_) => {
                log::error!("Panic while processing RAW file: {}", path_for_ext_check);
                embedded_preview_instead(bytes, path_for_ext_check)
                    .inspect(|_| record_embedded_preview(true))
                    .map(|image| (image, None))
                    .ok_or_else(|| anyhow!("Failed to process RAW file: {}", path_for_ext_check))
            }
        }
    } else {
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

type TiffJpegPreviews = (Vec<(u64, u64)>, Option<u16>);

fn tiff_jpeg_previews(buf: &[u8]) -> Option<TiffJpegPreviews> {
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
    let root_ifd = rd32(4)?;
    let mut orientation = None;
    let mut queue: Vec<u64> = vec![root_ifd];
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
            let (Some(tag), Some(typ), Some(count)) = (rd16(e), rd16(e + 2), rd32(e + 4)) else {
                continue;
            };
            // A SHORT is left-aligned in the value field; reading it as LONG breaks big-endian files.
            let Some(val) = (if typ == 3 { rd16(e + 8) } else { rd32(e + 8) }) else {
                continue;
            };
            match tag {
                274 if ifd == root_ifd => orientation = Some(val as u16),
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

    Some((candidates, orientation))
}

fn preview_max_dim(img: &DynamicImage) -> u32 {
    img.width().max(img.height())
}

fn preview_rank(max_dim: u32, min_dim: Option<u32>) -> (bool, i64) {
    match min_dim {
        Some(min) if max_dim >= min => (false, max_dim as i64),
        _ => (true, -(max_dim as i64)),
    }
}

fn tiff_jpeg_preview(
    buf: &[u8],
    candidates: &[(u64, u64)],
    min_dim: Option<u32>,
) -> Option<DynamicImage> {
    let mut sized: Vec<(u32, &[u8])> = candidates
        .iter()
        .filter_map(|&(off, len)| {
            let bytes = buf.get(off as usize..(off + len) as usize)?;
            let (w, h) = ImageReader::with_format(Cursor::new(bytes), image::ImageFormat::Jpeg)
                .into_dimensions()
                .ok()?;
            Some((w.max(h), bytes))
        })
        .collect();
    sized.sort_by_key(|&(max_dim, _)| preview_rank(max_dim, min_dim));

    sized.into_iter().find_map(|(_, bytes)| {
        image::load_from_memory_with_format(bytes, image::ImageFormat::Jpeg).ok()
    })
}

fn rawler_preview(bytes: &[u8], min_dim: Option<u32>) -> Option<(DynamicImage, Option<u16>)> {
    crate::decode::raw_processing::with_raw_source(bytes, |source| {
        let decoder = rawler::get_decoder(source).ok()?;
        let params = rawler::decoders::RawDecodeParams::default();
        let orientation = decoder
            .raw_metadata(source, &params)
            .ok()
            .and_then(|m| m.exif.orientation);
        let preview = decoder.preview_image(source, &params).ok().flatten();
        let img = match (preview, min_dim) {
            (Some(p), Some(min)) if preview_max_dim(&p) >= min => p,
            (preview, _) => decoder
                .full_image(source, &params)
                .ok()
                .flatten()
                .into_iter()
                .chain(preview)
                .min_by_key(|img| preview_rank(preview_max_dim(img), min_dim))?,
        };
        Some((img, orientation))
    })
}

fn embedded_preview(bytes: &[u8], min_dim: Option<u32>) -> Option<DynamicImage> {
    let tiff_preview = tiff_jpeg_previews(bytes).and_then(|(candidates, orientation)| {
        Some((tiff_jpeg_preview(bytes, &candidates, min_dim)?, orientation))
    });
    let (img, orientation) = tiff_preview.or_else(|| rawler_preview(bytes, min_dim))?;

    Some(match orientation {
        Some(o) if o > 1 => apply_orientation(
            img,
            Orientation::from_u16(o).unwrap_or(Orientation::Normal),
        ),
        _ => img,
    })
}

pub fn safe_embedded_preview(
    bytes: &[u8],
    path: &str,
    min_dim: Option<u32>,
) -> Option<DynamicImage> {
    match panic::catch_unwind(panic::AssertUnwindSafe(|| embedded_preview(bytes, min_dim))) {
        Ok(preview) => preview,
        Err(_) => {
            log::warn!("Embedded RAW preview extraction panicked for '{}'", path);
            None
        }
    }
}

pub fn safe_embedded_preview_fallback(bytes: &[u8], path: &str) -> Option<DynamicImage> {
    safe_embedded_preview(bytes, path, None)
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
    let bytes = read_file_mapped(source_path).ok()?;
    if is_raw_file(source_path) {
        if settings.use_apple_raw9.unwrap_or(false) {
            return None;
        }
        return panic::catch_unwind(|| crate::decode::raw_processing::developed_dimensions(&bytes))
            .ok()
            .flatten();
    }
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
        let avif = crate::decode::avif::decode(bytes)?;
        check_cancel()?;
        return Ok(decode_container(avif.rgb, avif.color));
    }

    if crate::decode::heic::is_heif(bytes) {
        check_cancel()?;
        let heif = crate::decode::heic::decode(bytes)?;
        check_cancel()?;
        return Ok(decode_container(heif.rgb, heif.color));
    }

    let cursor = Cursor::new(bytes);
    let mut reader = ImageReader::new(cursor.clone())
        .with_guessed_format()
        .context("Failed to guess image format")?;

    reader.no_limits();

    check_cancel()?;

    let mut decoder = reader.into_decoder().context("Failed to decode image")?;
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
    reader.no_limits();
    let decoder = reader.into_decoder().ok()?;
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

/// Composites only the saved AI patches, without upstream's AI denoise or negative conversion.
pub fn composite_patches_on_image(
    base_image: &DynamicImage,
    path: &str,
    current_adjustments: &Value,
) -> Result<DynamicImage> {
    composite_patches_cow(
        Cow::Borrowed(base_image),
        base_image.dimensions(),
        path,
        current_adjustments,
    )
    .map(Cow::into_owned)
}

fn composite_patches_cow<'a>(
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
                (mask_bitmap, final_color)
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

/// A background re-decode may replace the open photo only when it is still
/// the same file. Tethering reuses paths, so the size and the fingerprint
/// both have to agree with the provisional buffer.
fn exact_redecode_can_replace(
    current_dimensions: (u32, u32),
    decoded_dimensions: (u32, u32),
    fingerprint_before: &Option<DecodeFingerprint>,
    fingerprint_after: &Option<DecodeFingerprint>,
) -> bool {
    current_dimensions == decoded_dimensions && fingerprint_before == fingerprint_after
}

fn is_cancelled(cancel_token: &Option<(Arc<AtomicUsize>, usize)>) -> bool {
    cancel_token
        .as_ref()
        .is_some_and(|(tracker, generation)| tracker.load(Ordering::SeqCst) != *generation)
}

/// Editor opens store a full-precision entry. Background work may reuse one,
/// or join a decode that is already running, without entering the window.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum PristineCachePolicy {
    Store,
    Reuse,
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
        let image = load_base_image_from_bytes(
            bytes,
            path_str,
            false,
            settings,
            cancel_token.clone(),
        )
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
) {
    if let Some(fp) = fingerprint {
        state
            .decoded_image_cache
            .lock()
            .unwrap()
            .insert(path_str, fp, Arc::new(image), exif);
    }
}

pub fn get_or_decode_pristine(
    state: &AppState,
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
            .and_then(|fp| lookup_pristine(state, &path_str, fp, policy))
    };
    loop {
        if let Some(hit) = cached() {
            return Ok(hit);
        }
        if is_cancelled(&cancel_token) {
            return Err("Load cancelled".to_string());
        }
        let flight = match state.decode_flights.begin(&path_str) {
            FlightRole::Follower(flight) => {
                flight.wait();
                if let Some(Ok(shared)) = flight.outcome() {
                    let mut cache = state.decoded_image_cache.lock().unwrap();
                    if let Some(hit) = shared_decode_for_fingerprint(
                        &shared,
                        &fingerprint,
                        policy,
                        &mut cache,
                        &path_str,
                    ) {
                        return Ok(hit);
                    }
                }
                continue;
            }
            FlightRole::Leader(guard) => guard,
        };
        if let Some(hit) = cached() {
            return Ok(hit);
        }
        let (image, exif) = decode_pristine(source_path, &path_str, settings, cancel_token)?;

        let image = Arc::new(image);
        // A flip during demosaic used to throw this buffer away. The caller
        // still refuses to install it once the generation has moved, and the
        // next visit can reuse it. Background jobs keep that buffer to
        // themselves so they do not push viewed photos out of the window.
        if policy == PristineCachePolicy::Store
            && let Some(fp) = fingerprint.clone()
        {
            state.decoded_image_cache.lock().unwrap().insert(
                path_str.clone(),
                fp,
                Arc::clone(&image),
                exif.clone(),
            );
        }
        flight.publish(Ok(Arc::new(SharedDecode {
            image: Arc::clone(&image),
            exif: exif.clone(),
            fingerprint: fingerprint.clone(),
        })));
        return Ok((image, exif, true));
    }
}

/// A path-keyed flight can finish a decode of the previous file or the
/// previous raw settings. The follower uses that buffer only when the
/// fingerprint matches, and both missing counts as a match.
fn shared_decode_for_fingerprint(
    shared: &SharedDecode,
    fingerprint: &Option<DecodeFingerprint>,
    policy: PristineCachePolicy,
    cache: &mut crate::render::cache_utils::DecodedImageCache,
    path: &str,
) -> Option<crate::render::cache_utils::DecodedImageCacheHit> {
    if shared.fingerprint != *fingerprint {
        return None;
    }
    if policy == PristineCachePolicy::Store
        && let Some(fp) = fingerprint
        && cache.peek_exact(path, fp).is_none()
    {
        cache.insert(
            path.to_string(),
            fp.clone(),
            Arc::clone(&shared.image),
            shared.exif.clone(),
        );
    }
    Some((Arc::clone(&shared.image), shared.exif.clone(), true))
}

fn lookup_pristine(
    state: &AppState,
    path: &str,
    fingerprint: &DecodeFingerprint,
    policy: PristineCachePolicy,
) -> Option<crate::render::cache_utils::DecodedImageCacheHit> {
    let mut cache = state.decoded_image_cache.lock().unwrap();
    match policy {
        // The editor is opening this photo, so it becomes the newest entry.
        PristineCachePolicy::Store => cache.get_exact(path, fingerprint),
        // A background hit must not move the entry to the end of the window.
        PristineCachePolicy::Reuse => cache.peek_exact(path, fingerprint),
    }
}

#[tauri::command]
pub fn is_image_cached(
    path: String,
    state: tauri::State<'_, AppState>,
    app_handle: tauri::AppHandle,
) -> bool {
    let (source_path, _) = parse_virtual_path(&path);
    let settings = load_settings(app_handle).unwrap_or_default();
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
            .patch_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }

    crate::integrations::immich::ensure_local(&app_handle, &source_path).await?;

    let metadata: ImageMetadata =
        crate::metadata::sidecar::load_sidecar_with_camera_crop(&sidecar_path, &source_path);
    let metadata: ImageMetadata = crate::metadata::sidecar::load_sidecar(&sidecar_path);

    let settings = load_settings(app_handle.clone()).unwrap_or_default();
    let baseline_options = BaselineOptions::from_settings(&settings);

    state
        .decoded_image_cache
        .lock()
        .unwrap()
        .promote(&source_path_str);

    // Kept for the background re-decode. A fingerprint taken after the permit
    // wait can already describe a tethered replacement of this path.
    let lookup_fingerprint = DecodeFingerprint::for_file(&source_path, &settings);
    let cached = lookup_fingerprint.as_ref().and_then(|fingerprint| {
        state
            .decoded_image_cache
            .lock()
            .unwrap()
            .get(&source_path_str, fingerprint)
    });

    let (pristine_arc, exif_data, source_exact) = if let Some(hit) = cached {
        hit
    } else {
        // Serialise full-resolution decodes and skip superseded waiters.
        let decode_permit = state
            .decode_permit
            .clone()
            .acquire_owned()
            .await
            .map_err(|e| e.to_string())?;
        if state.load_image_generation.load(Ordering::SeqCst) != my_generation {
            return Err("Load cancelled".to_string());
        }

        let app_handle = app_handle.clone();
        let source_path = source_path.clone();
        let settings = settings.clone();
        tokio::task::spawn_blocking(move || {
            let _decode_permit = decode_permit;
            let state = app_handle.state::<AppState>();
            get_or_decode_pristine(
                &state,
                &source_path,
                &settings,
                cancel_token,
                PristineCachePolicy::Store,
            )
        })
        .await
        .map_err(|e| e.to_string())??
    };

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
    });
    state
        .decoded_image_cache
        .lock()
        .unwrap()
        .set_pinned_path(Some(source_path_str.clone()));

    if !source_exact {
        // The flip already has the expanded f16 buffer. Re-decode off the
        // navigation path and swap the preview once the original pixels are back.
        spawn_exact_redecode(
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

fn spawn_exact_redecode(
    app_handle: tauri::AppHandle,
    source_path: PathBuf,
    virtual_path: String,
    my_generation: usize,
    settings: AppSettings,
    fingerprint_before: Option<DecodeFingerprint>,
) {
    tauri::async_runtime::spawn(async move {
        let state = app_handle.state::<AppState>();
        if state.load_image_generation.load(Ordering::SeqCst) != my_generation {
            return;
        }
        // Take the decode slot only after the generation check, and drop it
        // before doing any further work if this photo is no longer current.
        // A cold open of the next photo must not wait out this re-decode.
        let Ok(decode_permit) = state.decode_permit.clone().acquire_owned().await else {
            return;
        };
        if state.load_image_generation.load(Ordering::SeqCst) != my_generation {
            return;
        }

        let started = Instant::now();
        let app_for_decode = app_handle.clone();
        let path_for_decode = source_path.clone();
        let settings_for_decode = settings.clone();
        let generation = state.load_image_generation.clone();
        let decoded = tauri::async_runtime::spawn_blocking(move || {
            let _decode_permit = decode_permit;
            let state = app_for_decode.state::<AppState>();
            get_or_decode_pristine(
                &state,
                &path_for_decode,
                &settings_for_decode,
                Some((generation, my_generation)),
                PristineCachePolicy::Store,
            )
        })
        .await;

        let Ok(Ok((image, _, exact))) = decoded else {
            return;
        };
        if !exact || state.load_image_generation.load(Ordering::SeqCst) != my_generation {
            return;
        }
        // Tethering reuses the path. A changed file must not replace the open photo.
        let fingerprint_after = DecodeFingerprint::for_file(&source_path, &settings);
        let decoded_dimensions = image.dimensions();

        let epoch = {
            let mut loaded = state
                .original_image
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if state.load_image_generation.load(Ordering::SeqCst) != my_generation {
                return;
            }
            let Some(current) = loaded.as_mut() else {
                return;
            };
            if current.path != virtual_path
                || !exact_redecode_can_replace(
                    current.image.dimensions(),
                    decoded_dimensions,
                    &fingerprint_before,
                    &fingerprint_after,
                )
            {
                return;
            }
            let epoch = state.decoded_source_epoch.fetch_add(1, Ordering::SeqCst) + 1;
            current.image = image;
            current.source_epoch = epoch;
            epoch
        };

        for target in PreviewTarget::ALL {
            clear_preview_slot(&state, target);
        }
        *state
            .full_warped_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;
        crate::render::cache_utils::clear_preview_stage_caches(&state);
        state
            .mask_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        // patch_cache holds AI masks, patch pixels and effect maps. Those are
        // not derived from this buffer, and the frontend will not send them
        // again until the photo changes. Leave them in place.

        if state.load_image_generation.load(Ordering::SeqCst) != my_generation {
            return;
        }

        log::info!(
            "Exact re-decode for '{}' finished in {:?} (source epoch {epoch})",
            virtual_path,
            started.elapsed()
        );
        let _ = app_handle.emit(
            "decoded-source-ready",
            serde_json::json!({ "path": virtual_path }),
        );
    });
}

#[cfg(test)]
mod embedded_preview_tests {
    use super::*;

    fn jpeg(w: u32, h: u32) -> Vec<u8> {
        let img = image::RgbImage::from_pixel(w, h, image::Rgb([200, 100, 50]));
        let mut out = Vec::new();
        image::codecs::jpeg::JpegEncoder::new(&mut out)
            .encode_image(&img)
            .unwrap();
        out
    }

    fn png(w: u32, h: u32) -> Vec<u8> {
        let img = image::RgbImage::from_pixel(w, h, image::Rgb([50, 100, 200]));
        let mut out = std::io::Cursor::new(Vec::new());
        DynamicImage::ImageRgb8(img)
            .write_to(&mut out, image::ImageFormat::Png)
            .unwrap();
        out.into_inner()
    }

    #[test]
    fn standard_images_with_raw_extensions_use_standard_decoder() {
        let settings = crate::app::settings::AppSettings::default();
        for (path, bytes, expected) in [
            ("photo.ARW", jpeg(80, 48), (80, 48)),
            ("photo.NEF", png(72, 40), (72, 40)),
        ] {
            let decoded = load_base_image_from_bytes(&bytes, path, false, &settings, None)
                .unwrap_or_else(|error| panic!("failed to decode {path}: {error}"));
            assert_eq!((decoded.width(), decoded.height()), expected);
        }
    }

    #[test]
    fn read_only_decode_does_not_heal_an_auto_recipe_or_migrate_legacy_exif() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("compare.NEF");
        let sidecar = dir.path().join("compare.NEF.rrdata");
        let legacy = dir.path().join("compare.NEF.rrexif");
        let bytes = jpeg(80, 48);
        let recipe = r#"{ "adjustments": { "lensCorrectionMode": "auto", "cameraLensCorrectionVersion": 1 }, "unknown": { "mustStay": true } }"#;
        let legacy_exif = r#"{ "Make": "Example Camera" }"#;
        std::fs::write(&source, &bytes).unwrap();
        std::fs::write(&sidecar, recipe).unwrap();
        std::fs::write(&legacy, legacy_exif).unwrap();
        let sidecar_mtime = std::fs::metadata(&sidecar).unwrap().modified().unwrap();
        let legacy_mtime = std::fs::metadata(&legacy).unwrap().modified().unwrap();

        let (decoded, _) = load_and_composite_read_only(
            &bytes,
            source.to_str().unwrap(),
            &serde_json::json!({
                "lensCorrectionMode": "auto",
                "cameraLensCorrectionVersion": 1
            }),
            false,
            &crate::app::settings::AppSettings::default(),
            None,
        )
        .unwrap();

        assert_eq!(decoded.dimensions(), (80, 48));
        assert_eq!(std::fs::read_to_string(&sidecar).unwrap(), recipe);
        assert_eq!(
            std::fs::metadata(&sidecar).unwrap().modified().unwrap(),
            sidecar_mtime
        );
        assert_eq!(std::fs::read_to_string(&legacy).unwrap(), legacy_exif);
        assert_eq!(
            std::fs::metadata(&legacy).unwrap().modified().unwrap(),
            legacy_mtime
        );
    }

    #[test]
    fn reports_when_raw_decode_uses_embedded_preview() {
        let settings = crate::app::settings::AppSettings::default();
        let image = jpeg(64, 32);
        load_base_image_from_bytes(&image, "photo.NEF", false, &settings, None).unwrap();
        assert!(!is_embedded_preview("photo.NEF"));

        let fallback_fixture = tiff(true, 1, &jpeg(64, 32), &jpeg(320, 160));
        load_base_image_from_bytes(&fallback_fixture, "fallback.NEF", false, &settings, None)
            .expect("failed RAW decode should use the embedded preview");
        assert!(is_embedded_preview("fallback.NEF"));
    }

    fn tiff(le: bool, orientation: u16, ifd0_jpeg: &[u8], sub_jpeg: &[u8]) -> Vec<u8> {
        let w16 = |v: u16| if le { v.to_le_bytes() } else { v.to_be_bytes() };
        let w32 = |v: u32| if le { v.to_le_bytes() } else { v.to_be_bytes() };
        let entry = |tag: u16, typ: u16, val: u32| {
            let mut e = Vec::new();
            e.extend_from_slice(&w16(tag));
            e.extend_from_slice(&w16(typ));
            e.extend_from_slice(&w32(1));
            if typ == 3 {
                e.extend_from_slice(&w16(val as u16));
                e.extend_from_slice(&[0, 0]);
            } else {
                e.extend_from_slice(&w32(val));
            }
            e
        };
        let ifd0_off = 8u32;
        let ifd0_len = 2 + 4 * 12 + 4;
        let sub_off = ifd0_off + ifd0_len;
        let sub_len = 2 + 3 * 12 + 4;
        let jpeg0_off = sub_off + sub_len;
        let jpeg1_off = jpeg0_off + ifd0_jpeg.len() as u32;

        let mut f = if le {
            b"II*\0".to_vec()
        } else {
            b"MM\0*".to_vec()
        };
        f.extend_from_slice(&w32(ifd0_off));
        f.extend_from_slice(&w16(4));
        f.extend(entry(274, 3, orientation as u32));
        f.extend(entry(330, 4, sub_off));
        f.extend(entry(513, 4, jpeg0_off));
        f.extend(entry(514, 4, ifd0_jpeg.len() as u32));
        f.extend_from_slice(&w32(0));
        f.extend_from_slice(&w16(3));
        f.extend(entry(259, 3, 6));
        f.extend(entry(273, 4, jpeg1_off));
        f.extend(entry(279, 4, sub_jpeg.len() as u32));
        f.extend_from_slice(&w32(0));
        f.extend_from_slice(ifd0_jpeg);
        f.extend_from_slice(sub_jpeg);
        f
    }

    fn dims(img: Option<DynamicImage>) -> Option<(u32, u32)> {
        img.map(|i| (i.width(), i.height()))
    }

    #[test]
    fn picks_smallest_preview_meeting_min_dim() {
        for le in [true, false] {
            let f = tiff(le, 1, &jpeg(64, 32), &jpeg(320, 160));
            assert_eq!(
                dims(embedded_preview(&f, Some(50))),
                Some((64, 32)),
                "le={le}"
            );
            assert_eq!(
                dims(embedded_preview(&f, Some(100))),
                Some((320, 160)),
                "le={le}"
            );
            assert_eq!(
                dims(embedded_preview(&f, Some(5000))),
                Some((320, 160)),
                "le={le}"
            );
            assert_eq!(
                dims(embedded_preview(&f, None)),
                Some((320, 160)),
                "le={le}"
            );
        }
    }

    #[test]
    fn applies_ifd0_orientation_in_both_endians() {
        for le in [true, false] {
            for (orientation, expected) in [
                (1, (320, 160)),
                (3, (320, 160)),
                (6, (160, 320)),
                (8, (160, 320)),
            ] {
                let f = tiff(le, orientation, &jpeg(64, 32), &jpeg(320, 160));
                assert_eq!(
                    dims(embedded_preview(&f, None)),
                    Some(expected),
                    "le={le} orientation={orientation}"
                );
            }
        }
    }

    #[test]
    fn skips_candidates_that_are_not_jpegs() {
        let f = tiff(true, 1, &jpeg(64, 32), &[0x42; 4000]);
        assert_eq!(dims(embedded_preview(&f, Some(100))), Some((64, 32)));
    }

    #[test]
    fn truncated_jpeg_still_decodes_leniently() {
        let large = jpeg(320, 160);
        let f = tiff(true, 1, &jpeg(64, 32), &large[..large.len() / 3]);
        assert_eq!(dims(embedded_preview(&f, Some(100))), Some((320, 160)));
    }

    #[test]
    fn malformed_tiffs_do_not_panic() {
        let good = tiff(true, 6, &jpeg(64, 32), &jpeg(320, 160));
        let mut self_loop = good.clone();
        let next_ptr = 8 + 2 + 4 * 12;
        self_loop[next_ptr..next_ptr + 4].copy_from_slice(&8u32.to_le_bytes());
        self_loop[8 + 2 + 12 + 8..8 + 2 + 12 + 12].copy_from_slice(&8u32.to_le_bytes());
        let mut huge_count = good.clone();
        huge_count[8..10].copy_from_slice(&u16::MAX.to_le_bytes());
        let mut bad_ifd = good.clone();
        bad_ifd[4..8].copy_from_slice(&u32::MAX.to_le_bytes());
        let mut bad_strip = good.clone();
        bad_strip[8 + 2 + 2 * 12 + 8..8 + 2 + 2 * 12 + 12]
            .copy_from_slice(&(u32::MAX - 4).to_le_bytes());

        let cases: Vec<(&str, Vec<u8>)> = vec![
            ("empty", vec![]),
            ("magic only", b"II*\0".to_vec()),
            ("ifd past eof", bad_ifd),
            ("ifd loops", self_loop),
            ("entry count past eof", huge_count),
            ("jpeg offset past eof", bad_strip),
            ("truncated", good[..good.len() / 2].to_vec()),
            ("not a raw", b"this is not an image at all".to_vec()),
            ("plain jpeg", jpeg(64, 32)),
        ];
        for (name, case) in cases {
            let result = panic::catch_unwind(|| embedded_preview(&case, Some(100)));
            assert!(result.is_ok(), "{name} panicked");
        }
    }

    #[test]
    fn exact_redecode_requires_matching_dimensions_and_fingerprint() {
        assert!(exact_redecode_can_replace((8, 8), (8, 8), &None, &None));
        assert!(!exact_redecode_can_replace((8, 8), (7, 8), &None, &None));

        let dir = tempfile::tempdir().unwrap();
        let first = dir.path().join("same-name.ARW");
        let second = dir.path().join("other-name.ARW");
        std::fs::write(&first, [1u8, 2, 3, 4]).unwrap();
        std::fs::write(&second, [1u8, 2, 3, 4, 5]).unwrap();
        let settings = AppSettings::default();
        let before = DecodeFingerprint::for_file(&first, &settings);
        let after = DecodeFingerprint::for_file(&second, &settings);
        assert!(before.is_some());
        assert_ne!(before, after);
        assert!(exact_redecode_can_replace((4, 4), (4, 4), &before, &before));
        assert!(!exact_redecode_can_replace((4, 4), (4, 4), &before, &after));
        assert!(!exact_redecode_can_replace(
            (4, 4),
            (5, 4),
            &before,
            &before
        ));
        assert!(!exact_redecode_can_replace((4, 4), (4, 4), &before, &None));
    }

    #[test]
    fn a_flight_follower_with_a_different_fingerprint_does_not_keep_the_buffer() {
        let dir = tempfile::tempdir().unwrap();
        let leader_file = dir.path().join("leader.bin");
        let follower_file = dir.path().join("follower.bin");
        std::fs::write(&leader_file, [1u8, 2, 3]).unwrap();
        std::fs::write(&follower_file, [1u8, 2, 3, 4]).unwrap();
        let settings = AppSettings::default();
        let leader_fp = DecodeFingerprint::for_file(&leader_file, &settings);
        let follower_fp = DecodeFingerprint::for_file(&follower_file, &settings);
        assert_ne!(leader_fp, follower_fp);

        let image = std::sync::Arc::new(image::DynamicImage::ImageRgb8(image::RgbImage::new(1, 1)));
        let shared = SharedDecode {
            image: std::sync::Arc::clone(&image),
            exif: std::collections::HashMap::new(),
            fingerprint: leader_fp.clone(),
        };
        let mut cache = crate::render::cache_utils::DecodedImageCache::new(5);
        assert!(
            super::shared_decode_for_fingerprint(
                &shared,
                &follower_fp,
                super::PristineCachePolicy::Store,
                &mut cache,
                "photo.ARW",
            )
            .is_none()
        );
        for fp in [leader_fp.as_ref().unwrap(), follower_fp.as_ref().unwrap()] {
            assert!(cache.peek_exact("photo.ARW", fp).is_none());
        }

        let same = super::shared_decode_for_fingerprint(
            &shared,
            &leader_fp,
            super::PristineCachePolicy::Store,
            &mut cache,
            "photo.ARW",
        )
        .expect("matching fingerprint");
        assert!(std::sync::Arc::ptr_eq(&same.0, &image));
        assert!(std::sync::Arc::ptr_eq(
            &cache
                .peek_exact("photo.ARW", leader_fp.as_ref().unwrap())
                .unwrap()
                .0,
            &image
        ));

        let mut empty = crate::render::cache_utils::DecodedImageCache::new(5);
        let missing = SharedDecode {
            fingerprint: None,
            ..shared
        };
        let hit = super::shared_decode_for_fingerprint(
            &missing,
            &None,
            super::PristineCachePolicy::Store,
            &mut empty,
            "photo.ARW",
        )
        .expect("two missing fingerprints match");
        assert!(std::sync::Arc::ptr_eq(&hit.0, &image));
        assert!(
            empty
                .peek_exact("photo.ARW", leader_fp.as_ref().unwrap())
                .is_none()
        );
    }
}
