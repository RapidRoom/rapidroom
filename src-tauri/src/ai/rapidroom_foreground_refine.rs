//! Snap a newly generated foreground matte to the photo's own edges.
//!
//! Saved foreground masks are stored bitmaps and never pass through here.

use image::imageops::{self, FilterType};
use image::{DynamicImage, GrayImage, Luma};

use crate::ai::guided_filter::fast_color_guided_filter;

const REFINE_SIZE: u32 = 2048;
const REFINE_RADIUS: usize = 8;
const REFINE_EPS: f32 = 0.004;
const HARDEN_LOW: f32 = 0.2;
const HARDEN_HIGH: f32 = 0.8;
const CONFIDENT: u8 = 4;

/// The matte is filtered with the same colour guided filter as the sky and face
/// masks at up to [`REFINE_SIZE`], applied to the full-resolution photo, and
/// then hardened so the model's uncertainty band becomes an anti-aliased edge.
/// Pixels the model is sure about (within [`CONFIDENT`] of 0 or 255) are never
/// moved, so the photo's texture cannot add subject where the model saw none,
/// and areas without a photo edge keep their value.
pub(crate) fn refine_foreground_mask(image: &DynamicImage, mask: &GrayImage) -> GrayImage {
    let (width, height) = mask.dimensions();
    let scale = (REFINE_SIZE as f32 / width.max(height) as f32).min(1.0);
    let refine_width = ((width as f32 * scale).round() as u32).max(1);
    let refine_height = ((height as f32 * scale).round() as u32).max(1);
    let coarse = imageops::resize(mask, refine_width, refine_height, FilterType::Triangle);
    let mut refined =
        fast_color_guided_filter(&image.to_rgb8(), &coarse, REFINE_RADIUS, REFINE_EPS);
    let harden: Vec<u8> = (0..=255u32)
        .map(|v| {
            let t = ((v as f32 / 255.0 - HARDEN_LOW) / (HARDEN_HIGH - HARDEN_LOW)).clamp(0.0, 1.0);
            ((t * t * (3.0 - 2.0 * t)) * 255.0).round() as u8
        })
        .collect();
    for (out, &model) in refined.iter_mut().zip(mask.as_raw()) {
        *out = if model <= CONFIDENT {
            0
        } else if model >= 255 - CONFIDENT {
            255
        } else {
            harden[*out as usize]
        };
    }
    refined
}

#[cfg(test)]
#[path = "rapidroom_foreground_refine_tests.rs"]
mod rapidroom_foreground_refine_tests;
