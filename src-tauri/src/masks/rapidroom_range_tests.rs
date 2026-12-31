use std::sync::Arc;

use image::{DynamicImage, GrayImage, Rgb, RgbImage};
use serde_json::{Value, json};

use super::*;
use crate::adjustments::lens_correction::LensProfile;
use crate::masks::generation::{
    MaskContent, SubMask, build_warped_image_for_masks, generate_sub_mask_bitmap,
};
use crate::masks::source::LazyMaskSource;
use crate::render::geometry::{GeometryParams, get_geometry_params_from_json};

/// A repeatable value in -1 to 1 for a pixel: the photo's noise.
fn noise(x: u32, y: u32, channel: u32) -> f32 {
    let mut h = x.wrapping_mul(0x9E37_79B1)
        ^ y.wrapping_mul(0x85EB_CA77)
        ^ channel.wrapping_mul(0xC2B2_AE3D);
    h = (h ^ (h >> 15)).wrapping_mul(0x2C1B_3C6D);
    h = (h ^ (h >> 12)).wrapping_mul(0x297A_2D39);
    ((h ^ (h >> 15)) as f32 / u32::MAX as f32) * 2.0 - 1.0
}

const SIZE: (u32, u32) = (2400, 1600);
const EDGE: u32 = 1100;
const SKY: [f32; 3] = [70.0, 110.0, 190.0];
const ROCK: [f32; 3] = [95.0, 85.0, 70.0];

/// Blue sky left of `EDGE`, rock right of it, with `amount` levels of noise.
fn photo(amount: f32) -> MaskSource {
    let image = RgbImage::from_fn(SIZE.0, SIZE.1, |x, y| {
        let base = if x < EDGE { SKY } else { ROCK };
        Rgb(std::array::from_fn(|c| {
            (base[c] + amount * noise(x, y, c as u32)).clamp(0.0, 255.0) as u8
        }))
    });
    MaskSource::full(Arc::new(DynamicImage::ImageRgb8(image)))
}

fn sub_mask(kind: &str, parameters: Value) -> SubMask {
    serde_json::from_value(json!({
        "id": "range", "type": kind, "visible": true, "parameters": parameters
    }))
    .unwrap()
}

fn render(kind: &str, parameters: Value, source: &MaskSource, scale: f32) -> GrayImage {
    let (w, h) = source.dimensions();
    generate_sub_mask_bitmap(
        &sub_mask(kind, parameters),
        (w as f32 * scale) as u32,
        (h as f32 * scale) as u32,
        scale,
        (0.0, 0.0),
        MaskContent {
            image: Some(source),
            ..Default::default()
        },
    )
    .unwrap()
}

fn sky(refine: f32) -> Value {
    json!({"rangeVersion": 2, "refine": refine, "samples": [{"x": 300, "y": 300, "reference": SKY}]})
}

/// Share of the sky below half and of the rock above a quarter, away from the edge.
fn faults(mask: &GrayImage, scale: f32) -> (f32, f32) {
    let edge = EDGE as f32 * scale;
    let (mut holes, mut leaks, mut left, mut right) = (0, 0, 0, 0);
    for (x, _, value) in mask.enumerate_pixels() {
        if (x as f32) < edge - 12.0 {
            left += 1;
            holes += (value.0[0] < 128) as u32;
        } else if x as f32 > edge + 12.0 {
            right += 1;
            leaks += (value.0[0] > 64) as u32;
        }
    }
    (holes as f32 / left as f32, leaks as f32 / right as f32)
}

#[test]
fn noise_leaves_no_speckles_in_a_colour_or_a_brightness_range() {
    let source = photo(60.0);
    let (holes, leaks) = faults(&render("color", sky(50.0), &source, 1.0), 1.0);
    assert!(holes < 1e-4 && leaks < 1e-4, "colour {holes} {leaks}");
    // With this noise the sky is at lightness 50, the rock at 40.
    let light = json!({"rangeVersion": 2, "minLuminance": 46, "maxLuminance": 100, "minFade": 3, "maxFade": 0});
    let (holes, leaks) = faults(&render("luminance", light, &source, 1.0), 1.0);
    assert!(holes < 5e-3 && leaks < 5e-3, "brightness {holes} {leaks}");
    // What a mask saved before does with the same photo.
    let old = json!({"targetX": 300, "targetY": 300, "reference": SKY, "tolerance": 22});
    let (holes, _) = faults(&render("color", old, &source, 1.0), 1.0);
    assert!(holes > 0.05, "the photo is noisy enough to tell: {holes}");
}

