use crate::adjustments::auto_ca::AutoCa;
use crate::adjustments::capture_sharpening::Capture;
use crate::adjustments::dcp::library::{RawCamera, camera_id};
use crate::adjustments::rapidroom_lateral_ca::LateralCa;
use crate::decode::as_shot::{AsShot, Light};
use crate::decode::camera_match::{self, CameraMatch};
use crate::decode::demosaic::{Mosaic, black_levels, mosaic_domain};
use crate::decode::develop::{self, Camera, Finish};
use crate::decode::hot_pixels::repair_hot_pixels;
use crate::decode::image_loader::embedded_raw_preview;
use crate::decode::rapidroom_raw_size::caught;
use crate::decode::white_balance::WhiteBalance;
use crate::metadata::exif_processing::read_exif;
use crate::render::color_space::{GamutCompression, fit_gamut, gamut_limits, srgb_to_working};
use crate::render::geometry::{Crop, apply_orientation};
use crate::render::image_processing::smoothstep;
use anyhow::{Result, anyhow};
use glam::Vec3;
use image::{DynamicImage, ImageBuffer, Rgb, Rgb32FImage};
use rawler::{
    decoders::{
        Decoder, Orientation, RawDecodeParams, RawMetadata, WellKnownIFD, rw2::PanasonicTag,
    },
    dng::opcodes::{Opcode, OpcodeStage},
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
#[path = "rapidroom_raw_processing.rs"]
mod rapidroom_raw_processing;
#[cfg(test)]
pub use rapidroom_raw_processing::camera_crop_from_bytes;
use rapidroom_raw_processing::*;
#[cfg(test)]
pub(crate) use rapidroom_raw_processing::{CAMERA_CROP, HEADER_READS};
pub use rapidroom_raw_processing::{
    apply_camera_crop_default_from_path, develop_for_ca, get_raw_dimensions, read_raw_header,
    with_raw_source,
};
// Re-exported so the original paths stay. Non-test code reaches them through the glob above.
#[allow(unused_imports)]
pub use rapidroom_raw_processing::apply_camera_crop_default;
pub(crate) use rapidroom_raw_processing::daylight_color_matrix;
#[allow(unused_imports)]
pub(crate) use rapidroom_raw_processing::{read_raw_header_from, try_read_raw_header};

fn exif_orientation(metadata: &RawMetadata) -> Orientation {
    metadata
        .exif
        .orientation
        .and_then(Orientation::from_u16)
        .unwrap_or(Orientation::Normal)
}

fn metadata_orientation(decoder: &dyn Decoder, source: &RawSource) -> Result<Orientation> {
    let metadata = decoder.raw_metadata(source, &RawDecodeParams::default())?;
    Ok(exif_orientation(&metadata))
}

const HIGHLIGHT_HEADROOM: f32 = 1000.0;
pub(crate) const MATCH_PREVIEW_SIZE: u32 = 480;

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
    let file = file_bytes.range(0, file_bytes.len())?;
    catch_unwind(AssertUnwindSafe(|| read(&file, true)))
        .ok()
        .flatten()
}

