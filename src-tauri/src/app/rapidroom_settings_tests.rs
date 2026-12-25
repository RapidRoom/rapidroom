use super::*;

#[test]
fn shooting_info_setting_survives_save_and_old_settings_load() {
    let mut saved = serde_json::to_value(AppSettings::default()).unwrap();
    assert_eq!(saved["shootingInfoVisibility"], "always");
    saved
        .as_object_mut()
        .unwrap()
        .remove("shootingInfoVisibility");
    let old: AppSettings = serde_json::from_value(saved.clone()).unwrap();
    assert!(old.shooting_info_visibility.is_none());
    for mode in ["always", "hover", "off"] {
        saved["shootingInfoVisibility"] = serde_json::json!(mode);
        let loaded: AppSettings = serde_json::from_value(saved.clone()).unwrap();
        assert_eq!(loaded.shooting_info_visibility.as_deref(), Some(mode));
        assert_eq!(
            serde_json::to_value(loaded).unwrap()["shootingInfoVisibility"],
            mode
        );
    }
}

#[test]
fn a_partial_library_filter_does_not_block_saving_the_settings() {
    let mut saved = serde_json::to_value(AppSettings::default()).unwrap();
    for (key, value) in [
        ("sharpnessLevel", serde_json::json!("high")),
        ("denoiseStatus", serde_json::json!("marked")),
        ("dateMismatch", serde_json::json!(true)),
    ] {
        saved["filterCriteria"] = serde_json::json!({ key: value });
        let loaded: AppSettings = serde_json::from_value(saved.clone()).unwrap();
        let kept = serde_json::to_value(loaded).unwrap();
        assert_eq!(kept["filterCriteria"][key], value);
    }
}

#[test]
fn existing_preferences_do_not_enable_ai_control() {
    let mut saved = serde_json::to_value(AppSettings::default()).unwrap();
    saved.as_object_mut().unwrap().remove("mcpEnabled");
    saved["adjustmentDensity"] = serde_json::json!("compact");
    let settings: AppSettings = serde_json::from_value(saved).unwrap();
    assert!(!settings.mcp_enabled);
    assert_eq!(settings.adjustment_density.as_deref(), Some("compact"));
}

#[test]
fn adjustment_density_is_left_out_until_chosen() {
    let saved = serde_json::to_value(AppSettings::default()).unwrap();
    assert!(saved.get("adjustmentDensity").is_none());

    let reloaded: AppSettings = serde_json::from_value(saved).unwrap();
    assert!(reloaded.adjustment_density.is_none());
    let resaved = serde_json::to_value(reloaded).unwrap();
    assert!(resaved.get("adjustmentDensity").is_none());
}

#[test]
fn adjustment_density_round_trips() {
    let mut saved = serde_json::to_value(AppSettings::default()).unwrap();
    saved["adjustmentDensity"] = serde_json::json!("compact");

    let reloaded: AppSettings = serde_json::from_value(saved).unwrap();
    assert_eq!(reloaded.adjustment_density.as_deref(), Some("compact"));
}

#[test]
fn editor_canvas_background_round_trips() {
    let mut saved = serde_json::to_value(AppSettings::default()).unwrap();
    saved["editorCanvasBackground"] = serde_json::json!("white");

    let reloaded: AppSettings = serde_json::from_value(saved).unwrap();
    assert_eq!(reloaded.editor_canvas_background.as_deref(), Some("white"));
    assert_eq!(
        serde_json::to_value(reloaded).unwrap()["editorCanvasBackground"],
        "white"
    );
}

#[test]
fn baseline_exposure_is_on_by_default_but_keeps_a_saved_choice() {
    assert!(AppSettings::default().enable_baseline_exposure);

    let mut saved = serde_json::to_value(AppSettings::default()).unwrap();
    let object = saved.as_object_mut().unwrap();
    object.remove("enableBaselineExposure");
    let missing: AppSettings = serde_json::from_value(saved.clone()).unwrap();
    assert!(missing.enable_baseline_exposure);

    saved["enableBaselineExposure"] = serde_json::json!(false);
    let turned_off: AppSettings = serde_json::from_value(saved).unwrap();
    assert!(!turned_off.enable_baseline_exposure);
}

#[test]
fn malformed_settings_are_preserved_and_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    let original = br#"{"theme":"dark",}"#;
    fs::write(&path, original).unwrap();

    let error = read_settings_file(&path).unwrap_err();
    let backups: Vec<_> = fs::read_dir(dir.path())
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.file_name()
                .unwrap()
                .to_string_lossy()
                .contains(".corrupt-")
        })
        .collect();
    assert_eq!(backups.len(), 1);
    assert_eq!(fs::read(&backups[0]).unwrap(), original);
    assert!(error.contains(backups[0].to_string_lossy().as_ref()));
    assert_eq!(fs::read(&path).unwrap(), original);

    // Every later read of the same broken file reuses that backup.
    for _ in 0..3 {
        read_settings_file(&path).unwrap_err();
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    let count = fs::read_dir(dir.path())
        .unwrap()
        .filter(|entry| {
            entry
                .as_ref()
                .unwrap()
                .file_name()
                .to_string_lossy()
                .contains(".corrupt-")
        })
        .count();
    assert_eq!(count, 1);
}