/// A colour near the limit is where noise shows first: half selected all over,
/// it must be one even grey and not dots of black and white.
#[test]
fn a_half_selected_colour_stays_even_in_a_noisy_photo() {
    let source = photo(60.0);
    let sky = |refine: f32| {
        let near = json!({"rangeVersion": 2, "refine": refine,
            "samples": [{"x": 300, "y": 300, "reference": [100, 110, 150]}]});
        let mask = render("color", near, &source, 0.5);
        let values: Vec<f32> = (0..500 * 700)
            .map(|i| f32::from(mask.get_pixel(20 + i % 500, 20 + i / 500).0[0]))
            .collect();
        let mean = values.iter().sum::<f32>() / values.len() as f32;
        let variance = values.iter().map(|v| (v - mean).powi(2)).sum::<f32>() / values.len() as f32;
        (mean, variance.sqrt())
    };
    let (mean, spread) = (4..40)
        .map(|step| sky(step as f32 * 2.5))
        .min_by(|a, b| (a.0 - 128.0).abs().total_cmp(&(b.0 - 128.0).abs()))
        .unwrap();
    assert!((78.0..178.0).contains(&mean), "half selected: {mean}");
    // 20 without the wider smoothing of noisy photos, 8 with it.
    assert!(spread < 12.0, "even: {spread} around {mean}");
}

#[test]
fn the_edge_stays_where_the_photo_has_it() {
    let mask = render("color", sky(50.0), &photo(6.0), 1.0);
    let row = |x: u32| mask.get_pixel(x, 800).0[0];
    assert!(row(EDGE - 4) > 200, "{}", row(EDGE - 4));
    assert!(row(EDGE + 3) < 55, "{}", row(EDGE + 3));
}

#[test]
fn previews_and_the_export_select_alike() {
    let source = photo(50.0);
    let export = render("color", sky(40.0), &source, 1.0);
    for scale in [0.25, 0.5, 0.8] {
        let preview = render("color", sky(40.0), &source, scale);
        let mut worst = 0u8;
        for (x, y, value) in preview.enumerate_pixels() {
            let at = ((x as f32 + 0.5) / scale, (y as f32 + 0.5) / scale);
            if (at.0 - EDGE as f32).abs() < 12.0 {
                continue;
            }
            let full = export.get_pixel(at.0 as u32, at.1 as u32).0[0];
            worst = worst.max(value.0[0].abs_diff(full));
        }
        assert!(worst <= 40, "at {scale}: {worst}");
    }
}

#[test]
fn each_sample_adds_its_colour() {
    let source = photo(10.0);
    let both = json!({"rangeVersion": 2, "refine": 50, "samples": [
        {"x": 300, "y": 300, "reference": SKY}, {"x": 2000, "y": 300, "reference": ROCK}]});
    let mask = render("color", both, &source, 0.5);
    let shown = [100, 1100].map(|x| mask.get_pixel(x, 100).0[0]);
    assert!(shown.iter().all(|v| *v > 240), "{shown:?}");
}

#[test]
fn a_sample_without_a_colour_reads_the_photo_in_its_frame() {
    let source = photo(10.0);
    // Turned a quarter, the rock's (2000, 300) of the source is shown elsewhere.
    let frame = RefineFrame {
        orientation: 1,
        ..Default::default()
    };
    let params = json!({"rangeVersion": 2, "refine": 30, "samples": [{"x": 1300, "y": 2000}]});
    let mask = generate_range_bitmap(
        "color",
        &params,
        800,
        1200,
        0.5,
        (0.0, 0.0),
        Some(&source),
        Some(frame),
    )
    .unwrap();
    assert!(mask.get_pixel(650, 1000).0[0] > 240, "the rock is below");
    assert!(mask.get_pixel(650, 100).0[0] < 10, "the sky is above");
}

