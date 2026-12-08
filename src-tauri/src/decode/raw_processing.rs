use crate::adjustments::auto_ca::AutoCa;
use crate::adjustments::capture_sharpening::Capture;
use crate::adjustments::rapidroom_lateral_ca::LateralCa;
use crate::decode::as_shot::AsShot;
use crate::decode::demosaic::{Mosaic, black_levels, mosaic_domain};
use crate::decode::develop::{self, Camera, Finish};
use crate::decode::hot_pixels::repair_hot_pixels;
use crate::decode::white_balance::WhiteBalance;
use crate::render::color_space::{GamutCompression, fit_gamut, gamut_limits, srgb_to_working};
use crate::render::geometry::{Crop, apply_orientation};
use crate::render::image_processing::smoothstep;
use anyhow::{Result, anyhow};
use glam::Vec3;
use image::{DynamicImage, ImageBuffer, Rgb, Rgb32FImage};
use rawler::{
    decoders::{Decoder, Orientation, RawDecodeParams},
    dng::opcodes::OpcodeStage,
    imgop::{
        Dim2, Point, Rect, matrix::FlatMatrix, raw::apply_linearization_table, xyz::Illuminant,
    },
    rawimage::{RawImage, RawImageData, RawPhotometricInterpretation},
    rawsource::RawSource,
};
use rayon::prelude::*;
use std::borrow::Cow;
use std::cell::Cell;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

fn metadata_orientation(decoder: &dyn Decoder, source: &RawSource) -> Result<Orientation> {
    let metadata = decoder.raw_metadata(source, &RawDecodeParams::default())?;
    Ok(metadata
        .exif
        .orientation
        .and_then(Orientation::from_u16)
        .unwrap_or(Orientation::Normal))
}

const HIGHLIGHT_HEADROOM: f32 = 1000.0;

thread_local! {
    static READING_PREFIX: Cell<bool> = const { Cell::new(false) };
    static PREFIX_WARNED: Cell<bool> = const { Cell::new(false) };
}

pub fn is_reading_prefix() -> bool {
    READING_PREFIX.with(Cell::get)
}

pub fn swallow_prefix_log(metadata: &log::Metadata) -> bool {
    if !metadata.target().starts_with("rawler") || !is_reading_prefix() {
        return false;
    }
    if metadata.level() <= log::Level::Warn {
        PREFIX_WARNED.with(|warned| warned.set(true));
    }
    true
}

/// A rawler header lookup (dimensions, as-shot, camera crop) by path. A local
/// file is mapped whole, as before. On a network share only a prefix is read:
/// see `read_raw_header_from`.
pub fn read_raw_header<T: std::fmt::Debug>(
    path: &std::path::Path,
    read: impl Fn(&[u8]) -> Option<T>,
) -> Option<T> {
    read_raw_header_from(
        &crate::decode::rapidroom_image_loader::RawFile::open(path).ok()?,
        read,
    )
}

/// On a network share, rawler parses a file-sized buffer holding the first
/// 256 KB (then 1, 4, 16 MB) followed by filler, so header lookups do not
/// pull the raw data over the network. Rawler checks that the raw data lies
/// inside the file even when it does not decode it, which a bare prefix
/// fails. The answer counts only when both parses log no rawler warning and
/// agree with zero and with 0xFF filler. The warning check is what catches
/// most lookups that reach the filler: an IFD read from zeros is a valid empty
/// IFD, and an invalid AsShotNeutral or DefaultCrop is dropped with a warning
/// whatever the filler holds. So when warnings cannot be seen (no logger), or
/// no prefix gives a clean answer, the whole file is read. Bytes already read
/// are kept, so the whole file is read only once.
pub(crate) fn read_raw_header_from<T: std::fmt::Debug>(
    file: &crate::decode::rapidroom_image_loader::RawFile,
    read: impl Fn(&[u8]) -> Option<T>,
) -> Option<T> {
    use crate::decode::rapidroom_image_loader::{RawBytes, RawFile};
    if let RawFile::Whole(bytes) = file {
        return read(bytes);
    }
    let total = usize::try_from(file.len()).ok()?;
    let mut bytes = Vec::new();
    if prefix_warnings_seen() {
        let attempt = |bytes: &[u8]| {
            READING_PREFIX.with(|reading| reading.set(true));
            PREFIX_WARNED.with(|warned| warned.set(false));
            let found = catch_unwind(AssertUnwindSafe(|| read(bytes)));
            READING_PREFIX.with(|reading| reading.set(false));
            found
                .ok()
                .flatten()
                .filter(|_| !PREFIX_WARNED.with(Cell::get))
        };
        let mut len = 256 * 1024;
        while len < total && len <= 16 * 1024 * 1024 {
            bytes.extend_from_slice(&file.range(bytes.len() as u64, (len - bytes.len()) as u64)?);
            let mut padded = bytes.clone();
            padded.resize(total, 0);
            if let Some(found) = attempt(&padded) {
                padded[len..].fill(0xFF);
                if attempt(&padded)
                    .is_some_and(|other| format!("{other:?}") == format!("{found:?}"))
                {
                    return Some(found);
                }
            }
            len *= 4;
        }
    }
    bytes.extend_from_slice(&file.range(bytes.len() as u64, (total - bytes.len()) as u64)?);
    read(&bytes).filter(|_| !file.read_failed())
}

/// Whether a rawler warning logged during a prefix read reaches
/// `swallow_prefix_log`, which needs the app logger.
fn prefix_warnings_seen() -> bool {
    READING_PREFIX.with(|reading| reading.set(true));
    PREFIX_WARNED.with(|warned| warned.set(false));
    log::warn!(target: "rawler::prefix_check", "prefix read check");
    READING_PREFIX.with(|reading| reading.set(false));
    PREFIX_WARNED.with(Cell::get)
}

