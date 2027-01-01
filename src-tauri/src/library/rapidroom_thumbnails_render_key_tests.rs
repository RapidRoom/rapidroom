use super::*;

#[test]
fn size_and_pre_processing_settings_change_the_key_and_defaults_do_not() {
    let defaults = AppSettings::default();
    let key = |settings: &AppSettings| thumbnail_render_key(settings, true);
    // The default key keeps its old shape, so existing thumbnails stay valid.
    assert!(key(&defaults).ends_with(&format!("{:?}", defaults.always_decode_raw_thumbnails)));
    assert_eq!(key(&defaults), key(&AppSettings::default()));
    // A settings file written before these options existed holds `null` for them.
    let unset = AppSettings {
        small_thumbnail_resolution: None,
        medium_thumbnail_resolution: None,
        raw_highlight_compression: None,
        raw_preprocessing_color_nr: None,
        capture_sharpening: None,
        apply_preprocessing_to_non_raws: None,
        use_apple_raw9: None,
        remove_hot_pixels: None,
        ..AppSettings::default()
    };
    assert_eq!(key(&defaults), key(&unset));
    let changes: [fn(&mut AppSettings); 8] = [
        |s| s.medium_thumbnail_resolution = Some(1920),
        |s| s.small_thumbnail_resolution = Some(320),
        |s| s.raw_highlight_compression = Some(1.0),
        |s| s.raw_preprocessing_color_nr = Some(0.9),
        |s| s.capture_sharpening = Some(50.0),
        |s| s.apply_preprocessing_to_non_raws = Some(true),
        |s| s.use_apple_raw9 = Some(true),
        |s| s.remove_hot_pixels = Some(false),
    ];
    let mut seen = vec![key(&defaults)];
    for change in changes {
        let mut settings = AppSettings::default();
        change(&mut settings);
        let changed = key(&settings);
        assert!(!seen.contains(&changed), "{changed}");
        seen.push(changed);
    }
}

#[test]
fn cache_hash_of_one_file_differs_between_thumbnail_sizes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("photo.png");
    image::DynamicImage::new_rgb8(4, 4).save(&path).unwrap();
    let path = path.to_string_lossy().to_string();
    let larger = AppSettings {
        medium_thumbnail_resolution: Some(1920),
        ..AppSettings::default()
    };
    let a = compute_thumbnail_cache_hash(&path, b"{}", &AppSettings::default()).unwrap();
    let b = compute_thumbnail_cache_hash(&path, b"{}", &larger).unwrap();
    assert_ne!(a, b);
}

#[test]
fn only_camera_match_with_agx_gets_new_thumbnails() {
    let uses_agx_hue = |tone_mapper: &str, camera_match: bool, settings: &AppSettings| {
        let adjustments = serde_json::to_vec(&serde_json::json!({
            "toneMapper": tone_mapper, "cameraMatch": camera_match, "exposure": 0.5
        }))
        .unwrap();
        rapidroom_thumbnails::camera_match_with_agx(
            &adjustments,
            &thumbnail_render_key(settings, true),
        )
    };
    let defaults = AppSettings::default();
    let always = |curve: &str| AppSettings {
        tonemapper_override_enabled: Some(true),
        default_raw_tonemapper: Some(curve.into()),
        ..AppSettings::default()
    };
    assert!(uses_agx_hue("agx", true, &defaults));
    assert!(uses_agx_hue("basic", true, &always("agx")));
    assert!(!uses_agx_hue("agx", false, &defaults));
    assert!(!uses_agx_hue("basic", true, &defaults));
    assert!(!uses_agx_hue("agx", true, &always("basic")));
}

#[test]
fn only_two_vertical_guides_get_new_thumbnails() {
    let has_two = |guides: &[&str]| {
        let line = |kind: &&str| {
            serde_json::json!({
                "id": "a", "type": kind, "p1": { "x": 0.1, "y": 0.2 }, "p2": { "x": 0.2, "y": 0.9 }
            })
        };
        let lines: Vec<_> = guides.iter().map(line).collect();
        let adjustments = serde_json::to_vec(&serde_json::json!({
            "exposure": 0.5, "guidedPerspective": { "enabled": true, "lines": lines }
        }))
        .unwrap();
        rapidroom_thumbnails::two_vertical_guides(&adjustments)
    };
    assert!(has_two(&["vertical", "vertical"]));
    assert!(has_two(&[
        "horizontal",
        "vertical",
        "horizontal",
        "vertical"
    ]));
    assert!(!has_two(&["vertical", "horizontal", "horizontal"]));
    assert!(!has_two(&[]));
}

#[test]
fn only_neutral_raws_that_are_always_decoded_get_new_thumbnails() {
    let is_new = |adjustments: &[u8], always: bool, is_raw: bool| {
        let settings = AppSettings {
            always_decode_raw_thumbnails: Some(always),
            ..AppSettings::default()
        };
        rapidroom_thumbnails::neutral_decoded_raw(
            adjustments,
            &thumbnail_render_key(&settings, is_raw),
        )
    };
    // Without a sidecar, and with one that only holds a rating.
    assert!(is_new(b"", true, true));
    assert!(is_new(b"null", true, true));
    assert!(!is_new(br#"{"exposure":0.5}"#, true, true));
    assert!(!is_new(br#"{"cameraMatch":true}"#, true, true));
    assert!(!is_new(b"", false, true));
    assert!(!is_new(b"", true, false));
}
