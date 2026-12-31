//! The camera's look for a merged DNG. A raw starts with the look of the camera
//! JPEG inside it (`camera_match`). A merged DNG has no such picture, so it gets
//! one: the merge itself, shown with the look of its reference photo.
use super::*;
use crate::decode::camera_match::CameraMatch;
use crate::decode::formats::is_raw_file;
use crate::merge::output::Rendition;
use crate::merge::raster::{fit_size, map_pixels, resize_area};
use crate::render::adjustment_utils::{CAMERA_MATCH_KEY, default_adjustments};
use crate::render::image_processing::working_display_to_srgb8;
use crate::render::rapidroom_camera_hue::{agx_display, hue_matrix};
use glam::Vec3;
use image::codecs::jpeg::JpegEncoder;
use image::{ImageEncoder, RgbImage};
use std::path::Path;

const MAX_DIMENSION: usize = 1600;
const JPEG_QUALITY: u8 = 92;
const JPEG: u16 = 7;
const YCBCR: u16 = 6;
const SUB_IFDS: u16 = 330;
const PREVIEW_COLOR_SPACE_SRGB: u32 = 2;

pub struct DngPreview {
    jpeg: Vec<u8>,
    width: u32,
    height: u32,
}

/// The look of the camera JPEG in a raw, or nothing if there is none to match.
pub fn camera_look(path: &str) -> Option<CameraMatch> {
    is_raw_file(path)
        .then(|| std::fs::read(path).ok())
        .flatten()
        .and_then(|bytes| crate::decode::raw_processing::read_camera_match(&bytes))
}

fn camera_rendering(image: &Raster, look: &CameraMatch) -> Vec<u8> {
    let gain = look.basic.exposure.exp2();
    let shown = map_pixels(image, CHANNELS, |pixel, out| {
        let scene = look.basic.apply(Vec3::from_slice(pixel)) * gain;
        out.copy_from_slice(&scene.map(|c| look.encoded(c)).to_array());
    });
    working_display_to_srgb8(&shown.data)
}

/// Whether raws open with the look of their camera JPEG (Match Camera, on by default).
pub fn opens_with_camera_look(reference: &str) -> bool {
    default_adjustments(Path::new(reference))[CAMERA_MATCH_KEY] == true
}

/// The merge as it opens in the editor, for the merge window.
pub fn opened_look(image: &Raster, rendition: Rendition, look: Option<&CameraMatch>) -> RgbImage {
    let (Rendition::Scene { agx, .. }, Some(look)) = (rendition, look) else {
        return rendition.to_srgb8(image);
    };
    if agx {
        let (gain, hue) = (look.agx.exposure.exp2(), hue_matrix(look));
        let shown = map_pixels(image, CHANNELS, |pixel, out| {
            let scene = Vec3::from_slice(pixel) * gain;
            out.copy_from_slice(&agx_display(look, &hue, scene).to_array());
        });
        return rgb_image(image, working_display_to_srgb8(&shown.data));
    }
    rgb_image(image, camera_rendering(image, look))
}

fn rgb_image(image: &Raster, pixels: Vec<u8>) -> RgbImage {
    RgbImage::from_raw(image.width as u32, image.height as u32, pixels)
        .expect("preview buffer matches its dimensions")
}

impl DngPreview {
    pub fn new(image: &Raster, look: &CameraMatch) -> Result<Self, String> {
        let (width, height) = fit_size(image.width, image.height, MAX_DIMENSION);
        let mut jpeg = Vec::new();
        JpegEncoder::new_with_quality(&mut jpeg, JPEG_QUALITY)
            .write_image(
                &camera_rendering(&resize_area(image, width, height), look),
                width as u32,
                height as u32,
                image::ExtendedColorType::Rgb8,
            )
            .map_err(|e| format!("Failed to encode the preview: {}", e))?;
        Ok(DngPreview {
            jpeg,
            width: width as u32,
            height: height as u32,
        })
    }

    /// Appends the picture and its directory; the entry belongs in the main directory.
    pub(super) fn append(&self, out: &mut Vec<u8>) -> Entry {
        let data = out.len() as u32;
        out.extend_from_slice(&self.jpeg);
        if out.len() % 2 == 1 {
            out.push(0);
        }
        let directory = append_directory(
            out,
            vec![
                Entry::longs(254, &[1]),
                Entry::longs(256, &[self.width]),
                Entry::longs(257, &[self.height]),
                Entry::shorts(258, &[8; CHANNELS]),
                Entry::shorts(259, &[JPEG]),
                Entry::shorts(262, &[YCBCR]),
                Entry::longs(273, &[data]),
                Entry::shorts(277, &[CHANNELS as u16]),
                Entry::longs(278, &[self.height]),
                Entry::longs(279, &[self.jpeg.len() as u32]),
                Entry::shorts(284, &[1]),
                Entry::longs(50970, &[PREVIEW_COLOR_SPACE_SRGB]),
            ],
        );
        Entry::longs(SUB_IFDS, &[directory])
    }
}

#[cfg(test)]
#[path = "rapidroom_dng_preview_tests.rs"]
mod tests;
