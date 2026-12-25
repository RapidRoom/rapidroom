//! Lateral chromatic aberration (TCA) applied by the raw develop pass (#672).
//!
//! The develop pass reduces colour noise by snapping chroma onto luma. On a
//! frame whose red and blue planes are still misregistered, that hides the
//! lens's colour fringe but leaves the misregistration in the luma, and a TCA
//! warp applied afterwards then shifts red and blue the full table amount the
//! wrong way. So when a photo's lens TCA is active, its raw decode aligns red
//! and blue first, before highlight rebuild and colour noise reduction.
//!
//! The alignment comes from the image when Remove Chromatic Aberration has a
//! reliable measurement, or from the active lens profile at full strength.
//! Decode callers carry it in `AppSettings::decode_lateral_ca` ([`settings_for`]),
//! which also puts it in
//! the decoded-image cache key. The edit-stage warp applies the requested TCA
//! less this alignment ([`decoded`]), which is nothing at 100 % and the
//! difference at another strength. A measured alignment has no edit-stage
//! residual once it is in the decoded pixels.

use std::borrow::Cow;
use std::collections::HashSet;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::adjustments::auto_ca::{self, AutoCa};
use crate::app::settings::AppSettings;

/// Per-channel radial scale `k0 + r (k1 + r k2)` for red and blue, where `r`
/// is the distance from the frame centre divided by the half diagonal. A
/// channel at output point `p` is sampled at `c + (p - c) * scale`.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq)]
pub struct LateralCa {
    pub red: [f64; 3],
    pub blue: [f64; 3],
    pub measurement: Option<AutoCa>,
}

impl LateralCa {
    pub const IDENTITY: Self = Self {
        red: [1.0, 0.0, 0.0],
        blue: [1.0, 0.0, 0.0],
        measurement: None,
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
            measurement: None,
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
            measurement: None,
        }
    }

    pub fn is_identity(&self) -> bool {
        *self == Self::IDENTITY
    }

    fn from_measurement(measurement: AutoCa) -> Self {
        Self {
            measurement: Some(measurement),
            ..Self::IDENTITY
        }
    }

    /// A positive fourth coefficient selects the measured quartic and caps its radius.
    /// Lens-table rows retain their quadratic and zero fourth coefficient.
    pub fn gpu(&self) -> [[f32; 4]; 2] {
        if let Some(fit) = self.measurement {
            let row = |[k0, k1, k2]: [f32; 3]| [k0, k1, k2, fit.reach];
            return [row(fit.red), row(fit.blue)];
        }
        let row = |[k0, k1, k2]: [f64; 3]| [k0 as f32, k1 as f32, k2 as f32, 0.0];
        [row(self.red), row(self.blue)]
    }

    /// Bit pattern for cache keys.
    pub fn key(&self) -> [u64; 6] {
        if let Some(fit) = self.measurement {
            // The tag is not a finite lens coefficient. Keep existing profile keys.
            let pack =
                |i: usize| u64::from(fit.red[i].to_bits()) << 32 | u64::from(fit.blue[i].to_bits());
            return [
                u64::MAX,
                pack(0),
                pack(1),
                pack(2),
                u64::from(fit.reach.to_bits()),
                // Version the measured alignment for persistent AI layer caches.
                1,
            ];
        }
        let [r0, r1, r2] = self.red.map(f64::to_bits);
        let [b0, b1, b2] = self.blue.map(f64::to_bits);
        [r0, r1, r2, b0, b1, b2]
    }
}

/// `tag` for a cached AI result (denoise or upscale layer) made from a decode
/// with `alignment`. A layer made from an aligned decode never serves an
/// unaligned one, or the other way round: the colour noise reduction ran on
/// different pixels, and no warp turns one into the other. Unaligned decodes
/// keep the tag they had before #672, so their layers stay valid.
pub fn cache_tag(tag: &str, alignment: Option<LateralCa>) -> String {
    let mut tagged = tag.to_string();
    if let Some(ca) = alignment {
        tagged.push_str("+lca");
        for bits in ca.key() {
            tagged.push_str(&format!(":{bits:016x}"));
        }
    }
    tagged
}

fn source_key(path: &str) -> String {
    crate::library::sidecars::parse_virtual_path(path)
        .0
        .to_string_lossy()
        .into_owned()
}

