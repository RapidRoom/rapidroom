use super::*;
use crate::ai::denoise;
use half::f16;
use image::Rgb32FImage;
use serde_json::json;
use std::collections::hash_map::DefaultHasher;

const SIZE: (u32, u32) = (600, 400);

fn radial(mix: f64) -> Value {
    json!({
        "id": "m", "name": "m", "visible": true, "invert": false, "opacity": 100.0,
        "adjustments": { "aiDenoiseMix": mix },
        "subMasks": [{
            "id": "s", "type": "radial", "visible": true, "mode": "additive",
            "parameters": {
                "centerX": 230.0, "centerY": 250.0, "radiusX": 90.0, "radiusY": 60.0,
                "rotation": 0.0, "feather": 0.5
            }
        }]
    })
}

fn mix(adjustments: &Value, amount: f32) -> Option<Mix> {
    let unused = || unreachable!("no colour or luminance mask");
    Mix::new(unused, SIZE, SIZE, "photo.jpg", adjustments, amount)
}

/// Mixes white into black, so every pixel shows its amount.
fn amounts(adjustments: &Value, amount: f32) -> Rgb32FImage {
    let mut out = Rgb32FImage::new(SIZE.0, SIZE.1);
    let white = vec![f16::ONE; out.len()];
    mix(adjustments, amount)
        .unwrap()
        .blend_into(&mut out, &white, SIZE.0, 0.0);
    out
}

fn key(adjustments: &Value) -> u64 {
    let mut hasher = DefaultHasher::new();
    hash(adjustments, &mut hasher);
    hasher.finish()
}

#[test]
fn the_amount_lands_where_the_mask_is_after_lens_rotation_flip_and_crop() {
    use crate::render::geometry::{
        apply_coarse_rotation, apply_crop, apply_flip, apply_geometry_warp, apply_rotation,
    };
    let crop = json!({ "x": 40.0, "y": 60.0, "width": 320.0, "height": 420.0 });
    let mut adjustments = json!({
        "masks": [radial(100.0)],
        "orientationSteps": 1, "flipHorizontal": true, "flipVertical": false, "rotation": 4.0,
        "transformDistortion": 25.0, "transformVertical": 12.0, "transformScale": 100.0,
        "crop": crop
    });
    for masks_only in [false, true] {
        if masks_only {
            adjustments = json!({ "masks": [radial(100.0)], "crop": crop });
        }
        let decoded = DynamicImage::ImageRgb32F(amounts(&adjustments, 0.0));
        let warped = apply_geometry_warp(&decoded, "photo.jpg", &adjustments);
        let frame = Frame::from_adjustments(&adjustments);
        let oriented = apply_coarse_rotation(warped, frame.orientation);
        let flipped = apply_flip(oriented, frame.flip_horizontal, frame.flip_vertical);
        let rotated = apply_rotation(flipped, frame.rotation);
        let shown = apply_crop(rotated, &adjustments["crop"]).to_rgb32f();

        let definition = &definitions(&adjustments)[0].1;
        let (width, height) = shown.dimensions();
        let content = MaskContent::default();
        let mask =
            generate_mask_bitmap(definition, width, height, 1.0, (40.0, 60.0), content).unwrap();
        assert!(mask.contains(&255) && mask.contains(&0));
        let worst = shown
            .pixels()
            .zip(mask.iter())
            .map(|(pixel, mask)| (pixel[0] - f32::from(*mask) / 255.0).abs())
            .fold(0.0, f32::max);
        // The feather climbs about 0.03 per pixel: a one-pixel shift would show.
        assert!(worst < 0.03, "masks_only {masks_only}: off by {worst}");
    }
}

#[test]
fn a_large_photo_keeps_a_sharp_mask_edge_in_place_although_the_mask_is_drawn_smaller() {
    use base64::{Engine, engine::general_purpose::STANDARD};
    const EDGE: u32 = 6003;
    let size = (9000, 40);
    let subject = GrayImage::from_fn(size.0, size.1, |x, _| {
        image::Luma([255 * u8::from(x >= EDGE)])
    });
    let mut png = std::io::Cursor::new(Vec::new());
    subject.write_to(&mut png, image::ImageFormat::Png).unwrap();
    let mut mask = radial(100.0);
    mask["subMasks"][0]["type"] = json!("ai-subject");
    mask["subMasks"][0]["parameters"] = json!({
        "maskDataBase64": format!("data:image/png;base64,{}", STANDARD.encode(png.into_inner())),
        "startX": 0.0, "startY": 0.0, "endX": 0.0, "endY": 0.0
    });
    let mut adjustments = json!({ "masks": [mask] });
    let unused = || unreachable!("no colour or luminance mask");
    let mix = Mix::new(unused, size, size, "photo.jpg", &adjustments, 0.0).unwrap();
    assert_eq!(mix.layers[0].mask.dimensions(), (3600, 16));

    // Shrinking an AI mask takes three samples per pixel, good to a third of a photo pixel here.
    let ramp: Vec<f32> = (EDGE - 20..EDGE + 20)
        .map(|x| mix.amount_at(x as f32 + 0.5, 20.5))
        .collect();
    assert_eq!((ramp[0], ramp[39]), (0.0, 1.0));
    let middle = 20.0 - ramp.iter().sum::<f32>();
    assert!(middle.abs() < 0.5, "edge moved by {middle} px");

    adjustments["masks"][0]["subMasks"][0]["parameters"]["feather"] = json!(20.0);
    let mix = Mix::new(unused, size, size, "photo.jpg", &adjustments, 0.0).unwrap();
    assert_eq!(mix.layers[0].mask.dimensions(), (1800, 8));
}