#[test]
fn limits_and_fades_make_a_trapezoid() {
    let range = parse(
        "luminance",
        &json!({"minLuminance": 40, "maxLuminance": 60, "minFade": 10, "maxFade": 20}),
    );
    let Some(RangeV2::Luminance(limits)) = range else {
        panic!("{range:?}")
    };
    let at = |l| classify_lightness(limits, l);
    assert_eq!(
        [at(0.29), at(0.40), at(0.60), at(0.81)],
        [0.0, 1.0, 1.0, 0.0]
    );
    assert!((at(0.35) - 0.5).abs() < 1e-3 && (at(0.70) - 0.5).abs() < 1e-3);
    // Black and white stay in an open range.
    assert_eq!(classify_lightness([0.0, 0.0, 1.0, 1.0], 0.0), 1.0);
    assert_eq!(classify_lightness([0.0, 0.0, 1.0, 1.0], 1.0), 1.0);
}

#[test]
fn nothing_is_selected_before_the_first_pick() {
    for kind in ["color", "luminance"] {
        let fresh =
            json!({"rangeVersion": 2, "isInitialDraw": true, "targetX": -10000, "targetY": -10000});
        assert!(is_v2(kind, &fresh) && parse(kind, &fresh).is_none());
    }
}

/// Masks saved by 2.9 and before must render bit for bit as they did there:
/// checksums of 2.9's own functions (e25720a2f) on this photo.
#[test]
fn masks_saved_before_keep_every_bit() {
    let source = photo(40.0);
    let old = json!({"targetX": 300, "targetY": 300, "tolerance": 20, "grow": 10, "feather": 35,
        "rotation": 3, "flipHorizontal": false, "flipVertical": true, "orientationSteps": 0,
        "reference": SKY});
    let mut unpicked = old.clone();
    unpicked["reference"] = Value::Null;
    let sums = ["color", "luminance"].map(|kind| {
        [&old, &unpicked].map(|params| {
            blake3::hash(render(kind, params.clone(), &source, 0.5).as_raw()).to_hex()[..16]
                .to_string()
        })
    });
    assert_eq!(sums, OLD_CHECKSUMS);
}
const OLD_CHECKSUMS: [[&str; 2]; 2] = [
    ["3c1bae18048ec48d", "f38940607621396b"],
    ["be9e48564488233a", "99264d1946df4e82"],
];

/// 2.9 has no `rangeVersion`: it reads the fields beside it.
#[test]
fn an_older_build_shows_about_the_same_selection() {
    let source = photo(10.0);
    let mut light = json!({"rangeVersion": 2, "minLuminance": 42, "maxLuminance": 55, "minFade": 4, "maxFade": 10});
    let mut color = sky(50.0);
    for (kind, params) in [("luminance", &mut light), ("color", &mut color)] {
        add_fallback(kind, params.as_object_mut().unwrap());
        let mut old = params.clone();
        for key in ["rangeVersion", "samples", "minLuminance", "maxLuminance"] {
            old.as_object_mut().unwrap().remove(key);
        }
        assert!(!is_v2(kind, &old));
        let mask = render(kind, old, &source, 0.5);
        let (sky, rock) = (
            mask.get_pixel(200, 400).0[0],
            mask.get_pixel(1000, 400).0[0],
        );
        assert!(sky > 128 && rock < 64, "{kind}: {sky} {rock}");
    }
}

