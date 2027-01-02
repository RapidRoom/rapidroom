//! Match Camera Amount: 100 % is the match as it was, 0 % is Match Camera off.
use super::*;
use crate::decode::baseline_exposure::RawExposure;
use crate::decode::camera_match::{CameraMatch, ColorMatch};
use crate::decode::white_balance::WhiteBalance;
use crate::render::image_processing::blend_images;
use crate::render::options::RenderOptions;
use crate::render::uniforms::get_all_adjustments_from_json;
use image::{DynamicImage, Rgb32FImage};
use serde_json::{Value, json};

fn matched_shot() -> AsShot {
    let color = ColorMatch {
        exposure: 3.0,
        matrix: [[2.0, 0.0, 0.0], [0.0, 2.0, 0.0], [0.0, 0.0, 2.0]],
    };
    AsShot {
        white_balance: WhiteBalance::reference(),
        light: crate::decode::as_shot::Light::Known,
        exposure: RawExposure {
            scene_referred: true,
            dng_baseline: Some(1.0),
            highlight_preservation: 0.0,
            camera_baseline: None,
        },
        source_peak: 1.0,
        camera_match: Some(CameraMatch {
            basic: color,
            agx: color,
            curve: std::array::from_fn(|i| i as f32),
        }),
        camera: None,
    }
}

fn edit(on: bool, amount: Option<f64>) -> Value {
    let mut edit = json!({ "baselineExposure": true, "toneMapper": "basic" });
    edit[CAMERA_MATCH_KEY] = on.into();
    if let Some(amount) = amount {
        edit[CAMERA_MATCH_AMOUNT_KEY] = amount.into();
    }
    edit
}

fn uniforms(edit: &Value) -> Vec<u8> {
    let all = get_all_adjustments_from_json(edit, true, matched_shot(), RenderOptions::default());
    bytemuck::bytes_of(&all).to_vec()
}

#[test]
fn all_of_it_is_the_match_as_it_was_and_none_of_it_is_match_camera_off() {
    assert_eq!(
        uniforms(&edit(true, Some(100.0))),
        uniforms(&edit(true, None))
    );
    assert_eq!(
        uniforms(&edit(true, Some(0.0))),
        uniforms(&edit(false, None))
    );
    let half = uniforms(&edit(true, Some(50.0)));
    assert_ne!(half, uniforms(&edit(true, None)));
    assert_ne!(half, uniforms(&edit(false, None)));
    // Without Match Camera the amount means nothing.
    assert_eq!(
        uniforms(&edit(false, Some(50.0))),
        uniforms(&edit(false, None))
    );
}

#[test]
fn the_exposure_goes_part_of_the_way() {
    let look = |edit: &Value| base_look(edit, true, matched_shot(), RenderOptions::default());
    let off = look(&edit(false, None)).exposure;
    let all = look(&edit(true, None)).exposure;
    assert_ne!(off, all);
    let quarter = look(&edit(true, Some(25.0)));
    assert!((quarter.exposure - (off + (all - off) * 0.25)).abs() < 1e-6);
    assert_eq!(quarter.camera_amount, 0.25);
}

#[test]
fn a_value_out_of_range_stays_within_the_slider() {
    for (stored, amount) in [
        (json!(-5), 0.0),
        (json!(250), 1.0),
        (json!("x"), 1.0),
        (Value::Null, 1.0),
    ] {
        assert_eq!(
            camera_match_amount(&json!({ CAMERA_MATCH_AMOUNT_KEY: stored })),
            amount
        );
    }
}

#[test]
fn thumbnails_blend_the_two_renderings() {
    let flat = |level: f32| {
        DynamicImage::ImageRgb32F(Rgb32FImage::from_pixel(2, 1, image::Rgb([level; 3])))
    };
    let blended = blend_images(flat(0.2), flat(1.0), 0.25).to_rgb32f();
    assert!(blended.iter().all(|value| (value - 0.4).abs() < 1e-6));
}

#[test]
fn a_raw_with_only_the_amount_changed_counts_as_edited() {
    crate::adjustments::develop_defaults::with_factory_settings(|| {
        let raw = std::path::Path::new("/photos/never-read.ARW");
        let edited = |amount: Option<u32>| {
            let mut adjustments = default_adjustments(raw);
            assert_eq!(adjustments[CAMERA_MATCH_KEY], true);
            match amount {
                Some(amount) => adjustments[CAMERA_MATCH_AMOUNT_KEY] = amount.into(),
                None => {
                    let map = adjustments.as_object_mut().unwrap();
                    map.remove(CAMERA_MATCH_AMOUNT_KEY);
                }
            }
            crate::metadata::sidecar::is_image_edited(&adjustments, raw, true, None)
        };
        assert!(edited(Some(40)));
        assert!(!edited(Some(100)));
        assert!(!edited(None));
    });
}
