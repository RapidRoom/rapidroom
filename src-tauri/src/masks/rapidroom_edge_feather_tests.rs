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
    if let Some(outline) = Outline::measure(mask, Object::Selected) {
        outline.feather(&mut out, feather, |x, y| (x, y));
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
    // Nor where it leaves the palm.
    for feather in [50.0, 75.0, 100.0] {
        let out = feathered(&hand(), feather);
        for x in 500..990 {
            let value = out.get_pixel(x, 400)[0];
            assert!(value > 200, "{value} at {x}, feather {feather}");
        }
    }
}

#[test]
fn a_leg_of_a_large_photo_does_not_look_cut_off() {
    // 33 megapixels: a block of 2,000 pixels with a leg.
    for (leg, weakest_stretch) in [(20, 10), (60, 0)] {
        let mask = GrayImage::from_fn(7008, 4672, |x, y| {
            let body = (1500..3500).contains(&x) && (1500..3500).contains(&y);
            let leg = (3500..5500).contains(&x) && (2400..2400 + leg).contains(&y);
            Luma([if body || leg { 255 } else { 0 }])
        });
        for feather in [25.0, 50.0, 75.0] {
            let out = feathered(&mask, feather);
            let axis = (3000..5400).map(|x| out.get_pixel(x, 2400 + leg / 2)[0]);
            let weak = axis.filter(|value| *value < 200).count();
            assert!(weak <= weakest_stretch, "{weak}, {leg}, feather {feather}");
        }
    }
}

#[test]
fn a_part_of_any_width_stays_strong_where_it_leaves_a_body() {
    // The body's largest circles must not reach into the bar.
    for (bar, slant) in [
        (8.0_f32, 0.0_f32),
        (14.0, 0.3),
        (20.0, 0.3),
        (24.0, 0.0),
        (40.0, 0.3),
    ] {
        let middle = |x: f32| 1100.0 + (x - 2000.0) * slant;
        let across = slant.hypot(1.0);
        let mask = GrayImage::from_fn(7008, 4672, |x, y| {
            let (x, y) = (x as f32 + 0.5, y as f32 + 0.5);
            let body = ((x - 1100.0).abs() - 900.0).max((y - 1100.0).abs() - 900.0);
            let bar = if (1900.0..3000.0).contains(&x) {
                (y - middle(x)).abs() / across - bar / 2.0
            } else {
                FAR
            };
            Luma([((0.5 - body.min(bar)).clamp(0.0, 1.0) * 255.0) as u8])
        });
        let outline = Outline::measure(&mask, Object::Selected).unwrap();
        for feather in [25.0, 35.0, 50.0, 75.0, 100.0] {
            let mut out = mask.clone();
            outline.feather(&mut out, feather, |x, y| (x, y));
            let axis = (1800..2900).map(|x| out.get_pixel(x, middle(x as f32 + 0.5) as u32)[0]);
            let weak = axis.filter(|value| *value < 200).count();
            assert!(
                weak <= 16,
                "{weak} px, bar {bar}, slant {slant}, feather {feather}"
            );
        }
    }
}

#[test]
fn corners_and_teeth_fade_like_the_edge_beside_them() {
    // Teeth of 6 pixels along the left edge.
    let mask = GrayImage::from_fn(1200, 800, |x, y| {
        let left = if y / 8 % 2 == 0 { 200 } else { 206 };
        Luma([if x >= left && x < 900 && (150..650).contains(&y) {
            255
        } else {
            0
        }])
    });
    let out = feathered(&mask, 100.0);
    for y in 300..500 {
        let value = out.get_pixel(212, y)[0];
        assert!((60..180).contains(&value), "{value} at {y}");
    }
    // The two corners on the right.
    for y in [160, 639] {
        let value = out.get_pixel(889, y)[0];
        assert!(value < 160, "{value} in the corner at {y}");
    }
}

#[test]
fn a_sky_stays_even_above_thin_things() {
    // A roof with thin half-selected poles, as the model leaves scaffolding.
    let sky = |poles: bool| {
        GrayImage::from_fn(1200, 800, |x, y| {
            let pole = poles && (400..800).contains(&x) && x % 12 < 4 && y >= 560;
            Luma([if y >= 600 {
                0
            } else if pole {
                110
            } else {
                255
            }])
        })
    };
    let faded = |mask: &GrayImage| {
        let mut out = mask.clone();
        let outline = Outline::measure(mask, Object::NotSelected).unwrap();
        outline.feather(&mut out, 100.0, |x, y| (x, y));
        out
    };
    let out = faded(&sky(true));
    // The fade reaches 11 pixels out of what stands in front of the sky.
    for (x, y, pixel) in out.enumerate_pixels().filter(|(_, y, _)| *y < 545) {
        assert_eq!(pixel[0], 255, "at {x}, {y}");
    }
}

#[test]
fn a_soft_edge_gets_no_line_along_it() {
    // As a model leaves the edge of a 33-megapixel photo: a ramp of some pixels.
    for ramp in [6.0, 12.0, 24.0, 50.0] {
        let mask = GrayImage::from_fn(7008, 4672, |x, _| {
            let inside = ((x as f32 - 1000.0) / ramp + 0.5).clamp(0.0, 1.0);
            Luma([(255.0 * smoothstep(0.0, 1.0, inside)).round() as u8])
        });
        for feather in [2.0, 5.0, 10.0, 25.0, 35.0, 50.0, 75.0, 100.0] {
            let out = feathered(&mask, feather);
            // Towards the inside it only rises; 2 of 255 can't be seen.
            let mut highest = 0;
            for x in 800..1300 {
                let value = out.get_pixel(x, 2000)[0];
                highest = highest.max(value);
                assert!(highest - value <= 2, "ramp {ramp}, feather {feather}");
            }
        }
    }
}

