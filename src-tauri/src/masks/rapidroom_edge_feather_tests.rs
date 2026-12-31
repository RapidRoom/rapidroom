use super::*;
use crate::masks::ai::{AiBitmapCache, generate_ai_foreground_bitmap, generate_ai_sky_bitmap};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use image::Luma;
use serde_json::{Value, json};
use std::io::Cursor;

/// A broad block with a 12 pixels wide finger that leaves it on the right.
fn hand() -> GrayImage {
    GrayImage::from_fn(1200, 800, |x, y| {
        let palm = (200..600).contains(&x) && (150..650).contains(&y);
        let finger = (600..1000).contains(&x) && (394..406).contains(&y);
        Luma([if palm || finger { 255 } else { 0 }])
    })
}

fn feathered(mask: &GrayImage, feather: f32) -> GrayImage {
    let mut out = mask.clone();
    if let Some(outline) = Outline::measure(mask) {
        outline.feather(&mut out, feather, Object::Selected, |x, y| (x, y));
    }
    out
}

fn stored(mask: &GrayImage, extra: Value) -> Value {
    let mut png = Cursor::new(Vec::new());
    mask.write_to(&mut png, image::ImageFormat::Png).unwrap();
    let mut parameters = json!({"maskDataBase64": STANDARD.encode(png.into_inner())});
    for (key, value) in extra.as_object().unwrap() {
        parameters[key] = value.clone();
    }
    parameters
}

fn render(parameters: &Value, size: (u32, u32), scale: f32, crop: (f32, f32)) -> GrayImage {
    generate_ai_foreground_bitmap(parameters, size.0, size.1, scale, crop, None).unwrap()
}

#[test]
fn the_fade_lies_in_the_object() {
    let mask = hand();
    for feather in [10.0, 40.0, 75.0, 100.0] {
        let out = feathered(&mask, feather);
        for (x, y, before) in mask.enumerate_pixels() {
            let after = out.get_pixel(x, y)[0];
            // The brightest pixel of a glow: a quarter of the edit at the most.
            assert!(before[0] == 255 || after <= 64, "{after} at {x}, {y}");
        }
    }
}

#[test]
fn a_broad_edge_fades_as_far_as_the_slider_says() {
    let mask = hand();
    let row = |feather| -> Vec<u8> {
        let out = feathered(&mask, feather);
        (0..1200).map(|x| out.get_pixel(x, 250)[0]).collect()
    };
    // 4.5 % of 800 pixels, counted from the palm's left edge at x = 200.
    let wide = row(100.0);
    let from = 200 - (36.0 * OUTWARD) as usize - 2;
    let to = 200 + 36 + 2;
    assert_eq!((wide[from], wide[to]), (0, 255));
    assert!((1..64).contains(&wide[195]), "{}", wide[195]);
    assert!((1..255).contains(&wide[215]), "{}", wide[215]);
    assert!(wide[from..=to].windows(2).all(|pair| pair[0] <= pair[1]));
    // The slider's lower half stays narrow: 0.74 % of 800 pixels at 50.
    let narrow = row(50.0);
    assert_eq!((narrow[195], narrow[211]), (0, 255));
    assert!((1..255).contains(&narrow[201]));
}

#[test]
fn a_sky_fades_into_what_stands_in_front_of_it() {
    let inverted = |mask: &GrayImage| {
        let mut mask = mask.clone();
        image::imageops::invert(&mut mask);
        mask
    };
    let parameters = stored(
        &inverted(&hand()),
        json!({"feather": 90.0, "edgeFeather": true}),
    );
    let sky = generate_ai_sky_bitmap(&parameters, 1200, 800, 1.0, (0.0, 0.0), None).unwrap();
    assert_eq!(inverted(&sky), feathered(&hand(), 90.0));
    assert_ne!(sky, render(&parameters, (1200, 800), 1.0, (0.0, 0.0)));
}

#[test]
fn a_finger_neither_vanishes_nor_glows() {
    let out = feathered(&hand(), 100.0);
    for x in [800, 900] {
        assert!(out.get_pixel(x, 400)[0] > 200, "the finger at {x}");
        assert!(out.get_pixel(x, 380)[0] < 30, "beside the finger at {x}");
    }
}

