//! Range masks, version 2: brightness between two limits with a fade on each
//! side, or the colours of up to five samples with one Refine amount.
//!
//! The colour distance, the smoothing before classification and the guided
//! filter after it are adapted from CalibRaw
//! (`crates/calibraw-core/src/pipeline/masks/{range_filters,raster}.rs` at
//! 3eaaa842bf, GPL-3.0-or-later; see CREDITS.md). Unlike CalibRaw, everything
//! is classified on one fixed grid of the photo, whatever the size of the mask
//! asked for, so the selection is the same at every zoom level and in the
//! export; only the filter's last step reads the photo at the mask's own size,
//! which keeps edges sharp in photos without much noise. The grid is kept with
//! the mask source, so a slider step only classifies again. Lens corrections,
//! perspective and distortion move the finished mask, see `rapidroom_unwarped`.
//!
//! Masks without `rangeVersion` 2 keep the maths in `parametric.rs`.

use std::ops::Range;
use std::sync::{Arc, Mutex, OnceLock};

use glam::Vec3;
use image::GrayImage;
use rayon::prelude::*;
use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::masks::generation::area_mean;
use crate::masks::rapidroom_refine_edge::{
    RefineFrame, box_direct, linear_to_oklab, srgb_to_linear,
};
use crate::masks::rapidroom_unwarped::Unwarped;
use crate::masks::source::MaskSource;
use crate::masks::transform::{TransformParams, output_to_source};
use crate::render::color_space::{srgb_decode, srgb_encode, srgb_to_working, working_to_srgb};
use crate::render::geometry::{GeometryParams, recolour};

pub const VERSION: u64 = 2;
pub const MAX_SAMPLES: usize = 5;
pub const DEFAULT_REFINE: f32 = 50.0;

/// The grid is the photo averaged over whole blocks, at most this many texels
/// along the long side: 3 by 3 pixels at 33 MP, which alone takes two thirds
/// off the noise.
const MAX_GRID: u32 = 2560;
/// The selection is made on squares of this many texels; the grid's own
/// lightness then draws its edges. That leaves a slider step a quarter
/// of the texels.
const COARSE: u32 = 2;

// Radii as shares of the photo's short side.
const COLOR_SMOOTHING: f32 = 0.0011;
const LIGHTNESS_SMOOTHING: f32 = 0.00055;
const GUIDED_RADIUS: f32 = 0.0018;
/// Lightness varying by less than about its square root inside the filter's
/// window counts as noise.
const GUIDED_EPS: f32 = 0.005;

/// Between these amounts of noise (see [`pixel_noise`]) edges stop being drawn
/// from single pixels of the photo: about 0.003 at ISO 100 and 0.014 at ISO 5000
/// on a full-frame camera.
const CLEAN: f32 = 0.007;
const NOISY: f32 = 0.014;
/// How much wider colour is smoothed for every step of noise from `CLEAN` to
/// `NOISY` above `CLEAN`: 1.5 times as much again. Lightness needs half of it.
/// Without this a colour near the limit breaks up into dots at high ISO.
const NOISE_SMOOTHING: f32 = 1.5;
const MOST_NOISE: f32 = 4.0;
/// Noise is measured over at least this many pixels a side, a block at 33 MP.
const NOISE_BLOCK: u32 = 3;
/// Slope of the mask on lightness that changes it by less than one level.
const FLAT: f32 = 0.002;

/// The geometry is followed exactly at every so many pixels of the mask.
const WARP_STEP: usize = 8;

/// Rows of the grid filtered together.
const BAND: usize = 48;

/// Reach at which a colour is half selected at distance 1.
const UNIT_REACH: f32 = 0.45;
const COLOR_SOFTNESS: f32 = 0.4;
/// 26° of hue, a factor of 2.2 in saturation or 0.35 of Oklab lightness.
const HUE_UNIT: f32 = 0.454;
const SATURATION_UNIT: f32 = 0.788;
const LIGHTNESS_UNIT: f32 = 0.35;
/// Keep the colour noise of near-black and grey pixels from reading as colour.
const LIGHTNESS_FLOOR: f32 = 0.15;
const SATURATION_OFFSET: f32 = 0.04;
/// Narrowest fade, so that a limit without a fade is not a staircase.
const LEAST_FADE: f32 = 0.005;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SampleColor {
    /// 8-bit sRGB, as picked.
    Rgb([f32; 3]),
    /// Read from the photo at this point of the uncropped image.
    At(f32, f32),
}

