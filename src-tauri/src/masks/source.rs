use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, OnceLock};

use image::{DynamicImage, GenericImageView};
use serde_json::Value;

use crate::masks::generation::build_mask_source;
use crate::masks::rapidroom_range::RangeCache;
use crate::masks::rapidroom_unwarped::Unwarped;
use crate::render::color_space::OutputTransform;
use crate::render::geometry::{GeometryParams, Texels, WarpSampler, is_geometry_identity};
use crate::render::image_processing::{default_raw_tone, working_display_pixel_to_srgb8};

const KNOWN: u32 = 1 << 24;
const BASE_OVERSAMPLE: f32 = 2.0;

#[derive(Clone)]
pub enum MaskSource {
    Image {
        image: Arc<DynamicImage>,
        units: f32,
        range: Arc<RangeCache>,
        unwarped: Option<Arc<Unwarped>>,
    },
    Lazy {
        lazy: Arc<LazyMaskSource>,
        unwarped: Option<Arc<Unwarped>>,
    },
}

impl MaskSource {
    pub fn full(image: Arc<DynamicImage>) -> Self {
        Self::scaled(image, 1.0)
    }

    pub fn scaled(image: Arc<DynamicImage>, units: f32) -> Self {
        Self::Image {
            image,
            units,
            range: Arc::default(),
            unwarped: None,
        }
    }

    pub fn lazy(lazy: Arc<LazyMaskSource>) -> Self {
        Self::Lazy {
            lazy,
            unwarped: None,
        }
    }

    /// Range masks read `photo` instead, see [`Unwarped`].
    pub fn with_unwarped(mut self, photo: Option<Arc<Unwarped>>) -> Self {
        match &mut self {
            Self::Image { unwarped, .. } | Self::Lazy { unwarped, .. } => *unwarped = photo,
        }
        self
    }

    pub fn unwarped(&self) -> Option<&Unwarped> {
        match self {
            Self::Image { unwarped, .. } | Self::Lazy { unwarped, .. } => unwarped.as_deref(),
        }
    }

    pub(crate) fn range_cache(&self) -> &RangeCache {
        match self {
            Self::Image { range, .. } => range,
            Self::Lazy { lazy, .. } => &lazy.range,
        }
    }

    pub fn units(&self) -> f32 {
        match self {
            Self::Image { units, .. } => *units,
            Self::Lazy { .. } => 1.0,
        }
    }

    pub fn dimensions(&self) -> (u32, u32) {
        match self {
            Self::Image { image, .. } => image.dimensions(),
            Self::Lazy { lazy, .. } => lazy.base.dimensions(),
        }
    }

    pub fn rgb8(&self, x: u32, y: u32) -> [u8; 3] {
        match self {
            Self::Image { image, .. } => {
                let [r, g, b, _] = image.get_pixel(x, y).0;
                [r, g, b]
            }
            Self::Lazy { lazy, .. } => lazy.rgb8(x, y),
        }
    }

    pub fn image(&self) -> Option<&DynamicImage> {
        match self {
            Self::Image { image, .. } => Some(image),
            Self::Lazy { .. } => None,
        }
    }
}

#[derive(Clone, Copy)]
pub struct MaskBase<'a> {
    pub image: &'a DynamicImage,
    pub units: f32,
    pub is_raw: bool,
    /// The lateral-CA alignment (#672) the decode of `image` applied: the
    /// recipe's for render decodes, `None` for unaligned (fast) decodes.
    pub lateral_ca: Option<crate::adjustments::rapidroom_lateral_ca::LateralCa>,
}

impl MaskBase<'_> {
    /// `ranges`: whether a mask selects a range.
    pub fn source(self, path: &str, adjustments: &Value, scale: f32, ranges: bool) -> MaskSource {
        let shrink = (self.units / (scale * BASE_OVERSAMPLE)).max(1.0);
        let image = build_mask_source(
            self.image,
            shrink,
            self.is_raw,
            path,
            adjustments,
            self.lateral_ca,
        );
        let units = self.units * image.width() as f32 / self.image.width().max(1) as f32;
        let unwarped = ranges.then(|| {
            Unwarped::build(
                self.image,
                shrink,
                units,
                self.is_raw,
                path,
                adjustments,
                self.lateral_ca,
            )
        });
        MaskSource::scaled(Arc::new(image), units).with_unwarped(unwarped.flatten())
    }
}

struct Toned<'a> {
    raw: &'a [f32],
    stride: usize,
    toned: bool,
}

impl Toned<'_> {
    #[inline(always)]
    fn value(&self, index: usize) -> f32 {
        match self.toned {
            true => default_raw_tone(self.raw[index]),
            false => self.raw[index],
        }
    }
}

impl Texels for Toned<'_> {
    #[inline(always)]
    fn rgb(&self, x: usize, y: usize) -> [f32; 3] {
        let index = y * self.stride + x * 3;
        [
            self.value(index),
            self.value(index + 1),
            self.value(index + 2),
        ]
    }

    #[inline(always)]
    fn channel(&self, x: usize, y: usize, c: usize) -> f32 {
        self.value(y * self.stride + x * 3 + c)
    }
}

pub struct LazyMaskSource {
    base: Arc<DynamicImage>,
    toned: bool,
    sampler: Option<WarpSampler>,
    output: OutputTransform,
    /// A row is made when its first pixel is asked for.
    known: Vec<OnceLock<Box<[AtomicU32]>>>,
    range: RangeCache,
}

impl LazyMaskSource {
    pub fn new(base: Arc<DynamicImage>, toned: bool, params: &GeometryParams) -> Self {
        let base = match base.as_rgb32f() {
            Some(_) => base,
            None => Arc::new(DynamicImage::ImageRgb32F(base.to_rgb32f())),
        };
        let (width, height) = base.dimensions();
        Self {
            sampler: (!is_geometry_identity(params))
                .then(|| WarpSampler::new(params, width, height)),
            toned,
            output: OutputTransform::srgb(false),
            known: (0..height).map(|_| OnceLock::new()).collect(),
            range: RangeCache::default(),
            base,
        }
    }

    #[cfg(test)]
    pub(crate) fn rows_read(&self) -> usize {
        self.known.iter().filter(|row| row.get().is_some()).count()
    }

    fn rgb8(&self, x: u32, y: u32) -> [u8; 3] {
        let row = self.known[y as usize]
            .get_or_init(|| (0..self.base.width()).map(|_| AtomicU32::new(0)).collect());
        let known = row[x as usize].load(Ordering::Relaxed);
        if known & KNOWN != 0 {
            return [(known >> 16) as u8, (known >> 8) as u8, known as u8];
        }
        let rgb = self.compute(x, y);
        let packed = KNOWN | (rgb[0] as u32) << 16 | (rgb[1] as u32) << 8 | rgb[2] as u32;
        row[x as usize].store(packed, Ordering::Relaxed);
        rgb
    }

    fn compute(&self, x: u32, y: u32) -> [u8; 3] {
        let Some(image) = self.base.as_rgb32f() else {
            return [0; 3];
        };
        let texels = Toned {
            raw: image.as_raw(),
            stride: image.width() as usize * 3,
            toned: self.toned,
        };
        let (x, y) = (x as usize, y as usize);
        let pixel = match &self.sampler {
            Some(sampler) => {
                let mut pixel = [0.0f32; 3];
                sampler.pixel(sampler.row(y), x, &texels, &mut pixel);
                pixel
            }
            None => texels.rgb(x, y),
        };
        working_display_pixel_to_srgb8(&self.output, pixel)
    }
}
