//! Match Look: gives a photo a similar light and colour as another picture, in ordinary values.
//!
//! The main tone curve takes over the brightness, small red, green and blue curves that leave the
//! brightness alone take over the colour of the light, Saturation the strength of the colours.
//! The curves are the last step of the renderer, so they can be worked out on the finished picture.

use crate::render::color_space::{srgb_decode, srgb_encode};
use glam::{Mat3, Vec3};
use rayon::prelude::*;
use serde_json::{Value, json};

/// Long edge of the two pictures that are compared.
pub const PICTURE_SIZE: u32 = 300;
/// Where the curves get their points, 0 to 255.
const KNOTS: [f32; 9] = [0.0, 16.0, 40.0, 72.0, 112.0, 156.0, 200.0, 232.0, 255.0];
const TONE_STRENGTH: f32 = 0.7;
/// The furthest the tone curve and the colour curves move a level.
const TONE_LIMIT: f32 = 70.0;
const COLOR_LIMIT: f32 = 30.0;
/// How steep the tone curve may be: flatter loses detail, steeper shows noise and banding.
const SLOPES: (f32, f32) = (0.7, 2.2);
const LUMA: Vec3 = Vec3::new(0.2126, 0.7152, 0.0722);
/// Light to dark skin. The colour curves get weaker until none of them turns green.
const SKIN: [[f32; 3]; 5] = [
    [245.0, 215.0, 195.0],
    [224.0, 172.0, 140.0],
    [198.0, 134.0, 102.0],
    [141.0, 85.0, 60.0],
    [90.0, 56.0, 42.0],
];

type Points = [(f32, f32); KNOTS.len()];

#[derive(Debug, Clone, PartialEq)]
pub struct Look {
    pub luma: Points,
    pub rgb: [Points; 3],
    pub saturation: f32,
}

const STRAIGHT: Points = {
    let mut points = [(0.0, 0.0); KNOTS.len()];
    let mut i = 0;
    while i < KNOTS.len() {
        points[i] = (KNOTS[i], KNOTS[i]);
        i += 1;
    }
    points
};

fn to_lms() -> Mat3 {
    Mat3::from_cols_array(&[
        0.412_221_47,
        0.211_903_5,
        0.088_302_46,
        0.536_332_55,
        0.680_699_5,
        0.281_718_85,
        0.051_445_995,
        0.107_396_96,
        0.629_978_7,
    ])
}

fn to_lab() -> Mat3 {
    Mat3::from_cols_array(&[
        0.210_454_26,
        1.977_998_5,
        0.025_904_037,
        0.793_617_8,
        -2.428_592_2,
        0.782_771_77,
        -0.004_072_047,
        0.450_593_7,
        -0.808_675_77,
    ])
}

/// OKLab of an encoded sRGB colour.
fn lab(srgb: Vec3) -> Vec3 {
    to_lab() * (to_lms() * srgb.map(srgb_decode)).map(f32::cbrt)
}

fn from_lab(lab: Vec3) -> Vec3 {
    let lms = to_lab().inverse() * lab;
    (to_lms().inverse() * (lms * lms * lms)).map(|c| srgb_encode(c.clamp(0.0, 1.0)))
}

/// Brightness as it is shown, 0 to 255.
fn level(srgb: Vec3) -> f32 {
    srgb_encode(srgb.map(srgb_decode).dot(LUMA).clamp(0.0, 1.0)) * 255.0
}

fn chroma(srgb: Vec3) -> f32 {
    let lab = lab(srgb);
    lab.y.hypot(lab.z)
}