#[test]
fn a_weak_halo_beside_a_crisp_outline_gets_no_line() {
    // As the model leaves an insect: crisp, with a halo of 20 % beside it. A broad body on the left,
    // a slanted leg of 10 pixels on the right.
    let mask = GrayImage::from_fn(7008, 4672, |x, y| {
        let body = x as f32 - 1500.0;
        let leg = 5.0 - (x as f32 - 3000.0 - 0.4 * y as f32).abs();
        Luma([match body.min(3000.0 - x as f32).max(leg) {
            inside if inside >= 0.0 => 255,
            inside if inside >= -12.0 => 50,
            _ => 0,
        }])
    });
    for feather in [5.0, 10.0, 25.0, 50.0, 100.0] {
        let out = feathered(&mask, feather);
        for y in (500..4000).step_by(7) {
            let axis = (3000.0 + 0.4 * y as f32).round() as u32;
            // The leg is as strong everywhere.
            let value = out.get_pixel(axis, y)[0];
            assert!(value >= 240, "{value} on the leg, {y}, feather {feather}");
            for x in (1489..1700).chain(axis - 14..axis + 14) {
                let (before, after) = (mask.get_pixel(x, y)[0], out.get_pixel(x, y)[0]);
                assert!(before < 50 || after >= 40, "{after}, feather {feather}");
            }
        }
    }
}

#[test]
fn a_thin_part_does_not_flicker_while_the_slider_moves() {
    // Bars of 20 to 60 pixels on a 33-megapixel photo.
    let bars = [20_u32, 28, 40, 60];
    let mask = GrayImage::from_fn(7008, 4672, |x, _| {
        let bar = bars.get((x / 1000) as usize);
        Luma([
            if bar.is_some_and(|bar| (500..500 + bar).contains(&(x % 1000))) {
                255
            } else {
                0
            },
        ])
    });
    let outline = Outline::measure(&mask, Object::Selected).unwrap();
    let kept = |feather: f32| {
        // A strip across the bars is enough.
        let mut strip = GrayImage::from_fn(7008, 1, |x, _| *mask.get_pixel(x, 2000));
        outline.feather(&mut strip, feather, |x, y| (x, y + 2000.0));
        let strip = strip.into_raw();
        let share = |(index, bar): (usize, &u32)| {
            let sum: u32 = strip[index * 1000..][..1000]
                .iter()
                .copied()
                .map(u32::from)
                .sum();
            100.0 * sum as f32 / (255 * bar) as f32
        };
        bars.iter().enumerate().map(share).collect::<Vec<_>>()
    };
    let steps: Vec<Vec<f32>> = (10..=100)
        .step_by(2)
        .map(|step| kept(step as f32))
        .collect();
    for (index, bar) in bars.iter().enumerate() {
        let gained = |pair: &[Vec<f32>]| (pair[1][index] - pair[0][index]).max(0.0);
        let swings: f32 = steps.windows(2).map(gained).sum();
        assert!(
            swings < 15.0,
            "bar {bar} gets {swings} % stronger on the way"
        );
    }
}

#[test]
fn a_slanted_edge_stays_straight() {
    for slant in [0.05_f32, 0.12, 0.27, 0.5, 0.8, 1.0] {
        // How far each pixel lies inside a straight edge.
        let inside = |x: u32, y: u32| {
            (x as f32 - 600.0 - slant * (y as f32 - 2300.0)) / (1.0 + slant * slant).sqrt()
        };
        let mask = GrayImage::from_fn(7008, 4672, |x, y| {
            Luma([(255.0 * (inside(x, y) + 0.5).clamp(0.0, 1.0)).round() as u8])
        });
        for feather in [10.0, 25.0] {
            let out = feathered(&mask, feather);
            // Pixels as far inside get the same value, wherever they lie along the edge.
            let mut values = [(255_u8, 0_u8); 8];
            for (x, y, pixel) in out.enumerate_pixels() {
                let depth = inside(x, y);
                if (2200..2500).contains(&y) && (1.0..8.0).contains(&depth) && depth.fract() < 0.1 {
                    let (least, most) = &mut values[depth as usize];
                    (*least, *most) = ((*least).min(pixel[0]), (*most).max(pixel[0]));
                }
            }
            for (depth, (least, most)) in values.iter().enumerate().skip(1) {
                let spread = most.saturating_sub(*least);
                assert!(
                    spread <= 40,
                    "{spread}, {depth} in, slant {slant}, {feather}"
                );
            }
        }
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
        assert!(Outline::measure(&mask, Object::Selected).is_none());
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
    let outline = Outline::measure(&mask, Object::Selected).unwrap();
    println!("measure once: {:?}", start.elapsed());
    for (width, scale) in [(1752, 4.0), (7008, 1.0)] {
        let mut out = GrayImage::from_pixel(width, width * 2 / 3, Luma([255]));
        let start = std::time::Instant::now();
        outline.feather(&mut out, 50.0 + scale, |x, y| (x * scale, y * scale));
        println!("one slider step, {width} wide: {:?}", start.elapsed());
    }
}
