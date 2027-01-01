//! The photo before its geometry moves it, for range masks. What they select
//! depends on colours only, so it is worked out here once and the finished mask
//! is moved: a step of a perspective or distortion slider then does not have to
//! read the whole photo again. What a lens correction does to colours (fringes
//! and dark corners) is part of this photo. Range masks work it out on their
//! small grid, from the plain photo that no slider of the lens changes.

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
    lens: Option<(MaskSource, GeometryParams)>,
    warp: Option<WarpModel>,
}

impl Unwarped {
    /// `photo` has the colours of `params` and the size of the warped photo;
    /// `plain` is without them, if they change anything.
    pub fn new(photo: MaskSource, plain: Option<MaskSource>, params: &GeometryParams) -> Self {
        let (width, height) = photo.dimensions();
        Self {
            warp: params
                .moves_pixels()
                .then(|| WarpModel::new(params, width, height)),
            lens: plain.map(|plain| (plain, params.without_moves())),
            photo,
        }
    }

    /// The same from a picture in memory, for exports and thumbnails; `None`
    /// when the geometry and the lens change nothing and the warped photo will do.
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
        (!is_geometry_identity(&params)).then(|| {
            let canonical = canonical_base(base, base_scale);
            let toned = effective_is_raw(is_raw, adjustments);
            Arc::new(Self::of_picture(&canonical, toned, units, &params))
        })
    }

    pub(crate) fn of_picture(
        picture: &DynamicImage,
        toned: bool,
        units: f32,
        params: &GeometryParams,
    ) -> Self {
        let source = |image: &DynamicImage| {
            let image = DynamicImage::ImageRgb8(working_display_image_to_srgb8(image));
            MaskSource::scaled(Arc::new(image), units)
        };
        let image = build_full_source_image(picture, toned);
        let plain = source(&image);
        let colours = params.without_moves();
        if is_geometry_identity(&colours) {
            return Self::new(plain, None, params);
        }
        let photo = source(&warp_image_geometry(&image, colours));
        Self::new(photo, Some(plain), params)
    }

    pub fn photo(&self) -> &MaskSource {
        &self.photo
    }

    /// The plain photo and the lens correction that gives `photo` its colours.
    pub fn lens(&self) -> Option<&(MaskSource, GeometryParams)> {
        self.lens.as_ref()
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
