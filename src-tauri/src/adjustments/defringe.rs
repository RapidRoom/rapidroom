//! Lightroom's Defringe: chroma of hues inside the Purple and Green ranges is
//! reduced per pixel in Oklab, after the colour controls. This is the CPU
//! reference for the `apply_defringe` stage in `shaders/shader.wgsl`, and the
//! fringe colour eyedropper's rule.
//!
//! Adapted from RAWmakase's `Effects::defringe_color` and `pick_fringe_hue`
//! (`crates/rawmakase-engine/src/develop/effects.rs`), copyright 2026 RAWmakase
//! contributors, MIT, authored by Piotr Chmolowski
//! (from pch/rawmakase@82b2f7e223fe1dd499f4865747c9b0a16ffd4dd4).
//! The constants were fitted there to Camera Raw 18.6 renders of Sony A7 II
//! photos made with an FE 55mm F1.8; the extra chroma cut Camera Raw makes next
//! to strong edges is not reproduced.
//!
//! The formula runs in the shader; here it is the reference the tests check it
//! against, so outside tests only the parameter parsing and the eyedropper's
//! rule are used.
#![cfg_attr(not(test), allow(dead_code))]

use serde_json::Value;

/// Oklab hue (0-1) at the centre of the Purple and Green hue windows.
pub const CENTERS: [f32; 2] = [0.875, 0.46];
/// Hue span (0-1 of a full turn) of each Hue slider's 0-100.
pub const WINDOW: f32 = 0.5;
/// Half width of the soft edge of a hue range.
pub const SOFT: f32 = 0.025;
/// Share of chroma kept at full strength for a grey-ish colour.
pub const KEEP: f32 = 0.45;
/// Oklab chroma over which that kept share falls away.
pub const CHROMA: f32 = 0.09;
/// Amount (0-20) over which the strength builds up.
pub const RATE: f32 = 2.5;

/// Lightroom's default hue ranges (0-100): Purple 30-70, Green 40-60.
pub const DEFAULT_RANGES: [[f32; 2]; 2] = [[30.0, 70.0], [40.0, 60.0]];

// The eyedropper's numbers, chosen on full-size renders of CC0 raws.

/// Radius in preview pixels of the surroundings a colour is compared with: an
/// 8 pixel fringe fills under half of it.
const AROUND: f32 = 12.0;
/// Share of the surroundings in the picked colour that makes a spot a flat area
/// (sky, leaf, petal): those measure 0.9 to 1, fringes up to 8 pixels under 0.5.
const FLAT: f32 = 0.7;
/// A surrounding pixel is the same colour from this share of the picked chroma:
/// shading and noise inside one flat area vary less than half.
const SIMILAR: f32 = 0.5;
/// Weakest Oklab chroma searched for: at 0.02 noise in dark areas passed as a
/// fringe about 70 times as often.
const FAINT: f32 = 0.04;
/// Share of its score a pixel loses at the edge of the search, so that of two
/// similar fringes the nearer one wins.
const DISTANCE: f32 = 0.25;
/// Share of the best score from which a pixel is averaged into the picked
/// colour, leaving out the soft edges of the fringe.
const STRONG: f32 = 0.75;
/// Smallest and largest search radius in preview pixels: a zoomed-in click still
/// reaches the next pixels, and a preview far larger than the screen stays local.
const REACH: [f32; 2] = [2.0, 32.0];

/// One colour's setting in the shader's units: amount 0-1 (Lightroom 0-20),
/// hue range 0-1 (Lightroom 0-100).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Fringe {
    pub amount: f32,
    pub range: [f32; 2],
}

/// How much of hue `h` (0-1) the range `[lo, hi]` of the window at `center` selects.
pub fn weight(h: f32, center: f32, [lo, hi]: [f32; 2]) -> f32 {
    let d = (h - center + 0.5).rem_euclid(1.0) - 0.5;
    let step = |x: f32| {
        let t = ((x + SOFT) / (2.0 * SOFT)).clamp(0.0, 1.0);
        t * t * (3.0 - 2.0 * t)
    };
    step(d - (lo - 0.5) * WINDOW) * step((hi - 0.5) * WINDOW - d)
}

/// Share of chroma removed at full weight for `amount` (0-1) at Oklab `chroma`.
pub fn strength(amount: f32, chroma: f32) -> f32 {
    (1.0 - KEEP * (-chroma / CHROMA).exp()) * (1.0 - (-amount * 20.0 / RATE).exp())
}