fn smoothstep(from: f32, to: f32, x: f32) -> f32 {
    let t = ((x - from) / (to - from)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn bell(distance: f32, width: f32) -> f32 {
    (-0.5 * (distance / width).powi(2)).exp()
}

/// The ends of every curve stay where they are, so nothing is clipped and black stays black.
fn end_weight(level: f32) -> f32 {
    (level / 40.0).min((255.0 - level) / 40.0).clamp(0.0, 1.0)
}

/// The value of a sorted list at a fraction of its length.
fn quantile(sorted: &[f32], fraction: f32) -> f32 {
    let position = fraction * (sorted.len() - 1) as f32;
    let low = position.floor() as usize;
    let high = (low + 1).min(sorted.len() - 1);
    sorted[low] + (sorted[high] - sorted[low]) * (position - low as f32)
}

fn sorted(mut values: Vec<f32>) -> Vec<f32> {
    values.sort_unstable_by(f32::total_cmp);
    values
}

/// The renderer's point curve (`apply_curve` in shader.wgsl), 0 to 255.
fn curve_at(points: &[(f32, f32)], x: f32) -> f32 {
    let last = points.len() - 1;
    if x <= points[0].0 {
        return points[0].1;
    }
    if x >= points[last].0 {
        return points[last].1;
    }
    let i = points.iter().rposition(|p| p.0 < x).unwrap_or(0);
    let slope = |i: usize| (points[i + 1].1 - points[i].1) / (points[i + 1].0 - points[i].0);
    let tangent = |i: usize| {
        if i == 0 {
            return slope(0);
        }
        if i == last {
            return slope(last - 1);
        }
        let (before, after) = (slope(i - 1), slope(i));
        if before * after <= 0.0 {
            0.0
        } else {
            (before + after) / 2.0
        }
    };
    let (here, mut from, mut to) = (slope(i), tangent(i), tangent(i + 1));
    let length = from.hypot(to);
    if length > 3.0 * here.abs() {
        let scale = 3.0 * here.abs() / length;
        from *= scale;
        to *= scale;
    }
    let width = points[i + 1].0 - points[i].0;
    let t = (x - points[i].0) / width;
    let (t2, t3) = (t * t, t * t * t);
    ((2.0 * t3 - 3.0 * t2 + 1.0) * points[i].1
        + (t3 - 2.0 * t2 + t) * from * width
        + (3.0 * t2 - 2.0 * t3) * points[i + 1].1
        + (t3 - t2) * to * width)
        .clamp(0.0, 255.0)
}

impl Look {
    /// What the renderer makes of a finished colour with these values, close enough to compare.
    fn apply(&self, srgb: Vec3) -> Vec3 {
        let mut shown = srgb;
        if self.saturation != 0.0 {
            let linear = srgb.map(srgb_decode);
            let grey = Vec3::splat(linear.dot(LUMA));
            shown = (grey + (linear - grey) * (1.0 + self.saturation / 100.0))
                .map(|c| srgb_encode(c.clamp(0.0, 1.0)));
        }
        let toned = shown.map(|c| curve_at(&self.luma, c * 255.0));
        Vec3::new(
            curve_at(&self.rgb[0], toned.x),
            curve_at(&self.rgb[1], toned.y),
            curve_at(&self.rgb[2], toned.z),
        ) / 255.0
    }

    fn apply_all(&self, picture: &[Vec3]) -> Vec<Vec3> {
        picture.par_iter().map(|c| self.apply(*c)).collect()
    }

    /// True if the colour curves leave skin red enough and turn its hue only a little.
    fn keeps_skin(&self) -> bool {
        let toned = Look {
            luma: self.luma,
            rgb: [STRAIGHT; 3],
            saturation: 0.0,
        };
        let colored = Look {
            saturation: 0.0,
            ..self.clone()
        };
        SKIN.iter().all(|skin| {
            let skin = Vec3::from_array(*skin) / 255.0;
            let (before, after) = (lab(toned.apply(skin)), lab(colored.apply(skin)));
            let turn = (after.z.atan2(after.y) - before.z.atan2(before.y)).abs();
            after.y >= 0.65 * before.y && turn.to_degrees() <= 18.0
        })
    }

    /// The values as the app stores them.
    fn to_json(&self) -> Value {
        let points = |points: &Points| -> Vec<Value> {
            points
                .iter()
                .map(|(x, y)| json!({ "x": x, "y": y }))
                .collect()
        };
        json!({
            "curves": {
                "luma": points(&self.luma),
                "red": points(&self.rgb[0]),
                "green": points(&self.rgb[1]),
                "blue": points(&self.rgb[2]),
            },
            "saturation": self.saturation,
        })
    }
}

/// A calm, rising curve that brings one distribution of brightness close to another.
fn tone_curve(photo: &[f32], reference: &[f32]) -> Points {
    let shifts: Vec<(f32, f32)> = (0..99)
        .map(|i| {
            let fraction = 0.01 + 0.98 * i as f32 / 98.0;
            let from = quantile(photo, fraction);
            (from, quantile(reference, fraction) - from)
        })
        .collect();
    // The shift at each level is an average over its neighbourhood, a wider one where the photo
    // has few pixels: a curve has no steps then.
    let average = |level: f32, width: f32| {
        let (mut sum, mut weight) = (0.0, 1e-7);
        for (from, shift) in &shifts {
            let near = bell(level - from, width) + 1e-9;
            sum += near * shift;
            weight += near;
        }
        (sum / weight, weight)
    };
    let wanted: Vec<f32> = (0..256)
        .map(|i| {
            let level = i as f32;
            let (near, weight) = average(level, 18.0);
            let (wide, _) = average(level, 60.0);
            let trust = (weight / 3.0).min(1.0);
            let shift = near * trust + wide * (1.0 - trust);
            level
                + TONE_LIMIT
                    * (shift / TONE_LIMIT).tanh()
                    * TONE_STRENGTH
                    * end_weight(level).powf(0.8)
        })
        .collect();
    let mut curve = vec![wanted[0]];
    for i in 1..256 {
        let step = (wanted[i] - wanted[i - 1]).clamp(SLOPES.0, SLOPES.1);
        curve.push(curve[i - 1] + step);
    }
    let over = curve[255].max(255.0) / 255.0;
    let mut out = STRAIGHT;
    for point in &mut out {
        let (mut sum, mut weight) = (0.0, 0.0);
        for offset in -12i32..=12 {
            let near = 0.5 + 0.5 * (std::f32::consts::PI * offset as f32 / 13.0).cos();
            let at = point.0 as i32 + offset;
            // Past an end the curve goes on as its mirror image, turned around the end.
            let value = match at {
                ..0 => 2.0 * curve[0] - curve[-at as usize],
                256.. => 2.0 * curve[255] - curve[(510 - at) as usize],
                _ => curve[at as usize],
            };
            sum += near * value / over;
            weight += near;
        }
        point.1 = (sum / weight).round();
    }
    rising(out)
}

/// Fixed ends, and every point at least two levels above the one before.
fn rising(mut points: Points) -> Points {
    const STEP: f32 = 2.0;
    let last = points.len() - 1;
    points[0].1 = 0.0;
    for i in 1..last {
        let top = 255.0 - STEP * (last - i) as f32;
        points[i].1 = points[i].1.max(points[i - 1].1 + STEP).min(top);
    }
    points[last].1 = 255.0;
    points
}

/// A picture with its very strong colours paled, for the colour of the light: a neon sign or a
/// red coat is a thing in the picture, not its light. Each pixel with its level.
fn light_of(picture: &[Vec3]) -> Vec<(Vec3, f32)> {
    picture
        .par_iter()
        .map(|color| {
            let lab = lab(*color);
            let pale = 1.0 / (1.0 + (lab.y.hypot(lab.z) / 0.10).powi(2));
            let color = from_lab(Vec3::new(lab.x, lab.y * pale, lab.z * pale));
            (color * 255.0, level(color))
        })
        .collect()
}

/// How far red, green and blue are from grey around a level, and the share of pixels there.
fn cast_at(light: &[(Vec3, f32)], knot: f32) -> (Vec3, f32) {
    let (mut sum, mut weight) = (Vec3::ZERO, 1e-6);
    for (color, level) in light {
        let near = bell(level - knot, 28.0);
        sum += (*color - *level) * near;
        weight += near;
    }
    (sum / weight, weight / light.len() as f32)
}

/// Saturation that calms the colours towards those of the reference. It never makes them stronger: a
/// steeper tone curve does that already, and more would deepen the photo's own cast and turn brown
/// things yellow.
fn saturation(photo: &[Vec3], reference: &[Vec3]) -> f32 {
    let strengths = |picture: &[Vec3]| {
        sorted(
            picture
                .par_iter()
                .filter(|color| (20.0..245.0).contains(&level(**color)))
                .map(|color| chroma(*color))
                .collect(),
        )
    };
    let (photo, reference) = (strengths(photo), strengths(reference));
    if photo.len() <= 50 || reference.len() <= 50 {
        return 0.0;
    }
    let middle = |sorted: &[f32]| quantile(sorted, 0.5) + 0.012;
    // A reference with (nearly) no colour may take much more colour away than any other.
    let grey = 1.0 - smoothstep(0.012, 0.035, quantile(&reference, 0.9));
    let change = (middle(&reference) / middle(&photo)).powf(0.4 + 0.4 * grey) - 1.0;
    (change * 100.0).clamp(-10.0 - 70.0 * grey, 0.0).round()
}

/// The values that give `photo` a light and colour like `reference`. Both are finished pictures
/// in encoded sRGB, `photo` without any curves or Saturation of its own.
pub fn match_look(photo: &[Vec3], reference: &[Vec3], with_color: bool) -> Look {
    let levels = |picture: &[Vec3]| sorted(picture.par_iter().map(|c| level(*c)).collect());
    let toned = Look {
        luma: tone_curve(&levels(photo), &levels(reference)),
        rgb: [STRAIGHT; 3],
        saturation: 0.0,
    };
    if !with_color {
        return toned;
    }
    let (ours, theirs) = (light_of(&toned.apply_all(photo)), light_of(reference));
    let mean = |light: &[(Vec3, f32)]| {
        light.iter().map(|(c, l)| *c - *l).sum::<Vec3>() / light.len() as f32
    };
    let overall = mean(&theirs) - mean(&ours);
    let casts = KNOTS.map(|knot| {
        let ((ours, our_share), (theirs, their_share)) =
            (cast_at(&ours, knot), cast_at(&theirs, knot));
        let share = our_share.min(their_share);
        let cast = (theirs - ours) * (share / (share + 0.04));
        cast * 0.65 + overall * 0.35
    });
    let last = KNOTS.len() - 1;
    let casts: [Vec3; KNOTS.len()] = std::array::from_fn(|i| {
        let near = (casts[i.saturating_sub(1)] + casts[i] * 2.0 + casts[(i + 1).min(last)]) / 4.0;
        near - near.dot(LUMA)
    });
    let mut look = toned.clone();
    for strength in (0..=15).rev().map(|i| i as f32 * 0.05) {
        for channel in 0..3 {
            let mut points = STRAIGHT;
            for (point, cast) in points.iter_mut().zip(casts) {
                let cast = cast * strength;
                let size = cast.abs().max_element().max(1e-6);
                let limited = cast[channel] * COLOR_LIMIT * (size / COLOR_LIMIT).tanh() / size;
                point.1 = (point.0 + limited * end_weight(point.0)).round();
            }
            look.rgb[channel] = rising(points);
        }
        if look.keeps_skin() {
            break;
        }
    }
    look.saturation = saturation(&look.apply_all(photo), reference);
    look
}

/// [`match_look`] for two JPEG files in sRGB, as the values that the app stores.
pub fn look_json(photo: &[u8], reference: &[u8], with_color: bool) -> Result<Value, String> {
    let pixels = |jpeg: &[u8]| -> Result<Vec<Vec3>, String> {
        let picture = image::load_from_memory(jpeg).map_err(|error| error.to_string())?;
        let picture = picture.into_rgb32f();
        Ok(picture.pixels().map(|p| Vec3::from_array(p.0)).collect())
    };
    Ok(match_look(&pixels(photo)?, &pixels(reference)?, with_color).to_json())
}

#[cfg(test)]
#[path = "rapidroom_match_look_tests.rs"]
mod tests;
