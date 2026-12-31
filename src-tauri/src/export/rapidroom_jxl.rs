//! 16-bit JPEG XL export. The 8-bit path stays in `encode.rs`.

use crate::render::color_space::{OutputColorSpace, SRGB, xyz_to_chromaticity};
use image::{DynamicImage, GenericImageView};
use jxl_encoder::api::{EncoderMode, calibrated_jxl_quality, quality_to_distance};
use jxl_encoder::effort::EffortProfile;
use jxl_encoder::vardct::VarDctEncoder;
use jxl_encoder::{
    CIExy, ColorEncoding, CustomPrimaries, ImageMetadata, LosslessConfig, LossyConfig, PixelLayout,
};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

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

/// Encodes `image`, already in `space`, with 16 bits per colour sample.
/// Quality 100 is lossless. `color_encoding` describes `space` for lossy files.
pub(super) fn encode_16_bit(
    image: &DynamicImage,
    quality: u8,
    space: OutputColorSpace,
    color_encoding: ColorEncoding,
) -> Result<Vec<u8>, String> {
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
            .encode(bytemuck::cast_slice(&samples))
            .map_err(|e| format!("Failed to encode lossless JXL: {}", e));
    }

    let distance = quality_to_distance(calibrated_jxl_quality(f32::from(quality)));
    if space == OutputColorSpace::Srgb {
        return LossyConfig::new(distance)
            .encode_request(width, height, layout)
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
    let mut linear = vec![0.0f32; width as usize * height as usize * 3];
    linear
        .par_chunks_exact_mut(3)
        .zip(samples.par_chunks_exact(channels))
        .for_each(|(linear, pixel)| {
            linear.copy_from_slice(&[0, 1, 2].map(|i| decoded[usize::from(pixel[i])]));
        });
    // The lossy format keeps 8 bits of transparency.
    let alpha: Option<Vec<u8>> = has_alpha.then(|| {
        samples
            .chunks_exact(channels)
            .map(|pixel| (pixel[3] >> 8) as u8)
            .collect()
    });

    encode_wide_gamut(
        (width, height),
        &linear,
        alpha.as_deref(),
        distance,
        under_d65(space, color_encoding),
        true,
    )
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

/// What `LossyConfig` does with linear input, except that the file can say it
/// holds 16 bits: the public API writes "8 bit" for any float input, and a
/// reader would then hand out 8-bit pixels. A test pins the two to the same
/// bytes when the depth is 8.
fn encode_wide_gamut(
    (width, height): (u32, u32),
    linear: &[f32],
    alpha: Option<&[u8]>,
    distance: f32,
    color_encoding: ColorEncoding,
    sixteen_bit: bool,
) -> Result<Vec<u8>, String> {
    let profile = EffortProfile::lossy(7, EncoderMode::Reference);
    let mut encoder = VarDctEncoder::new(distance);
    encoder.use_ans = profile.use_ans;
    encoder.optimize_codes = profile.optimize_codes;
    encoder.custom_orders = profile.custom_orders;
    encoder.ac_strategy_enabled = profile.ac_strategy_enabled;
    encoder.enable_gaborish = profile.gaborish && distance > 0.5;
    encoder.error_diffusion = profile.error_diffusion;
    encoder.pixel_domain_loss = profile.pixel_domain_loss;
    encoder.enable_lz77 = profile.lz77;
    encoder.lz77_method = profile.lz77_method;
    encoder.enable_patches = profile.patches;
    encoder.profile = profile;
    encoder.bit_depth_16 = sixteen_bit;
    encoder.color_encoding = Some(color_encoding);
    encoder
        .encode(width as usize, height as usize, linear, alpha)
        .map(|output| output.data)
        .map_err(|e| format!("Failed to encode lossy JXL: {}", e))
}

#[cfg(test)]
#[path = "rapidroom_jxl_tests.rs"]
mod tests;