#[test]
fn mixes_with_the_photo_amount_and_leaves_a_zero_amount_untouched() {
    let original = Rgb32FImage::from_fn(SIZE.0, SIZE.1, |x, y| {
        image::Rgb([0.1 + x as f32 / 977.0, 0.3, 0.2 + y as f32 / 733.0])
    });
    let denoised: Vec<f16> = original.iter().map(|v| f16::from_f32(v * 0.9)).collect();
    let mut plain = original.clone();
    denoise::blend_into(&mut plain, &denoised, (1.0, 0.15));

    let mut out = original.clone();
    mix(&json!({ "masks": [radial(-100.0)] }), 1.0)
        .unwrap()
        .blend_into(&mut out, &denoised, SIZE.0, 0.15);
    let (subject, background) = ((230, 250), (20, 20));
    assert_eq!(
        out.get_pixel(subject.0, subject.1),
        original.get_pixel(subject.0, subject.1)
    );
    assert_eq!(
        out.get_pixel(background.0, background.1),
        plain.get_pixel(background.0, background.1)
    );
}

#[test]
fn only_a_visible_mask_with_a_value_counts() {
    let mut hidden = radial(100.0);
    hidden["visible"] = json!(false);
    let mut off = radial(100.0);
    off["adjustments"]["activeTools"] = json!({ "noiseReduction": false });
    // The photo's own key on a mask (stray data) must not start to act.
    let mut stray = radial(0.0);
    stray["adjustments"]["aiDenoiseAmount"] = json!(100);
    for mask in [radial(0.0), hidden, off, stray] {
        let adjustments = json!({ "masks": [mask] });
        assert!(mix(&adjustments, 0.5).is_none());
        assert_eq!(key(&adjustments), DefaultHasher::new().finish());
        assert!(!adds(&adjustments));
    }

    let mut adjustments =
        json!({ "aiDenoiseEnabled": true, "aiDenoiseAmount": 0, "masks": [radial(100.0)] });
    assert!(denoise::is_used(&adjustments));
    let before = key(&adjustments);
    adjustments["masks"][0]["subMasks"][0]["parameters"]["centerX"] = json!(240.0);
    assert_ne!(key(&adjustments), before);
}

#[test]
fn the_keys_follow_what_the_mix_reads_and_nothing_else() {
    let with = |kind: &str, parameters: Value| {
        let mut mask = radial(-100.0);
        mask["subMasks"][0]["type"] = json!(kind);
        mask["subMasks"][0]["parameters"] = parameters;
        json!({ "aiDenoiseEnabled": true, "exposure": 0.0, "lensVignetteAmount": 100, "masks": [mask] })
    };
    let changed = |adjustments: &Value, name: &str, value: Value| {
        let mut changed = adjustments.clone();
        changed[name] = value;
        changed
    };

    // A luminance mask is measured on the picture after its vignette is corrected.
    let luminance = with("luminance", json!({ "targetLuminance": 50.0 }));
    let vignette = changed(&luminance, "lensVignetteAmount", json!(0));
    assert_ne!(key(&luminance), key(&vignette));

    // Exposure is not in the key, so Refine Edge must not follow it here.
    let step = || {
        DynamicImage::ImageRgb32F(Rgb32FImage::from_fn(SIZE.0, SIZE.1, |x, _| {
            image::Rgb([if x < 280 { 0.05 } else { 0.4 }; 3])
        }))
    };
    let mut refined = json!({ "exposure": 0.0, "masks": [radial(100.0)] });
    refined["masks"][0]["refineEdge"] = json!(60.0);
    let brighter = changed(&refined, "exposure", json!(3.0));
    let [one, other] = [&refined, &brighter]
        .map(|adjustments| Mix::new(step, SIZE, SIZE, "photo.jpg", adjustments, 0.0).unwrap());
    assert_eq!(key(&refined), key(&brighter));
    assert!(one.layers[0].mask == other.layers[0].mask);

    // The AI masks read the photo without the mix, so moving a mask keeps their analysis.
    let analysis = |min: f64| {
        let depth = with("ai-depth", json!({ "minDepth": min }));
        crate::ai::commands::ai_cache_key("photo.jpg", &depth)
    };
    assert_eq!(analysis(10.0), analysis(20.0));
}
