use super::*;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use image::{DynamicImage, ImageFormat};
use serde_json::json;
use std::io::Cursor;

#[test]
fn relight_caps_rendered_lights_in_visible_order() {
    let mut map = Cursor::new(Vec::new());
    DynamicImage::ImageRgba8(RgbaImage::new(2, 2))
        .write_to(&mut map, ImageFormat::Png)
        .unwrap();
    let normal_map = format!(
        "data:image/png;base64,{}",
        STANDARD.encode(map.into_inner())
    );
    let lights: Vec<_> = (0..40)
        .map(|index| json!({ "visible": index % 2 == 1, "x": index as f32 / 40.0 }))
        .collect();
    let mut adjustments = json!({
        "relightEnabled": true,
        "relightNormalMap": normal_map,
        "relightLights": lights,
    });
    let capped = prepare(&adjustments, None, (3000, 2000), None).unwrap();
    adjustments["relightLights"]
        .as_array_mut()
        .unwrap()
        .truncate(16);
    let expected = prepare(&adjustments, None, (3000, 2000), None).unwrap();
    assert_eq!(capped.lights.len(), 8);
    assert_eq!(capped.lights, expected.lights);
}
