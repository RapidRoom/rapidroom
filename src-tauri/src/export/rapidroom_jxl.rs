//! 16-bit JPEG XL export. The 8-bit path stays in `encode.rs`.

use crate::render::color_space::{OutputColorSpace, SRGB, xyz_to_chromaticity};
use image::{DynamicImage, GenericImageView};
use jxl_encoder::api::{Stop, StopReason, calibrated_jxl_quality, quality_to_distance};
use jxl_encoder::{
    CIExy, ColorEncoding, CustomPrimaries, ImageMetadata, LosslessConfig, LossyConfig, PixelLayout,
};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};

/// Bits per sample of a JPEG XL export. Settings written before the choice
/// existed mean 8 bit.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Default)]
#[serde(try_from = "u8", into = "u8")]
pub enum JxlBitDepth {
    #[default]
    Eight = 8,
    Sixteen = 16,
}

impl TryFrom<u8> for JxlBitDepth {
    type Error = String;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match value {
            8 => Ok(Self::Eight),
            16 => Ok(Self::Sixteen),
            _ => Err(format!(
                "Invalid JPEG XL bit depth '{}'; expected 8 or 16.",
                value
            )),
        }
    }
}

impl From<JxlBitDepth> for u8 {
    fn from(value: JxlBitDepth) -> Self {
        value as u8
    }
}

/// Lets the encoder notice that the export was cancelled.
pub(super) struct JxlStop<'a>(pub Option<&'a AtomicBool>);

impl Stop for JxlStop<'_> {
    fn check(&self) -> Result<(), StopReason> {
        match self.0 {
            Some(cancel) if cancel.load(Ordering::Relaxed) => Err(StopReason::Cancelled),
            _ => Ok(()),
        }
    }
}

/// Memory the encoder needs beside the picture itself, a little above what was measured from 1 to
/// 150 megapixels on 8, 32 and 64 threads: lossy 32 to 43 bytes per pixel (the most with 16 bit
/// and transparency) and 30 MB for the tile each thread works on, lossless 44 to 59.
pub(super) fn encoder_memory(pixels: u64, quality: u8) -> u64 {
    if quality == 100 {
        pixels * 60 + (200 << 20)
    } else {
        pixels * 44 + ((100 + 32 * rayon::current_num_threads() as u64) << 20)
    }
}

/// An error before the encoder starts when its memory can't be had: without it the system
/// would end the app, or another program, in the middle.
pub(super) fn ensure_memory((width, height): (u32, u32), quality: u8) -> Result<(), String> {
    let needed = encoder_memory(u64::from(width) * u64::from(height), quality);
    // macOS makes its swap files when they are needed.
    if cfg!(target_os = "macos") || needed < 1 << 30 {
        return Ok(());
    }
    let Ok(mut system) = sysinfo::System::new() else {
        return Ok(());
    };
    system.refresh_memory();
    memory_error(needed, system.available_memory() + system.free_swap()).map_or(Ok(()), Err)
}

fn memory_error(needed: u64, free: u64) -> Option<String> {
    let gb = |bytes: u64| bytes as f64 / f64::from(1 << 30);
    (free < needed).then(|| {
        format!(
            "Not enough memory to save this photo as JPEG XL: it needs {:.1} GB and {:.1} GB are \
             free. Close other programs, or export it smaller or in another format.",
            gb(needed),
            gb(free)
        )
    })
}

/// Encodes `image`, already in `space`, with 16 bits per colour sample.
/// Quality 100 is lossless. `color_encoding` describes `space` for lossy files.
pub(super) fn encode_16_bit(
    image: &DynamicImage,
    quality: u8,
    space: OutputColorSpace,
    color_encoding: ColorEncoding,
    cancel: Option<&AtomicBool>,
) -> Result<Vec<u8>, String> {
    let stop = JxlStop(cancel);
    let (width, height) = image.dimensions();
    let has_alpha = image.color().has_alpha();
    let (samples, layout) = if has_alpha {
        (image.to_rgba16().into_raw(), PixelLayout::Rgba16)
    } else {
        (image.to_rgb16().into_raw(), PixelLayout::Rgb16)
    };
    let metadata = match space {
        OutputColorSpace::Srgb => ImageMetadata::new(),
        _ => ImageMetadata::new().with_icc_profile(space.icc_profile()),
    };

    if quality == 100 {
        return LosslessConfig::new()
            .with_tree_learning(false)
            .encode_request(width, height, layout)
            .with_metadata(&metadata)
            .with_stop(&stop)
            .encode(bytemuck::cast_slice(&samples))
            .map_err(|e| format!("Failed to encode lossless JXL: {}", e));
    }

    let distance = quality_to_distance(calibrated_jxl_quality(f32::from(quality)));
    if space == OutputColorSpace::Srgb {
        return LossyConfig::new(distance)
            .encode_request(width, height, layout)
            .with_stop(&stop)
            .encode(bytemuck::cast_slice(&samples))
            .map_err(|e| format!("Failed to encode lossy JXL: {}", e));
    }

    // Linear light in the output's own primaries: the encoder converts from the
    // ones it is told to sRGB itself.
    let channels = if has_alpha { 4 } else { 3 };
    let curve = space.curve();
    let decoded: Vec<f32> = (0..=u16::MAX)
        .map(|value| curve.decode(f32::from(value) / f32::from(u16::MAX)))
        .collect();
    // The lossy format keeps 8 bits of transparency.
    let alpha: Option<Vec<u8>> = has_alpha.then(|| {
        samples
            .chunks_exact(channels)
            .map(|pixel| (pixel[3] >> 8) as u8)
            .collect()
    });
    let stride = width as usize * channels;
    LossyConfig::new(distance)
        .encode_request(width, height, layout)
        .with_color_encoding(under_d65(space, color_encoding))
        .with_stop(&stop)
        .encode_rows(
            &|y, row| {
                let pixels = samples[y * stride..][..stride].chunks_exact(channels);
                for (row, pixel) in row.as_chunks_mut::<3>().0.iter_mut().zip(pixels) {
                    row.copy_from_slice(&[0, 1, 2].map(|i| decoded[usize::from(pixel[i])]));
                }
            },
            alpha.as_deref(),
        )
        .map_err(|e| format!("Failed to encode lossy JXL: {}", e))
}

/// `declared`, with primaries the encoder converts from correctly: it takes custom
/// primaries to have a D65 white. ProPhoto's white is D50, so its primaries are
/// declared as they look under D65. The samples stay the same numbers.
pub(super) fn under_d65(space: OutputColorSpace, declared: ColorEncoding) -> ColorEncoding {
    if space.rgb().white == SRGB.white {
        return declared;
    }
    let to_xyz = SRGB.to_xyz() * space.rgb().to(SRGB);
    let xy = |point: glam::DVec2| CIExy {
        x: point.x,
        y: point.y,
    };
    let primary = |i| xy(xyz_to_chromaticity(to_xyz.col(i)));
    ColorEncoding {
        custom_white_point: Some(xy(SRGB.white)),
        custom_primaries: Some(CustomPrimaries {
            red: primary(0),
            green: primary(1),
            blue: primary(2),
        }),
        ..declared
    }
}

#[cfg(test)]
#[path = "rapidroom_jxl_tests.rs"]
mod tests;