/// `RANGE_JOBS=<json> cargo test --release --lib range_jobs -- --ignored --nocapture`:
/// renders masks of real mask sources (PNG) for the measurements in
/// rapidroom/validation/1087-range-masks.
#[test]
#[ignore]
fn range_jobs() {
    let jobs: Value =
        serde_json::from_slice(&std::fs::read(std::env::var("RANGE_JOBS").unwrap()).unwrap())
            .unwrap();
    for group in jobs.as_array().unwrap() {
        let image = image::open(group["source"].as_str().unwrap()).unwrap();
        let source = MaskSource::full(Arc::new(image));
        for job in group["masks"].as_array().unwrap() {
            let kind = job["type"].as_str().unwrap();
            let scale = job["scale"].as_f64().unwrap() as f32;
            let start = std::time::Instant::now();
            let mask = render(kind, job["parameters"].clone(), &source, scale);
            let first = start.elapsed();
            let repeats = job["repeats"].as_u64().unwrap_or(0) as u32;
            let start = std::time::Instant::now();
            for _ in 0..repeats {
                render(kind, job["parameters"].clone(), &source, scale);
            }
            println!(
                "{} {:?} first {first:?}, then {:?}",
                job["out"],
                mask.dimensions(),
                start.elapsed() / repeats.max(1)
            );
            mask.save(job["out"].as_str().unwrap()).unwrap();
        }
    }
}

#[test]
fn a_mask_without_a_pick_gets_its_fields_for_older_builds() {
    for kind in ["color", "luminance"] {
        let mut mask = json!({"rangeVersion": 2, "isInitialDraw": true});
        add_fallback(kind, mask.as_object_mut().unwrap());
        assert!(mask.get("reference").is_none(), "{kind}: {mask}");
        assert!(parse(kind, &mask).is_none(), "{kind} selects nothing");
    }
}

/// The last selection is kept for the picture and the mask shown over it; it
/// must never answer for another one, nor for another photo.
#[test]
fn a_kept_selection_answers_only_for_itself() {
    let (source, fresh) = (photo(10.0), photo(10.0));
    let light = |high: u32| json!({"rangeVersion": 2, "minLuminance": 0, "maxLuminance": high, "minFade": 0, "maxFade": 5});
    let steps = [
        ("color", sky(20.0)),
        ("color", sky(80.0)),
        ("luminance", light(43)),
        ("luminance", light(90)),
        ("color", sky(20.0)),
    ];
    for (kind, params) in steps {
        let kept = render(kind, params.clone(), &source, 0.25);
        assert_eq!(kept, render(kind, params.clone(), &source, 0.25));
        // A thread of the pool works it out for itself.
        let alone = rayon::scope(|_| render(kind, params.clone(), &fresh, 0.25));
        assert_eq!(kept, alone, "{kind} {params}");
    }
    assert_ne!(
        render("color", sky(20.0), &source, 0.25),
        render("color", sky(80.0), &source, 0.25)
    );
}

/// The editor's and the export's picture of a photo with this geometry.
fn moved(base: &Arc<DynamicImage>, adjustments: &Value, masks: &Value) -> [MaskSource; 2] {
    let params = get_geometry_params_from_json("x.arw", adjustments);
    let lazy = |params: &GeometryParams| {
        MaskSource::lazy(Arc::new(LazyMaskSource::new(base.clone(), true, params)))
    };
    let unwarped = Unwarped::new(lazy(&params.without_moves()), None, &params);
    let masks = crate::masks::generation::parse_mask_definitions(masks);
    let export = build_warped_image_for_masks(base, 1.0, true, "x.arw", adjustments, &masks);
    [
        lazy(&params).with_unwarped(Some(Arc::new(unwarped))),
        export.unwrap(),
    ]
}

#[test]
fn a_mask_moves_with_the_geometry_alike_in_the_editor_and_the_export() {
    let light = [[0.05, 0.1, 0.4], [0.2, 0.12, 0.05]];
    let base = image::Rgb32FImage::from_fn(1200, 800, |x, y| {
        let base = light[(x >= 500) as usize];
        Rgb(std::array::from_fn(|c| {
            base[c] * (1.0 + 0.1 * noise(x, y, c as u32))
        }))
    });
    let base = Arc::new(DynamicImage::ImageRgb32F(base));
    let picked = color_at(&base, (200, 400));
    let color = json!({"rangeVersion": 2, "refine": 50, "samples": [{"x": 200, "y": 400, "reference": picked}]});
    let masks = json!({"masks": [{"id": "m", "name": "m", "visible": true, "invert": false,
        "adjustments": {}, "subMasks": [{"id": "s", "type": "color", "visible": true, "parameters": color}]}]});
    for adjustments in [
        json!({"transformVertical": 30, "transformDistortion": 20}),
        json!({"transformHorizontal": -40, "transformRotate": 3}),
    ] {
        let [editor, export] = moved(&base, &adjustments, &masks);
        for scale in [1.0, 0.3] {
            let mask = render("color", color.clone(), &editor, scale);
            assert_eq!(mask, render("color", color.clone(), &export, scale));
            // Bluer than red in the moved picture is where the mask has to be.
            let (mut wrong, mut selected) = (0, 0);
            for (x, y, value) in mask.enumerate_pixels() {
                let at = |v: u32| ((v as f32 + 0.5) / scale) as u32;
                let [r, _, b] = export.rgb8(at(x).min(1199), at(y).min(799));
                selected += (value.0[0] > 127) as u32;
                wrong += ((value.0[0] > 127) != (b > r)) as u32;
            }
            let share = wrong as f32 / (mask.width() * mask.height()) as f32;
            assert!(selected > 1000 && share < 0.01, "{adjustments}: {share}");
        }
    }
}

