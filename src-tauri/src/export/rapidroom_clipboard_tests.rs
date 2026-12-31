use image::DynamicImage;

use super::*;
use crate::app::settings::AppSettings;

fn last_used(fields: Value) -> Vec<ExportPreset> {
    let mut preset = serde_json::json!({
        "id": LAST_USED_PRESET_ID, "name": LAST_USED_PRESET_ID, "fileFormat": "tiff",
        "jpegQuality": 71, "enableResize": false, "resizeMode": "longEdge", "resizeValue": 2048,
        "dontEnlarge": true, "keepMetadata": true, "stripGps": false,
        "filenameTemplate": "{original_filename}", "enableWatermark": false,
        "watermarkScale": 10, "watermarkSpacing": 5, "watermarkOpacity": 75,
    });
    for (key, value) in fields.as_object().unwrap() {
        preset[key] = value.clone();
    }
    vec![serde_json::from_value(preset).unwrap()]
}

#[test]
fn the_copy_follows_the_last_export_but_never_carries_the_location() {
    let settings = clipboard_settings(&last_used(serde_json::json!({ "hdr": true }))).unwrap();
    assert_eq!(settings.jpeg_quality, 71);
    assert!(settings.keep_metadata);
    assert!(settings.strip_gps);
    // Serial numbers and the owner's name stay here, even after an export that kept them.
    assert!(settings.strip_private_metadata);
    assert!(!settings.hdr);
    let kept_private = last_used(serde_json::json!({ "stripPrivateMetadata": false }));
    assert!(
        clipboard_settings(&kept_private)
            .unwrap()
            .strip_private_metadata
    );

    let first_time = clipboard_settings(&[]).unwrap();
    assert!(first_time.strip_gps);
    assert!(first_time.strip_private_metadata);
    assert_eq!(first_time.jpeg_quality, 90);
}

#[test]
fn the_copy_is_srgb_whatever_the_last_export_used() {
    let image = DynamicImage::ImageRgb8(image::RgbImage::from_fn(16, 8, |x, y| {
        image::Rgb([x as u8 * 16, y as u8 * 32, 200])
    }));
    // Everything that decides the copy's pixels and profile: what the GPU renders into, and the
    // two files made from it.
    let copy = |space: OutputColorSpace| {
        let settings =
            clipboard_settings(&last_used(serde_json::json!({ "colorSpace": space }))).unwrap();
        let rendered = settings
            .render_options("jpg", &AppSettings::default(), true)
            .output_space;
        let file = |format| encode_image_to_bytes(&image, format, &settings, None, None).unwrap();
        (rendered, file("jpg"), file("png"))
    };
    let srgb = copy(OutputColorSpace::Srgb);
    assert_eq!(srgb.0, OutputColorSpace::Srgb);
    for space in [OutputColorSpace::DisplayP3, OutputColorSpace::ProPhotoRgb] {
        assert_eq!(copy(space), srgb, "{space:?}");
    }
}

#[test]
fn the_finished_canvas_stays_within_the_long_edge() {
    // (last export's settings, rendered photo) -> finished size on the clipboard
    for (fields, photo, expected) in [
        (serde_json::json!({}), (7008, 4672), (2560, 1707)),
        (serde_json::json!({}), (4672, 7008), (1707, 2560)),
        // A smaller photo is not enlarged.
        (serde_json::json!({}), (1200, 800), (1200, 800)),
        // The last export's smaller resize stays.
        (
            serde_json::json!({ "enableResize": true, "resizeValue": 1000 }),
            (7008, 4672),
            (1000, 667),
        ),
        (
            serde_json::json!({ "enableResize": true, "resizeValue": 4000 }),
            (7008, 4672),
            (2560, 1707),
        ),
        // A border counts towards the long side.
        (
            serde_json::json!({
                "enableBorder": true, "borderBasis": "longEdge",
                "borderHorizontalPercent": 5, "borderVerticalPercent": 5,
            }),
            (6000, 4000),
            (2560, 1784),
        ),
    ] {
        let mut settings = clipboard_settings(&last_used(fields.clone())).unwrap();
        cap_long_edge(&mut settings, photo.0, photo.1);
        assert_eq!(
            compute_export_output_size(photo.0, photo.1, &settings),
            expected,
            "{fields} on {photo:?}"
        );
    }
}

#[test]
fn a_second_copy_cancels_the_first() {
    let first = begin();
    assert!(still_wanted(&first).is_ok());
    let second = begin();
    assert!(still_wanted(&first).is_err());
    assert!(still_wanted(&second).is_ok());
}