/// Defringes an Oklab colour `[L, a, b]`.
pub fn apply(mut lab: [f32; 3], fringes: [Fringe; 2]) -> [f32; 3] {
    for (center, fringe) in CENTERS.into_iter().zip(fringes) {
        if fringe.amount <= 0.0 {
            continue;
        }
        let chroma = lab[1].hypot(lab[2]);
        if chroma <= 1.0e-6 {
            continue;
        }
        let hue = lab[2].atan2(lab[1]).rem_euclid(std::f32::consts::TAU) / std::f32::consts::TAU;
        let k = 1.0 - weight(hue, center, fringe.range) * strength(fringe.amount, chroma);
        lab[1] *= k;
        lab[2] *= k;
    }
    lab
}

/// The eyedropper: points the Purple or Green range at the fringe colour of
/// Oklab `hue` (0-1) and `chroma`, a range 20 wide, and turns Amount on (5 of 20)
/// when it was 0. Returns which colour (0 purple, 1 green), or `None` when the
/// colour is neither: reds, yellows, blues and near-greys are refused.
pub fn pick(hue: f32, chroma: f32, fringes: &mut [Fringe; 2]) -> Option<usize> {
    if chroma < 0.02 {
        return None;
    }
    let (i, at) = CENTERS
        .into_iter()
        .map(|center| ((hue - center + 0.5).rem_euclid(1.0) - 0.5) / WINDOW + 0.5)
        .enumerate()
        .filter(|(_, at)| (0.15..=0.85).contains(at))
        .min_by(|a, b| (a.1 - 0.5).abs().total_cmp(&(b.1 - 0.5).abs()))?;
    let lo = (at - 0.1).clamp(0.0, 0.8);
    fringes[i].range = [lo, lo + 0.2];
    if fringes[i].amount == 0.0 {
        fringes[i].amount = 0.25;
    }
    Some(i)
}

/// [`pick`] as the slider values the eyedropper writes. Amount is only listed
/// when the pick turned it on.
pub fn pick_patch(hue: f32, chroma: f32, mut fringes: [Fringe; 2]) -> Option<Value> {
    let before = fringes;
    let i = pick(hue, chroma, &mut fringes)?;
    let color = ["Purple", "Green"][i];
    let Fringe {
        amount,
        range: [lo, hi],
    } = fringes[i];
    let low = (lo * 100.0).round();
    let mut patch = serde_json::Map::new();
    let mut set = |field: &str, value: f32| {
        patch.insert(format!("defringe{color}{field}"), (value as i64).into());
    };
    if amount != before[i].amount {
        set("Amount", (amount * 20.0).round());
    }
    set("HueLo", low);
    set("HueHi", low + ((hi - lo) * 100.0).round());
    Some(Value::Object(patch))
}

/// How far from the click [`pick_region`] reads, in preview pixels.
pub fn region_margin(reach: f32) -> f32 {
    reach.clamp(REACH[0], REACH[1]).max(AROUND) + 1.0
}

/// The eyedropper on a piece of the preview: Oklab `pixels` row by row, `width`
/// wide, `click` in its pixel coordinates. Takes the strongest fringe colour
/// within `reach` of the click, and returns `None` when there is none or when
/// that colour fills the surroundings, which a fringe does not.
pub fn pick_region(
    pixels: &[[f32; 3]],
    width: usize,
    click: [f32; 2],
    reach: f32,
    fringes: [Fringe; 2],
) -> Option<Value> {
    let reach = reach.clamp(REACH[0], REACH[1]);
    let hue = |a: f32, b: f32| (b.atan2(a) / std::f32::consts::TAU).rem_euclid(1.0);
    let measured = || {
        pixels.iter().enumerate().map(|(i, &[_, a, b])| {
            let dx = (i % width) as f32 + 0.5 - click[0];
            let dy = (i / width) as f32 + 0.5 - click[1];
            (dx.hypot(dy), a, b)
        })
    };
    let candidates: Vec<_> = measured()
        .filter(|&(distance, a, b)| distance <= reach && a.hypot(b) >= FAINT)
        .filter_map(|(distance, a, b)| {
            let color = pick(hue(a, b), a.hypot(b), &mut { fringes })?;
            let score = a.hypot(b) * (1.0 - DISTANCE * distance / reach);
            Some((score, color, a, b))
        })
        .collect();
    let &(best, color, ..) = candidates.iter().max_by(|x, y| x.0.total_cmp(&y.0))?;
    let (count, a, b) = candidates
        .iter()
        .filter(|c| c.1 == color && c.0 >= STRONG * best)
        .fold((0.0, 0.0, 0.0), |(n, a, b), c| (n + 1.0, a + c.2, b + c.3));
    let (picked_hue, chroma) = (hue(a, b), (a / count).hypot(b / count));

    let mut picked = fringes;
    pick(picked_hue, chroma, &mut picked)?;
    let (same, total) = measured()
        .filter(|&(distance, ..)| distance <= AROUND)
        .fold((0_u32, 0_u32), |(same, total), (_, a, b)| {
            let alike = a.hypot(b) >= SIMILAR * chroma
                && weight(hue(a, b), CENTERS[color], picked[color].range) >= 0.5;
            (same + u32::from(alike), total + 1)
        });
    if same as f32 >= FLAT * total as f32 {
        return None;
    }
    pick_patch(picked_hue, chroma, fringes)
}