fn tca_active(adjustments: &Value) -> bool {
    adjustments["lensTcaEnabled"].as_bool().unwrap_or(true)
        && adjustments["lensTcaAmount"].as_f64().unwrap_or(100.0) != 0.0
}

fn select_alignment(
    measurement: Option<AutoCa>,
    profile: impl FnOnce() -> Option<LateralCa>,
) -> Option<LateralCa> {
    measurement
        .map(LateralCa::from_measurement)
        .or_else(profile)
}

/// The alignment a raw decode of `path` applies under `adjustments`: a
/// reliable image measurement, including a clean result, takes precedence over
/// lens TCA. Otherwise an active lens profile supplies its full alignment.
pub fn for_recipe(path: &str, adjustments: &Value) -> Option<LateralCa> {
    if path.is_empty() || (!auto_ca::enabled(adjustments) && !tca_active(adjustments)) {
        return None;
    }
    let source = source_key(path);
    if !crate::decode::formats::is_raw_file(&source) {
        return None;
    }
    let measurement = auto_ca::enabled(adjustments)
        .then(|| auto_ca::measure_raw(std::path::Path::new(&source)))
        .flatten();
    select_alignment(measurement, || {
        if !tca_active(adjustments) {
            return None;
        }
        let profile = crate::adjustments::lens_correction::lens_profile(path, adjustments)?;
        let ca = LateralCa::from_lensfun(profile.tca.as_ref()?, profile.distortion_scale, 1.0);
        (!ca.is_identity()).then_some(ca)
    })
}

/// `adjustments` with Remove CA off, for what must not wait for a measurement.
pub fn without_measurement(adjustments: &Value) -> Cow<'_, Value> {
    if !auto_ca::enabled(adjustments) {
        return Cow::Borrowed(adjustments);
    }
    let mut adjustments = adjustments.clone();
    adjustments["autoLateralCa"] = false.into();
    Cow::Owned(adjustments)
}

/// The recipe a thumbnail of `path` renders (#812). A photo that was never
/// measured keeps the lens table's correction instead of waiting for a full-size
/// develop: thumbnails are decoded at a quarter of the size, where the
/// difference is a fraction of a pixel. An AI layer is keyed on the fit, so a
/// recipe with one is still measured.
pub fn for_thumbnail<'a>(path: &str, adjustments: &'a Value) -> Cow<'a, Value> {
    let source = source_key(path);
    if !auto_ca::enabled(adjustments)
        || !crate::decode::formats::is_raw_file(&source)
        || crate::ai::denoise::is_enabled(adjustments)
        || crate::ai::shake_reduction::is_enabled(adjustments)
        || crate::ai::upscale::is_enabled(adjustments)
        || auto_ca::is_measured(std::path::Path::new(&source))
    {
        return Cow::Borrowed(adjustments);
    }
    without_measurement(adjustments)
}

/// `settings` for decoding `path` under `adjustments`.
pub fn settings_for(settings: &AppSettings, path: &str, adjustments: &Value) -> AppSettings {
    AppSettings {
        decode_lateral_ca: for_recipe(path, adjustments),
        ..settings.clone()
    }
}

/// Adjustments as the frontend opens them: a photo without a recipe object
/// starts from the editor's initial recipe, which has automatic lens correction.
pub fn with_editor_defaults(adjustments: &Value) -> Cow<'_, Value> {
    if adjustments.is_object() {
        Cow::Borrowed(adjustments)
    } else {
        Cow::Owned(json!({
            "lensCorrectionMode": "auto",
            "cameraLensCorrectionVersion": crate::adjustments::rapidroom_lens::LENS_POLICY_VERSION,
        }))
    }
}

/// The recipe the editor opens `path` with, built the way `load_metadata`
/// builds it: the sidecar, or the raw defaults (develop-defaults preset,
/// automatic lens correction when that setting is on, camera crop).
pub fn editor_recipe(path: &str, settings: &AppSettings) -> Value {
    let (source, sidecar) = crate::library::sidecars::parse_virtual_path(path);
    let mut metadata = crate::library::sidecars::load_sidecar_with_raw_defaults(
        &sidecar,
        &source,
        settings,
        crate::adjustments::lens_correction::database(),
    );
    crate::adjustments::develop_defaults::resolve_in_place(&mut metadata.adjustments, &source);
    with_editor_defaults(&metadata.adjustments).into_owned()
}

