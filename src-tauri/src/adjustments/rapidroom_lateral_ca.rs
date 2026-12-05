//! Lateral chromatic aberration (TCA) applied by the raw develop pass (#672).
//!
//! The develop pass reduces colour noise by snapping chroma onto luma. On a
//! frame whose red and blue planes are still misregistered, that hides the
//! lens's colour fringe but leaves the misregistration in the luma, and a TCA
//! warp applied afterwards then shifts red and blue the full table amount the
//! wrong way. So the develop pass aligns red and blue first, using the lens's
//! own automatically detected profile, before highlight rebuild and colour
//! noise reduction. The decode stays a function of the file alone, so it can
//! still be cached and shared by the editor, thumbnails and virtual copies.
//!
//! The edit-stage warp then applies only the difference between the TCA the
//! adjustments ask for and the alignment the develop pass already made
//! ([`GeometryParams::decoded_lateral_ca`]): nothing in the default case, the
//! inverse when TCA is off, and the difference for another lens or amount.
//!
//! Hook for image-measured CA: a measurement taken on the demosaiced frame,
//! before colour noise reduction, can supply its own [`LateralCa`] to
//! `Finish::lateral_ca` and [`record`] it for the path. The warp then corrects
//! relative to it with no further change.
//!
//! [`GeometryParams::decoded_lateral_ca`]: crate::render::geometry::GeometryParams

use std::collections::VecDeque;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use serde_json::json;

const MAX_RECORDS: usize = 512;

/// Per-channel radial scale `k0 + r (k1 + r k2)` for red and blue, where `r`
/// is the distance from the frame centre divided by the half diagonal. A
/// channel at output point `p` is sampled at `c + (p - c) * scale`.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq)]
pub struct LateralCa {
    pub red: [f64; 3],
    pub blue: [f64; 3],
}

impl LateralCa {
    pub const IDENTITY: Self = Self {
        red: [1.0, 0.0, 0.0],
        blue: [1.0, 0.0, 0.0],
    };

    /// Lensfun's `[vr, vb, cr, cb, br, bb]` at `amount`, with radii in units of
    /// `distortion_scale` per half diagonal.
    pub fn from_lensfun(tca: &[f64; 6], distortion_scale: f64, amount: f64) -> Self {
        let s = distortion_scale;
        let channel =
            |v: f64, c: f64, b: f64| [1.0 + (v - 1.0) * amount, c * amount * s, b * amount * s * s];
        Self {
            red: channel(tca[0], tca[2], tca[4]),
            blue: channel(tca[1], tca[3], tca[5]),
        }
    }

    /// The correction that, applied after `applied`, gives `self`. Exact to
    /// first order in the (tiny) TCA scales: about 0.001 px at a 4000 px radius.
    pub fn after(&self, applied: &Self) -> Self {
        let less = |want: [f64; 3], done: [f64; 3]| {
            [
                1.0 + (want[0] - done[0]),
                want[1] - done[1],
                want[2] - done[2],
            ]
        };
        Self {
            red: less(self.red, applied.red),
            blue: less(self.blue, applied.blue),
        }
    }

    pub fn is_identity(&self) -> bool {
        *self == Self::IDENTITY
    }

    /// Layout of the develop shader's `ca` uniform: red then blue, `k0 k1 k2 0`.
    pub fn gpu(&self) -> [[f32; 4]; 2] {
        let row = |[k0, k1, k2]: [f64; 3]| [k0 as f32, k1 as f32, k2 as f32, 0.0];
        [row(self.red), row(self.blue)]
    }
}

fn source_key(path: &str) -> String {
    crate::library::sidecars::parse_virtual_path(path)
        .0
        .to_string_lossy()
        .into_owned()
}

/// The alignment the raw develop pass applies to `path`: the lens's own
/// automatically detected profile at full strength, if it has TCA.
pub fn for_decode(path: &str) -> Option<LateralCa> {
    let source = source_key(path);
    if !crate::decode::formats::is_raw_file(&source) {
        return None;
    }
    let profile = crate::adjustments::lens_correction::lens_profile(
        &source,
        &json!({ "lensCorrectionMode": "auto" }),
    )?;
    let ca = LateralCa::from_lensfun(profile.tca.as_ref()?, profile.distortion_scale, 1.0);
    (!ca.is_identity()).then_some(ca)
}