pub fn read_from_prefix<B, T>(file_bytes: &B, read: impl Fn(&[u8], bool) -> Option<T>) -> Option<T>
where
    B: crate::decode::rapidroom_image_loader::RawBytes + ?Sized,
{
    let mut len = 256 * 1024;
    while len < file_bytes.len() && len <= 16 * 1024 * 1024 {
        let prefix = file_bytes.range(0, len)?;
        READING_PREFIX.with(|reading| reading.set(true));
        PREFIX_WARNED.with(|warned| warned.set(false));
        let found = catch_unwind(AssertUnwindSafe(|| read(&prefix, false)));
        READING_PREFIX.with(|reading| reading.set(false));
        if let Ok(Some(found)) = found
            && !PREFIX_WARNED.with(Cell::get)
        {
            return Some(found);
        }
        len *= 4;
    }
    read(&file_bytes.range(0, file_bytes.len())?, true)
}

#[inline]
fn smootherstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * t * (t * (t * 6.0 - 15.0) + 10.0)
}

#[inline]
fn recover_clipped_pixel(r: f32, g: f32, b: f32) -> (f32, f32, f32) {
    let max_c = r.max(g).max(b);

    if max_c <= 0.50 {
        return (r, g, b);
    }

    let mut cur_r = r;
    let mut cur_g = g;
    let mut cur_b = b;

    let outer_blend = smootherstep(0.50, 1.5, max_c);

    let magenta = (cur_r.min(cur_b) - cur_g).max(0.0);
    if magenta > 0.0 {
        let target_g = cur_r.min(cur_b) * 0.80 + ((cur_r + cur_b) * 0.5) * 0.20;
        let correction = (target_g - cur_g).max(0.0);
        let magenta_weight = smoothstep(0.0, 0.25, magenta / max_c);
        cur_g += correction * outer_blend * magenta_weight;
    }

    let residual = (cur_r.min(cur_b) - cur_g).max(0.0);
    if residual > 0.0 {
        cur_g += residual * outer_blend;
    }

    let new_max = cur_r.max(cur_g).max(cur_b);
    let min_c = cur_r.min(cur_g).min(cur_b);

    let knee = smoothstep(0.50, 1.5, new_max);

    if knee > 0.0 {
        let neutrality = (min_c / new_max.max(1e-5)).clamp(0.0, 1.0);

        let core_burn = smoothstep(0.60, 3.0, new_max);

        let desat = (knee * (neutrality * 0.85 + core_burn * 0.15)).clamp(0.0, 1.0);
        let smooth_desat = desat * desat * (3.0 - 2.0 * desat);

        let neutral_value = min_c + (new_max - min_c) * 1.0;

        cur_r = cur_r * (1.0 - smooth_desat) + neutral_value * smooth_desat;
        cur_g = cur_g * (1.0 - smooth_desat) + neutral_value * smooth_desat;
        cur_b = cur_b * (1.0 - smooth_desat) + neutral_value * smooth_desat;
    }

    (cur_r, cur_g, cur_b)
}

pub(crate) fn primary_color_matrix(raw_image: &RawImage) -> Option<&FlatMatrix> {
    raw_image.best_color_matrix().map(|(_, matrix)| matrix)
}

pub(crate) fn illuminant_color_matrix(
    raw_image: &RawImage,
    illuminant: Illuminant,
) -> Option<&FlatMatrix> {
    let profile = raw_image.as_shot_camera_profile()?;
    profile.color_matrix[profile.slot_of(illuminant)?].as_ref()
}

/// Daylight matrix the renderer uses, then the camera-database matrix.
pub(crate) fn daylight_color_matrix(raw_image: &RawImage) -> Option<&FlatMatrix> {
    illuminant_color_matrix(raw_image, Illuminant::D65)
        .or_else(|| illuminant_color_matrix(raw_image, Illuminant::D50))
        .or_else(|| primary_color_matrix(raw_image))
        .or_else(|| {
            raw_image
                .camera
                .color_matrix
                .get(&Illuminant::D65)
                .or_else(|| raw_image.camera.color_matrix.get(&Illuminant::D50))
        })
}

struct CameraToWorking {
    matrix: [[f32; 4]; 3],
    compression: [Option<GamutCompression>; 3],
}

impl CameraToWorking {
    fn new(raw_image: &RawImage) -> Option<Self> {
        // Unity coefficients (Sony lossless M/S, neutralised Canon multi-exposures)
        // are development gains, not a camera neutral: blending the illuminant
        // matrices from them would pick the tungsten matrix. Keep the primary one.
        let as_shot = (!wb_is_development_gain(raw_image))
            .then(|| as_shot_color(raw_image))
            .flatten();
        let color_matrix = as_shot
            .map(|(_, color_matrix)| color_matrix)
            .or_else(|| primary_color_matrix(raw_image).cloned())?;
        if color_matrix.len() % 3 != 0 || color_matrix.len() > 12 {
            return None;
        }
        let primaries = crate::decode::white_balance::camera_to_working(
            &color_matrix,
            &camera_neutral(raw_image),
        )?;

        let mut matrix = [[0.0f32; 4]; 3];
        for (channel, primary) in primaries.iter().enumerate() {
            for (row, value) in matrix.iter_mut().zip(primary) {
                row[channel] = *value;
            }
        }

        Some(Self {
            matrix,
            compression: gamut_limits(&primaries).map(GamutCompression::new),
        })
    }

    #[inline]
    fn pixel(&self, camera: &[f32]) -> [f32; 3] {
        let rgb = self
            .matrix
            .map(|row| row.iter().zip(camera).map(|(m, c)| m * c).sum::<f32>());
        fit_gamut(rgb, &self.compression)
    }

    fn camera(&self, wb: [f32; 3], clamp_limit: f32) -> Camera {
        Camera {
            wb,
            matrix: self.matrix.map(|row| [row[0], row[1], row[2]]),
            compression: self.compression,
            clamp_limit,
        }
    }
}

