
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
