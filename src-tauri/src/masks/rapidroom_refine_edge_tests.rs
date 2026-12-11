use std::sync::Arc;

use image::{DynamicImage, GrayImage, Luma, Rgb, RgbImage};
use serde_json::json;

use super::*;
use crate::masks::generation::{MaskContent, MaskDefinition, generate_mask_bitmap};

const W: u32 = 2048;
const H: u32 = 48;
const EDGE: u32 = 1024;

/// Dark green left of `EDGE`, light red right of it: a step in every channel.
fn step_photo() -> MaskSource {
    let image = RgbImage::from_fn(W, H, |x, _| {
        if x < EDGE {
            Rgb([30, 70, 25])
        } else {
            Rgb([220, 120, 110])
        }
    });
    MaskSource::full(Arc::new(DynamicImage::ImageRgb8(image)))
}

fn hard_mask(at: u32) -> GrayImage {
    GrayImage::from_fn(W, H, |x, _| Luma([if x < at { 0 } else { 255 }]))
}

fn row(mask: &GrayImage) -> Vec<u8> {
    (0..W).map(|x| mask.get_pixel(x, H / 2)[0]).collect()
}

fn definition(refine: Option<f32>) -> MaskDefinition {
    let mut value = json!({
        "id": "m", "name": "Mask", "visible": true, "invert": false, "opacity": 100,
        "adjustments": {},
        "subMasks": [{
            "id": "r", "type": "rectangle", "visible": true, "invert": false, "opacity": 100,
            "mode": "additive",
            "parameters": {
                "centerX": 1536.0, "centerY": 24.0, "width": 1036.0, "height": 800.0,
                "rotation": 0.0, "feather": 0.0, "roundness": 0.0
            }
        }]
    });
    if let Some(refine) = refine {
        value["refineEdge"] = json!(refine);
    }
    serde_json::from_value(value).unwrap()
}

#[test]
fn an_old_mask_reads_as_unrefined_and_saves_without_the_field() {
    let old = definition(None);
    assert_eq!(old.refine_edge, 0.0);
    assert!(!old.requires_warped_image());
    let saved = serde_json::to_value(&old).unwrap();
    assert!(saved.get("refineEdge").is_none());
    assert_eq!(definition(Some(40.0)).refine_edge, 40.0);
}

#[test]
fn zero_is_byte_identical_to_the_unrefined_mask() {
    let source = step_photo();
    let adjustments = json!({ "exposure": 1.0 });
    let today = generate_mask_bitmap(
        &definition(None),
        W,
        H,
        1.0,
        (0.0, 0.0),
        MaskContent::default(),
    )
    .unwrap();
    for refine in [None, Some(0.0)] {
        let with_photo = generate_mask_bitmap(
            &definition(refine),
            W,
            H,
            1.0,
            (0.0, 0.0),
            MaskContent::of(&adjustments, Some(&source)),
        )
        .unwrap();
        assert_eq!(with_photo.as_raw(), today.as_raw());
    }
    let mut mask = hard_mask(1000);
    let before = mask.clone();
    refine_mask(
        &mut mask,
        0.0,
        &source,
        RefineFrame::default(),
        1.0,
        (0.0, 0.0),
    );
    assert_eq!(mask.as_raw(), before.as_raw());
}

/// A hard edge drawn 6 px short of the photo's step lands on the step.
#[test]
fn a_hard_edge_snaps_to_the_photos_edge() {
    let source = step_photo();
    // At 25 the window is about 10 px: the edge moves toward the photo's but
    // need not reach it; from 50 up it lands on it.
    for (amount, reach) in [(25.0, 4), (50.0, 1), (60.0, 1), (100.0, 1)] {
        let mut mask = hard_mask(EDGE - 6);
        refine_mask(
            &mut mask,
            amount,
            &source,
            RefineFrame::default(),
            1.0,
            (0.0, 0.0),
        );
        let row = row(&mask);
        let half = row.iter().position(|v| *v >= 128).unwrap() as u32;
        assert!(
            (EDGE - reach..=EDGE + 1).contains(&half),
            "amount {amount}: half way at {half}"
        );
        // The strip drawn on the wrong side drops under half; what is left of
        // it is spread thin over the window. Far from the edge nothing moves.
        if reach == 1 {
            assert!(row[EDGE as usize - 3] < 128, "{}", row[EDGE as usize - 3]);
            assert!(row[EDGE as usize + 3] > 200, "{}", row[EDGE as usize + 3]);
        }
        assert_eq!(row[100], 0);
        assert_eq!(row[1900], 255);
    }
    // The same through a mask definition, after the shapes are combined.
    let adjustments = json!({});
    let refined = generate_mask_bitmap(
        &definition(Some(50.0)),
        W,
        H,
        1.0,
        (0.0, 0.0),
        MaskContent::of(&adjustments, Some(&source)),
    )
    .unwrap();
    let half = row(&refined).iter().position(|v| *v >= 128).unwrap() as u32;
    assert!((EDGE - 1..=EDGE + 1).contains(&half), "half way at {half}");
}