enum DevelopAlignment {
    Apply(Option<LateralCa>),
    Measure,
}

pub fn develop_for_ca(file_bytes: &[u8]) -> Result<Rgb32FImage> {
    let (image, _) = develop_raw(
        file_bytes,
        false,
        0.0,
        true,
        DevelopAlignment::Measure,
        None,
    )?;
    Ok(image.into_rgb32f())
}

pub fn develop_raw_image(
    file_bytes: &[u8],
    fast_demosaic: bool,
    _highlight_compression: f32,
    denoise: f32,
    remove_hot_pixels: bool,
    lateral_ca: Option<LateralCa>,
    cancel_token: Option<(Arc<AtomicUsize>, usize)>,
) -> Result<(DynamicImage, Capture)> {
    develop_raw(
        file_bytes,
        fast_demosaic,
        denoise,
        remove_hot_pixels,
        DevelopAlignment::Apply(lateral_ca),
        cancel_token,
    )
}

fn develop_raw(
    file_bytes: &[u8],
    fast_demosaic: bool,
    denoise: f32,
    remove_hot_pixels: bool,
    alignment: DevelopAlignment,
    cancel_token: Option<(Arc<AtomicUsize>, usize)>,
) -> Result<(DynamicImage, Capture)> {
    let check_cancel = || -> Result<()> {
        if let Some((tracker, generation)) = &cancel_token
            && tracker.load(Ordering::SeqCst) != *generation
        {
            return Err(anyhow!("Load cancelled"));
        }
        Ok(())
    };

    check_cancel()?;

    let source = RawSource::new_from_slice(file_bytes);
    let decoder = rawler::get_decoder(&source)?;

    check_cancel()?;
    let mut raw_image: RawImage = decoder.raw_image(&source, &RawDecodeParams::default(), false)?;
    let is_floating_point = matches!(raw_image.data, RawImageData::Float(_));
    apply_opcodes(&mut raw_image, OpcodeStage::List1);
    linearize_samples(&mut raw_image);
    if remove_hot_pixels {
        check_cancel()?;
        repair_hot_pixels(&mut raw_image);
    }

    // Retain the full recommended sensor image for editable camera aspect crops.
    if let Some(default_area) = raw_image.default_crop_area {
        raw_image.crop_area = Some(default_area);
    }

    let (measure, lateral_ca) = match alignment {
        DevelopAlignment::Apply(ca) => {
            (false, ca.filter(|ca| ca.measurement != Some(AutoCa::NONE)))
        }
        DevelopAlignment::Measure => (true, None),
    };
    let orientation = if measure {
        Orientation::Normal
    } else {
        metadata_orientation(decoder.as_ref(), &source)?
    };

    raw_image.wb_coeffs = crate::decode::multi_exposure::neutralize_wb_if_multiexposure(
        raw_image.wb_coeffs,
        file_bytes,
    );

    let camera_to_working = CameraToWorking::new(&raw_image);
    let cfa_balance = camera_to_working
        .is_some()
        .then(|| cfa_white_balance(&raw_image))
        .flatten();
    let (clamp_limit, denoise) = if fast_demosaic {
        (1.0, 0.0)
    } else {
        (HIGHLIGHT_HEADROOM, denoise)
    };
    let finish = |camera: Option<Camera>, floor: [f32; 3]| Finish {
        camera: if measure { None } else { camera },
        orientation,
        denoise,
        floor: if measure { [0.0; 3] } else { floor },
        lateral_ca,
    };

    if cfa_balance.is_some() {
        check_cancel()?;
        scale_mosaic(&mut raw_image)?;
    }
    if let (Some(wb), Some(camera_to_working)) = (cfa_balance, &camera_to_working)
        && let Some(mosaic) = Mosaic::new(&raw_image, wb)
    {
        check_cancel()?;
        let camera = camera_to_working.camera(wb, clamp_limit);
        let finish = finish(Some(camera), mosaic.floor());
        let (radius, image) = if fast_demosaic {
            let (data, dim) = mosaic.bin();
            check_cancel()?;
            let crop = default_crop(
                raw_image.crop_area,
                raw_image.active_area,
                raw_image.dim(),
                dim,
            );
            let image = develop::finish_rgb(
                &crop_rows(&data, dim.w, crop),
                crop.d.w as u32,
                crop.d.h as u32,
                &finish,
            );
            (None, image)
        } else {
            let (radius, image) = rayon::join(
                || mosaic.blur_radius(),
                || {
                    mosaic.develop(
                        mosaic_crop(&raw_image, mosaic.domain()),
                        &finish,
                        check_cancel,
                    )
                },
            );
            (radius, image?)
        };
        let capture = Capture {
            radius,
            camera: Some(camera.matrix),
        };
        return Ok((DynamicImage::ImageRgb32F(image), capture));
    }

    check_cancel()?;
    if matches!(raw_image.photometric, RawPhotometricInterpretation::Cfa(_)) {
        raw_image = raw_image.linearize()?;
    } else {
        scale_linear(&mut raw_image)?;
    }
    check_cancel()?;

    let RawImageData::Float(data) = &raw_image.data else {
        return Err(anyhow!("Raw image data was not scaled"));
    };
    let (width, channels) = (raw_image.width, raw_image.cpp);
    let crop = linear_crop(&raw_image);

    if let (Some(wb), Some(camera_to_working), 3) = (cfa_balance, &camera_to_working, channels) {
        let camera = camera_to_working.camera(wb, clamp_limit);
        let data = map_crop(data, width, channels, crop, |p| {
            std::array::from_fn(|c| p[c].max(0.0) * wb[c])
        });
        check_cancel()?;
        let capture = Capture {
            radius: None,
            camera: Some(camera.matrix),
        };
        let image = develop::finish_rgb(
            &data,
            crop.d.w as u32,
            crop.d.h as u32,
            &finish(Some(camera), [0.0; 3]),
        );
        return Ok((DynamicImage::ImageRgb32F(image), capture));
    }

    if measure && channels < 3 {
        return Err(anyhow!(
            "No separate colour channels for lateral CA measurement"
        ));
    }
    // This fallback feeds working RGB to develop. The measurement must see
    // the same channels the alignment will sample.
    let data = match (channels, &camera_to_working) {
        (1, _) => map_crop(data, width, channels, crop, |p| {
            [p[0].clamp(0.0, clamp_limit); 3]
        }),
        (3, _) | (4, Some(_)) => {
            let uncalibrated_to_working = camera_to_working.is_none().then(srgb_to_working);
            map_crop(data, width, channels, crop, |p| {
                let camera = camera_to_working
                    .as_ref()
                    .map_or([p[0], p[1], p[2]], |camera_to_working| {
                        camera_to_working.pixel(p)
                    });
                let [r, g, b] = camera.map(|c| c.max(0.0));
                let (r, g, b) = if is_floating_point {
                    (r, g, b)
                } else {
                    recover_clipped_pixel(r, g, b)
                };
                let recovered = Vec3::new(r, g, b);
                let rgb = uncalibrated_to_working.map_or(recovered, |matrix| matrix * recovered);
                rgb.clamp(Vec3::ZERO, Vec3::splat(clamp_limit)).to_array()
            })
        }
        _ => return Err(anyhow!("Unsupported raw image with {} channels", channels)),
    };
    drop(raw_image);
    check_cancel()?;

    let image = rgb_pixels_to_rgb(data, crop.d.w as u32, crop.d.h as u32)?;
    Ok((
        develop::enhance_aligned(
            apply_orientation(DynamicImage::ImageRgb32F(image), orientation),
            denoise,
            lateral_ca,
        ),
        Capture::default(),
    ))
}