/// The two colours' settings from adjustments JSON, in the shader's units.
pub fn fringes_from_json(adjustments: &Value) -> [Fringe; 2] {
    let read = |color: &str, field: &str, default: f64, scale: f64| -> f32 {
        (adjustments[format!("defringe{color}{field}")]
            .as_f64()
            .filter(|v| v.is_finite())
            .unwrap_or(default)
            / scale) as f32
    };
    let one = |color: &str, [lo, hi]: [f32; 2]| Fringe {
        amount: read(color, "Amount", 0.0, 20.0).clamp(0.0, 1.0),
        range: [
            read(color, "HueLo", f64::from(lo), 100.0).clamp(0.0, 1.0),
            read(color, "HueHi", f64::from(hi), 100.0).clamp(0.0, 1.0),
        ],
    };
    [
        one("Purple", DEFAULT_RANGES[0]),
        one("Green", DEFAULT_RANGES[1]),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn oklab(hue: f32, chroma: f32) -> [f32; 3] {
        let angle = hue * std::f32::consts::TAU;
        [0.6, angle.cos() * chroma, angle.sin() * chroma]
    }

    fn off() -> Fringe {
        Fringe {
            amount: 0.0,
            range: [0.3, 0.7],
        }
    }

    #[test]
    fn matches_rawmakase_fitted_formula() {
        // (1 - 0.45 e^(-C/0.09)) (1 - e^(-Amount/2.5)) at Amount 10 of 20, C 0.1.
        let purple = Fringe {
            amount: 0.5,
            range: [0.3, 0.7],
        };
        let out = apply(oklab(0.875, 0.1), [purple, off()]);
        let expected = 1.0 - (1.0 - 0.45 * (-0.1f32 / 0.09).exp()) * (1.0 - (-4.0f32).exp());
        let kept = out[1].hypot(out[2]) / 0.1;
        assert!((kept - expected).abs() < 1.0e-5, "{kept} vs {expected}");
        assert_eq!(out[0], 0.6);
    }

    #[test]
    fn leaves_other_hues_and_zero_amount_alone() {
        let purple = Fringe {
            amount: 1.0,
            range: [0.3, 0.7],
        };
        let orange = oklab(0.1, 0.15);
        assert_eq!(apply(orange, [purple, off()]), orange);
        let magenta = oklab(0.875, 0.15);
        assert_eq!(apply(magenta, [off(), off()]), magenta);
    }

    #[test]
    fn eyedropper_refuses_reds_and_greys_and_sets_a_range_20_wide() {
        let mut fringes = [off(), off()];
        assert_eq!(pick(0.08, 0.2, &mut fringes), None, "red");
        assert_eq!(pick(0.875, 0.01, &mut fringes), None, "near grey");
        assert_eq!(pick(0.875, 0.1, &mut fringes), Some(0));
        assert_eq!(fringes[0].amount, 0.25);
        assert!((fringes[0].range[1] - fringes[0].range[0] - 0.2).abs() < 1.0e-6);
        assert_eq!(pick(0.46, 0.1, &mut fringes), Some(1));
    }

    #[test]
    fn a_pick_writes_slider_values_and_keeps_an_amount_already_set() {
        let read = |amount: f64| fringes_from_json(&json!({ "defringePurpleAmount": amount }));
        assert_eq!(
            pick_patch(0.875, 0.1, read(0.0)),
            Some(json!({
                "defringePurpleAmount": 5,
                "defringePurpleHueLo": 40,
                "defringePurpleHueHi": 60,
            }))
        );
        assert_eq!(
            pick_patch(0.875, 0.1, read(12.0)),
            Some(json!({ "defringePurpleHueLo": 40, "defringePurpleHueHi": 60 }))
        );
        assert_eq!(pick_patch(0.08, 0.2, read(0.0)), None);
    }

    /// Width of the square test scenes. The click is on a pixel corner in the
    /// middle, where the mean of the 16 pixel disc loses a thin fringe.
    const SIDE: usize = 41;
    const MIDDLE: f32 = 20.0;

    fn srgb(rgb: [u8; 3]) -> [f32; 3] {
        let [r, g, b] = rgb.map(|v| {
            let v = f32::from(v) / 255.0;
            if v <= 0.04045 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        });
        let l = (0.412_221_47 * r + 0.536_332_54 * g + 0.051_445_993 * b).cbrt();
        let m = (0.211_903_5 * r + 0.680_699_5 * g + 0.107_396_96 * b).cbrt();
        let s = (0.088_302_46 * r + 0.281_718_84 * g + 0.629_978_7 * b).cbrt();
        [
            0.210_454_26 * l + 0.793_617_8 * m - 0.004_072_047 * s,
            1.977_998_5 * l - 2.428_592_2 * m + 0.450_593_7 * s,
            0.025_904_037 * l + 0.782_771_77 * m - 0.808_675_77 * s,
        ]
    }

    /// `background` with columns `from..from + width` painted `colour`.
    fn scene(background: [f32; 3], from: usize, width: usize, colour: [f32; 3]) -> Vec<[f32; 3]> {
        (0..SIDE * SIDE)
            .map(|i| match (from..from + width).contains(&(i % SIDE)) {
                true => colour,
                false => background,
            })
            .collect()
    }

    fn pick_in(pixels: &[[f32; 3]], reach: f32) -> Option<Value> {
        pick_region(pixels, SIDE, [MIDDLE, MIDDLE], reach, [off(), off()])
    }

    #[test]
    fn thin_fringes_are_found_on_grey_and_on_a_light_blue_sky() {
        let backgrounds = [
            [0.6, 0.0, 0.0],
            srgb([186, 230, 255]),
            srgb([170, 210, 250]),
        ];
        for background in backgrounds {
            for (width, chroma) in [(1, 0.24), (2, 0.12)] {
                for (hue, color) in [(0.875, "Purple"), (0.46, "Green")] {
                    let pixels = scene(background, 20, width, oklab(hue, chroma));
                    let picked = pick_in(&pixels, 8.0);
                    assert_eq!(
                        picked,
                        pick_patch(hue, chroma, [off(), off()]),
                        "{color} {width} px, {chroma} on {background:?}"
                    );
                    assert!(picked.is_some());
                }
            }
        }
    }

    #[test]
    fn flat_sky_foliage_and_petals_are_refused() {
        for rgb in [[30, 90, 180], [60, 120, 50], [140, 60, 180]] {
            let pixels = vec![srgb(rgb); SIDE * SIDE];
            for reach in [2.0, 8.0, 32.0] {
                assert_eq!(pick_in(&pixels, reach), None, "{rgb:?} reach {reach}");
            }
        }
    }

    #[test]
    fn a_fringe_8_pixels_wide_along_a_dark_edge_is_found() {
        let fringe = oklab(0.875, 0.12);
        let pixels: Vec<_> = scene([0.9, 0.0, 0.0], 16, 8, fringe)
            .into_iter()
            .enumerate()
            .map(|(i, p)| if i % SIDE < 16 { [0.2, 0.0, 0.0] } else { p })
            .collect();
        for reach in [2.0, 8.0] {
            assert_eq!(
                pick_in(&pixels, reach),
                pick_patch(0.875, 0.12, [off(), off()]),
                "reach {reach}"
            );
        }
    }

    #[test]
    fn a_click_beside_a_fringe_finds_it_within_reach_only() {
        let pixels = scene([0.6, 0.0, 0.0], 23, 1, oklab(0.875, 0.15));
        assert!(pick_in(&pixels, 8.0).is_some());
        assert_eq!(pick_in(&pixels, 2.0), None);
    }

    #[test]
    fn colour_too_faint_to_tell_from_noise_is_refused() {
        let pixels = scene([0.3, 0.0, 0.0], 20, 1, oklab(0.875, 0.03));
        assert_eq!(pick_in(&pixels, 8.0), None);
    }
}