fn records() -> &'static Mutex<VecDeque<(String, Option<LateralCa>)>> {
    static RECORDS: Mutex<VecDeque<(String, Option<LateralCa>)>> = Mutex::new(VecDeque::new());
    &RECORDS
}

/// Notes what the decode of `path` actually applied, including `None` when it
/// fell back to an embedded preview or another decoder.
pub fn record(path: &str, applied: Option<LateralCa>) {
    let key = source_key(path);
    let mut records = records().lock().unwrap_or_else(|e| e.into_inner());
    records.retain(|(p, _)| *p != key);
    if records.len() == MAX_RECORDS {
        records.pop_front();
    }
    records.push_back((key, applied));
}

/// The alignment already present in the decoded pixels of `path`.
pub fn decoded(path: &str) -> Option<LateralCa> {
    if path.is_empty() {
        return None;
    }
    let key = source_key(path);
    let recorded = records()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .find(|(p, _)| *p == key)
        .map(|(_, applied)| *applied);
    // A forgotten record falls back to what the decode would do now.
    recorded.unwrap_or_else(|| {
        if crate::decode::image_loader::is_embedded_preview(&key) {
            None
        } else {
            for_decode(&key)
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adjustments::lens_correction::LensProfile;
    use crate::decode::develop::{Finish, finish_rgb};
    use crate::render::geometry::{GeometryParams, is_geometry_identity, warp_image_geometry};
    use image::{DynamicImage, Rgb32FImage};
    use rawler::Orientation;

    const W: usize = 640;
    const H: usize = 480;
    const RING: f64 = 0.7;
    const SHIFT_PX: f64 = 2.0;

    fn half_diagonal() -> f64 {
        (W as f64).hypot(H as f64) / 2.0
    }

    /// A neutral scene of rings around the centre, with sensor noise, whose
    /// red plane the lens has magnified by `SHIFT_PX` at the 0.7 ring.
    fn lens_frame() -> (Vec<[f32; 3]>, LateralCa) {
        let ring = RING * half_diagonal();
        let ca = LateralCa {
            red: [1.0 + SHIFT_PX / ring, 0.0, 0.0],
            blue: LateralCa::IDENTITY.blue,
        };
        let (cx, cy) = (W as f64 * 0.5, H as f64 * 0.5);
        let scene = |r: f64| {
            let band = |at: f64| (-((r - at) / 1.5).powi(2)).exp();
            0.05 + 0.6
                * [0.3, 0.5, RING, 0.85]
                    .map(|f| band(f * half_diagonal()))
                    .iter()
                    .sum::<f64>()
        };
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        let mut noise = move || {
            let mut sum = 0.0;
            for _ in 0..4 {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                sum += (seed >> 11) as f64 / (1u64 << 53) as f64;
            }
            (sum - 2.0) * 0.012
        };
        let frame = (0..W * H)
            .map(|i| {
                let r = (i % W) as f64 - cx;
                let r = r.hypot((i / W) as f64 - cy);
                // The lens images red at r * v, so red here shows the scene at r / v.
                let red = scene(r / ca.red[0]);
                [red, scene(r), scene(r)].map(|v| (v + noise()).max(0.0) as f32)
            })
            .collect();
        (frame, ca)
    }

    /// Red's outward displacement from green at the 0.7 ring, in px: the
    /// shift that best overlays red's radial profile on green's, from
    /// profiles averaged over every angle.
    fn red_shift(image: &Rgb32FImage) -> f64 {
        let ring = RING * half_diagonal();
        let (cx, cy) = (W as f64 * 0.5, H as f64 * 0.5);
        let bins = 160;
        let step = 0.25;
        let start = ring - step * bins as f64 / 2.0;
        let mut profile = vec![[0.0f64; 3]; bins];
        let mut count = vec![0.0f64; bins];
        for (x, y, p) in image.enumerate_pixels() {
            let r = (x as f64 - cx).hypot(y as f64 - cy);
            let b = ((r - start) / step).floor();
            if b >= 0.0 && (b as usize) < bins {
                for c in 0..3 {
                    profile[b as usize][c] += p[c] as f64;
                }
                count[b as usize] += 1.0;
            }
        }
        let channel = |c: usize| -> Vec<f64> {
            (0..bins)
                .map(|b| profile[b][c] / count[b].max(1.0))
                .collect()
        };
        let (red, green) = (channel(0), channel(1));
        let error = |shift: f64| {
            (20..bins - 20)
                .map(|b| {
                    let at = b as f64 + shift / step;
                    let (i, f) = (at.floor() as usize, at - at.floor());
                    let moved = red[i] * (1.0 - f) + red[i + 1] * f;
                    (moved - green[b]).powi(2)
                })
                .sum::<f64>()
        };
        (-160..=160)
            .map(|k| k as f64 * 0.025)
            .min_by(|a, b| error(*a).total_cmp(&error(*b)))
            .unwrap()
    }

    fn develop(frame: &[[f32; 3]], lateral_ca: Option<LateralCa>) -> DynamicImage {
        develop_with(frame, lateral_ca, 0.5)
    }

    fn develop_with(
        frame: &[[f32; 3]],
        lateral_ca: Option<LateralCa>,
        denoise: f32,
    ) -> DynamicImage {
        let finish = Finish {
            camera: None,
            orientation: Orientation::Normal,
            denoise,
            lateral_ca,
        };
        DynamicImage::ImageRgb32F(finish_rgb(frame, W as u32, H as u32, &finish))
    }

    fn lens_warp(decoded: Option<LateralCa>, ca: &LateralCa) -> GeometryParams {
        GeometryParams {
            lens: Some(LensProfile {
                tca: Some([ca.red[0], ca.blue[0], 0.0, 0.0, 0.0, 0.0]),
                distortion_scale: 1.0,
                vignetting_scale: 1.0,
                ..Default::default()
            }),
            decoded_lateral_ca: decoded,
            ..Default::default()
        }
    }

    /// #672: lateral CA corrected after the develop pass's colour noise
    /// reduction overshoots; corrected before it, red and green line up.
    #[test]
    fn lens_tca_before_colour_noise_reduction_aligns_red() {
        let (frame, ca) = lens_frame();
        // Without colour NR the lens's CA shows, and the develop-time alignment removes it.
        let lens = red_shift(&develop_with(&frame, None, 0.0).to_rgb32f());
        let aligned = red_shift(&develop_with(&frame, Some(ca), 0.0).to_rgb32f());
        let raw = red_shift(&develop(&frame, None).to_rgb32f());

        // Main: develop with colour NR, then the warp applies the full table.
        let main = warp_image_geometry(&develop(&frame, None), lens_warp(None, &ca));
        let main = red_shift(&main.to_rgb32f());

        // Fix: the develop pass aligns first and the warp has nothing left to do.
        let params = lens_warp(Some(ca), &ca);
        assert!(is_geometry_identity(&params));
        let fixed = red_shift(&develop(&frame, Some(ca)).to_rgb32f());

        // TCA off: the warp undoes the develop-time alignment after the NR.
        let off = GeometryParams {
            lens_tca_enabled: false,
            ..lens_warp(Some(ca), &ca)
        };
        let off = red_shift(&warp_image_geometry(&develop(&frame, Some(ca)), off).to_rgb32f());

        eprintln!(
            "red shift px: no NR {lens:+.3}, no NR aligned {aligned:+.3}, NR only {raw:+.3}, \
             main {main:+.3}, fixed {fixed:+.3}, TCA off {off:+.3}"
        );
        assert!(
            (lens - SHIFT_PX).abs() < 0.25,
            "injected CA reads {lens:+.3} px"
        );
        assert!(aligned.abs() < 0.25, "alignment leaves {aligned:+.3} px");
        assert!(fixed.abs() < 0.25, "fixed order leaves {fixed:+.3} px");
        assert!(
            main < -SHIFT_PX * 0.6,
            "main order should overshoot, got {main:+.3} px"
        );
        assert!(
            (off - SHIFT_PX).abs() < 0.5,
            "TCA off should show the lens's CA, got {off:+.3} px"
        );
    }

    #[test]
    fn residual_of_the_same_profile_is_exactly_identity() {
        let tca = [1.0003, 0.9998, -2e-4, 1e-4, 3e-5, -1e-5];
        let decoded = LateralCa::from_lensfun(&tca, 1.3, 1.0);
        assert!(decoded.after(&decoded).is_identity());
    }
}