#[derive(Clone, Debug, PartialEq)]
pub enum RangeV2 {
    /// `[fade in starts, full from, full to, fade out ends]`, lightness 0 to 1.
    Luminance([f32; 4]),
    Color {
        samples: Vec<SampleColor>,
        reach: f32,
    },
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SampleParameters {
    #[serde(default)]
    x: f32,
    #[serde(default)]
    y: f32,
    #[serde(default)]
    reference: Option<[f32; 3]>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RangeParameters {
    #[serde(default)]
    is_initial_draw: bool,
    #[serde(default)]
    min_luminance: Option<f32>,
    #[serde(default)]
    max_luminance: Option<f32>,
    #[serde(default)]
    min_fade: f32,
    #[serde(default)]
    max_fade: f32,
    #[serde(default)]
    samples: Vec<SampleParameters>,
    #[serde(default)]
    refine: Option<f32>,
}

/// Whether a colour or luminance mask uses this version. An assistant may give
/// its fields without the number.
pub fn is_v2(mask_type: &str, params: &Value) -> bool {
    params["rangeVersion"]
        .as_u64()
        .is_some_and(|v| v >= VERSION)
        && matches!(mask_type, "color" | "luminance")
        || fields(mask_type).iter().any(|key| !params[*key].is_null())
}

/// The fields that only this version has.
fn fields(mask_type: &str) -> &'static [&'static str] {
    match mask_type {
        "color" => &["samples"],
        "luminance" => &["minLuminance", "maxLuminance"],
        _ => &[],
    }
}

/// Marks a mask's range components given in this form, and brings the fields
/// for older builds in step.
#[cfg(feature = "mcp")]
pub fn complete(mask: &mut Value) {
    let Some(components) = mask["subMasks"].as_array_mut() else {
        return;
    };
    for component in components {
        let kind = component["type"].as_str().unwrap_or_default().to_string();
        if !is_v2(&kind, &component["parameters"]) {
            continue;
        }
        if let Some(params) = component["parameters"].as_object_mut() {
            params.insert("rangeVersion".into(), json!(VERSION));
            // A mask added in the panel waits for a click; these values are its pick.
            let given = match kind.as_str() {
                "color" => params
                    .get("samples")
                    .and_then(Value::as_array)
                    .is_some_and(|samples| !samples.is_empty()),
                _ => {
                    let is = |key: &str, limit: f64| {
                        params.get(key).and_then(Value::as_f64).unwrap_or(limit) == limit
                    };
                    !(is("minLuminance", 0.0) && is("maxLuminance", 100.0))
                }
            };
            if given {
                params.remove("isInitialDraw");
            }
            add_fallback(&kind, params);
        }
    }
}

/// Refine 0 to 100 as the reach of [`classify_color`]: 50 selects
/// little beside the wanted colour in the measured photos (rapidroom/validation/
/// 1087-range-masks), 100 takes in most related colours.
pub fn reach(refine: f32) -> f32 {
    let r = (refine / 100.0).clamp(0.0, 1.0);
    0.03 + 0.28 * r + 0.69 * r * r
}

/// The range of a version 2 mask; `None` when nothing is picked yet or the
/// parameters cannot be read.
pub fn parse(mask_type: &str, params: &Value) -> Option<RangeV2> {
    let params = RangeParameters::deserialize(params).ok()?;
    if mask_type == "luminance" {
        if params.is_initial_draw {
            return None;
        }
        let low = (params.min_luminance.unwrap_or(0.0) / 100.0).clamp(0.0, 1.0);
        let high = (params.max_luminance.unwrap_or(100.0) / 100.0).clamp(low, 1.0);
        return Some(RangeV2::Luminance([
            low - (params.min_fade / 100.0).max(0.0),
            low,
            high,
            high + (params.max_fade / 100.0).max(0.0),
        ]));
    }
    let samples: Vec<_> = params
        .samples
        .iter()
        .take(MAX_SAMPLES)
        .map(|sample| {
            sample
                .reference
                .map_or(SampleColor::At(sample.x, sample.y), SampleColor::Rgb)
        })
        .collect();
    (!samples.is_empty()).then(|| RangeV2::Color {
        samples,
        reach: reach(params.refine.unwrap_or(DEFAULT_REFINE)),
    })
}

/// CIE L* / 100 of linear luminance: shadows get as much room as highlights.
fn lightness_of(luminance: f32) -> f32 {
    if luminance > 216.0 / 24_389.0 {
        1.16 * luminance.min(1.0).cbrt() - 0.16
    } else {
        luminance.max(0.0) * (24_389.0 / 2_700.0)
    }
}

pub(crate) fn lightness(linear: [f32; 3]) -> f32 {
    lightness_of(0.2126 * linear[0] + 0.7152 * linear[1] + 0.0722 * linear[2])
}

/// Oklab of a picked 8-bit sRGB colour.
pub fn sample_lab(rgb: [f32; 3]) -> [f32; 3] {
    linear_to_oklab(rgb.map(|c| srgb_to_linear(c.round().clamp(0.0, 255.0) as u8)))
}

/// The 8-bit sRGB grey of a lightness 0 to 1.
fn grey_level(lightness: f32) -> f32 {
    let l = lightness.clamp(0.0, 1.0);
    let y = if l > 0.08 {
        ((l + 0.16) / 1.16).powi(3)
    } else {
        l * (2_700.0 / 24_389.0)
    };
    let encoded = if y <= 0.003_130_8 {
        12.92 * y
    } else {
        1.055 * y.powf(1.0 / 2.4) - 0.055
    };
    encoded * 255.0
}

/// Fills in the fields a build without this version reads (2.9 and older, and
/// upstream): about the same range in the old maths, so the mask is neither
/// lost nor empty there.
pub fn add_fallback(mask_type: &str, params: &mut Map<String, Value>) {
    let number = |params: &Map<String, Value>, key: &str, default: f64| {
        params.get(key).and_then(Value::as_f64).unwrap_or(default)
    };
    let round = |v: f64| (v * 100.0).round() / 100.0;
    if mask_type == "luminance" {
        if params.get("isInitialDraw") == Some(&json!(true)) {
            return;
        }
        let low = number(params, "minLuminance", 0.0) - number(params, "minFade", 0.0);
        let high = number(params, "maxLuminance", 100.0) + number(params, "maxFade", 0.0);
        let (low, high) = (
            grey_level(low as f32 / 100.0) as f64,
            grey_level(high as f32 / 100.0) as f64,
        );
        let grey = round((low + high) / 2.0);
        params.insert("reference".into(), json!([grey, grey, grey]));
        params.insert(
            "tolerance".into(),
            json!(round(((high - low) / 5.1).clamp(1.0, 100.0))),
        );
    } else {
        let first = params.get("samples").and_then(|samples| samples.get(0));
        let first = first.cloned().unwrap_or_default();
        for (key, from) in [("targetX", "x"), ("targetY", "y")] {
            if let Some(value) = first[from].as_f64() {
                params.insert(key.into(), json!(value));
            }
        }
        match first.get("reference").filter(|value| value.is_array()) {
            Some(reference) => params.insert("reference".into(), reference.clone()),
            None => params.remove("reference"),
        };
        let refine = number(params, "refine", DEFAULT_REFINE as f64);
        params.insert("tolerance".into(), json!(round(5.0 + 0.35 * refine)));
    }
    for (key, value) in [
        ("targetX", -10_000.0),
        ("targetY", -10_000.0),
        ("feather", 35.0),
    ] {
        params.entry(key).or_insert(json!(value));
    }
}

/// A colour as the mask compares it, in units of the distance: lightness, the
/// logarithm of saturation (chroma over lightness), hue and how much its hue
/// counts. Darkening a colour scales Oklab lightness and chroma alike, so hue
/// and saturation hold across light and shade.
#[derive(Clone, Copy, PartialEq)]
struct RangeColor {
    lightness: f32,
    saturation: f32,
    hue: f32,
    hue_weight: f32,
}

const HALF_TURN: f32 = std::f32::consts::PI / HUE_UNIT;

fn smoothstep(low: f32, high: f32, value: f32) -> f32 {
    let t = ((value - low) / (high - low)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

impl RangeColor {
    /// `least` and `most` saturation: hue counts from the one, fully from the
    /// other, and only where both colours have one.
    fn new([lightness, a, b]: [f32; 3], [least, most]: [f32; 2]) -> Self {
        let saturation = a.hypot(b) / lightness.max(LIGHTNESS_FLOOR);
        Self {
            lightness: lightness / LIGHTNESS_UNIT,
            saturation: (saturation + SATURATION_OFFSET).ln() / SATURATION_UNIT,
            hue: b.atan2(a) / HUE_UNIT,
            hue_weight: smoothstep(least, most, saturation),
        }
    }

    fn sample(lab: [f32; 3]) -> Self {
        Self::new(lab, [0.02, 0.08])
    }

    fn texel(lab: [f32; 3]) -> Self {
        Self::new(lab, [0.0, 0.06])
    }

    fn distance_sq(&self, texel: &Self) -> f32 {
        let lightness = texel.lightness - self.lightness;
        let saturation = texel.saturation - self.saturation;
        let turn = (texel.hue - self.hue).abs();
        let hue = turn.min(2.0 * HALF_TURN - turn) * self.hue_weight * texel.hue_weight;
        lightness * lightness + saturation * saturation + hue * hue
    }
}

fn classify_color(samples: &[RangeColor], reach: f32, color: &RangeColor) -> f32 {
    let nearest = samples
        .iter()
        .map(|sample| sample.distance_sq(color))
        .fold(f32::INFINITY, f32::min)
        .sqrt();
    let unit = reach / UNIT_REACH;
    1.0 - smoothstep(
        (1.0 - COLOR_SOFTNESS) * unit,
        (1.0 + COLOR_SOFTNESS) * unit,
        nearest,
    )
}

fn classify_lightness([start, low, high, end]: [f32; 4], lightness: f32) -> f32 {
    let enter = if low <= 0.0 {
        1.0
    } else {
        smoothstep(start.min(low - LEAST_FADE), low, lightness)
    };
    let leave = if high >= 1.0 {
        1.0
    } else {
        1.0 - smoothstep(high, end.max(high + LEAST_FADE), lightness)
    };
    enter * leave
}

/// The photo on the fixed grid: what does not depend on the sliders.
pub struct RangeGrid {
    block: u32,
    /// How much single pixels are worth as a guide: 1 in a clean photo, 0
    /// where their noise would come back into the mask as specks.
    clean: f32,
    /// Lightness, the guide the edges are drawn from.
    lightness: Plane,
    /// Steps of noise above `CLEAN`, see `NOISE_SMOOTHING`.
    noise: f32,
    // The rest is on the coarse grid.
    width: usize,
    height: usize,
    /// Lightness, its local mean and 1 / (its local variance + eps).
    guide: Vec<[f32; 3]>,
    smooth_lightness: Vec<f32>,
    colors: Kept<Vec<RangeColor>>,
    radius: usize,
}

struct Plane {
    width: usize,
    height: usize,
    values: Vec<f32>,
}

/// The four texels around a place in source pixels and their weights.
fn texels_around(
    (x, y): (f32, f32),
    block: f32,
    (width, height): (usize, usize),
) -> [(usize, f32); 4] {
    let gx = (x / block - 0.5).clamp(0.0, (width - 1) as f32);
    let gy = (y / block - 0.5).clamp(0.0, (height - 1) as f32);
    let (x0, y0) = (gx as usize, gy as usize);
    let (x1, y1) = ((x0 + 1).min(width - 1), (y0 + 1).min(height - 1));
    let (tx, ty) = (gx - x0 as f32, gy - y0 as f32);
    [
        (y0 * width + x0, (1.0 - tx) * (1.0 - ty)),
        (y0 * width + x1, tx * (1.0 - ty)),
        (y1 * width + x0, (1.0 - tx) * ty),
        (y1 * width + x1, tx * ty),
    ]
}

/// What a mask selects, with its samples' colours read from the photo.
#[derive(PartialEq)]
enum Selection {
    Luminance([f32; 4]),
    Color(Vec<RangeColor>, f32),
}

type Model = Arc<Vec<[f32; 2]>>;

/// Work of the thread pool that is kept. Others wait for the one who does it,
/// but not a thread of the pool: that work may need this very thread.
struct Kept<T> {
    value: OnceLock<T>,
    turn: Mutex<()>,
}

impl<T> Default for Kept<T> {
    fn default() -> Self {
        Self {
            value: OnceLock::new(),
            turn: Mutex::new(()),
        }
    }
}

impl<T> Kept<T> {
    fn get(&self, make: impl FnOnce() -> T) -> &T {
        if let Some(value) = self.value.get() {
            return value;
        }
        let _turn = rayon::current_thread_index()
            .is_none()
            .then(|| self.turn.lock().unwrap_or_else(|e| e.into_inner()));
        if let Some(value) = self.value.get() {
            return value;
        }
        let made = make();
        self.value.get_or_init(|| made)
    }
}

/// The plain photo averaged over the blocks of both grids, in the encoding a
/// lens correction works on, so that a step of its sliders only corrects these.
struct PlainBlocks {
    fine: Vec<[f32; 3]>,
    coarse: Vec<[f32; 3]>,
    noise: f32,
}

impl PlainBlocks {
    fn new(plain: &MaskSource, linear: &[f32; 256]) -> Self {
        let block = grid_block(plain);
        let to_working = srgb_to_working();
        let encode = |rgb| {
            (to_working * Vec3::from_array(rgb))
                .to_array()
                .map(srgb_encode)
        };
        Self {
            fine: averages(plain, linear, block, encode),
            coarse: averages(plain, linear, block * COARSE, encode),
            noise: pixel_noise(plain, linear, block),
        }
    }
}

/// The photo a grid is made from: read as it is, or its plain blocks with the
/// lens correction worked out on them.
#[derive(Clone, Copy)]
struct GridPhoto<'a> {
    source: &'a MaskSource,
    lens: Option<(&'a PlainBlocks, &'a GeometryParams)>,
    linear: &'a [f32; 256],
}

impl GridPhoto<'_> {
    fn noise(&self) -> f32 {
        match self.lens {
            Some((plain, _)) => plain.noise,
            None => pixel_noise(self.source, self.linear, grid_block(self.source)),
        }
    }

    /// `map` of the mean linear colour of every block of the fine or coarse grid.
    fn averages<T: Send + Clone + Default>(
        &self,
        coarse: bool,
        map: impl Fn([f32; 3]) -> T + Sync,
    ) -> Vec<T> {
        let block = grid_block(self.source) * if coarse { COARSE } else { 1 };
        let Some((plain, lens)) = self.lens else {
            return averages(self.source, self.linear, block, map);
        };
        let picture = if coarse { &plain.coarse } else { &plain.fine };
        let width = self.source.dimensions().0.div_ceil(block) as usize;
        let to_srgb = working_to_srgb();
        recolour(picture, width, lens, |encoded| {
            let working = Vec3::from_array(encoded.map(|c| srgb_decode(c.max(0.0))));
            map((to_srgb * working).clamp(Vec3::ZERO, Vec3::ONE).to_array())
        })
    }
}

#[derive(Default)]
pub struct RangeCache {
    /// Kept with the plain photo, for the grids of every lens correction.
    plain: Kept<PlainBlocks>,
    grid: Kept<RangeGrid>,
    /// The last selection: a slider step asks for it twice, for the picture
    /// and for the mask shown over it.
    last: Mutex<Option<(Selection, Model)>>,
}

impl RangeCache {
    fn model(&self, selection: Selection, make: impl FnOnce(&Selection) -> Model) -> Model {
        // The second one waits for the first. A thread of the pool must not: the
        // work it would wait for may need that very thread.
        if rayon::current_thread_index().is_some() {
            return make(&selection);
        }
        let mut last = self.last.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((_, model)) = last.as_ref().filter(|(known, _)| *known == selection) {
            return model.clone();
        }
        let model = make(&selection);
        *last = Some((selection, model.clone()));
        model
    }
}

fn grid_radius(share: f32, width: usize, height: usize) -> usize {
    (share * width.min(height) as f32).round() as usize
}

fn lightness_smoothing(noise: f32) -> f32 {
    LIGHTNESS_SMOOTHING * (1.0 + 0.5 * NOISE_SMOOTHING * noise)
}

/// Pixels a side that one texel of the fine grid stands for.
fn grid_block(source: &MaskSource) -> u32 {
    let (width, height) = source.dimensions();
    width.max(height).div_ceil(MAX_GRID).max(1)
}

impl RangeGrid {
    fn new(photo: GridPhoto) -> Self {
        let (source_w, source_h) = photo.source.dimensions();
        let block = grid_block(photo.source);
        let plane = |coarse: bool| {
            let block = block * if coarse { COARSE } else { 1 };
            Plane {
                width: source_w.div_ceil(block) as usize,
                height: source_h.div_ceil(block) as usize,
                values: photo.averages(coarse, lightness),
            }
        };
        let Plane {
            width,
            height,
            values: plain,
        } = plane(true);
        let radius = grid_radius(GUIDED_RADIUS, width, height).max(1);
        let moments: Vec<[f32; 2]> = plain.par_iter().map(|&l| [l, l * l]).collect();
        let guide = box_direct(&moments, width, height, radius)
            .into_par_iter()
            .zip(&plain)
            .map(|([mean, square], &l)| {
                [
                    l,
                    mean,
                    1.0 / ((square - mean * mean).max(0.0) + GUIDED_EPS),
                ]
            })
            .collect();
        let single: Vec<[f32; 1]> = plain.into_par_iter().map(|l| [l]).collect();
        let pixels = photo.noise();
        // A small photo is averaged over fewer pixels, which leaves more noise.
        let left = pixels * NOISE_BLOCK as f32 / block as f32;
        let noise = ((left - CLEAN) / (NOISY - CLEAN)).clamp(0.0, MOST_NOISE);
        let smoothing = grid_radius(lightness_smoothing(noise), width, height);
        Self {
            block,
            clean: 1.0 - smoothstep(CLEAN, NOISY, pixels),
            lightness: plane(false),
            noise,
            width,
            height,
            guide,
            smooth_lightness: box_direct(&single, width, height, smoothing)
                .into_par_iter()
                .map(|[l]| l)
                .collect(),
            colors: Kept::default(),
            radius,
        }
    }