/// The same step in hue alone, lightness equal on both sides, still holds.
#[test]
fn an_edge_in_hue_alone_holds_the_mask() {
    // Oklab lightness of the two within 0.01.
    let image = RgbImage::from_fn(W, H, |x, _| {
        if x < EDGE {
            Rgb([60, 140, 60])
        } else {
            Rgb([190, 100, 95])
        }
    });
    let source = MaskSource::full(Arc::new(DynamicImage::ImageRgb8(image)));
    let mut mask = hard_mask(EDGE - 5);
    refine_mask(
        &mut mask,
        60.0,
        &source,
        RefineFrame::default(),
        1.0,
        (0.0, 0.0),
    );
    let half = row(&mask).iter().position(|v| *v >= 128).unwrap() as u32;
    assert!((EDGE - 1..=EDGE + 1).contains(&half), "half way at {half}");
}

/// On a flat photo the hard edge becomes a ramp centred where it was.
#[test]
fn on_a_flat_photo_the_edge_becomes_a_ramp() {
    let image = RgbImage::from_pixel(W, H, Rgb([120, 150, 200]));
    let source = MaskSource::full(Arc::new(DynamicImage::ImageRgb8(image)));
    let mut mask = hard_mask(EDGE);
    refine_mask(
        &mut mask,
        50.0,
        &source,
        RefineFrame::default(),
        1.0,
        (0.0, 0.0),
    );
    let row = row(&mask);
    let at = |x: u32| row[x as usize] as i32;
    assert!((at(EDGE) - 128).abs() < 20 && (at(EDGE - 1) - 128).abs() < 20);
    assert!(at(EDGE - 8) > 10 && at(EDGE + 8) < 245);
    assert_eq!(at(EDGE - 60), 0);
    assert_eq!(at(EDGE + 60), 255);
}

/// Whatever the mask and the photo, the filter's output stays in 0 to 1.
#[test]
fn the_result_stays_in_zero_to_one() {
    let (w, h) = (97usize, 61usize);
    let mut seed = 0x2545_f491_u32;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed as f32 / u32::MAX as f32
    };
    let guide: Vec<[f32; 3]> = (0..w * h)
        .map(|_| [next(), next() * 0.4 - 0.2, next() * 0.4 - 0.2])
        .collect();
    let mask: Vec<f32> = (0..w * h).map(|_| (next() > 0.5) as u8 as f32).collect();
    for (r, s) in [(1, 1), (4, 1), (9, 2), (20, 5)] {
        let out = refine_edge_fast(&guide, &mask, w, h, r, 1e-5, s);
        assert!(out.iter().all(|v| (0.0..=1.0).contains(v)), "r {r}");
    }
}

/// Timing at 24 MP (6000 x 4000): `cargo test --lib refine_edge_timing -- --ignored --nocapture`.
#[test]
#[ignore]
fn refine_edge_timing_24mp() {
    let (w, h) = (6000u32, 4000u32);
    let image = RgbImage::from_fn(w, h, |x, y| {
        let v = ((x / 7 + y / 5) % 200) as u8;
        Rgb([v, 255 - v, (x % 256) as u8])
    });
    let source = MaskSource::full(Arc::new(DynamicImage::ImageRgb8(image)));
    let mask = GrayImage::from_fn(w, h, |x, y| {
        let (dx, dy) = (x as f32 - 3000.0, y as f32 - 2000.0);
        Luma([if dx * dx + dy * dy < 1500.0 * 1500.0 {
            255
        } else {
            0
        }])
    });
    for amount in [1.0, 50.0, 100.0] {
        let mut refined = mask.clone();
        let start = std::time::Instant::now();
        refine_mask(
            &mut refined,
            amount,
            &source,
            RefineFrame::default(),
            1.0,
            (0.0, 0.0),
        );
        println!("refine {amount}: {:?}", start.elapsed());
    }
}
