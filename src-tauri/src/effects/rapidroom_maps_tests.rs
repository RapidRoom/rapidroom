use super::*;

#[test]
fn map_references_cannot_leave_the_cache_folder() {
    let dir = tempfile::tempdir().unwrap();
    let _cache = lock_cache_dir_for_test(dir.path().to_path_buf());
    let outside = dir.path().join("secret.png");
    RgbaImage::new(2, 2).save(&outside).unwrap();

    for name in [
        "../secret.png",
        "a/b.png",
        "/etc/passwd",
        outside.to_str().unwrap(),
        "..",
        "",
    ] {
        assert!(map_file_path(name).is_none(), "{name:?} must be refused");
        assert!(decode_data_url(&format!("{MAP_REFERENCE_PREFIX}{name}")).is_none());
    }

    let name = map_file_name(EffectMapKind::Depth, "abc");
    let path = map_file_path(&name).unwrap();
    assert_eq!(path.parent().unwrap(), dir.path().join("ai_maps"));
}

/// Maps are not colour images: Remove Chromatic Aberration must not shift
/// their red and blue channels, with or without the develop-time alignment.
#[test]
fn effect_maps_ignore_remove_chromatic_aberration() {
    use crate::adjustments::auto_ca::AutoCa;
    let fit = AutoCa {
        red: [0.0006, 0.0, 0.0],
        blue: [-0.0004, 0.0, 0.0],
        reach: 0.8,
    };
    let geometry = GeometryParams {
        lens_tca_auto: Some(fit),
        ..Default::default()
    };
    assert!(effect_map_geometry(Some(&geometry)).is_none());
}

/// Choosing Auto again changes only the version, but the picture is warped anew.
#[test]
fn a_reselected_auto_lens_warps_the_effect_maps_again() {
    let auto = |version: u64| {
        serde_json::json!({
            "lensCorrectionMode": "auto", "cameraLensCorrectionVersion": version,
        })
    };
    let map = format!("{SOURCE_SPACE_MAP_PREFIX}map");
    assert!(effect_map_key(&map, &auto(1)) != effect_map_key(&map, &auto(2)));
    let screen_space = "data:image/png;base64,map";
    assert!(effect_map_key(screen_space, &auto(1)) == effect_map_key(screen_space, &auto(2)));
}
