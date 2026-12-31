//! Renders through a camera profile, following the order of the DNG specification: camera RGB
//! to ProPhoto, hue/saturation table, exposure, look table, tone curve.
//!
//! The renderer's scene-linear working colour already has our own colour matrix and white
//! balance in it. Both are taken out again, so the profile starts from the camera's own
//! channels. The result is baked into one 3D table, which is what the picture is rendered with.

use glam::{DMat3, DVec3, Mat3, Vec3};
use rayon::prelude::*;
use std::sync::LazyLock;

use super::model::*;
use crate::adjustments::lut_processing::Lut;
use crate::decode::white_balance::{WhiteBalance, adaptation_log_gains, rgb_to_lms};
use crate::library::preset_converter::evaluate_rapidraw_curve;
use crate::render::color_space::{
    PRO_PHOTO_RGB, TransferCurve, WHITE_D50, WORKING, chromatic_adaptation, chromaticity_to_xyz,
};

/// The curve for profiles that have none, as sRGB-encoded output at even steps of sRGB-encoded
/// input.
///
/// It is RapidRoom's own measurement and not taken from any profile or library. A neutral
/// linear ramp from 0 to 1, in a DNG made for this purpose without a tone curve of its own, was
/// exported from Lightroom Classic with every slider at 0. These steps and a black of 0.0017
/// are the least-squares fit to that JPEG: 0.05 of an 8-bit step off on average, 0.19 at most.
///
/// The black is left out. Exports of other photos fit best with about 0.002 on a bright photo
/// and next to nothing on a night photo, cut before exposure. So Lightroom seems to choose it
/// per photo, and a fixed value turns the shadows of a night photo black.
const DEFAULT_CURVE: [f64; 21] = [
    0.0, 0.0373, 0.0833, 0.1474, 0.2241, 0.3052, 0.3885, 0.4747, 0.5605, 0.6367, 0.7031, 0.7604,
    0.8093, 0.8509, 0.8864, 0.9165, 0.9417, 0.9624, 0.9788, 0.9914, 1.0,
];

/// Steps per axis of the baked table.
pub const TABLE_SIZE: u32 = 65;
/// Scene-linear value at the end of the table's axes: 3 EV above the raw's white.
const TABLE_MAX: f32 = 8.0;
/// Below this the axes are nearly linear, above it logarithmic.
const TABLE_KNEE: f32 = 1.0 / 512.0;

/// Position of a scene-linear value on the table's axes, 0 to 1.
pub fn table_position(linear: f32) -> f32 {
    (linear.max(0.0) / TABLE_KNEE).ln_1p() / (TABLE_MAX / TABLE_KNEE).ln_1p()
}

pub fn shader_constants() -> String {
    format!(
        "const PROFILE_TABLE_KNEE: f32 = {TABLE_KNEE:?};\nconst PROFILE_TABLE_RANGE: f32 = {:?};\n",
        (TABLE_MAX / TABLE_KNEE).ln_1p()
    )
}

fn table_value(position: f32) -> f32 {
    (position * (TABLE_MAX / TABLE_KNEE).ln_1p()).exp_m1() * TABLE_KNEE
}

/// How one raw file was developed.
#[derive(Clone, Copy, Debug)]
pub struct RawLight {
    /// Camera RGB before white balance to working RGB at the as-shot white balance.
    pub camera_to_working: [[f32; 3]; 3],
    pub as_shot: WhiteBalance,
    /// The white balance of the edit. The profile follows it: its two calibrations are mixed for
    /// this temperature, as Lightroom does.
    pub chosen: WhiteBalance,
}

/// A tone curve sampled at even steps of the square root of its input.
struct Tone(Vec<f32>);

const TONE_STEPS: usize = 4096;

impl Tone {
    fn new(curve: impl Fn(f64) -> f64) -> Self {
        Self(
            (0..=TONE_STEPS)
                .map(|i| curve((i as f64 / TONE_STEPS as f64).powi(2)) as f32)
                .collect(),
        )
    }

