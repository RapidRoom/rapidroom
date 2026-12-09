use super::*;
use crate::library::presets::{Preset, PresetFolder};

fn preset(id: &str, adjustments: Value) -> Preset {
    Preset {
        id: id.to_string(),
        name: id.to_string(),
        adjustments,
        include_masks: None,
        include_crop_transform: None,
        preset_type: None,
        curve_preset: None,
        description: None,
        favorite: None,
        camera_model_restriction: None,
        unavailable_reason: None,
    }
}

fn camera(make: &str, model: &str) -> Option<Camera> {
    Some(Camera {
        make: make.to_string(),
        model: model.to_string(),
    })
}

fn rule(make: &str, model: &str, preset_id: Option<&str>) -> CameraDefaults {
    CameraDefaults {
        make: make.to_string(),
        model: model.to_string(),
        preset_id: preset_id.map(str::to_string),
    }
}

#[test]
fn overlay_is_empty_without_customisation() {
    assert!(build_overlay(None, false, &[]).is_empty());
    assert!(build(&DevelopDefaultsSettings::default(), &[]).is_empty());
}

#[test]
fn overlay_takes_preset_from_folder_and_drops_per_image_keys() {
    let presets = vec![PresetItem::Folder(PresetFolder {
        id: "folder".to_string(),
        name: "folder".to_string(),
        children: vec![preset(
            "p1",
            json!({
                "exposure": 0.5,
                "masks": [{ "id": "m" }],
                "aiPatches": [],
                "crop": { "x": 10, "y": 10, "width": 100, "height": 100, "unit": "px" },
                "aspectRatio": 1.5,
            }),
        )],
    })];
    let overlay = build_overlay(Some("p1"), false, &presets);
    assert_eq!(overlay.get("exposure"), Some(&json!(0.5)));
    for key in ["masks", "aiPatches", "crop", "aspectRatio"] {
        assert!(!overlay.contains_key(key), "{key} should not be a default");
    }
}

#[test]
fn overlay_never_requests_ai_results() {
    let presets = vec![PresetItem::Preset(preset(
        "p1",
        json!({
            "aiDenoiseEnabled": true,
            "aiUpscaleEnabled": true,
            "lensBlurEnabled": true,
            "fogEnabled": true,
            "relightEnabled": true,
            "motionBlurDepthEnabled": true,
            "motionBlurAmount": 50,
            "exposure": 1.0,
        }),
    ))];
    let overlay = Value::Object(build_overlay(Some("p1"), false, &presets));
    assert!(!crate::ai::jobs::has_ai_results(&overlay));
    assert_eq!(overlay.get("exposure"), Some(&json!(1.0)));
}

#[test]
fn auto_lens_correction_overrides_preset_lens_settings() {
    let presets = vec![PresetItem::Preset(preset(
        "p1",
        json!({ "lensCorrectionMode": "manual", "contrast": 10 }),
    ))];
    let overlay = build_overlay(Some("p1"), true, &presets);
    assert_eq!(overlay.get("lensCorrectionMode"), Some(&json!("auto")));
    assert_eq!(overlay.get("lensDistortionEnabled"), Some(&json!(true)));
    assert_eq!(overlay.get("contrast"), Some(&json!(10)));
}

#[test]
fn missing_preset_falls_back_to_factory() {
    assert!(build_overlay(Some("gone"), false, &[]).is_empty());
}

#[test]
fn camera_preset_replaces_all_cameras_preset_and_keeps_lens_correction() {
    let presets = vec![
        PresetItem::Preset(preset("all", json!({ "exposure": 0.5 }))),
        PresetItem::Preset(preset("sony", json!({ "contrast": 20 }))),
    ];
    let settings = DevelopDefaultsSettings {
        preset_id: Some("all".to_string()),
        auto_lens_correction: true,
        cameras: vec![rule("SONY", "ILCE-7M4", Some("sony"))],
        ..Default::default()
    };
    let defaults = build(&settings, &presets);

    let (overlay, source) = defaults.pick(true, || camera(" Sony ", "\"ilce-7m4\""));
    let overlay = overlay.unwrap();
    assert_eq!(source, DefaultsSource::Camera);
    assert_eq!(overlay.get("contrast"), Some(&json!(20)));
    assert!(!overlay.contains_key("exposure"));
    assert_eq!(overlay.get("lensCorrectionMode"), Some(&json!("auto")));

    let (overlay, source) = defaults.pick(true, || camera("Canon", "EOS R5"));
    assert_eq!(source, DefaultsSource::AllCameras);
    assert_eq!(overlay.unwrap().get("exposure"), Some(&json!(0.5)));

    let (overlay, source) = defaults.pick(true, || None);
    assert_eq!(source, DefaultsSource::AllCameras);
    assert!(overlay.is_some());
}

#[test]
fn camera_rule_without_preset_uses_the_all_cameras_preset() {
    let presets = vec![PresetItem::Preset(preset(
        "all",
        json!({ "exposure": 0.5 }),
    ))];
    let settings = DevelopDefaultsSettings {
        preset_id: Some("all".to_string()),
        auto_lens_correction: true,
        cameras: vec![rule("Fujifilm", "X-T5", None)],
        ..Default::default()
    };
    let (overlay, source) = build(&settings, &presets).pick(true, || camera("FUJIFILM", "X-T5"));
    let overlay = overlay.unwrap();
    assert_eq!(source, DefaultsSource::Camera);
    assert_eq!(overlay.get("exposure"), Some(&json!(0.5)));
    assert_eq!(overlay.get("lensCorrectionMode"), Some(&json!("auto")));
}