fn apply_opcodes(raw_image: &mut RawImage, stage: OpcodeStage) {
    if let Err(e) = raw_image.apply_opcode_list(stage) {
        log::warn!("DNG {} was not applied: {}", stage, e);
    }
}

fn linearize_samples(raw_image: &mut RawImage) {
    let row = raw_image.width * raw_image.cpp;
    if let Some(table) = raw_image.linearization_table.take()
        && let RawImageData::Integer(samples) = &mut raw_image.data
    {
        apply_linearization_table(samples, row, &table);
    }
}

fn scale_linear(raw_image: &mut RawImage) -> Result<()> {
    raw_image.apply_scaling()?;
    apply_opcodes(raw_image, OpcodeStage::List2);
    Ok(())
}

fn scale_mosaic(raw_image: &mut RawImage) -> Result<()> {
    let stored = matches!(raw_image.data, RawImageData::Integer(_))
        && black_levels(raw_image).is_some()
        && raw_image.dng_opcodes_2.is_none();
    if stored {
        return Ok(());
    }
    scale_linear(raw_image)
}

fn linear_crop(raw_image: &RawImage) -> Rect {
    let full = Rect::new(Point::zero(), raw_image.dim());
    raw_image
        .crop_area
        .or(raw_image.active_area)
        .filter(|crop| !crop.is_empty())
        .and_then(|crop| crop.intersect(&full))
        .unwrap_or(full)
}

fn map_crop(
    data: &[f32],
    width: usize,
    channels: usize,
    crop: Rect,
    map: impl Fn(&[f32]) -> [f32; 3] + Sync,
) -> Vec<[f32; 3]> {
    let mut out = vec![[0.0; 3]; crop.d.w * crop.d.h];
    out.par_chunks_exact_mut(crop.d.w)
        .enumerate()
        .for_each(|(y, row)| {
            let start = ((crop.p.y + y) * width + crop.p.x) * channels;
            for (pixel, samples) in row.iter_mut().zip(data[start..].chunks_exact(channels)) {
                *pixel = map(samples);
            }
        });
    out
}

fn crop_rows(data: &[[f32; 3]], stride: usize, crop: Rect) -> Cow<'_, [[f32; 3]]> {
    let rows = &data[crop.p.y * stride..(crop.p.y + crop.d.h) * stride];
    if crop.d.w == stride {
        return Cow::Borrowed(rows);
    }
    Cow::Owned(
        rows.par_chunks_exact(stride)
            .flat_map_iter(|row| row[crop.p.x..crop.p.x + crop.d.w].iter().copied())
            .collect(),
    )
}

fn mosaic_crop(raw_image: &RawImage, domain: Rect) -> Rect {
    let crop = default_crop(
        raw_image.crop_area,
        raw_image.active_area,
        raw_image.dim(),
        domain.d,
    );
    Rect::new(
        Point::new(domain.p.x + crop.p.x, domain.p.y + crop.p.y),
        crop.d,
    )
}

pub fn developed_dimensions(file_bytes: &[u8]) -> Option<(u32, u32)> {
    let source = RawSource::new_from_slice(file_bytes);
    let decoder = rawler::get_decoder(&source).ok()?;
    let mut raw_image = decoder
        .raw_image(&source, &RawDecodeParams::default(), true)
        .ok()?;
    // Same full-frame retention as develop_raw_image, so the reported
    // dimensions match the developed image.
    if let Some(default_area) = raw_image.default_crop_area {
        raw_image.crop_area = Some(default_area);
    }
    let crop = match raw_image.photometric {
        RawPhotometricInterpretation::Cfa(_) => mosaic_crop(&raw_image, mosaic_domain(&raw_image)?),
        _ => linear_crop(&raw_image),
    };
    let (width, height) = (crop.d.w as u32, crop.d.h as u32);
    Some(
        if develop::swaps_axes(metadata_orientation(decoder.as_ref(), &source).ok()?) {
            (height, width)
        } else {
            (width, height)
        },
    )
}