    fn from_points(points: &[[f32; 2]]) -> Self {
        let points: Vec<_> = points
            .iter()
            .map(|p| (f64::from(p[0]) * 255.0, f64::from(p[1]) * 255.0))
            .collect();
        Self::new(|x| {
            // The curve is searched from its start and needs two points on each side only.
            let next = points.partition_point(|p| p.0 < x * 255.0);
            let near = &points[next.saturating_sub(2)..(next + 2).min(points.len())];
            (evaluate_rapidraw_curve(near, x * 255.0) / 255.0).clamp(0.0, 1.0)
        })
    }

    fn default_curve() -> &'static Self {
        static CURVE: LazyLock<Tone> = LazyLock::new(|| {
            let last = (DEFAULT_CURVE.len() - 1) as f64;
            let points: Vec<_> = DEFAULT_CURVE
                .iter()
                .enumerate()
                .map(|(i, y)| (i as f64 / last * 255.0, y * 255.0))
                .collect();
            Tone::new(|x| {
                let encoded = f64::from(TransferCurve::SRGB.encode(x as f32));
                let y = evaluate_rapidraw_curve(&points, encoded * 255.0) / 255.0;
                f64::from(TransferCurve::SRGB.decode(y as f32))
            })
        });
        &CURVE
    }

    fn at(&self, x: f32) -> f32 {
        let position = x.clamp(0.0, 1.0).sqrt() * TONE_STEPS as f32;
        let i = (position as usize).min(TONE_STEPS - 1);
        self.0[i] + (self.0[i + 1] - self.0[i]) * (position - i as f32)
    }

    /// The largest and smallest channel go through the curve and the middle one keeps its place
    /// between them, so the hue stays.
    fn apply(&self, rgb: Vec3) -> Vec3 {
        let rgb = rgb.clamp(Vec3::ZERO, Vec3::ONE);
        let (low, high) = (rgb.min_element(), rgb.max_element());
        let (to_low, to_high) = (self.at(low), self.at(high));
        if high <= low {
            return Vec3::splat(to_high);
        }
        Vec3::splat(to_low) + (rgb - low) * ((to_high - to_low) / (high - low))
    }
}

/// Hue in sixths of a turn, saturation, value.
fn rgb_to_hsv(rgb: Vec3) -> [f32; 3] {
    let value = rgb.max_element();
    let chroma = value - rgb.min_element();
    if chroma <= 0.0 {
        return [0.0, 0.0, value];
    }
    let hue = if value == rgb.x {
        (rgb.y - rgb.z) / chroma
    } else if value == rgb.y {
        2.0 + (rgb.z - rgb.x) / chroma
    } else {
        4.0 + (rgb.x - rgb.y) / chroma
    };
    [hue.rem_euclid(6.0), chroma / value, value]
}

fn hsv_to_rgb([hue, saturation, value]: [f32; 3]) -> Vec3 {
    let channel = |n: f32| {
        let k = (n + hue).rem_euclid(6.0);
        value - value * saturation * k.min(4.0 - k).clamp(0.0, 1.0)
    };
    Vec3::new(channel(5.0), channel(3.0), channel(1.0))
}