/// `settings` for decoding `path` the way the editor opens it.
pub fn editor_settings(settings: &AppSettings, path: &str) -> AppSettings {
    if !crate::decode::formats::is_raw_file(source_key(path)) {
        return settings.clone();
    }
    settings_for(settings, path, &editor_recipe(path, settings))
}

type AlignmentKey = (String, [u64; 6]);

fn unaligned() -> &'static Mutex<HashSet<AlignmentKey>> {
    static UNALIGNED: std::sync::OnceLock<Mutex<HashSet<AlignmentKey>>> =
        std::sync::OnceLock::new();
    UNALIGNED.get_or_init(Default::default)
}

/// Track fallback for the requested alignment. An unaligned decode of the same
/// file (for example, for a timelapse) has its own cache entry and route.
pub fn record_route(path: &str, requested: Option<LateralCa>, aligns: bool) {
    let Some(ca) = requested else { return };
    let key = (source_key(path), ca.key());
    let mut set = unaligned().lock().unwrap_or_else(|e| e.into_inner());
    if aligns {
        set.remove(&key);
    } else {
        set.insert(key);
    }
}

/// What a decode of `path` that asked for `requested` actually applied.
pub fn applied(path: &str, requested: Option<LateralCa>) -> Option<LateralCa> {
    let ca = requested?;
    let skipped = unaligned()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains(&(source_key(path), ca.key()));
    (!skipped).then_some(ca)
}

