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
        left_out: Vec::new(),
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
    let settings = DevelopDefaultsSettings {
        camera_match: false,
        ..Default::default()
    };
    assert!(build(&settings, &[]).is_empty());
}

/// The one switch for "Match camera": on by default, for raws only.
#[test]
fn camera_match_is_the_only_default_of_an_uncustomised_raw() {
    let defaults = build(&DevelopDefaultsSettings::default(), &[]);
    let (overlay, source) = defaults.pick("raw", || None);
    let overlay = overlay.unwrap();
    assert_eq!(overlay.get(CAMERA_MATCH_KEY), Some(&json!(true)));
    assert_eq!(overlay.len(), 1);
    assert_eq!(source, DefaultsSource::Factory);
    assert!(defaults.pick("other", || None).0.is_none());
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

    let (overlay, source) = defaults.pick("raw", || camera(" Sony ", "\"ilce-7m4\""));
    let overlay = overlay.unwrap();
    assert_eq!(source, DefaultsSource::Camera);
    assert_eq!(overlay.get("contrast"), Some(&json!(20)));
    assert!(!overlay.contains_key("exposure"));
    assert_eq!(overlay.get("lensCorrectionMode"), Some(&json!("auto")));

    let (overlay, source) = defaults.pick("raw", || camera("Canon", "EOS R5"));
    assert_eq!(source, DefaultsSource::AllCameras);
    assert_eq!(overlay.unwrap().get("exposure"), Some(&json!(0.5)));

    let (overlay, source) = defaults.pick("raw", || None);
    assert_eq!(source, DefaultsSource::AllCameras);
    assert!(overlay.is_some());
}

#[test]
fn defaults_saved_in_2_9_are_still_the_defaults() {
    use crate::render::adjustment_utils::{default_adjustments, is_default_adjustments};
    let settings = DevelopDefaultsSettings {
        preset_id: Some("test".to_string()),
        auto_lens_correction: true,
        ..Default::default()
    };
    with_preset_settings(&settings, &json!({}), || {
        let raw = Path::new("/photos/a.ARW");
        let mut saved = default_adjustments(raw);
        assert_eq!(saved["cameraLensCorrectionVersion"], 3);
        assert!(is_default_adjustments(&saved, raw));
        saved["cameraLensCorrectionVersion"] = json!(2);
        assert!(is_default_adjustments(&saved, raw));
        saved["cameraLensCorrectionVersion"] = json!(1);
        assert!(!is_default_adjustments(&saved, raw));
    });
}

#[test]
fn a_preset_that_only_matches_the_camera_keeps_the_embedded_preview() {
    let settings = DevelopDefaultsSettings {
        preset_id: Some("test".to_string()),
        ..Default::default()
    };
    let raw = Path::new("/photos/a.arw");
    let check = |adjustments: Value, expected: bool| {
        with_preset_settings(&settings, &adjustments, || {
            assert_eq!(keeps_embedded_preview(raw), expected, "{adjustments}");
            assert_eq!(only_matches_camera(raw), expected, "{adjustments}");
        });
    };
    check(json!({ "cameraMatch": true }), true);
    check(
        json!({ "cameraMatch": true, "cameraProfile": null, "cameraProfileAmount": 100 }),
        true,
    );
    check(
        json!({ "cameraMatch": true, "cameraProfile": { "name": "Standard", "digest": "" }, "cameraProfileAmount": 100 }),
        false,
    );
    check(
        json!({ "cameraMatch": true, "cameraMatchAmount": 100 }),
        true,
    );
    check(
        json!({ "cameraMatch": true, "cameraMatchAmount": 40 }),
        false,
    );
    check(
        json!({ "cameraMatch": true, "cameraMatchAmount": 100, "exposure": 0.5 }),
        false,
    );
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
    let (overlay, source) = build(&settings, &presets).pick("raw", || camera("FUJIFILM", "X-T5"));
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
        camera_match: false,
        cameras: vec![rule("Sony", "ILCE-7M4", Some("deleted"))],
        ..Default::default()
    };
    let (overlay, source) = build(&settings, &presets).pick("raw", || camera("SONY", "ILCE-7M4"));
    assert_eq!(source, DefaultsSource::Camera);
    assert_eq!(overlay.unwrap().get("exposure"), Some(&json!(0.5)));

    let without_all_cameras = DevelopDefaultsSettings {
        preset_id: None,
        ..settings
    };
    let (overlay, _) =
        build(&without_all_cameras, &presets).pick("raw", || camera("SONY", "ILCE-7M4"));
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
        camera_match: false,
        cameras: vec![rule("Fujifilm", "X-T5", Some(""))],
        ..Default::default()
    };
    let (overlay, source) = build(&settings, &presets).pick("raw", || camera("FUJIFILM", "X-T5"));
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
    assert!(
        build(&settings, &presets)
            .pick("other", || None)
            .0
            .is_none()
    );
    settings.apply_to_non_raw = true;
    assert!(
        build(&settings, &presets)
            .pick("other", || None)
            .0
            .is_some()
    );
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
    let (overlay, _) = build(&settings, &presets).pick("raw", || panic!("camera read"));
    assert!(overlay.is_some());
}