    fn colors(&self, photo: GridPhoto) -> &[RangeColor] {
        self.colors.get(|| {
            let (width, height) = (self.width, self.height);
            let lab = photo.averages(true, linear_to_oklab);
            let lightness: Vec<[f32; 1]> = lab.par_iter().map(|c| [c[0]]).collect();
            let lightness = box_direct(
                &lightness,
                width,
                height,
                grid_radius(lightness_smoothing(self.noise), width, height),
            );
            let mut chroma: Vec<[f32; 2]> = lab.into_par_iter().map(|c| [c[1], c[2]]).collect();
            let share = COLOR_SMOOTHING * (1.0 + NOISE_SMOOTHING * self.noise);
            let radius = grid_radius(share, width, height);
            for _ in 0..2 {
                chroma = box_direct(&chroma, width, height, radius);
            }
            lightness
                .into_par_iter()
                .zip(chroma)
                .map(|([l], [a, b])| RangeColor::texel([l, a, b]))
                .collect()
        })
    }

    /// The guided filter's `[slope, offset]` on lightness at every texel. A
    /// slider step waits for this, so it runs in bands that stay in the cache.
    fn model(&self, weight: impl Fn(usize) -> f32 + Sync) -> Vec<[f32; 2]> {
        let (width, height, radius) = (self.width, self.height, self.radius);
        let around =
            |rows: Range<usize>| rows.start.saturating_sub(radius)..(rows.end + radius).min(height);
        let mut model = vec![[0.0f32; 2]; width * height];
        model
            .par_chunks_mut(width * BAND)
            .enumerate()
            .for_each(|(band, out)| {
                let first = band * BAND;
                let fitted = around(first..first + out.len() / width);
                let read = around(fitted.clone());
                let mut plain = vec![0.0f32; width];
                let mut guided = vec![0.0f32; width];
                let mut weights = [0, 1].map(|_| vec![0.0f32; width * read.len()]);
                for (i, y) in read.clone().enumerate() {
                    for (x, (p, product)) in plain.iter_mut().zip(&mut guided).enumerate() {
                        *p = weight(y * width + x);
                        *product = *p * self.guide[y * width + x][0];
                    }
                    let row = i * width..(i + 1) * width;
                    box_row(&plain, &mut weights[0][row.clone()], radius);
                    box_row(&guided, &mut weights[1][row], radius);
                }
                let mut lines = [0, 1].map(|_| vec![0.0f32; width * fitted.len()]);
                for (i, y) in fitted.clone().enumerate() {
                    let window = around(y..y + 1);
                    let window = window.start - read.start..window.end - read.start;
                    mean_of_rows(&weights[0], window.clone(), &mut plain);
                    mean_of_rows(&weights[1], window, &mut guided);
                    let guide = &self.guide[y * width..][..width];
                    for ((p, product), &[_, mean, inverse]) in
                        plain.iter_mut().zip(&mut guided).zip(guide)
                    {
                        let slope = (*product - mean * *p) * inverse;
                        (*p, *product) = (slope, *p - slope * mean);
                    }
                    let row = i * width..(i + 1) * width;
                    box_row(&plain, &mut lines[0][row.clone()], radius);
                    box_row(&guided, &mut lines[1][row], radius);
                }
                for (i, row) in out.chunks_mut(width).enumerate() {
                    let window = around(first + i..first + i + 1);
                    let window = window.start - fitted.start..window.end - fitted.start;
                    mean_of_rows(&lines[0], window.clone(), &mut plain);
                    mean_of_rows(&lines[1], window, &mut guided);
                    for ((value, &slope), &offset) in row.iter_mut().zip(&plain).zip(&guided) {
                        *value = [slope, offset];
                    }
                }
            });
        model
    }
}

/// The mean over `2 * radius + 1` values around each one, fewer at the ends.
fn box_row(row: &[f32], out: &mut [f32], radius: usize) {
    let width = row.len();
    let ends = radius.min(width);
    for x in (0..ends).chain(ends.max(width - ends)..width) {
        let window = &row[x.saturating_sub(radius)..(x + radius + 1).min(width)];
        out[x] = window.iter().sum::<f32>() / window.len() as f32;
    }
    let side = 2 * radius + 1;
    if width < side {
        return;
    }
    let middle = &mut out[radius..width - radius];
    middle.fill(0.0);
    for shift in 0..side {
        for (sum, value) in middle.iter_mut().zip(&row[shift..]) {
            *sum += value;
        }
    }
    middle.iter_mut().for_each(|sum| *sum /= side as f32);
}

fn mean_of_rows(plane: &[f32], rows: Range<usize>, out: &mut [f32]) {
    let width = out.len();
    let count = rows.len() as f32;
    out.fill(0.0);
    for y in rows {
        for (sum, value) in out.iter_mut().zip(&plane[y * width..]) {
            *sum += value;
        }
    }
    out.iter_mut().for_each(|sum| *sum /= count);
}

/// The photo's noise: how much lightness varies inside a square (standard
/// deviation) where the photo itself is smooth, at the lower quartile of
/// squares spread over the photo that are neither black nor clipped.
fn pixel_noise(source: &MaskSource, linear: &[f32; 256], block: u32) -> f32 {
    let block = block.max(NOISE_BLOCK);
    let (source_w, source_h) = source.dimensions();
    let (columns, rows) = (source_w / block, source_h / block);
    if columns == 0 || rows == 0 {
        return 0.0;
    }
    let step = (columns.min(rows) / 200).max(1);
    let count = (block * block) as f32;
    let mut spread: Vec<f32> = (0..rows / step * (columns / step))
        .into_par_iter()
        .filter_map(|i| {
            let (left, top) = (
                i % (columns / step) * step * block,
                i / (columns / step) * step * block,
            );
            let (mut sum, mut squares) = (0.0f32, 0.0f32);
            for y in top..top + block {
                for x in left..left + block {
                    let l = lightness(source.rgb8(x, y).map(|c| linear[c as usize]));
                    sum += l;
                    squares += l * l;
                }
            }
            let mean = sum / count;
            (0.05..0.95)
                .contains(&mean)
                .then(|| (squares / count - mean * mean).max(0.0).sqrt())
        })
        .collect();
    if spread.is_empty() {
        return 0.0;
    }
    let quartile = spread.len() / 4;
    *spread.select_nth_unstable_by(quartile, f32::total_cmp).1
}

/// Maps the mean linear colour of every block of the source through `map`.
fn averages<T: Send + Clone + Default>(
    source: &MaskSource,
    linear: &[f32; 256],
    block: u32,
    map: impl Fn([f32; 3]) -> T + Sync,
) -> Vec<T> {
    let (source_w, source_h) = source.dimensions();
    let width = source_w.div_ceil(block) as usize;
    let mut out = vec![T::default(); width * source_h.div_ceil(block) as usize];
    out.par_chunks_mut(width).enumerate().for_each(|(by, row)| {
        let top = by as u32 * block;
        for (bx, value) in row.iter_mut().enumerate() {
            let left = bx as u32 * block;
            let mut sum = [0.0f32; 3];
            let mut count = 0.0;
            for y in top..(top + block).min(source_h) {
                for x in left..(left + block).min(source_w) {
                    for (total, c) in sum.iter_mut().zip(source.rgb8(x, y)) {
                        *total += linear[c as usize];
                    }
                    count += 1.0;
                }
            }
            *value = map(sum.map(|total| total / count));
        }
    });
    out
}

fn transform(
    frame: RefineFrame,
    size: (u32, u32),
    scale: f32,
    offset: (f32, f32),
) -> TransformParams {
    TransformParams {
        rotation: frame.rotation,
        flip_horizontal: frame.flip_horizontal,
        flip_vertical: frame.flip_vertical,
        orientation_steps: frame.orientation,
        width: size.0,
        height: size.1,
        scale,
        crop_offset: offset,
    }
}

/// The frame stored with the mask, for callers without the photo's own.
fn stored_frame(params: &Value) -> RefineFrame {
    let flag = |key: &str| params[key].as_bool().unwrap_or(false);
    RefineFrame {
        rotation: params["rotation"].as_f64().unwrap_or(0.0) as f32,
        flip_horizontal: flag("flipHorizontal"),
        flip_vertical: flag("flipVertical"),
        orientation: params["orientationSteps"].as_u64().unwrap_or(0) as u8,
        exposure: 0.0,
    }
}

#[allow(clippy::too_many_arguments)]
pub fn generate_range_bitmap(
    mask_type: &str,
    params: &Value,
    width: u32,
    height: u32,
    scale: f32,
    crop_offset: (f32, f32),
    source: Option<&MaskSource>,
    frame: Option<RefineFrame>,
) -> Option<GrayImage> {
    let range = parse(mask_type, params)?;
    let source = source?;
    // Selected in the photo before its geometry, then moved with it.
    let unwarped = source.unwarped();
    let warp = unwarped.filter(|unwarped| unwarped.moves());
    let source = unwarped.map_or(source, Unwarped::photo);
    let (source_w, source_h) = source.dimensions();
    let mut mask = GrayImage::new(width, height);
    if width == 0 || height == 0 || source_w == 0 || source_h == 0 {
        return Some(mask);
    }
    let linear: [f32; 256] = std::array::from_fn(|v| srgb_to_linear(v as u8));
    let frame = frame.unwrap_or_else(|| stored_frame(params));
    let cache = source.range_cache();
    let photo = GridPhoto {
        source,
        lens: unwarped.and_then(Unwarped::lens).map(|(plain, lens)| {
            let blocks = &plain.range_cache().plain;
            (blocks.get(|| PlainBlocks::new(plain, &linear)), lens)
        }),
        linear: &linear,
    };
    let grid = cache.grid.get(|| RangeGrid::new(photo));

    let selection = match range {
        RangeV2::Luminance(limits) => Selection::Luminance(limits),
        RangeV2::Color { samples, reach } => {
            let whole = transform(frame, (source_w, source_h), 1.0, (0.0, 0.0));
            let to_source = output_to_source(&whole, source_w, source_h);
            let samples: Vec<RangeColor> = samples
                .iter()
                .filter_map(|sample| match *sample {
                    SampleColor::Rgb(rgb) => Some(rgb),
                    SampleColor::At(x, y) => {
                        let units = source.units();
                        let mut place = to_source(x * units, y * units);
                        if let Some(warp) = warp {
                            place = warp.place(place)?;
                        }
                        let (x, y) = place;
                        (x >= 0.0 && y >= 0.0 && x < source_w as f32 && y < source_h as f32)
                            .then(|| area_mean(source, x as i32, y as i32))
                    }
                })
                .map(|rgb| RangeColor::sample(sample_lab(rgb)))
                .collect();
            if samples.is_empty() {
                return Some(mask);
            }
            Selection::Color(samples, reach)
        }
    };
    let model = cache.model(selection, |selection| {
        Arc::new(match selection {
            Selection::Luminance(limits) => {
                grid.model(|i| classify_lightness(*limits, grid.smooth_lightness[i]))
            }
            Selection::Color(samples, reach) => {
                let colors = grid.colors(photo);
                grid.model(|i| classify_color(samples, *reach, &colors[i]))
            }
        })
    });

    let to_source = scale / source.units();
    let block = grid.block as f32;
    // How much of the guide is read from the photo itself: none where the mask
    // is no finer than the grid, all from twice as fine.
    let detail = (to_source * block - 1.0).clamp(0.0, 1.0) * grid.clean;
    let place = transform(frame, (width, height), to_source, crop_offset);
    let map = output_to_source(&place, source_w, source_h);
    let (fine, coarse) = (&grid.lightness, block * COARSE as f32);
    let (max_x, max_y) = (source_w - 1, source_h - 1);
    // A lens correction may reach just over the photo's edge.
    let slack = if warp.is_some() { 2.0 } else { 0.0 };
    mask.par_chunks_mut(width as usize)
        .enumerate()
        .for_each(|(y, row)| {
            // Rows are straight lines in the source.
            let first = map(0.5, y as f32 + 0.5);
            let last = map(width as f32 - 0.5, y as f32 + 0.5);
            let steps = (width - 1).max(1) as f32;
            let (dx, dy) = ((last.0 - first.0) / steps, (last.1 - first.1) / steps);
            let straight = |x: usize| (first.0 + x as f32 * dx, first.1 + x as f32 * dy);
            let bent: Option<Vec<_>> = warp.map(|warp| {
                (0..=width as usize / WARP_STEP + 1)
                    .map(|i| warp.place(straight(i * WARP_STEP)))
                    .collect()
            });
            for (x, value) in row.iter_mut().enumerate() {
                let place = match &bent {
                    None => Some(straight(x)),
                    Some(bent) => {
                        let t = (x % WARP_STEP) as f32 / WARP_STEP as f32;
                        let ends = bent[x / WARP_STEP].zip(bent[x / WARP_STEP + 1]);
                        ends.map(|(a, b)| (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t))
                    }
                };
                let Some((sx, sy)) = place else {
                    continue;
                };
                if !(-slack..source_w as f32 + slack).contains(&sx)
                    || !(-slack..source_h as f32 + slack).contains(&sy)
                {
                    continue;
                }
                let mut slope = 0.0;
                let mut offset = 0.0;
                for (i, w) in texels_around((sx, sy), coarse, (grid.width, grid.height)) {
                    slope += model[i][0] * w;
                    offset += model[i][1] * w;
                }
                let mut guide = 0.0;
                // Inside and outside the selection there is no edge to draw.
                if slope.abs() > FLAT {
                    for (i, w) in texels_around((sx, sy), block, (fine.width, fine.height)) {
                        guide += fine.values[i] * w;
                    }
                }
                if detail > 0.0 && slope.abs() > 0.05 {
                    let fx = (sx - 0.5).clamp(0.0, max_x as f32);
                    let fy = (sy - 0.5).clamp(0.0, max_y as f32);
                    let (x0, y0) = (fx as u32, fy as u32);
                    let (x1, y1) = ((x0 + 1).min(max_x), (y0 + 1).min(max_y));
                    let (tx, ty) = (fx - x0 as f32, fy - y0 as f32);
                    let texel = |x, y| source.rgb8(x, y).map(|c| linear[c as usize]);
                    let corners = [texel(x0, y0), texel(x1, y0), texel(x0, y1), texel(x1, y1)];
                    let rgb = std::array::from_fn(|k| {
                        let top = corners[0][k] + (corners[1][k] - corners[0][k]) * tx;
                        let bottom = corners[2][k] + (corners[3][k] - corners[2][k]) * tx;
                        top + (bottom - top) * ty
                    });
                    guide += (lightness(rgb) - guide) * detail;
                }
                *value = ((slope * guide + offset).clamp(0.0, 1.0) * 255.0).round() as u8;
            }
        });
    Some(mask)
}

#[cfg(test)]
#[path = "rapidroom_range_tests.rs"]
mod tests;