/// The alignment already present in the decoded pixels of `path` rendered
/// under `adjustments`: decodes for a render ask for [`for_recipe`].
pub fn decoded(path: &str, adjustments: &Value) -> Option<LateralCa> {
    applied(path, for_recipe(path, adjustments))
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
            ..LateralCa::IDENTITY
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
            floor: [0.0; 3],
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
    fn measured_alignment_replaces_the_table_before_colour_nr() {
        let (frame, truth) = lens_frame();
        // Use the injected scale for this pipeline test. The estimator tests
        // exercise finding subpixel shifts within its image-size search limit.
        let fit = AutoCa {
            red: [(truth.red[0] - 1.0) as f32, 0.0, 0.0],
            ..AutoCa::NONE
        };
        let wrong_table = LateralCa {
            red: [1.0 - SHIFT_PX / (RING * half_diagonal()), 0.0, 0.0],
            ..LateralCa::IDENTITY
        };

        for table in [None, Some(wrong_table)] {
            let selected = select_alignment(Some(fit), || table).unwrap();
            let mut params = lens_warp(Some(selected), &wrong_table);
            params.lens_tca_enabled = table.is_some();
            params.lens_tca_auto = Some(fit);
            assert!(is_geometry_identity(&params));
            assert_ne!(selected.key(), truth.key());
            let shift = red_shift(&develop(&frame, Some(selected)).to_rgb32f());
            assert!(
                shift.abs() < 0.25,
                "measured alignment leaves {shift:+.3} px"
            );
        }
    }

    #[test]
    fn clean_fit_suppresses_the_profile_but_missing_fit_uses_it() {
        let (_, table) = lens_frame();
        let clean = select_alignment(Some(AutoCa::NONE), || Some(table)).unwrap();
        assert_ne!(clean.key(), table.key());
        assert!(is_geometry_identity(&GeometryParams {
            lens_tca_auto: clean.measurement,
            ..lens_warp(Some(clean), &table)
        }));
        let unknown = select_alignment(None, || Some(table));
        assert_eq!(unknown, Some(table));
        assert!(is_geometry_identity(&lens_warp(unknown, &table)));
        assert_eq!(select_alignment(None, || None), None);
    }

    /// Photos whose TCA is not active decode, cache and warp exactly as before.
    #[test]
    fn inactive_tca_leaves_the_decode_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let raw = dir.path().join("photo.ARW");
        std::fs::write(&raw, b"not decoded").unwrap();
        let path = raw.to_string_lossy().into_owned();
        let plain = AppSettings::default();
        let fingerprint = crate::render::cache_utils::DecodeFingerprint::for_file(&raw, &plain);
        for recipe in [
            json!(null),
            json!({}),
            json!({ "lensCorrectionMode": "manual" }),
            json!({ "lensCorrectionMode": "auto", "lensTcaEnabled": false }),
            json!({ "lensCorrectionMode": "auto", "lensTcaAmount": 0 }),
        ] {
            let settings = settings_for(&plain, &path, &recipe);
            assert_eq!(settings.decode_lateral_ca, None, "{recipe}");
            assert_eq!(decoded(&path, &recipe), None, "{recipe}");
            assert_eq!(
                crate::render::cache_utils::DecodeFingerprint::for_file(&raw, &settings),
                fingerprint,
                "{recipe}"
            );
        }

        // Without an alignment the develop pass takes main's path, bit for bit.
        let (frame, _) = lens_frame();
        let plain = develop(&frame, None).to_rgb32f();
        let identity = develop(&frame, Some(LateralCa::IDENTITY)).to_rgb32f();
        assert!(plain.as_raw() == identity.as_raw());
    }

    /// AI-denoise layers made before #672 come from the unaligned decode, after
    /// its colour NR. Such a layer already shows no red shift, and warping it
    /// by the lens TCA would bring back main's overshoot, so it cannot serve an
    /// aligned decode. Layers are keyed on the alignment: a TCA-on photo makes
    /// its own layer once, and a TCA-off photo keeps the layer it had.
    #[test]
    fn legacy_denoise_layer_is_regenerated_for_the_aligned_decode() {
        use crate::ai::base_cache::{BaseCache, entry_key, source_string};
        use crate::ai::denoise::{DenoiseMethod, Layer};
        static LAYERS: BaseCache = BaseCache::new(
            "lateral-ca-layer-test",
            "bin",
            b"RRTESTL1",
            b"RRTESTL0",
            "lateral-ca-layer-test",
            "Lateral CA layer test",
        );
        let (frame, ca) = lens_frame();
        let legacy_base = develop(&frame, None);
        let aligned_base = develop(&frame, Some(ca));
        let layer = |base: &DynamicImage| image::imageops::blur(&base.to_rgb32f(), 1.0);
        let legacy = layer(&legacy_base);

        let as_is = red_shift(&legacy);
        let warped = warp_image_geometry(
            &DynamicImage::ImageRgb32F(legacy.clone()),
            lens_warp(None, &ca),
        );
        let warped = red_shift(&warped.to_rgb32f());

        // While the layer regenerates, the editor blends the old layer into the
        // aligned decode: a partial amount must not show a fringe either.
        let mut mixed = aligned_base.to_rgb32f();
        let legacy_half: Vec<half::f16> = legacy
            .as_raw()
            .iter()
            .map(|&v| half::f16::from_f32(v))
            .collect();
        crate::ai::denoise::blend_into(&mut mixed, &legacy_half, (0.5, 0.15));
        let mixed = red_shift(&mixed);

        eprintln!(
            "legacy layer red shift px: as is {as_is:+.3}, warped by TCA {warped:+.3}, \
             half amount on the aligned decode {mixed:+.3}"
        );
        assert!(as_is.abs() < 0.25, "legacy layer reads {as_is:+.3} px");
        assert!(
            warped < -SHIFT_PX * 0.6,
            "warping a legacy layer should overshoot like main, got {warped:+.3} px"
        );
        assert!(mixed.abs() < 0.25, "half amount reads {mixed:+.3} px");

        let path = "/nonexistent/lateral-ca-layer-test.ARW";
        let source = source_string(path);
        let unaligned = Layer {
            method: DenoiseMethod::Nind,
            steady: false,
            alignment: None,
        }
        .key(&source);
        let aligned = Layer {
            method: DenoiseMethod::Nind,
            steady: false,
            alignment: Some(ca),
        }
        .key(&source);
        // Without alignment, only capture sharpening can change the base key.
        let tag = crate::adjustments::capture_sharpening::tag(DenoiseMethod::Nind.tag(), &source);
        assert_eq!(unaligned, entry_key(&source, &tag));
        assert_ne!(aligned, unaligned);

        // Main made the layer from the unaligned decode.
        assert!(LAYERS.regenerates(path, &legacy_base, &unaligned, legacy.clone()));
        // TCA off decodes exactly as main did: the layer stays.
        let again = develop(&frame, None);
        assert!(!LAYERS.regenerates(path, &again, &unaligned, legacy));
        // TCA on: the aligned decode finds no layer of its own (the AI queue and
        // exports check exactly this), makes one once, and then keeps it.
        assert!(!LAYERS.has_entry(&aligned, &source));
        assert!(LAYERS.regenerates(path, &aligned_base, &aligned, layer(&aligned_base)));
        assert!(!LAYERS.regenerates(path, &aligned_base, &aligned, layer(&legacy_base)));
        let stored = LAYERS.load(&aligned, &source).unwrap();
        let regenerated = red_shift(&stored.to_rgb32f());
        assert!(
            regenerated.abs() < 0.25,
            "regenerated layer reads {regenerated:+.3} px"
        );
        // Switching TCA off again finds the old layer, still valid for that decode.
        assert!(!LAYERS.regenerates(path, &again, &unaligned, layer(&aligned_base)));
    }

    /// #812: a thumbnail or a framing signature does not measure a new photo.
    #[test]
    fn thumbnails_and_framing_do_not_wait_for_a_measurement() {
        let dir = tempfile::tempdir().unwrap();
        let photo = dir.path().join("new.ARW");
        std::fs::write(&photo, b"not a real raw").unwrap();
        let path = photo.to_str().unwrap();
        let on = json!({ "autoLateralCa": true, "exposure": 0.3 });
        let measures = |extra: Value| {
            let mut recipe = on.clone();
            recipe
                .as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            auto_ca::enabled(&for_thumbnail(path, &recipe))
        };
        assert!(!measures(json!({})));
        assert!(measures(json!({ "aiDenoiseEnabled": true })));

        crate::export::export_framing::geometry_signature(path, &on);
        assert!(!auto_ca::is_measured(&photo), "the signature measured");
        // Once measured, here without a result, thumbnails use the answer.
        for_recipe(path, &on);
        assert!(auto_ca::is_measured(&photo));
        assert!(measures(json!({})));
    }

    /// `for_recipe` turns the alignment off exactly when the warp's TCA is off.
    /// (Unit tests have no Lensfun database, so the profile lookup itself is
    /// covered by the CC0 renders.)
    #[test]
    fn tca_is_active_only_when_switched_on_with_a_non_zero_amount() {
        assert!(tca_active(&json!({})));
        assert!(tca_active(
            &json!({ "lensTcaEnabled": true, "lensTcaAmount": 40 })
        ));
        assert!(!tca_active(&json!({ "lensTcaEnabled": false })));
        assert!(!tca_active(&json!({ "lensTcaAmount": 0 })));
        assert!(!tca_active(
            &json!({ "lensTcaEnabled": true, "lensTcaAmount": 0.0 })
        ));
        let user = crate::render::geometry::user_geometry_params(&json!({ "lensTcaAmount": 0 }));
        assert!(user.lens_tca_amount == 0.0);
    }

    /// The editor's decode recipe matches what `load_metadata` gives the
    /// frontend for a raw with no sidecar, including the auto-lens setting.
    #[test]
    fn editor_recipe_follows_the_auto_lens_setting() {
        let dir = tempfile::tempdir().unwrap();
        let raw = dir.path().join("fresh.ARW");
        std::fs::write(&raw, b"not decoded").unwrap();
        let path = raw.to_string_lossy().into_owned();
        let on = AppSettings::default();
        assert!(on.develop_defaults.auto_lens_correction);
        assert_eq!(
            editor_recipe(&path, &on)["lensCorrectionMode"],
            json!("auto")
        );

        let mut off = AppSettings::default();
        off.develop_defaults.auto_lens_correction = false;
        let recipe = editor_recipe(&path, &off);
        assert!(recipe.is_object());
        assert_ne!(recipe["lensCorrectionMode"], json!("auto"));
    }

    #[test]
    fn residual_of_the_same_profile_is_exactly_identity() {
        let tca = [1.0003, 0.9998, -2e-4, 1e-4, 3e-5, -1e-5];
        let decoded = LateralCa::from_lensfun(&tca, 1.3, 1.0);
        assert!(decoded.after(&decoded).is_identity());
    }
}
