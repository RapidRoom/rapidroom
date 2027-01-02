use super::*;
use std::sync::{Arc, Mutex};

fn loaded(path: &str, color: [u8; 3]) -> crate::app::state::LoadedImage {
    crate::app::state::LoadedImage {
        generation: 0,
        path: path.to_string(),
        image: Arc::new(image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
            2,
            2,
            image::Rgb(color),
        ))),
        is_exact: true,
        is_raw: false,
        as_shot: crate::decode::as_shot::AsShot::reference(),
        source_epoch: 0,
        has_gain_map: false,
        source_time: None,
        footage: false,
        lens_source: None,
        lateral_ca: None,
        file: None,
    }
}

#[test]
fn mask_keeps_the_photo_it_was_asked_about_when_another_opens_during_model_load() {
    let current = Mutex::new(Some(loaded("/a.raw", [255, 0, 0])));
    let source = capture_loaded_for_path(current.lock().unwrap().as_ref(), "/a.raw").unwrap();

    // The model is still loading; the user opens photo B.
    *current.lock().unwrap() = Some(loaded("/b.raw", [0, 0, 255]));

    // The command goes on with its own copy: A's pixels, A's key, A's source id.
    assert_eq!(source.path, "/a.raw");
    assert_eq!(source.image.to_rgb8().get_pixel(0, 0).0, [255, 0, 0]);
    assert_eq!(
        ai_cache_key(&source.path, &serde_json::json!({})),
        ai_cache_key("/a.raw", &serde_json::json!({}))
    );
    assert_ne!(
        ai_cache_key(&source.path, &serde_json::json!({})),
        ai_cache_key("/b.raw", &serde_json::json!({}))
    );

    // A command for A that starts after B was opened is refused instead of reading B.
    let refused = capture_loaded_for_path(current.lock().unwrap().as_ref(), "/a.raw");
    assert!(refused.is_err());
    assert!(capture_loaded_for_path(None, "/a.raw").is_err());
}

#[test]
fn a_virtual_copy_is_not_confused_with_its_original_or_another_copy() {
    let current = loaded("/a.raw?vc=first", [255, 0, 0]);
    assert!(capture_loaded_for_path(Some(&current), "/a.raw?vc=first").is_ok());
    assert!(capture_loaded_for_path(Some(&current), "/a.raw?vc=second").is_err());
    assert!(capture_loaded_for_path(Some(&current), "/a.raw").is_err());
}