#[test]
fn soft_areas_keep_their_values() {
    // Hair as a model leaves it: 40 % selected, far softer than the fade.
    let mask = GrayImage::from_fn(600, 400, |x, _| {
        Luma([match x {
            0..200 => 255,
            200..400 => 102,
            _ => 0,
        }])
    });
    for feather in [30.0, 100.0] {
        let out = feathered(&mask, feather);
        for x in 0..400 {
            let value = out.get_pixel(x, 200)[0];
            // No dark line along the outline either.
            assert!(value >= 100 || x > 370, "{value} at {x}, feather {feather}");
        }
        assert_eq!(out.get_pixel(350, 200)[0], 102);
    }
}

#[test]
fn a_mask_without_an_outline_is_left_alone() {
    for value in [0, 255] {
        let mask = GrayImage::from_pixel(64, 48, Luma([value]));
        assert!(Outline::measure(&mask).is_none());
    }
    let mask = GrayImage::from_fn(3, 1, |x, _| Luma([if x == 0 { 255 } else { 0 }]));
    assert!(feathered(&mask, 100.0).get_pixel(0, 0)[0] >= 128);
    let mask = hand();
    for feather in [0.0, -5.0, f32::NAN] {
        assert_eq!(feathered(&mask, feather), mask);
    }
}

#[test]
fn only_marked_masks_use_it() {
    let mask = hand();
    let size = mask.dimensions();
    let whole = |extra| render(&stored(&mask, extra), size, 1.0, (0.0, 0.0));
    let mut blurred = mask.clone();
    crate::masks::morphology::apply_grow_and_feather(&mut blurred, 30.0, 60.0, size.0, size.1);
    // An edit from before the new Feather renders bit for bit as it did.
    assert_eq!(whole(json!({"grow": 30.0, "feather": 60.0})), blurred);
    assert_eq!(whole(json!({"feather": 0.0, "edgeFeather": true})), mask);
    let edge = whole(json!({"feather": 60.0, "edgeFeather": true}));
    assert_eq!(edge, feathered(&mask, 60.0));
    assert_ne!(edge, whole(json!({"feather": 60.0})));
}

#[test]
fn crop_and_preview_size_do_not_change_it() {
    let mask = hand();
    let parameters = stored(&mask, json!({"feather": 80.0, "edgeFeather": true}));
    let whole = render(&parameters, (1200, 800), 1.0, (0.0, 0.0));
    // The palm's left edge lies just outside this crop.
    let crop = render(&parameters, (300, 200), 1.0, (205.0, 200.0));
    for (x, y, pixel) in crop.enumerate_pixels() {
        let expected = whole.get_pixel(x + 205, y + 200)[0];
        assert!(pixel[0].abs_diff(expected) <= 1, "at {x}, {y}");
    }
    let half = render(&parameters, (600, 400), 0.5, (0.0, 0.0));
    for (x, y, pixel) in half.enumerate_pixels() {
        let four = [(0, 0), (1, 0), (0, 1), (1, 1)].map(|(dx, dy)| {
            let pixel = whole.get_pixel(x * 2 + dx, y * 2 + dy);
            u32::from(pixel[0])
        });
        let full = (four.iter().sum::<u32>() / 4) as u8;
        assert!(
            pixel[0].abs_diff(full) <= 12,
            "{} / {full} at {x}, {y}",
            pixel[0]
        );
    }
}

#[test]
fn the_cache_gives_the_same_mask() {
    let mask = hand();
    let cache = Mutex::new(AiBitmapCache::default());
    for feather in [20.0, 70.0, 20.0] {
        let parameters = stored(&mask, json!({"feather": feather, "edgeFeather": true}));
        let cached =
            generate_ai_foreground_bitmap(&parameters, 1200, 800, 1.0, (0.0, 0.0), Some(&cache))
                .unwrap();
        assert_eq!(cached, render(&parameters, (1200, 800), 1.0, (0.0, 0.0)));
    }
}

/// `cargo test --release edge_feather_time -- --ignored --nocapture`
#[test]
#[ignore = "timing probe"]
fn edge_feather_time() {
    let small = hand();
    let mask = image::imageops::resize(&small, 7008, 4672, image::imageops::FilterType::Nearest);
    let start = std::time::Instant::now();
    let outline = Outline::measure(&mask).unwrap();
    println!("measure once: {:?}", start.elapsed());
    for (width, scale) in [(1752, 4.0), (7008, 1.0)] {
        let mut out = GrayImage::from_pixel(width, width * 2 / 3, Luma([255]));
        let start = std::time::Instant::now();
        outline.feather(&mut out, 50.0 + scale, Object::Selected, |x, y| {
            (x * scale, y * scale)
        });
        println!("one slider step, {width} wide: {:?}", start.elapsed());
    }
}