fn default_crop(
    crop_area: Option<Rect>,
    active_area: Option<Rect>,
    raw_dim: Dim2,
    dim: Dim2,
) -> Rect {
    let full = Rect::new(Point::zero(), dim);
    let Some(mut crop) = crop_area else {
        return full;
    };
    if let Some(active_area) = active_area {
        let Some(inside) = crop.intersect(&active_area) else {
            return full;
        };
        crop = inside.adapt(&active_area);
    }
    let original_width = active_area.map(|area| area.d.w).unwrap_or(raw_dim.w);
    if original_width > 0 {
        let scale_factor = dim.w as f32 / original_width as f32;
        if (scale_factor - 1.0).abs() > 1e-6 {
            crop.scale(scale_factor);
        }
    }
    let in_bounds = crop.p.x + crop.d.w <= dim.w && crop.p.y + crop.d.h <= dim.h;
    if crop.is_empty() || crop.d == dim || !in_bounds {
        full
    } else {
        crop
    }
}

fn cfa_white_balance(raw_image: &RawImage) -> Option<[f32; 3]> {
    let RawPhotometricInterpretation::Cfa(config) = &raw_image.photometric else {
        return None;
    };
    if raw_image.cpp != 1 || !config.cfa.is_rgb() || config.cfa.unique_colors() != 3 {
        return None;
    }
    if raw_image.wb_coeffs[0].is_nan() {
        Some([1.0; 3])
    } else {
        Some([
            raw_image.wb_coeffs[0],
            raw_image.wb_coeffs[1],
            raw_image.wb_coeffs[2],
        ])
    }
}

pub fn read_as_shot(file_bytes: &[u8]) -> Option<AsShot> {
    let source = RawSource::new_from_slice(file_bytes);
    let decoder = rawler::get_decoder(&source).ok()?;
    let mut raw_image = decoder
        .raw_image(&source, &RawDecodeParams::default(), true)
        .ok()?;
    raw_image.wb_coeffs = crate::decode::multi_exposure::neutralize_wb_if_multiexposure(
        raw_image.wb_coeffs,
        file_bytes,
    );
    let is_monochrome = raw_image.cpp == 1
        && !matches!(raw_image.photometric, RawPhotometricInterpretation::Cfa(_));

    Some(AsShot {
        white_balance: (!is_monochrome)
            .then(|| as_shot_white_balance_from_raw(&raw_image))
            .flatten()
            .unwrap_or_else(WhiteBalance::reference),
        exposure: crate::decode::baseline_exposure::read(
            decoder.as_ref(),
            file_bytes,
            is_monochrome,
            &raw_image.make,
            &raw_image.model,
        ),
        source_peak: 1.0,
    })
}

fn as_shot_white_balance_from_raw(raw_image: &RawImage) -> Option<WhiteBalance> {
    if raw_image.cpp == 1 && !matches!(raw_image.photometric, RawPhotometricInterpretation::Cfa(_))
    {
        return None;
    }

    // Sony lossless M/S ARWs contain already white-balanced RGB. Rawler replaces
    // their sensor WB coefficients with unity; these are development gains, not
    // a camera neutral. Inverting the sensor matrices invents an extreme tint,
    // which the first relative edit clamps and turns the whole image magenta.
    // Use the existing reference fallback until original sensor WB is available.
    if raw_image.make.eq_ignore_ascii_case("SONY")
        && raw_image.cpp == 3
        && is_linear_raw_format(raw_image)
        && wb_is_development_gain(raw_image)
    {
        return None;
    }

    as_shot_color(raw_image).map(|(white_balance, _)| white_balance)
}

fn wb_is_development_gain(raw_image: &RawImage) -> bool {
    raw_image.wb_coeffs[..3] == [1.0; 3]
}

fn camera_neutral(raw_image: &RawImage) -> [f32; 4] {
    if raw_image.wb_coeffs[0].is_nan() {
        [1.0; 4]
    } else {
        raw_image.wb_coeffs.map(|c| 1.0 / c)
    }
}

fn as_shot_color(raw_image: &RawImage) -> Option<(WhiteBalance, FlatMatrix)> {
    let neutral = camera_neutral(raw_image);

    if let (Some(matrix_a), Some(matrix_d65)) = (
        illuminant_color_matrix(raw_image, Illuminant::A),
        illuminant_color_matrix(raw_image, Illuminant::D65),
    ) {
        return WhiteBalance::from_dual_illuminant_camera_neutral(matrix_a, matrix_d65, &neutral);
    }

    let color_matrix = primary_color_matrix(raw_image)?;
    WhiteBalance::from_camera_neutral(color_matrix, &neutral)
        .map(|white_balance| (white_balance, color_matrix.clone()))
}

fn rgb_pixels_to_rgb(
    data: Vec<[f32; 3]>,
    width: u32,
    height: u32,
) -> Result<ImageBuffer<Rgb<f32>, Vec<f32>>> {
    ImageBuffer::from_raw(width, height, data.into_flattened())
        .ok_or_else(|| anyhow!("Developed image size does not match its dimensions"))
}

pub fn raw_dimensions(file_bytes: &[u8]) -> Option<(usize, usize)> {
    std::panic::catch_unwind(|| {
        let source = borrowed_raw_source(file_bytes);
        let decoder = rawler::get_decoder(&source).ok()?;
        let raw_img = decoder
            .raw_image(&source, &RawDecodeParams::default(), true)
            .ok()?;
        Some((raw_img.width, raw_img.height))
    })
    .ok()
    .flatten()
}

