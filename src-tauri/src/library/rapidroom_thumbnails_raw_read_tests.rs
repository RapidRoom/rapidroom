//! #714: browsing must not read raw headers. Match camera is a default of every raw since the
//! 1.7.4 sync, so "has develop defaults" no longer means that somebody set them up.
use super::*;
use crate::adjustments::develop_defaults::with_factory_settings;
use crate::decode::raw_processing::HEADER_READS;

fn header_reads(work: impl FnOnce()) -> usize {
    let before = HEADER_READS.get();
    work();
    HEADER_READS.get() - before
}

#[test]
fn looking_up_a_cached_thumbnail_reads_no_raw() {
    let dir = tempfile::tempdir().unwrap();
    let raw = dir.path().join("a.ARW");
    fs::write(&raw, b"raw").unwrap();
    let path = raw.to_string_lossy().into_owned();
    let settings = AppSettings::default();
    let rated: ImageMetadata = serde_json::from_str(r#"{"rating": 4}"#).unwrap();
    assert_eq!(rated.rating, 4);
    with_factory_settings(|| {
        let mut keys = Vec::new();
        let reads = header_reads(|| {
            // The grid, the catalog row and a rating without edits all look up the same file.
            keys.push(thumbnail_adjustment_bytes(&path));
            keys.push(thumbnail_adjustments(None, &raw));
            keys.push(thumbnail_adjustments(Some(&rated), &raw));
            assert!(compute_thumbnail_cache_hash(&path, &keys[0], &settings).is_some());
        });
        assert_eq!(reads, 0);
        assert!(String::from_utf8_lossy(&keys[0]).contains("cameraMatch"));
        assert!(keys.iter().all(|key| *key == keys[0]));
    });
    // Switching match camera off changes the look, so it changes the key.
    assert!(thumbnail_adjustments(None, &raw).is_empty());
}

#[test]
fn an_unedited_raw_shows_its_embedded_preview_without_a_header_read() {
    let Ok(corpus) = std::env::var("RAPIDROOM_CROP_CORPUS") else {
        return;
    };
    for entry in fs::read_dir(corpus).unwrap() {
        let path = entry.unwrap().path();
        if !path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("arw"))
        {
            continue;
        }
        with_factory_settings(|| {
            let reads = header_reads(|| {
                let look = unedited_look(None, &path).unwrap();
                assert!(untouched_thumbnail(&look, &AppSettings::default(), &path).is_some());
            });
            assert_eq!(reads, 0, "{}", path.display());
        });
    }
}

/// An in-camera aspect crop is a crop in the recipe, which used to force a full decode.
#[test]
fn an_in_camera_crop_does_not_rule_out_the_embedded_preview() {
    let raw = Path::new("/photos/a.ARW");
    with_factory_settings(|| {
        let look = unedited_look(None, raw).unwrap();
        assert!(look.get("crop").is_none());
        assert!(can_use_embedded_preview(
            &look,
            &AppSettings::default(),
            || panic!("no header read"),
            raw
        ));
        // A crop the person made still does.
        let mut edited = look.clone();
        edited["crop"] = serde_json::json!({"x":0,"y":0,"width":80,"height":80,"unit":"%"});
        assert!(unedited_look(Some(&edited), raw).is_none());
    });
}

/// Otherwise all unedited raws get a new thumbnail with the update, and those on a drive that
/// is not there show none (`LISTED_VALUES` in listing.rs).
#[test]
fn a_new_lens_version_keeps_the_thumbnails_of_2_9() {
    let raw = Path::new("/photos/a.ARW");
    let look = |version: u64| {
        serde_json::json!({
            "lensCorrectionMode": "auto",
            "cameraLensCorrectionVersion": version,
            "exposure": 0.5,
        })
    };
    assert_eq!(
        look_key(look(3), raw),
        serde_json::to_vec(&look(2)).unwrap()
    );
    assert_ne!(look_key(look(1), raw), look_key(look(2), raw));
    with_factory_settings(|| {
        let mut shown = unedited_look(None, raw).unwrap();
        if shown["lensCorrectionMode"] == "auto" {
            shown["cameraLensCorrectionVersion"] = serde_json::json!(2);
        }
        // The camera's own preview is shown, so the new way to fit strong colours changes nothing.
        assert_eq!(
            shown.as_object_mut().unwrap().remove("colorFitVersion"),
            Some(crate::render::rapidroom_color_fit::COLOR_FIT_VERSION.into())
        );
        assert_eq!(
            thumbnail_adjustments(None, raw),
            serde_json::to_vec(&shown).unwrap()
        );
    });
}

/// Without a moved slider versions 1 and 2 of the picture are the same. Start values of the
/// person's own are developed, so their thumbnail counts the version.
#[test]
fn the_new_sliders_keep_the_thumbnails_of_2_11() {
    use crate::adjustments::develop_defaults::{DevelopDefaultsSettings, with_preset_settings};
    let settings = DevelopDefaultsSettings {
        preset_id: Some("test".into()),
        ..Default::default()
    };
    let raw = Path::new("/photos/a.ARW");
    let look = |version: u64, contrast: u64| serde_json::json!({ "exposure": 0.5, "contrast": contrast, "colorFitVersion": version });
    with_preset_settings(&settings, &serde_json::json!({ "exposure": 0.5 }), || {
        assert_eq!(look_key(look(2, 0), raw), look_key(look(1, 0), raw));
        assert_ne!(look_key(look(1, 0), raw), look_key(look(0, 0), raw));
        assert_ne!(look_key(look(2, 15), raw), look_key(look(1, 15), raw));
    });
}