fn color_at(base: &Arc<DynamicImage>, (x, y): (u32, u32)) -> [u8; 3] {
    let params = get_geometry_params_from_json("x.arw", &json!({}));
    MaskSource::lazy(Arc::new(LazyMaskSource::new(base.clone(), true, &params))).rgb8(x, y)
}

#[test]
fn only_a_change_of_colours_makes_another_photo() {
    let photo = |adjustments: Value| {
        let params = get_geometry_params_from_json("x.arw", &adjustments);
        serde_json::to_string(&params.without_moves()).unwrap()
    };
    let plain = photo(json!({}));
    assert_eq!(
        plain,
        photo(json!({"transformVertical": 30, "transformDistortion": -20}))
    );
    assert_eq!(
        plain,
        photo(json!({"transformScale": 120, "lensDistortionAmount": 40}))
    );
    assert_ne!(
        plain,
        photo(json!({"transformVertical": 30, "lensVignetteAmount": 40}))
    );
}

/// A lens with dark corners and colour fringes; `moves` turns the photo as well.
fn lens(vignetting: f32, fringes: f32, moves: bool) -> GeometryParams {
    GeometryParams {
        lens: Some(LensProfile {
            tca: Some([1.002, 0.998, 0.0, 0.0, 0.0, 0.0]),
            vignetting: Some([-0.6, 0.2, -0.05]),
            vignetting_scale: 1.0,
            ..Default::default()
        }),
        lens_vignette_amount: vignetting,
        lens_tca_amount: fringes,
        rotate: if moves { 3.0 } else { 0.0 },
        ..Default::default()
    }
}

fn lazy(base: &Arc<DynamicImage>, params: &GeometryParams) -> Arc<LazyMaskSource> {
    Arc::new(LazyMaskSource::new(base.clone(), true, params))
}

/// A sky that gets darker to the right, with rocks in it.
fn landscape() -> Arc<DynamicImage> {
    let image = image::Rgb32FImage::from_fn(1200, 800, |x, y| {
        let sky = 0.6 - 0.4 * x as f32 / 1200.0;
        let colour = match (x / 150 + y / 100) % 3 {
            0 => [0.2, 0.12, 0.05],
            _ => [sky * 0.3, sky * 0.5, sky],
        };
        Rgb(std::array::from_fn(|c| {
            colour[c] * (1.0 + 0.05 * noise(x, y, c as u32))
        }))
    });
    Arc::new(DynamicImage::ImageRgb32F(image))
}