pub fn get_fast_demosaic_scale_factor(
    file_bytes: &[u8],
    decoded_width: u32,
    decoded_height: u32,
) -> f32 {
    let source = borrowed_raw_source(file_bytes);
    if let Ok(decoder) = rawler::get_decoder(&source)
        && let Ok(raw_img) = decoder.raw_image(&source, &RawDecodeParams::default(), true)
    {
        let max_comp = (decoded_width as f32).max(decoded_height as f32);
        if is_linear_raw_format(&raw_img) {
            let max_crop = raw_img
                .crop_area
                .map_or(raw_img.width.max(raw_img.height), |r| r.d.w.max(r.d.h))
                as f32;
            let ratio = if max_crop > 0.0 {
                max_comp / max_crop
            } else {
                1.0
            };
            return if ratio > 0.97 { 1.0 } else { ratio };
        }
        let max_orig = (raw_img.width as f32).max(raw_img.height as f32);
        if max_orig > 0.0 {
            let ratio = max_comp / max_orig;
            if ratio > 0.1 && ratio < 0.29 {
                return 0.25;
            } else if (0.29..0.4).contains(&ratio) {
                return 1.0 / 3.0;
            } else if (0.4..0.75).contains(&ratio) {
                return 0.5;
            }
        }
    }
    1.0
}

fn borrowed_raw_source(file_bytes: &[u8]) -> RawSource {
    RawSource::new_from_slice(file_bytes)
}

pub fn with_raw_source<T>(file_bytes: &[u8], f: impl FnOnce(&RawSource) -> T) -> T {
    let source = borrowed_raw_source(file_bytes);
    f(&source)
}

fn is_linear_raw_format(raw_image: &RawImage) -> bool {
    matches!(
        raw_image.photometric,
        RawPhotometricInterpretation::LinearRaw
    )
}

pub fn get_raw_dimensions(file_bytes: &[u8]) -> Option<(u32, u32, bool)> {
    std::panic::catch_unwind(|| {
        let source = borrowed_raw_source(file_bytes);
        let decoder = rawler::get_decoder(&source).ok()?;
        let raw_img = decoder
            .raw_image(&source, &RawDecodeParams::default(), true)
            .ok()?;
        let (w, h) = raw_img
            .crop_area
            .map_or((raw_img.width, raw_img.height), |r| (r.d.w, r.d.h));
        Some((w as u32, h as u32, is_linear_raw_format(&raw_img)))
    })
    .ok()
    .flatten()
}

fn intersect_rect(a: rawler::imgop::Rect, b: rawler::imgop::Rect) -> rawler::imgop::Rect {
    use rawler::imgop::{Dim2, Point, Rect};
    let x0 = a.p.x.max(b.p.x);
    let y0 = a.p.y.max(b.p.y);
    let x1 = (a.p.x + a.d.w).min(b.p.x + b.d.w);
    let y1 = (a.p.y + a.d.h).min(b.p.y + b.d.h);
    Rect::new(
        Point::new(x0, y0),
        Dim2::new(x1.saturating_sub(x0), y1.saturating_sub(y0)),
    )
}

fn oriented_camera_crop(
    crop: rawler::imgop::Rect,
    base: rawler::imgop::Rect,
    orientation: Orientation,
) -> Crop {
    let mut x = crop.p.x - base.p.x;
    let mut y = crop.p.y - base.p.y;
    let (mut width, mut height) = (crop.d.w, crop.d.h);
    let (transpose, flip_x, flip_y) = orientation.to_flips();
    if flip_x {
        x = base.d.w - x - width;
    }
    if flip_y {
        y = base.d.h - y - height;
    }
    if transpose {
        std::mem::swap(&mut x, &mut y);
        std::mem::swap(&mut width, &mut height);
    }
    Crop {
        x: x as f64,
        y: y as f64,
        width: width as f64,
        height: height as f64,
    }
}

/// Camera aspect crop in the full developed image's oriented pixel coordinates.
/// The pin's `default_crop_area` is the full recommended frame; `crop_area` is the
/// in-camera aspect rect. Only tests need the whole-file form now.
#[cfg(test)]
pub fn camera_crop_from_bytes(file_bytes: &[u8]) -> Option<Crop> {
    camera_crop_parsed(file_bytes).flatten()
}

/// `Some(None)` when the raw parses but has no in-camera crop, so a header
/// lookup on a prefix can tell that answer from a parse that needs more bytes.
fn camera_crop_parsed(file_bytes: &[u8]) -> Option<Option<Crop>> {
    let source = borrowed_raw_source(file_bytes);
    let decoder = rawler::get_decoder(&source).ok()?;
    let raw_image = decoder
        .raw_image(&source, &RawDecodeParams::default(), true)
        .ok()?;
    let Some(mut base) = raw_image.default_crop_area else {
        return Some(None);
    };
    if let Some(active) = raw_image.active_area {
        base = intersect_rect(base, active);
    }
    let Some(crop) = raw_image.crop_area else {
        return Some(None);
    };
    let orientation = metadata_orientation(decoder.as_ref(), &source).ok()?;
    Some(Some(oriented_camera_crop(crop, base, orientation)))
}

pub fn apply_camera_crop_default(adjustments: &mut serde_json::Value, crop: Option<Crop>) {
    if adjustments.get("crop").is_some() {
        return;
    }
    let Some(crop) = crop else {
        return;
    };
    if adjustments.is_null() {
        *adjustments = serde_json::json!({});
    }
    if let Some(object) = adjustments.as_object_mut() {
        object.insert("crop".into(), serde_json::json!(crop));
        object
            .entry("aspectRatio")
            .or_insert_with(|| serde_json::json!(crop.width / crop.height));
    }
}

pub fn apply_camera_crop_default_from_path(
    adjustments: &mut serde_json::Value,
    source_path: &std::path::Path,
) {
    if adjustments.get("crop").is_some()
        || !source_path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("arw"))
    {
        return;
    }
    let crop = read_raw_header(source_path, |bytes| {
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| camera_crop_parsed(bytes)))
            .ok()
            .flatten()
    })
    .flatten();
    apply_camera_crop_default(adjustments, crop);
}

