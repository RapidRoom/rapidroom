//! A watermark logo with a colour profile of its own, such as Adobe RGB or Display P3.

use crate::decode::hdr_source::hdr_transfer;
use crate::decode::rapidroom_image_loader::skipped_tiff_icc;
use crate::render::color_space::OutputColorSpace;
use image::{DynamicImage, ImageDecoder, ImageReader, ImageResult, Rgba32FImage};
use moxcms::{
    CmsError, ColorProfile, DataColorSpace, Layout, RenderingIntent, TransformF32Executor,
    TransformOptions,
};
use rayon::prelude::*;
use std::sync::Arc;

/// A profile this close to sRGB counts as sRGB, as for photos.
const SAME_AS_SRGB: f32 = 2.0 / 255.0;
const PROBE_STEPS: usize = 16;

pub(super) struct LogoProfile {
    profile: Box<ColorProfile>,
    is_gray: bool,
}

/// The logo, and its profile where the colours differ from sRGB.
pub(super) fn open_logo(path: &str) -> ImageResult<(DynamicImage, Option<LogoProfile>)> {
    let reader = ImageReader::open(path)?.with_guessed_format()?;
    let mut decoder = reader.into_decoder()?;
    let mut limits = image::Limits::default();
    limits.reserve(decoder.total_bytes())?;
    decoder.set_limits(limits)?;
    let icc = decoder.icc_profile().ok().flatten();
    let image = DynamicImage::from_decoder(decoder)?;
    let icc = icc.or_else(|| skipped_tiff_icc(&std::fs::read(path).ok()?));
    let profile = icc.and_then(|icc| LogoProfile::new(&icc, &image));
    Ok((image, profile))
}

impl LogoProfile {
    fn new(icc: &[u8], image: &DynamicImage) -> Option<Self> {
        let profile = ColorProfile::new_from_slice(icc)
            .inspect_err(|e| log::warn!("Ignoring the colour profile of the watermark: {e}"))
            .ok()?;
        let is_gray = match profile.color_space {
            DataColorSpace::Rgb if image.color().has_color() => false,
            DataColorSpace::Gray if !image.color().has_color() => true,
            // The decoder made RGB of CMYK, and a profile for other channels fits no pixel here.
            _ => return None,
        };
        if hdr_transfer(&profile).is_some() {
            return None;
        }
        let logo = Self {
            profile: Box::new(profile),
            is_gray,
        };
        let differs = logo
            .differs_from_srgb()
            .inspect_err(|e| log::warn!("Ignoring the colour profile of the watermark: {e}"));
        differs.ok()?.then_some(logo)
    }

    fn transform(
        &self,
        color_space: OutputColorSpace,
    ) -> Result<Arc<TransformF32Executor>, CmsError> {
        let source = if self.is_gray {
            Layout::GrayAlpha
        } else {
            Layout::Rgba
        };
        let options = TransformOptions {
            rendering_intent: RenderingIntent::RelativeColorimetric,
            ..TransformOptions::default()
        };
        self.profile
            .create_transform_f32(source, &color_space.profile(), Layout::Rgba, options)
    }

    fn differs_from_srgb(&self) -> Result<bool, CmsError> {
        let side = PROBE_STEPS + 1;
        let value = |i: usize| (i % side) as f32 / PROBE_STEPS as f32;
        let probe: Vec<[f32; 4]> = if self.is_gray {
            (0..side)
                .map(|i| [value(i), value(i), value(i), 1.0])
                .collect()
        } else {
            (0..side.pow(3))
                .map(|i| [value(i), value(i / side), value(i / side.pow(2)), 1.0])
                .collect()
        };
        let source: Vec<f32> = if self.is_gray {
            probe.iter().flat_map(|p| [p[0], p[3]]).collect()
        } else {
            probe.as_flattened().to_vec()
        };
        let mut converted = vec![0.0f32; probe.len() * 4];
        self.transform(OutputColorSpace::Srgb)?
            .transform(&source, &mut converted)?;
        Ok(converted
            .iter()
            .zip(probe.as_flattened())
            .any(|(a, b)| (a - b).abs() >= SAME_AS_SRGB))
    }

    /// `image` has the colours of the logo's file. Colours outside `color_space` are clipped.
    pub(super) fn convert(
        &self,
        image: &DynamicImage,
        color_space: OutputColorSpace,
    ) -> Result<DynamicImage, CmsError> {
        let transform = self.transform(color_space)?;
        let (width, height) = (image.width(), image.height());
        let (source, channels) = if self.is_gray {
            (image.to_luma_alpha32f().into_raw(), 2)
        } else {
            (image.to_rgba32f().into_raw(), 4)
        };
        let mut converted = Rgba32FImage::new(width, height);
        let row = width.max(1) as usize;
        converted
            .par_chunks_mut(row * 4)
            .zip(source.par_chunks(row * channels))
            .try_for_each(|(to, from)| {
                transform.transform(from, to)?;
                let pixels = to.as_chunks_mut::<4>().0.iter_mut();
                for (to, from) in pixels.zip(from.chunks_exact(channels)) {
                    for value in &mut to[..3] {
                        *value = value.clamp(0.0, 1.0);
                    }
                    to[3] = from[channels - 1];
                }
                Ok(())
            })?;
        Ok(DynamicImage::ImageRgba32F(converted))
    }
}
