use crate::decode::as_shot::AsShot;
use crate::decode::white_balance::{WhiteBalance, adaptation_log_gains};
use crate::render::options::RenderOptions;
use crate::render::uniforms::get_all_adjustments_from_json;
use serde_json::{Value, json};

const AS_SHOT: WhiteBalance = WhiteBalance {
    temperature: 4100.0,
    tint: 6.0,
};

/// Global and mask log gains, as the shader adds them up at full mask weight.
fn gains(mask: Value, photo: Value, is_raw: bool) -> ([f32; 3], [f32; 3]) {
    let mut edit = json!({"masks":[{"id":"m","name":"m","visible":true,"invert":false,"opacity":100,
        "adjustments":mask,
        "subMasks":[{"id":"s","type":"all","visible":true,"mode":"additive","parameters":{}}]}]});
    if !photo.is_null() {
        edit["whiteBalance"] = photo;
    }
    let as_shot = AsShot {
        white_balance: AS_SHOT,
        ..AsShot::reference()
    };
    let all = get_all_adjustments_from_json(&edit, is_raw, as_shot, RenderOptions::default());
    assert_eq!(all.mask_count, 1);
    let (g, m) = (all.global, all.mask_adjustments[0]);
    (
        [g.wb_log_gain_l, g.wb_log_gain_m, g.wb_log_gain_s],
        [m.wb_log_gain_l, m.wb_log_gain_m, m.wb_log_gain_s],
    )
}

fn absolute(temperature: f64, tint: f64) -> Value {
    json!({"whiteBalanceMode":"absolute","whiteBalance":{"temperature":temperature,"tint":tint}})
}

#[test]
fn the_photos_own_light_changes_nothing() {
    let photo = json!({"temperature":5550.0,"tint":-3.0});
    assert_eq!(gains(absolute(5550.0, -3.0), photo, true).1, [0.0; 3]);
    assert_eq!(gains(absolute(4100.0, 6.0), Value::Null, true).1, [0.0; 3]);
}

#[test]
fn the_photos_white_balance_does_not_move_an_absolute_mask() {
    let light = WhiteBalance {
        temperature: 3200.0,
        tint: 4.0,
    };
    let expected = adaptation_log_gains(AS_SHOT, light);
    for photo in [3000.0, 5500.0, 6500.0, 12000.0] {
        let photo = json!({"temperature":photo,"tint":10.0});
        let (global, mask) = gains(absolute(3200.0, 4.0), photo, true);
        for i in 0..3 {
            assert!((global[i] + mask[i] - expected[i]).abs() < 1e-6);
        }
    }
    // A relative mask does move with the photo.
    let blue = |photo: f64| {
        let photo = json!({"temperature":photo,"tint":10.0});
        let (global, mask) = gains(json!({"temperature":20}), photo, true);
        global[2] + mask[2]
    };
    assert!((blue(5500.0) - blue(12000.0)).abs() > 0.1);
}

#[test]
fn only_the_mode_on_a_raw_photo_opts_in() {
    let photo = json!({"temperature":5500.0,"tint":0.0});
    let relative = json!({"temperature":12,"tint":-7});
    let before = gains(relative, photo.clone(), true).1;
    assert_ne!(before, [0.0; 3]);
    // A Kelvin preset applied to a mask left this behind in older edits.
    let mut mask =
        json!({"temperature":12,"tint":-7,"whiteBalance":{"temperature":3200.0,"tint":0.0}});
    assert_eq!(gains(mask.clone(), photo.clone(), true).1, before);
    mask["whiteBalanceMode"] = json!("relative");
    assert_eq!(gains(mask.clone(), photo.clone(), true).1, before);
    mask["whiteBalanceMode"] = json!("absolute");
    assert_ne!(gains(mask.clone(), photo.clone(), true).1, before);
    assert_eq!(gains(mask.clone(), photo.clone(), false).1, before);
    mask["whiteBalance"] = Value::Null;
    assert_eq!(gains(mask, photo, true).1, before);
}