pub(crate) fn panasonic_preview_exif(
    decoder: &dyn Decoder,
    source: &RawSource,
) -> Option<exif::Exif> {
    let root = decoder
        .ifd(source, &RawDecodeParams::default(), WellKnownIFD::Root)
        .ok()??;
    read_exif(
        root.get_entry(PanasonicTag::JpegData)?
            .value
            .get_data()
            .ok()?,
    )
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

pub struct Developed {
    pub image: DynamicImage,
    pub capture: Capture,
    pub camera_match: Option<CameraMatch>,
}

#[allow(clippy::too_many_arguments)]
pub fn develop_raw_image(
    file_bytes: &[u8],
    fast_demosaic: bool,
    _highlight_compression: f32,
    denoise: f32,
    remove_hot_pixels: bool,
    lateral_ca: Option<LateralCa>,
    match_camera: bool,
    cancel_token: Option<(Arc<AtomicUsize>, usize)>,
) -> Result<Developed> {
    develop_raw(
        file_bytes,
        fast_demosaic,
        denoise,
        remove_hot_pixels,
        DevelopAlignment::Apply(lateral_ca),
        match_camera,
        cancel_token,
    )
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

fn developed_crop(raw_image: &RawImage) -> Option<Rect> {
    Some(match raw_image.photometric {
        RawPhotometricInterpretation::Cfa(_) => mosaic_crop(raw_image, mosaic_domain(raw_image)?),
        _ => linear_crop(raw_image),
    })
}

pub struct EmbeddedLens {
    pub opcodes: Vec<Opcode>,
    pub stage: Dim2,
    pub crop: Rect,
    pub orientation: Orientation,
    pub camera: [[f32; 3]; 3],
}

pub fn embedded_lens(file_bytes: &[u8]) -> Option<EmbeddedLens> {
    caught(|| embedded_lens_in(file_bytes))
}

fn embedded_lens_in(file_bytes: &[u8]) -> Option<EmbeddedLens> {
    let source = RawSource::new_from_slice(file_bytes);
    let decoder = crate::decode::rapidroom_raw_size::get_decoder(&source).ok()?;
    let mut raw_image = decoder
        .raw_image(&source, &RawDecodeParams::default(), true)
        .ok()?;
    let opcodes = raw_image
        .take_opcode_list(OpcodeStage::List3)?
        .opcodes()
        .to_vec();
    let stage = raw_image
        .active_area
        .unwrap_or(Rect::new(Point::zero(), raw_image.dim()));
    if let Some(default_area) = raw_image.default_crop_area {
        raw_image.crop_area = Some(default_area);
    }
    let crop = developed_crop(&raw_image)?;
    Some(EmbeddedLens {
        opcodes,
        stage: stage.d,
        crop: Rect::new(
            Point::new(
                crop.p.x.saturating_sub(stage.p.x),
                crop.p.y.saturating_sub(stage.p.y),
            ),
            crop.d,
        ),
        orientation: metadata_orientation(decoder.as_ref(), &source).ok()?,
        camera: CameraToWorking::new(&raw_image)?
            .matrix
            .map(|row| [row[0], row[1], row[2]]),
    })
}

pub fn developed_frame(file_bytes: &[u8]) -> Option<((u32, u32), Orientation)> {
    caught(|| developed_frame_in(file_bytes))
}

fn developed_frame_in(file_bytes: &[u8]) -> Option<((u32, u32), Orientation)> {
    let source = RawSource::new_from_slice(file_bytes);
    let decoder = crate::decode::rapidroom_raw_size::get_decoder(&source).ok()?;
    let mut raw_image = decoder
        .raw_image(&source, &RawDecodeParams::default(), true)
        .ok()?;
    // Same full-frame retention as develop_raw_image, so the reported
    // dimensions match the developed image.
    if let Some(default_area) = raw_image.default_crop_area {
        raw_image.crop_area = Some(default_area);
    }
    let crop = developed_crop(&raw_image)?;
    let (width, height) = (crop.d.w as u32, crop.d.h as u32);
    let orientation = metadata_orientation(decoder.as_ref(), &source).ok()?;
    Some((
        if develop::swaps_axes(orientation) {
            (height, width)
        } else {
            (width, height)
        },
        orientation,
    ))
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

pub fn read_camera_match(file_bytes: &[u8]) -> Option<CameraMatch> {
    catch_unwind(AssertUnwindSafe(|| {
        develop_raw_image(file_bytes, true, 0.0, 0.0, true, None, true, None)
    }))
    .ok()?
    .ok()?
    .camera_match
}

pub fn read_as_shot(file_bytes: &[u8]) -> Option<AsShot> {
    caught(|| read_as_shot_in(file_bytes))
}

fn read_as_shot_in(file_bytes: &[u8]) -> Option<AsShot> {
    let source = RawSource::new_from_slice(file_bytes);
    let decoder = crate::decode::rapidroom_raw_size::get_decoder(&source).ok()?;
    let mut raw_image = decoder
        .raw_image(&source, &RawDecodeParams::default(), true)
        .ok()?;
    raw_image.wb_coeffs = crate::decode::multi_exposure::neutralize_wb_if_multiexposure(
        raw_image.wb_coeffs,
        file_bytes,
    );
    restore_sony_white_balance(&mut raw_image, decoder.as_ref(), &source);
    let is_monochrome = raw_image.cpp == 1
        && !matches!(raw_image.photometric, RawPhotometricInterpretation::Cfa(_));

    let white_balance = (!is_monochrome)
        .then(|| as_shot_white_balance_from_raw(&raw_image))
        .flatten();
    Some(AsShot {
        white_balance: white_balance.unwrap_or_else(WhiteBalance::reference),
        light: if is_merge_without_light(&raw_image) {
            Light::LostInMerge
        } else if white_balance.is_none() {
            Light::Unknown
        } else {
            Light::Known
        },
        exposure: crate::decode::baseline_exposure::read(
            decoder.as_ref(),
            file_bytes,
            is_monochrome,
            &raw_image.make,
            &raw_image.model,
        ),
        source_peak: 1.0,
        camera_match: None,
        camera: raw_camera(&raw_image, decoder.as_ref(), &source),
    })
}

fn raw_camera(
    raw_image: &RawImage,
    decoder: &dyn Decoder,
    source: &RawSource,
) -> Option<RawCamera> {
    if !matches!(raw_image.cpp, 1 | 3) || raw_image.wb_coeffs[0].is_nan() {
        return None;
    }
    let camera = CameraToWorking::new(raw_image)?;
    // Profiles are for cameras with three colours.
    if camera.matrix.iter().any(|row| row[3] != 0.0) {
        return None;
    }
    let to_working = camera.matrix.map(|row| [row[0], row[1], row[2]]);
    // A DNG we merged names its camera but holds working colours, which no profile is made for.
    if glam::Mat3::from_cols_array_2d(&to_working).abs_diff_eq(glam::Mat3::IDENTITY, 0.01) {
        return None;
    }
    // A DNG names its camera the way profiles do.
    let name = decoder
        .ifd(source, &RawDecodeParams::default(), WellKnownIFD::Root)
        .ok()
        .flatten()
        .and_then(|tags| {
            let name = tags.get_entry(rawler::tags::DngTag::UniqueCameraModel)?;
            Some(name.value.as_string()?.trim_end_matches('\0').to_string())
        })
        .unwrap_or_else(|| format!("{} {}", raw_image.clean_make, raw_image.clean_model));
    Some(RawCamera {
        id: camera_id(&name),
        to_working,
    })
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
        let decoder = crate::decode::rapidroom_raw_size::get_decoder(&source).ok()?;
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
    if let Ok(decoder) = crate::decode::rapidroom_raw_size::get_decoder(&source)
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

#[cfg(test)]
#[path = "rapidroom_raw_processing_camera_crop_tests.rs"]
mod camera_crop_tests;

#[cfg(test)]
#[path = "rapidroom_raw_processing_as_shot_white_balance_tests.rs"]
mod as_shot_white_balance_tests;

#[cfg(test)]
#[path = "rapidroom_raw_processing_tests.rs"]
mod tests;
