use super::*;

fn assert_curve_preset(items: &[PresetItem]) {
    assert_eq!(items.len(), 1);
    let PresetItem::Preset(preset) = &items[0] else {
        panic!("expected a curve preset");
    };
    assert_eq!(preset.curve_preset, Some(true));
    assert_eq!(preset.preset_type.as_deref(), Some("tool"));
    assert_eq!(preset.adjustments["curveMode"], "point");
    assert_eq!(preset.adjustments["pointCurves"]["red"][1]["y"], 150);
}

#[test]
fn curve_preset_survives_catalog_save_and_rrpreset_export_import() {
    let item = PresetItem::Preset(Preset {
        id: "signature".into(),
        name: "Signature".into(),
        description: None,
        adjustments: serde_json::json!({
            "curveMode": "point",
            "curves": {"red": [{"x": 0, "y": 0}, {"x": 128, "y": 150}]},
            "pointCurves": {"red": [{"x": 0, "y": 0}, {"x": 128, "y": 150}]},
            "parametricCurve": {}
        }),
        include_masks: Some(false),
        include_crop_transform: Some(false),
        preset_type: Some("tool".into()),
        curve_preset: Some(true),
        favorite: None,
        camera_model_restriction: None,
        unavailable_reason: None,
        left_out: Vec::new(),
    });
    let directory = tempfile::tempdir().unwrap();
    let catalog = directory.path().join("presets.json");
    save_presets_at(&catalog, &[item]).unwrap();
    for marker in [
        ".rapidroom-styles-v1",
        ".rapidroom-styles-replacement-v1",
        ".rapidroom-styles-replacement-v2",
    ] {
        fs::write(catalog.with_file_name(marker), "1\n").unwrap();
    }
    let saved = load_presets_at(&catalog).unwrap();
    assert_curve_preset(&saved);

    let export = directory.path().join("curves.rrpreset");
    handle_export_presets_to_file(saved, export.to_string_lossy().into_owned()).unwrap();
    let exported: Value = serde_json::from_slice(&fs::read(&export).unwrap()).unwrap();
    assert_eq!(exported["presets"][0]["preset"]["curvePreset"], true);
    let (imported, warnings) = parse_preset_file(export.to_str().unwrap()).unwrap();
    assert!(warnings.is_empty());
    assert_curve_preset(&imported);
}