impl HsvTable {
    /// Shifts hue and scales saturation and value of a linear colour. The data runs over value,
    /// then hue, then saturation, saturation fastest.
    fn apply(&self, rgb: Vec3, encoding: TableEncoding) -> Vec3 {
        let [hue, saturation, value] = rgb_to_hsv(rgb.max(Vec3::ZERO));
        let (hues, saturations, values) = (
            self.hue_div as usize,
            self.sat_div as usize,
            self.val_div as usize,
        );
        // With one value step there is no value axis to encode.
        let encoded = encoding == TableEncoding::Srgb && values > 1;
        let lookup = if encoded {
            TransferCurve::SRGB.encode(value.min(1.0))
        } else {
            value.min(1.0)
        };

        let split = |position: f32, last_cell: usize| {
            let i = (position as usize).min(last_cell);
            (i, position - i as f32)
        };
        let (h, fh) = split(hue / 6.0 * hues as f32, hues - 1);
        let (s, fs) = split(saturation * (saturations - 1) as f32, saturations - 2);
        let (v, fv) = split(lookup * (values - 1) as f32, values.saturating_sub(2));

        let mut change = Vec3::ZERO;
        for (v, wv) in [(v, 1.0 - fv), (v + 1, fv)] {
            if wv == 0.0 {
                continue;
            }
            for (h, wh) in [(h, 1.0 - fh), ((h + 1) % hues, fh)] {
                let row = (v * hues + h) * saturations + s;
                change += wv
                    * wh
                    * (Vec3::from(self.data[row]) * (1.0 - fs)
                        + Vec3::from(self.data[row + 1]) * fs);
            }
        }

        let hue = hue + change.x / 60.0;
        let saturation = (saturation * change.y).clamp(0.0, 1.0);
        let value = if encoded {
            TransferCurve::SRGB.decode((lookup * change.z).clamp(0.0, 1.0))
        } else {
            (value * change.z).max(0.0)
        };
        hsv_to_rgb([hue, saturation, value])
    }

    /// This table at weight `weight`, `other` for the rest. Tables of different sizes do not mix.
    fn mixed(&self, other: &Self, weight: f32) -> Self {
        let mut mixed = self.clone();
        if self.data.len() == other.data.len() {
            for (a, b) in mixed.data.iter_mut().zip(&other.data) {
                *a = (Vec3::from(*a) * weight + Vec3::from(*b) * (1.0 - weight)).to_array();
            }
        }
        mixed
    }
}

fn double(matrix: &super::model::Mat3) -> DMat3 {
    DMat3::from_cols_array(&std::array::from_fn(|i| f64::from(matrix[(i % 3, i / 3)])))
}

fn mix(first: DMat3, second: DMat3, weight: f64) -> DMat3 {
    first * weight + second * (1.0 - weight)
}

impl DcpProfile {
    /// Share of the first calibration at a temperature, linear in reciprocal temperature.
    fn first_weight(&self, temperature: f64) -> f64 {
        let second = self
            .calibration_illuminant_2
            .and_then(|light| light.correlated_temp());
        match (self.calibration_illuminant_1.correlated_temp(), second) {
            (Some(first), Some(second)) if first != second => {
                ((1.0 / temperature - 1.0 / second) / (1.0 / first - 1.0 / second)).clamp(0.0, 1.0)
            }
            _ => 1.0,
        }
    }

    fn color_matrix(&self, temperature: f64) -> DMat3 {
        let first = double(&self.color_matrix_1);
        self.color_matrix_2.as_ref().map_or(first, |second| {
            mix(first, double(second), self.first_weight(temperature))
        })
    }

    fn forward_matrix(&self, temperature: f64) -> Option<DMat3> {
        match (&self.forward_matrix_1, &self.forward_matrix_2) {
            (Some(first), Some(second)) => Some(mix(
                double(first),
                double(second),
                self.first_weight(temperature),
            )),
            (Some(only), None) | (None, Some(only)) => Some(double(only)),
            (None, None) => None,
        }
    }

    /// Whether a photo can be rendered through its matrices at all.
    pub fn is_usable(&self) -> bool {
        let light = RawLight {
            camera_to_working: Mat3::IDENTITY.to_cols_array_2d(),
            as_shot: WhiteBalance::reference(),
            chosen: WhiteBalance::reference(),
        };
        ProfileRenderer::new(self, &light, 0.0).is_some()
    }

