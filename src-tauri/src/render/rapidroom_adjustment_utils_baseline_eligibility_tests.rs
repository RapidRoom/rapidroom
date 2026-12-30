use super::*;
use crate::decode::baseline_exposure::RawExposure;
use crate::decode::white_balance::WhiteBalance;
use crate::render::options::RenderOptions;
use crate::render::uniforms::get_all_adjustments_from_json;

#[test]
fn legacy_edits_keep_their_exposure_while_new_edits_follow_processing_settings() {
    let as_shot = AsShot {
        white_balance: WhiteBalance::reference(),
        exposure: RawExposure {
            scene_referred: true,
            dng_baseline: Some(0.25),
            highlight_preservation: 0.66,
            camera_baseline: None,
            compact_camera_baseline: None,
        },
        source_peak: 1.0,
        camera_match: None,
    };
    let render = RenderOptions {
        tonemapper_override: None,
        non_raw_tonemapper_override: None,
        baseline: BaselineOptions {
            baseline_exposure: Some(0.7),
            compensate_highlight_preservation: true,
        },
        output_space: crate::render::color_space::OutputColorSpace::default(),
        headroom: crate::render::hdr::Headroom::SDR,
    };
    let legacy = json!({"exposure":0.8});
    let legacy_render = get_all_adjustments_from_json(&legacy, true, as_shot, render);
    assert!((legacy_render.global.exposure - 1.0).abs() < 1e-6);
    let mut fresh = legacy.clone();
    mark_baseline_exposure(&mut fresh);
    let fresh_render = get_all_adjustments_from_json(&fresh, true, as_shot, render);
    // DNG BaselineExposure (0.25) replaces the fixed baseline (0.7), plus highlight preservation (0.66).
    assert!((fresh_render.global.exposure - 1.91).abs() < 1e-6);
    let mut without_dng = as_shot;
    without_dng.exposure.dng_baseline = None;
    let non_dng_render = get_all_adjustments_from_json(&fresh, true, without_dng, render);
    assert!((non_dng_render.global.exposure - 2.36).abs() < 1e-6);
    assert_eq!(fresh["exposure"], legacy["exposure"]);
    assert_eq!(
        effective_baseline_exposure(&legacy, as_shot, render.baseline),
        0.0
    );
    assert!(
        (effective_baseline_exposure(
            &fresh,
            as_shot,
            BaselineOptions {
                baseline_exposure: None,
                compensate_highlight_preservation: true,
            }
        ) - 0.66)
            .abs()
            < 1e-6
    );
    assert_eq!(
        effective_baseline_exposure(&fresh, as_shot, BaselineOptions::default()),
        0.0
    );
}

/// Edits saved before "Match camera" existed carry no `cameraMatch` key. They
/// must render exactly as before, on a raw that could be matched.
#[test]
fn edits_without_the_camera_match_key_ignore_an_available_match() {
    use crate::decode::camera_match::{CameraMatch, ColorMatch};
    let color = ColorMatch {
        exposure: 3.0,
        matrix: [[2.0, 0.0, 0.0], [0.0, 2.0, 0.0], [0.0, 0.0, 2.0]],
    };
    let unmatched = AsShot {
        white_balance: WhiteBalance::reference(),
        exposure: RawExposure {
            scene_referred: true,
            dng_baseline: Some(0.25),
            highlight_preservation: 0.0,
            camera_baseline: None,
            compact_camera_baseline: None,
        },
        source_peak: 1.0,
        camera_match: None,
    };
    let matched = AsShot {
        camera_match: Some(CameraMatch {
            basic: color,
            agx: color,
            curve: std::array::from_fn(|i| i as f32),
        }),
        ..unmatched
    };
    let render = RenderOptions::default();
    let uniforms = |adjustments: &Value, as_shot: AsShot| {
        let all = get_all_adjustments_from_json(adjustments, true, as_shot, render);
        bytemuck::bytes_of(&all).to_vec()
    };
    for tone_mapper in ["basic", "agx"] {
        let edit = json!({ "exposure": 0.8, "baselineExposure": true, "toneMapper": tone_mapper });
        assert_eq!(uniforms(&edit, matched), uniforms(&edit, unmatched));
        for off in [json!(false), Value::Null] {
            let mut edit = edit.clone();
            edit[CAMERA_MATCH_KEY] = off;
            assert_eq!(uniforms(&edit, matched), uniforms(&edit, unmatched));
        }
        let mut on = edit.clone();
        on[CAMERA_MATCH_KEY] = json!(true);
        assert_ne!(uniforms(&on, matched), uniforms(&on, unmatched));
    }
}

/// The RX100 VII got its baseline after photos had been edited without one.
#[test]
fn only_new_edits_get_the_rx100_vii_baseline() {
    let mut as_shot = AsShot::reference();
    as_shot.exposure.compact_camera_baseline = Some(-0.25);
    let exposure =
        |edit: &Value| effective_baseline_exposure(edit, as_shot, BaselineOptions::default());
    assert_eq!(exposure(&Value::Null), -0.25);
    assert_eq!(exposure(&base_default_adjustments()), -0.25);
    let older = json!({ "baselineExposure": true, "cameraExposureCompensation": true });
    assert_eq!(exposure(&older), 0.0);
    let mut pasted = base_default_adjustments();
    copy_exposure_policy(&older, &mut pasted);
    assert_eq!(exposure(&pasted), 0.0);
}
