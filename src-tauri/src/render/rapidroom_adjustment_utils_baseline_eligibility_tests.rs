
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
        },
        source_peak: 1.0,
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