fn landscape_masks() -> [(&'static str, Value); 2] {
    [
        (
            "color",
            json!({"rangeVersion": 2, "refine": 50, "samples": [{"x": 300, "y": 50, "reference": [90, 130, 190]}]}),
        ),
        (
            "luminance",
            json!({"rangeVersion": 2, "minLuminance": 50, "maxLuminance": 100, "minFade": 10, "maxFade": 0}),
        ),
    ]
}

#[test]
fn a_lens_correction_changes_a_mask_alike_in_the_editor_and_the_export() {
    let base = landscape();
    let plain = MaskSource::lazy(lazy(&base, &GeometryParams::default()));
    let mut seen = Vec::new();
    for (vignetting, fringes, moves) in [
        (1.0, 1.0, false),
        (0.3, 0.0, false),
        (0.0, 2.0, false),
        (1.0, 1.0, true),
    ] {
        let params = lens(vignetting, fringes, moves);
        let with = |unwarped| {
            MaskSource::lazy(lazy(&base, &params)).with_unwarped(Some(Arc::new(unwarped)))
        };
        let photo = || MaskSource::lazy(lazy(&base, &params.without_moves()));
        let editor = with(Unwarped::new(photo(), Some(plain.clone()), &params));
        let export = with(Unwarped::of_picture(&base, true, 1.0, &params));
        // The whole corrected photo read again, as the grid stands for it.
        let read = with(Unwarped::new(photo(), None, &params));
        for (kind, mask) in landscape_masks() {
            for scale in [1.0, 0.3] {
                let made = render(kind, mask.clone(), &editor, scale);
                let case = format!("{kind} {vignetting} {fringes} {moves} {scale}");
                assert!(made == render(kind, mask.clone(), &export, scale), "{case}");
                let expected = render(kind, mask.clone(), &read, scale);
                let apart = made.iter().zip(expected.iter());
                let apart: u64 = apart.map(|(a, b)| a.abs_diff(*b) as u64).sum();
                let apart = apart as f64 / made.len() as f64;
                // Rounding to 8 bits, and the last row and column, which the
                // correction of the whole photo leaves black.
                assert!(apart < 1.0, "{case}: {apart} levels apart");
            }
            seen.push(render(kind, mask, &editor, 0.3));
        }
    }
    // Far more than that: the corrections do change what is selected.
    for (one, other) in [(0, 2), (1, 3)] {
        let apart = seen[one].iter().zip(seen[other].iter());
        let apart: u64 = apart.map(|(a, b)| a.abs_diff(*b) as u64).sum();
        assert!(apart > 5 * seen[one].len() as u64);
    }
}

#[test]
fn a_step_of_a_lens_slider_does_not_read_the_photo_again() {
    let base = landscape();
    let plain = lazy(&base, &GeometryParams::default());
    for (kind, mask) in landscape_masks() {
        for step in 0..3 {
            let params = lens(step as f32 * 0.4, 1.0 - step as f32 * 0.4, false);
            let photo = lazy(&base, &params);
            let unwarped = Unwarped::new(
                MaskSource::lazy(photo.clone()),
                Some(MaskSource::lazy(plain.clone())),
                &params,
            );
            let source = MaskSource::lazy(photo.clone()).with_unwarped(Some(Arc::new(unwarped)));
            render(kind, mask.clone(), &source, 0.1);
            assert_eq!(photo.rows_read(), 0, "{kind}, step {step}");
        }
    }
    assert_eq!(plain.rows_read(), 800);
}

#[test]
fn a_lens_correction_works_on_a_sliver_of_a_photo() {
    let base = Arc::new(DynamicImage::ImageRgb32F(image::Rgb32FImage::from_pixel(
        1200,
        1,
        Rgb([0.2, 0.3, 0.5]),
    )));
    let params = lens(1.0, 1.0, false);
    let plain = MaskSource::lazy(lazy(&base, &GeometryParams::default()));
    let photo = MaskSource::lazy(lazy(&base, &params));
    let unwarped = Unwarped::new(photo.clone(), Some(plain), &params);
    let source = photo.with_unwarped(Some(Arc::new(unwarped)));
    for (kind, mask) in landscape_masks() {
        render(kind, mask, &source, 0.1);
    }
}

#[test]
fn masks_made_inside_the_thread_pool_do_not_wait_for_each_other() {
    let (done, finished) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(3)
            .build()
            .unwrap();
        let source = photo(20.0);
        let masks: Vec<_> = pool.install(|| {
            (0..6)
                .into_par_iter()
                .map(|_| render("color", sky(50.0), &source, 0.2))
                .collect()
        });
        assert!(masks.windows(2).all(|pair| pair[0] == pair[1]));
        done.send(()).unwrap();
    });
    let wait = std::time::Duration::from_secs(120);
    finished
        .recv_timeout(wait)
        .expect("the masks were not finished");
}