#[cfg(test)]
mod camera_crop_tests {
    use super::*;
    use crate::render::geometry::Crop;
    use rawler::imgop::{Dim2, Point, Rect};

    #[test]
    fn camera_crop_uses_default_frame_and_exif_orientation() {
        let base = Rect::new(Point::new(12, 8), Dim2::new(7008, 4672));
        let crop = Rect::new(Point::new(404, 8), Dim2::new(6224, 4672));
        let normal = oriented_camera_crop(crop, base, Orientation::Normal);
        assert_eq!(
            (normal.x, normal.y, normal.width, normal.height),
            (392.0, 0.0, 6224.0, 4672.0)
        );
        let rotated = oriented_camera_crop(crop, base, Orientation::Rotate90);
        assert_eq!(
            (rotated.x, rotated.y, rotated.width, rotated.height),
            (0.0, 392.0, 4672.0, 6224.0)
        );
        // Asymmetric rectangle makes all flips/transposes observable.
        let crop = Rect::new(Point::new(112, 208), Dim2::new(4000, 3000));
        for (orientation, expected) in [
            (Orientation::Normal, (100.0, 200.0, 4000.0, 3000.0)),
            (Orientation::HorizontalFlip, (2908.0, 200.0, 4000.0, 3000.0)),
            (Orientation::Rotate180, (2908.0, 1472.0, 4000.0, 3000.0)),
            (Orientation::VerticalFlip, (100.0, 1472.0, 4000.0, 3000.0)),
            (Orientation::Transpose, (200.0, 100.0, 3000.0, 4000.0)),
            (Orientation::Rotate90, (1472.0, 100.0, 3000.0, 4000.0)),
            (Orientation::Transverse, (1472.0, 2908.0, 3000.0, 4000.0)),
            (Orientation::Rotate270, (200.0, 2908.0, 3000.0, 4000.0)),
        ] {
            let result = oriented_camera_crop(crop, base, orientation);
            assert_eq!((result.x, result.y, result.width, result.height), expected);
        }
    }

    #[test]
    fn explicit_saved_crop_and_full_frame_override_camera_default() {
        let crop = Some(Crop {
            x: 392.0,
            y: 0.0,
            width: 6224.0,
            height: 4672.0,
        });
        for mut saved in [
            serde_json::json!({"crop": null}),
            serde_json::json!({"crop": {"x": 50, "y": 60, "width": 100, "height": 200}}),
        ] {
            let original = saved.clone();
            apply_camera_crop_default(&mut saved, crop);
            assert_eq!(saved, original);
        }
        let mut fresh = serde_json::Value::Null;
        apply_camera_crop_default(&mut fresh, crop);
        assert_eq!(fresh["crop"]["x"], 392.0);
        assert_eq!(fresh["aspectRatio"], 6224.0 / 4672.0);
        let mut full_aspect = serde_json::json!({"exposure": 1});
        apply_camera_crop_default(&mut full_aspect, None);
        assert_eq!(full_aspect, serde_json::json!({"exposure": 1}));
    }

    /// Real ARWs from the regression corpus (CC0, raw.pixls.us), including the
    /// 4:3 and small-size frames. exiftool shows every one of them storing the
    /// full frame in SonyCropTopLeft/SonyCropSize (equal to DefaultCrop), so
    /// none may grow a camera crop and the developed size stays the full
    /// recommended frame.
    #[test]
    fn corpus_full_frame_sony_files_do_not_grow_a_camera_crop() {
        let Ok(dir) = std::env::var("RAPIDROOM_CROP_CORPUS") else {
            return;
        };
        let mut saw = 0usize;
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if !name.to_ascii_lowercase().ends_with(".arw") {
                continue;
            }
            let bytes = std::fs::read(&path).unwrap();
            let crop = camera_crop_from_bytes(&bytes).map(|c| (c.x, c.y, c.width, c.height));
            assert_eq!(crop, None, "{name}");
            saw += 1;
        }
        assert!(saw > 0, "corpus directory had no ARW files");

        // Full-frame retention: the developed size is the DefaultCrop frame
        // (exiftool), not the sensor size and not a shrunken crop.
        for (file, expected) in [
            ("sony-a7c2-37mp-4x3.ARW", (7008, 4672)),
            ("sony-a7cr-18mp-lossless-s.ARW", (4752, 3168)),
        ] {
            let path = std::path::Path::new(&dir).join(file);
            if !path.exists() {
                continue;
            }
            let bytes = std::fs::read(&path).unwrap();
            assert_eq!(developed_dimensions(&bytes), Some(expected), "{file}");
        }
    }
}

#[cfg(test)]
mod as_shot_white_balance_tests {
    use super::*;
    use rawler::{
        cfa::CFA,
        decoders::Camera,
        pixarray::PixU16,
        rawimage::{BlackLevel, CFAConfig, WhiteLevel},
    };

    fn sony_metadata(cpp: usize, wb: [f32; 4]) -> RawImage {
        let mut camera = Camera::new();
        camera.make = "SONY".into();
        camera.model = "ILCE-7CR".into();
        camera.cfa = CFA::new("RGGB");
        // Pinned rawler's ILCE-7CR matrices and CC0 sample's sensor coefficients.
        camera.color_matrix.insert(
            Illuminant::A,
            vec![
                0.9185, -0.4857, 0.0505, -0.3651, 1.1061, 0.2982, -0.0161, 0.0698, 0.6769,
            ],
        );
        camera.color_matrix.insert(
            Illuminant::D65,
            vec![
                0.82, -0.2976, -0.0719, -0.4296, 1.2053, 0.2532, -0.0429, 0.1282, 0.5774,
            ],
        );
        let photometric = if cpp == 3 {
            RawPhotometricInterpretation::LinearRaw
        } else {
            RawPhotometricInterpretation::Cfa(CFAConfig::new_from_camera(&camera))
        };
        RawImage::new(
            camera,
            PixU16::new_with(vec![0; 4 * cpp], 2 * cpp, 2),
            cpp,
            wb,
            photometric,
            Some(BlackLevel::zero(1, 1, cpp)),
            Some(WhiteLevel::new(vec![16383; cpp])),
            false,
        )
    }

