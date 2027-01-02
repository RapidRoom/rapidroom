use super::*;
use std::sync::Arc;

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
fn captured_map_source_survives_selection_during_model_initialization() {
    let mut current = Some(loaded("/a.raw", [255, 0, 0]));
    let source = capture_map_source(current.as_ref(), "/a.raw").unwrap();
    current = Some(loaded("/b.raw", [0, 0, 255]));
    assert_eq!(source.path, "/a.raw");
    assert_eq!(source.image.to_rgb8().get_pixel(0, 0).0, [255, 0, 0]);
    assert!(capture_map_source(current.as_ref(), "/a.raw").is_err());
    assert!(capture_map_source(None, "/a.raw").is_err());
    let response = serde_json::to_value(GeneratedImageMap {
        image_path: source.path,
        data_url: "map-from-a".to_string(),
    })
    .unwrap();
    assert_eq!(response["imagePath"], "/a.raw");
    assert_eq!(response["dataUrl"], "map-from-a");
}

#[test]
fn map_source_preserves_virtual_copy_identity() {
    let current = loaded("/a.raw?vc=first", [255, 0, 0]);
    assert!(capture_map_source(Some(&current), "/a.raw?vc=first").is_ok());
    assert!(capture_map_source(Some(&current), "/a.raw?vc=second").is_err());
    assert!(capture_map_source(Some(&current), "/a.raw").is_err());
}