#[test]
fn camera_rule_with_deleted_preset_uses_the_all_cameras_preset() {
    let presets = vec![PresetItem::Preset(preset(
        "all",
        json!({ "exposure": 0.5 }),
    ))];
    let settings = DevelopDefaultsSettings {
        preset_id: Some("all".to_string()),
        cameras: vec![rule("Sony", "ILCE-7M4", Some("deleted"))],
        ..Default::default()
    };
    let (overlay, source) = build(&settings, &presets).pick(true, || camera("SONY", "ILCE-7M4"));
    assert_eq!(source, DefaultsSource::Camera);
    assert_eq!(overlay.unwrap().get("exposure"), Some(&json!(0.5)));

    let without_all_cameras = DevelopDefaultsSettings {
        preset_id: None,
        ..settings
    };
    let (overlay, _) =
        build(&without_all_cameras, &presets).pick(true, || camera("SONY", "ILCE-7M4"));
    assert!(overlay.is_none());
}

#[test]
fn camera_rule_with_no_preset_means_factory_for_that_camera() {
    let presets = vec![PresetItem::Preset(preset(
        "all",
        json!({ "exposure": 0.5 }),
    ))];
    let settings = DevelopDefaultsSettings {
        preset_id: Some("all".to_string()),
        cameras: vec![rule("Fujifilm", "X-T5", Some(""))],
        ..Default::default()
    };
    let (overlay, source) = build(&settings, &presets).pick(true, || camera("FUJIFILM", "X-T5"));
    assert!(overlay.is_none());
    assert_eq!(source, DefaultsSource::Camera);
}

#[test]
fn partial_nested_preset_values_are_completed_from_factory() {
    let presets = vec![PresetItem::Preset(preset(
        "p1",
        json!({ "hsl": { "reds": { "hue": 10 } }, "rotation": 2.0 }),
    ))];
    let overlay = build_overlay(Some("p1"), false, &presets);
    let hsl = overlay.get("hsl").and_then(Value::as_object).unwrap();
    assert_eq!(hsl["reds"]["hue"], json!(10));
    assert_eq!(hsl["reds"]["saturation"], json!(0));
    assert!(hsl.contains_key("blues"));
    assert!(!overlay.contains_key("rotation"));
}

#[test]
fn baseline_only_adjustments_count_as_unedited() {
    use crate::render::adjustment_utils::is_unedited;
    assert!(is_unedited(&Value::Null));
    assert!(is_unedited(&json!({ "baselineExposure": true })));
    assert!(!is_unedited(&json!({ "baselineExposure": false })));
    assert!(!is_unedited(
        &json!({ "baselineExposure": true, "exposure": 0.5 })
    ));
}

#[test]
fn non_raw_files_get_factory_unless_enabled() {
    let presets = vec![PresetItem::Preset(preset(
        "all",
        json!({ "exposure": 0.5 }),
    ))];
    let mut settings = DevelopDefaultsSettings {
        preset_id: Some("all".to_string()),
        ..Default::default()
    };
    assert!(build(&settings, &presets).pick(false, || None).0.is_none());
    settings.apply_to_non_raw = true;
    assert!(build(&settings, &presets).pick(false, || None).0.is_some());
}

#[test]
fn camera_is_only_read_when_there_are_camera_rules() {
    let presets = vec![PresetItem::Preset(preset(
        "all",
        json!({ "exposure": 0.5 }),
    ))];
    let settings = DevelopDefaultsSettings {
        preset_id: Some("all".to_string()),
        ..Default::default()
    };
    let (overlay, _) = build(&settings, &presets).pick(true, || panic!("camera read"));
    assert!(overlay.is_some());
}

// #395: Remove CA is on in the fresh RAW recipe, under develop defaults, so a
// default preset (all cameras or one camera) that turns it off wins.
#[test]
fn a_default_preset_with_remove_ca_off_wins_over_the_fresh_raw_default() {
    use crate::adjustments::auto_ca::enabled;
    use crate::render::adjustment_utils::fresh_adjustments;
    let presets = vec![
        PresetItem::Preset(preset("off", json!({ "autoLateralCa": false }))),
        PresetItem::Preset(preset("tone", json!({ "exposure": 0.5 }))),
    ];
    let settings = DevelopDefaultsSettings {
        preset_id: Some("tone".to_string()),
        auto_lens_correction: true,
        cameras: vec![rule("Sony", "ILCE-7CM2", Some("off"))],
        ..Default::default()
    };
    let defaults = build(&settings, &presets);
    let with = |camera: Option<Camera>| {
        let mut adjustments = fresh_adjustments(true);
        if let (Some(overlay), _) = defaults.pick(true, || camera) {
            overlay_onto(&mut adjustments, &overlay);
        }
        adjustments
    };
    assert!(enabled(&fresh_adjustments(true)));
    assert!(!enabled(&fresh_adjustments(false)));
    assert!(enabled(&with(camera("Sony", "DSC-RX100M7"))));
    assert!(!enabled(&with(camera("Sony", "ILCE-7CM2"))));
}
