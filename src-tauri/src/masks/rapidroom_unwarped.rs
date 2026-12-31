//! The photo before its geometry moves it, for range masks. What they select
//! depends on colours only, so it is worked out here once and the finished mask
//! is moved: a step of a perspective or distortion slider then does not have to
//! read the whole photo again. What a lens correction does to colours (fringes
//! and dark corners) is part of this photo.

use std::sync::Arc;

use image::DynamicImage;
use serde_json::Value;

use crate::adjustments::negative_conversion::effective_is_raw;
use crate::adjustments::rapidroom_lateral_ca::LateralCa;
use crate::masks::generation::{build_full_source_image, canonical_base};
use crate::masks::source::MaskSource;
use crate::render::geometry::{
    GeometryParams, WarpModel, get_geometry_params_from_json, is_geometry_identity,
    warp_image_geometry,
};
use crate::render::image_processing::working_display_image_to_srgb8;

pub struct Unwarped {
    photo: MaskSource,
    warp: Option<WarpModel>,
}

impl Unwarped {
    /// `photo` has the colours of `params` and the size of the warped photo.
    pub fn new(photo: MaskSource, params: &GeometryParams) -> Self {
        let (width, height) = photo.dimensions();
        Self {
            warp: params
                .moves_pixels()
                .then(|| WarpModel::new(params, width, height)),
            photo,
        }
    }

    /// The same from a picture in memory, for exports and thumbnails; `None`
    /// when the geometry moves nothing and the warped photo will do.
    pub fn build(
        base: &DynamicImage,
        base_scale: f32,
        units: f32,
        is_raw: bool,
        path: &str,
        adjustments: &Value,
        decoded: Option<LateralCa>,
    ) -> Option<Arc<Self>> {
        let params = GeometryParams {
            decoded_lateral_ca: decoded,
            ..get_geometry_params_from_json(path, adjustments)
        };
        if !params.moves_pixels() {
            return None;
        }
        let canonical = canonical_base(base, base_scale);
        let mut image = build_full_source_image(&canonical, effective_is_raw(is_raw, adjustments));
        let colours = params.without_moves();
        if !is_geometry_identity(&colours) {
            image = std::borrow::Cow::Owned(warp_image_geometry(&image, colours));
        }
        let image = DynamicImage::ImageRgb8(working_display_image_to_srgb8(&image));
        let photo = MaskSource::scaled(Arc::new(image), units);
        Some(Arc::new(Self::new(photo, &params)))
    }

    pub fn photo(&self) -> &MaskSource {
        &self.photo
    }

    pub fn moves(&self) -> bool {
        self.warp.is_some()
    }

    /// Where a place in the warped photo comes from, in pixels.
    pub fn place(&self, (x, y): (f32, f32)) -> Option<(f32, f32)> {
        let Some(warp) = &self.warp else {
            return Some((x, y));
        };
        // The warp counts from the middle of the first pixel.
        let (x, y) = warp.raw_point(x as f64 - 0.5, y as f64 - 0.5)?;
        Some((x as f32 + 0.5, y as f32 + 0.5))
    }
}