    /// Whether one of its tables takes the colour out of everything that is not grey already.
    /// Not every entry is exactly 0 in Adobe's own black-and-white profiles.
    pub fn is_black_and_white(&self) -> bool {
        const LEFTOVER: f32 = 0.01;
        let maps = self.hue_sat_map.as_ref().map(|maps| &maps.map_1);
        maps.into_iter().chain(&self.look_table).any(|table| {
            let greys = table.sat_div as usize;
            let mut colours = table
                .data
                .iter()
                .enumerate()
                .filter(|(i, _)| i % greys != 0);
            greys > 1 && colours.all(|(_, change)| change[1] < LEFTOVER)
        })
    }

    /// The camera's response to a neutral surface in this light. Warm light with a strong magenta
    /// tint would leave nothing for blue, so a channel keeps a share of what it has without tint,
    /// as in our own white balance.
    fn neutral(&self, light: WhiteBalance) -> DVec3 {
        const MIN_SHARE_WITHOUT_TINT: f64 = 0.25;
        let matrix = self.color_matrix(light.temperature);
        let response = |light: WhiteBalance| matrix * chromaticity_to_xyz(light.to_xy().into());
        let untinted = WhiteBalance { tint: 0.0, ..light };
        response(light).max(response(untinted) * MIN_SHARE_WITHOUT_TINT)
    }

    /// The white balance at which a surface comes out grey through this profile. `sample` is its
    /// working colour at the as-shot white balance.
    pub fn white_balance_for(&self, light: &RawLight, sample: [f32; 3]) -> Option<WhiteBalance> {
        let working_to_camera = Mat3::from_cols_array_2d(&light.camera_to_working)
            .transpose()
            .as_dmat3()
            .inverse();
        let response = working_to_camera * Vec3::from(sample).as_dvec3()
            / (working_to_camera * DVec3::ONE)
            * self.neutral(light.as_shot);
        // The matrix depends on the temperature that is looked for, so it takes a few rounds.
        let mut found = light.as_shot;
        for _ in 0..32 {
            let xyz = self.color_matrix(found.temperature).inverse() * response;
            if !xyz.is_finite() || xyz.min_element() <= 0.0 {
                return None;
            }
            let sum = xyz.element_sum();
            let next = WhiteBalance::from_xy(xyz.x / sum, xyz.y / sum).clamped();
            let settled = (next.temperature - found.temperature).abs() < 0.1;
            found = next;
            if settled {
                break;
            }
        }
        Some(found)
    }
}

/// One profile in the light of one photo.
pub struct ProfileRenderer<'a> {
    profile: &'a DcpProfile,
    working_to_pro_photo: Mat3,
    pro_photo_to_working: Mat3,
    hue_sat_map: Option<HsvTable>,
    gain: f32,
    tone: Option<Tone>,
}