#[test]
fn a_default_preset_without_a_camera_profile_keeps_the_embedded_preview() {
    let settings = DevelopDefaultsSettings {
        preset_id: Some("p".to_string()),
        ..Default::default()
    };
    let keeps = |profile: Value| {
        let preset = json!({ "toneMapper": "agx", "cameraMatch": false, "cameraProfile": profile });
        with_preset_settings(&settings, &preset, || {
            keeps_embedded_preview(Path::new("/photos/never-read.ARW"))
        })
    };
    assert!(keeps(Value::Null));
    assert!(!keeps(json!({ "name": "Standard" })));
}

/// The defaults show in every photo without edits, so a camera limit here would change pictures that
/// nobody touched.
#[test]
fn a_default_preset_made_for_one_camera_still_reaches_all_cameras() {
    let mut sony = preset("sony", json!({ "exposure": 0.5 }));
    sony.camera_model_restriction = Some("Sony ILCE-7CM2".to_string());
    let presets = vec![PresetItem::Preset(sony)];
    let defaults = build(
        &DevelopDefaultsSettings {
            preset_id: Some("sony".to_string()),
            cameras: vec![rule("Canon", "Canon EOS R5", Some("sony"))],
            ..Default::default()
        },
        &presets,
    );
    for camera in [
        camera("SONY", "ILCE-7CM2"),
        camera("Canon", "Canon EOS R5"),
        camera("FUJIFILM", "X-T5"),
        None,
    ] {
        let (overlay, _) = defaults.pick("raw", || camera);
        assert_eq!(overlay.unwrap().get("exposure"), Some(&json!(0.5)));
    }
}

#[test]
fn a_default_preset_from_lightroom_is_worked_out_for_each_kind_of_photo() {
    let mut adjustments = json!({ "exposure": 1.0, "grainAmount": 20 });
    let xmp = r#"<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description xmlns:crs="http://ns.adobe.com/camera-raw-settings/1.0/" crs:Exposure2012="+1.00" crs:Highlights2012="+100" crs:Temperature="4000"/></rdf:RDF>"#;
    crate::library::rapidroom_lightroom_numbers::mark(&mut adjustments, xmp);
    let settings = DevelopDefaultsSettings {
        preset_id: Some("lightroom".into()),
        apply_to_non_raw: true,
        ..Default::default()
    };
    with_preset_settings(&settings, &adjustments, || {
        for (path, key, value) in [
            ("/p/a.arw", "exposure", 0.8),
            ("/p/a.jpg", "highlights", 50.0),
            ("/p/a.tif", "exposure", 1.0),
        ] {
            let overlay = overlay(Path::new(path));
            let actual = overlay[key].as_f64().unwrap();
            assert!((actual - value).abs() < 0.05, "{path} {actual}");
            assert_eq!(overlay["grainAmount"], 20);
            assert!(!overlay.contains_key("lightroomNumbers"));
        }
        let raw = overlay(Path::new("/p/a.arw"));
        assert_eq!(raw["whiteBalance"]["temperature"], 4000.0);
        assert!(raw["whiteBalance"]["tint"].is_number());
        assert!(!overlay(Path::new("/p/a.jpg")).contains_key("whiteBalance"));
        assert!(start_in_file(Path::new("/p/a.nef")));
    });
}

/// #1370
#[test]
fn a_default_white_balance_is_a_distance_where_the_photo_does_not_say_its_own() {
    use crate::merge::white_balance::tests::merged_dng;
    let mut adjustments = json!({});
    let xmp = r#"<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description xmlns:crs="http://ns.adobe.com/camera-raw-settings/1.0/" crs:Temperature="4000" crs:Tint="+15"/></rdf:RDF>"#;
    crate::library::rapidroom_lightroom_numbers::mark(&mut adjustments, xmp);
    let settings = DevelopDefaultsSettings {
        preset_id: Some("lightroom".into()),
        ..Default::default()
    };
    let dir = tempfile::tempdir().unwrap();
    let merge = dir.path().join("merge.dng");
    std::fs::write(&merge, merged_dng("SONY", None)).unwrap();
    with_preset_settings(&settings, &adjustments, || {
        let known = overlay(Path::new("/p/a.nef"));
        assert_eq!(
            known["whiteBalance"],
            json!({ "temperature": 4000.0, "tint": 15.0 })
        );
        let assumed = overlay(&merge);
        assert_eq!(assumed["whiteBalance"], Value::Null);
        assert!((assumed["temperature"].as_f64().unwrap() + 45.4545).abs() < 1e-3);
        assert_eq!(assumed["tint"], 10.0);
        assert!(!start_in_file(Path::new("/p/a.nef")));
    });
}