    #[test]
    fn sony_reduced_rgb_does_not_invent_a_sensor_white_balance() {
        let image = sony_metadata(3, [1.0, 1.0, 1.0, f32::NAN]);
        let invented = WhiteBalance::from_dual_illuminant_camera_neutral(
            illuminant_color_matrix(&image, Illuminant::A).unwrap(),
            illuminant_color_matrix(&image, Illuminant::D65).unwrap(),
            &[1.0; 3],
        )
        .unwrap()
        .0;
        assert!(invented.tint < -150.0);
        let wb = as_shot_white_balance_from_raw(&image).unwrap_or_else(WhiteBalance::reference);
        assert_eq!(wb, WhiteBalance::reference());
        for (temperature, tint) in [(8.0, -4.0), (-5.0, 0.0)] {
            let gains = crate::decode::white_balance::adaptation_log_gains(
                wb,
                wb.shifted(temperature, tint),
            );
            assert!(
                gains
                    .iter()
                    .all(|gain| gain.is_finite() && gain.abs() < 0.25)
            );
        }
    }

    #[test]
    fn unity_development_gains_keep_the_daylight_matrix() {
        let d65 = |image: &RawImage| {
            let primaries = crate::decode::white_balance::camera_to_working(
                illuminant_color_matrix(image, Illuminant::D65).unwrap(),
                &camera_neutral(image),
            )
            .unwrap();
            let mut matrix = [[0.0f32; 4]; 3];
            for (channel, primary) in primaries.iter().enumerate() {
                for (row, value) in matrix.iter_mut().zip(primary) {
                    row[channel] = *value;
                }
            }
            matrix
        };
        for cpp in [1, 3] {
            let image = sony_metadata(cpp, [1.0, 1.0, 1.0, f32::NAN]);
            assert_eq!(CameraToWorking::new(&image).unwrap().matrix, d65(&image));
        }
        // A real as-shot neutral still blends towards its illuminant.
        let warm = sony_metadata(1, [1.6, 1.0, 2.9, f32::NAN]);
        assert_ne!(CameraToWorking::new(&warm).unwrap().matrix, d65(&warm));
    }

    #[test]
    fn sony_cfa_and_original_linear_sensor_coefficients_remain_available() {
        let sensor_wb = [2688.0 / 1024.0, 1.0, 1636.0 / 1024.0, f32::NAN];
        let cfa = as_shot_white_balance_from_raw(&sony_metadata(1, sensor_wb)).unwrap();
        assert!((cfa.temperature - 6021.31).abs() < 0.1);
        assert!((cfa.tint - 19.012).abs() < 0.01);
        let linear = as_shot_white_balance_from_raw(&sony_metadata(3, sensor_wb)).unwrap();
        assert_eq!(linear, cfa);
        let mut other_linear = sony_metadata(3, [1.0, 1.0, 1.0, f32::NAN]);
        other_linear.make = "Apple".into();
        assert!(as_shot_white_balance_from_raw(&other_linear).is_some());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::test_support::{assert_bits_eq, sample_values};

    const W: u32 = 37;
    const H: u32 = 23;

    #[test]
    fn rgb_pixels_to_rgb_matches_serial_conversion() {
        let values = sample_values((W * H * 3) as usize);
        let data: Vec<[f32; 3]> = values.as_chunks::<3>().0.to_vec();
        let expected =
            ImageBuffer::<Rgb<f32>, _>::from_fn(W, H, |x, y| Rgb(data[(y * W + x) as usize]));

        let actual = rgb_pixels_to_rgb(data, W, H).unwrap();

        assert_bits_eq(expected.as_raw(), actual.as_raw());
    }

    #[test]
    fn pixel_conversion_rejects_mismatched_dimensions() {
        let data = vec![[0.0f32; 3]; (W * H) as usize];
        assert!(rgb_pixels_to_rgb(data, W + 1, H).is_err());
    }

    #[test]
    fn magenta_correction_does_not_jump_across_the_green_blue_boundary() {
        for (below, above) in [(0.009, 0.011), (0.0099999, 0.0100001)] {
            let (_, green_below, _) = recover_clipped_pixel(2.8, 0.010, below);
            let (_, green_above, _) = recover_clipped_pixel(2.8, 0.010, above);
            assert!((green_above - green_below).abs() < 0.005);
        }
    }

    #[test]
    fn recovery_preserves_dark_pixels_and_strong_magenta_highlights() {
        assert_eq!(recover_clipped_pixel(0.4, 0.1, 0.3), (0.4, 0.1, 0.3));
        let (red, green, blue) = recover_clipped_pixel(2.22, 0.82, 1.57);
        assert!((red - 2.22).abs() < 1e-6);
        assert!((green - 2.104).abs() < 0.001);
        assert!((blue - 2.091).abs() < 0.001);
    }

    #[test]
    fn raw_dimensions_of_corrupt_input_is_none() {
        let mut tiff_header = b"II*\0".to_vec();
        tiff_header.extend_from_slice(&8u32.to_le_bytes());
        tiff_header.extend_from_slice(&u16::MAX.to_le_bytes());
        let cases: [&[u8]; 4] = [b"", b"II*\0", b"not a raw file", &tiff_header];
        for case in cases {
            assert_eq!(get_raw_dimensions(case), None);
            assert_eq!(raw_dimensions(case), None);
        }
    }
}