impl<'a> ProfileRenderer<'a> {
    /// `exposure` is what the camera needs on top of the working colour, in EV; the profile's own
    /// offset is added to it. `None` when the matrices cannot be used.
    pub fn new(profile: &'a DcpProfile, light: &RawLight, exposure: f32) -> Option<Self> {
        let usable = |v: DVec3| v.is_finite() && v.min_element() > 0.0;
        let invert =
            |m: DMat3| (m.is_finite() && m.determinant().abs() > 1e-9).then(|| m.inverse());

        let camera_to_working = Mat3::from_cols_array_2d(&light.camera_to_working)
            .transpose()
            .as_dmat3();
        let working_to_camera = invert(camera_to_working)?;
        // The raw's own neutral. Its largest channel is 1: that is where the raw clips.
        let as_shot_neutral = working_to_camera * DVec3::ONE;
        if !usable(as_shot_neutral) {
            return None;
        }
        let working_to_camera = working_to_camera
            * DMat3::from_diagonal(DVec3::splat(as_shot_neutral.max_element().recip()));

        let to_lms = rgb_to_lms().as_dmat3();
        let gains = DVec3::from_array(
            adaptation_log_gains(light.as_shot, light.chosen).map(|gain| f64::from(gain).exp()),
        );
        // The shader's white balance keeps the luminance of white.
        let white = to_lms.inverse() * (gains * (to_lms * DVec3::ONE));
        let undo_white_balance = to_lms.inverse()
            * DMat3::from_diagonal(gains.recip())
            * to_lms
            * WORKING.luma().dot(white);

        // The profile's matrix can disagree with ours about the as-shot light. Only the step from
        // there to the chosen light is taken from it, so greys stay grey at the as-shot setting.
        let step = profile.neutral(light.chosen) / profile.neutral(light.as_shot);
        let neutral = as_shot_neutral * step;
        if !usable(neutral) {
            return None;
        }
        let neutral = neutral / neutral.max_element();

        let temperature = light.chosen.temperature;
        let d50 = chromaticity_to_xyz(WHITE_D50);
        let camera_to_d50 = match profile.forward_matrix(temperature) {
            Some(forward) => forward * DMat3::from_diagonal(neutral.recip()),
            None => {
                let to_xyz = invert(profile.color_matrix(temperature))?;
                let white = to_xyz * neutral;
                if !usable(white) {
                    return None;
                }
                // This brings the neutral to D50 at a luminance of 1, like a forward matrix.
                chromatic_adaptation(white, d50) * to_xyz
            }
        };
        let working_to_pro_photo = PRO_PHOTO_RGB.to_xyz().inverse()
            * camera_to_d50
            * working_to_camera
            * undo_white_balance;
        if !working_to_pro_photo.is_finite() {
            return None;
        }

        let weight = profile.first_weight(temperature) as f32;
        let hue_sat_map = profile.hue_sat_map.as_ref().map(|maps| match &maps.map_2 {
            Some(second) => maps.map_1.mixed(second, weight),
            None => maps.map_1.clone(),
        });
        let gain = (exposure + profile.baseline_exposure_offset.unwrap_or(0.0)).exp2();
        gain.is_finite().then(|| Self {
            profile,
            working_to_pro_photo: working_to_pro_photo.as_mat3(),
            pro_photo_to_working: PRO_PHOTO_RGB.to(WORKING).as_mat3(),
            hue_sat_map,
            gain,
            tone: profile
                .tone_curve
                .as_ref()
                .map(|curve| Tone::from_points(&curve.points)),
        })
    }

    /// Scene-linear working RGB, white-balanced, to sRGB-encoded working RGB from 0 to 1.
    pub fn apply(&self, working: [f32; 3]) -> [f32; 3] {
        let mut rgb = (self.working_to_pro_photo * Vec3::from(working)).max(Vec3::ZERO);
        // The working colour already holds the user's exposure, which Lightroom adds after this
        // table. That only matters for tables that depend on the brightness.
        if let Some(table) = &self.hue_sat_map {
            rgb = table.apply(rgb, self.profile.hue_sat_map_encoding);
        }
        rgb *= self.gain;
        if let Some(table) = &self.profile.look_table {
            rgb = table.apply(rgb, self.profile.look_table_encoding);
        }
        let tone = match &self.tone {
            Some(tone) => tone,
            None => Tone::default_curve(),
        };
        rgb = tone.apply(rgb);
        (self.pro_photo_to_working * rgb)
            .clamp(Vec3::ZERO, Vec3::ONE)
            .to_array()
            .map(|c| TransferCurve::SRGB.encode(c))
    }

    /// `apply` as a table with `table_position` on its axes.
    pub fn bake(&self, size: u32) -> Lut {
        let axis: Vec<f32> = (0..size)
            .map(|i| table_value(i as f32 / (size - 1) as f32))
            .collect();
        let row = size as usize;
        let mut data = vec![0.0; row.pow(3) * 3];
        data.par_chunks_mut(row * row * 3)
            .zip(&axis)
            .for_each(|(plane, &b)| {
                for (i, out) in plane.as_chunks_mut::<3>().0.iter_mut().enumerate() {
                    *out = self.apply([axis[i % row], axis[i / row], b]);
                }
            });
        Lut {
            size,
            data,
            domain_min: [0.0; 3],
            domain_max: [1.0; 3],
        }
    }
}
