use crate::ai::processing::{
    AiDepthMaskParameters, AiForegroundMaskParameters, AiSkyMaskParameters, AiSubjectMaskParameters,
};

use crate::masks::morphology::{GrowFeatherParameters, apply_grow_and_feather, gaussian_blur_mask};
use crate::masks::transform::{TransformParams, transform_full_mask};
use base64::{Engine as _, engine::general_purpose};
use image::GrayImage;
use rayon::prelude::*;
use serde_json::Value;

fn generate_ai_bitmap_from_full_mask(
    full_mask_image: &GrayImage,
    tf: &TransformParams,
) -> GrayImage {
    transform_full_mask(full_mask_image, tf, false)
}

pub fn generate_ai_bitmap_from_base64(data_url: &str, tf: &TransformParams) -> Option<GrayImage> {
    let full_mask_image = decode_ai_bitmap(data_url)?;
    Some(generate_ai_bitmap_from_full_mask(&full_mask_image, tf))
}

fn decode_ai_bitmap(data_url: &str) -> Option<GrayImage> {
    let b64_data = if let Some(idx) = data_url.find(',') {
        &data_url[idx + 1..]
    } else {
        data_url
    };
    let decoded_bytes = general_purpose::STANDARD.decode(b64_data).ok()?;
    Some(image::load_from_memory(&decoded_bytes).ok()?.to_luma8())
}

pub fn generate_ai_sky_bitmap(
    params_value: &Value,
    width: u32,
    height: u32,
    scale: f32,
    crop_offset: (f32, f32),
) -> Option<GrayImage> {
    let params: AiSkyMaskParameters = serde_json::from_value(params_value.clone()).ok()?;
    let grow_feather: GrowFeatherParameters =
        serde_json::from_value(params_value.clone()).unwrap_or_default();
    let data_url = params.mask_data_base64?;

    let tf = TransformParams {
        rotation: params.rotation.unwrap_or(0.0),
        flip_horizontal: params.flip_horizontal.unwrap_or(false),
        flip_vertical: params.flip_vertical.unwrap_or(false),
        orientation_steps: params.orientation_steps.unwrap_or(0),
        width,
        height,
        scale,
        crop_offset,
    };
    let mut mask = generate_ai_bitmap_from_base64(&data_url, &tf)?;

    apply_grow_and_feather(
        &mut mask,
        grow_feather.grow,
        grow_feather.feather,
        width,
        height,
    );

    Some(mask)
}

const UPSAMPLED_DEPTH_SMOOTHING: f32 = 0.5;

pub fn generate_ai_depth_bitmap(
    params_value: &Value,
    width: u32,
    height: u32,
    scale: f32,
    crop_offset: (f32, f32),
) -> Option<GrayImage> {
    let params: AiDepthMaskParameters = serde_json::from_value(params_value.clone()).ok()?;
    let grow_feather: GrowFeatherParameters =
        serde_json::from_value(params_value.clone()).unwrap_or_default();
    let data_url = params.mask_data_base64?;
    let mask_scale = params_value["maskScale"].as_f64().unwrap_or(1.0) as f32;

    let tf = TransformParams {
        rotation: params.rotation.unwrap_or(0.0),
        flip_horizontal: params.flip_horizontal.unwrap_or(false),
        flip_vertical: params.flip_vertical.unwrap_or(false),
        orientation_steps: params.orientation_steps.unwrap_or(0),
        width,
        height,
        scale: scale / mask_scale,
        crop_offset,
    };

    // The range is nonlinear: filtering depth first could invent selected
    // mid-range values between two excluded depths. Evaluate coverage first,
    // then transform and apply upstream's upsampled-mask smoothing when needed.
    let depth_map = decode_ai_bitmap(&data_url)?;

    let (w, h) = depth_map.dimensions();

    fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
        let t = ((x - edge0) / (edge1 - edge0).max(0.0001)).clamp(0.0, 1.0);
        t * t * (3.0 - 2.0 * t)
    }

    let min_fade = params.min_fade;
    let max_fade = params.max_fade;

    let data: Vec<u8> = depth_map
        .as_raw()
        .par_iter()
        .map(|&p| {
            let val_pct = (p as f32 / 255.0) * 100.0;

            let lower_bound = smoothstep(params.min_depth - min_fade, params.min_depth, val_pct);
            let upper_bound =
                1.0 - smoothstep(params.max_depth, params.max_depth + max_fade, val_pct);
            let bandpass_weight = lower_bound * upper_bound;

            let depth_intensity = val_pct / 100.0;
            let final_intensity = bandpass_weight * depth_intensity;

            (final_intensity * 255.0) as u8
        })
        .collect();
    let mask = GrayImage::from_raw(w, h, data)?;

    let mut mask = generate_ai_bitmap_from_full_mask(&mask, &tf);
    if mask_scale < 1.0 {
        mask = gaussian_blur_mask(&mask, tf.scale * UPSAMPLED_DEPTH_SMOOTHING);
    }

    if params.feather > 0.0 {
        mask = image::imageops::blur(&mask, params.feather * 0.1);
    }

    apply_grow_and_feather(
        &mut mask,
        grow_feather.grow,
        grow_feather.feather,
        width,
        height,
    );

    Some(mask)
}

pub fn generate_ai_foreground_bitmap(
    params_value: &Value,
    width: u32,
    height: u32,
    scale: f32,
    crop_offset: (f32, f32),
) -> Option<GrayImage> {
    let params: AiForegroundMaskParameters = serde_json::from_value(params_value.clone()).ok()?;
    let grow_feather: GrowFeatherParameters =
        serde_json::from_value(params_value.clone()).unwrap_or_default();
    let data_url = params.mask_data_base64?;

    let tf = TransformParams {
        rotation: params.rotation.unwrap_or(0.0),
        flip_horizontal: params.flip_horizontal.unwrap_or(false),
        flip_vertical: params.flip_vertical.unwrap_or(false),
        orientation_steps: params.orientation_steps.unwrap_or(0),
        width,
        height,
        scale,
        crop_offset,
    };
    let mut mask = generate_ai_bitmap_from_base64(&data_url, &tf)?;

    apply_grow_and_feather(
        &mut mask,
        grow_feather.grow,
        grow_feather.feather,
        width,
        height,
    );

    Some(mask)
}

pub fn generate_ai_subject_bitmap(
    params_value: &Value,
    width: u32,
    height: u32,
    scale: f32,
    crop_offset: (f32, f32),
) -> Option<GrayImage> {
    let params: AiSubjectMaskParameters = serde_json::from_value(params_value.clone()).ok()?;
    let grow_feather: GrowFeatherParameters =
        serde_json::from_value(params_value.clone()).unwrap_or_default();
    let data_url = params.mask_data_base64?;

    let tf = TransformParams {
        rotation: params.rotation.unwrap_or(0.0),
        flip_horizontal: params.flip_horizontal.unwrap_or(false),
        flip_vertical: params.flip_vertical.unwrap_or(false),
        orientation_steps: params.orientation_steps.unwrap_or(0),
        width,
        height,
        scale,
        crop_offset,
    };
    let mut mask = generate_ai_bitmap_from_base64(&data_url, &tf)?;

    apply_grow_and_feather(
        &mut mask,
        grow_feather.grow,
        grow_feather.feather,
        width,
        height,
    );

    Some(mask)
}

#[cfg(test)]
mod ai_transform_sampling_tests {
    use super::*;
    use image::{DynamicImage, ImageFormat, Luma, imageops};
    use std::io::Cursor;

    fn transform(width: u32, height: u32, scale: f32) -> TransformParams {
        TransformParams {
            rotation: 0.0,
            flip_horizontal: false,
            flip_vertical: false,
            orientation_steps: 0,
            width,
            height,
            scale,
            crop_offset: (0.0, 0.0),
        }
    }

    fn edge_at_three() -> GrayImage {
        GrayImage::from_fn(8, 8, |x, _| Luma([if x < 3 { 0 } else { 255 }]))
    }

    #[test]
    fn reduced_edge_inside_a_preview_pixel_gets_its_coverage() {
        let output = generate_ai_bitmap_from_full_mask(&edge_at_three(), &transform(4, 4, 0.5));
        for row in output.as_raw().chunks(4) {
            assert_eq!(row, [0, 128, 255, 255]);
        }
    }

    #[test]
    fn rotated_reduced_edge_has_intermediate_coverage() {
        let source = GrayImage::from_fn(128, 128, |x, _| Luma([if x < 64 { 0 } else { 255 }]));
        let mut tf = transform(64, 64, 0.5);
        tf.rotation = 17.0;
        let output = generate_ai_bitmap_from_full_mask(&source, &tf);
        let values = output.as_raw();
        assert!(values.contains(&0) && values.contains(&255));
        assert!(values.iter().filter(|v| **v > 0 && **v < 255).count() > 40);
    }

    #[test]
    fn rotated_full_scale_edge_has_intermediate_coverage() {
        let source = GrayImage::from_fn(128, 128, |x, _| Luma([if x < 64 { 0 } else { 255 }]));
        let mut tf = transform(128, 128, 1.0);
        tf.rotation = 3.0;
        let output = generate_ai_bitmap_from_full_mask(&source, &tf);
        let values = output.as_raw();
        assert!(values.contains(&0) && values.contains(&255));
        assert!(values.iter().filter(|v| **v > 0 && **v < 255).count() > 40);
    }

    #[test]
    fn fractional_crop_offset_full_scale_edge_has_intermediate_coverage() {
        let source = GrayImage::from_fn(64, 64, |x, _| Luma([if x < 32 { 0 } else { 255 }]));
        let mut tf = transform(32, 64, 1.0);
        tf.crop_offset = (16.5, 0.0);
        let output = generate_ai_bitmap_from_full_mask(&source, &tf);
        assert!(output.as_raw().iter().any(|v| *v > 0 && *v < 255));
    }

    #[test]
    fn native_identity_crop_flips_and_coarse_rotations_keep_pixel_alignment() {
        let source = GrayImage::from_fn(4, 3, |x, y| Luma([(x + y * 4) as u8]));
        for steps in 0..4 {
            for flip_horizontal in [false, true] {
                for flip_vertical in [false, true] {
                    let mut expected = match steps {
                        0 => source.clone(),
                        1 => imageops::rotate90(&source),
                        2 => imageops::rotate180(&source),
                        _ => imageops::rotate270(&source),
                    };
                    if flip_horizontal {
                        expected = imageops::flip_horizontal(&expected);
                    }
                    if flip_vertical {
                        expected = imageops::flip_vertical(&expected);
                    }
                    let (width, height) = expected.dimensions();
                    let mut tf = transform(width, height, 1.0);
                    tf.orientation_steps = steps;
                    tf.flip_horizontal = flip_horizontal;
                    tf.flip_vertical = flip_vertical;
                    assert_eq!(generate_ai_bitmap_from_full_mask(&source, &tf), expected);
                    tf.width -= 1;
                    tf.crop_offset = (1.0, 0.0);
                    assert_eq!(
                        generate_ai_bitmap_from_full_mask(&source, &tf),
                        imageops::crop_imm(&expected, 1, 0, width - 1, height).to_image()
                    );
                }
            }
        }
    }

    #[test]
    fn masks_reaching_photo_edges_do_not_gain_an_extra_fade() {
        let source = GrayImage::from_pixel(8, 8, Luma([255]));
        for scale in [0.5, 1.0, 2.0] {
            let size = (8.0 * scale) as u32;
            let output = generate_ai_bitmap_from_full_mask(&source, &transform(size, size, scale));
            assert!(output.as_raw().iter().all(|value| *value == 255));
        }
    }

    fn depth_parameters(min: f32, max: f32) -> Value {
        let mut png = Cursor::new(Vec::new());
        DynamicImage::ImageLuma8(edge_at_three())
            .write_to(&mut png, ImageFormat::Png)
            .unwrap();
        serde_json::json!({"maskDataBase64":base64::Engine::encode(&general_purpose::STANDARD,png.into_inner()),
            "minDepth":min,"maxDepth":max,"minFade":0.0,"maxFade":0.0,"feather":0.0,"grow":0.0})
    }

    #[test]
    fn excluded_depths_do_not_create_selected_midrange_coverage_on_reduction() {
        let params = depth_parameters(40.0, 60.0);
        for (size, scale) in [(8, 1.0), (4, 0.5)] {
            let mask = generate_ai_depth_bitmap(&params, size, size, scale, (0.0, 0.0)).unwrap();
            assert!(mask.as_raw().iter().all(|value| *value == 0));
        }
    }

    #[test]
    fn selected_depths_retain_partial_coverage_on_reduction() {
        let params = depth_parameters(80.0, 100.0);
        let native = generate_ai_depth_bitmap(&params, 8, 8, 1.0, (0.0, 0.0)).unwrap();
        assert_eq!(
            native
                .as_raw()
                .iter()
                .filter(|value| **value == 255)
                .count(),
            40
        );
        let reduced = generate_ai_depth_bitmap(&params, 4, 4, 0.5, (0.0, 0.0)).unwrap();
        for row in reduced.as_raw().chunks(4) {
            assert_eq!(row, [0, 128, 255, 255]);
        }
    }

    #[test]
    fn upsampled_depth_mask_is_smoothed_without_inventing_excluded_midrange() {
        let mut selected = depth_parameters(80.0, 100.0);
        selected["maskScale"] = serde_json::json!(0.5);
        let upsampled = generate_ai_depth_bitmap(&selected, 16, 16, 1.0, (0.0, 0.0)).unwrap();
        assert!(upsampled.as_raw().contains(&0) && upsampled.as_raw().contains(&255));
        assert!(upsampled.as_raw().iter().any(|&v| v > 0 && v < 255));

        let mut excluded = depth_parameters(40.0, 60.0);
        excluded["maskScale"] = serde_json::json!(0.5);
        let empty = generate_ai_depth_bitmap(&excluded, 16, 16, 1.0, (0.0, 0.0)).unwrap();
        assert!(empty.as_raw().iter().all(|&v| v == 0));
    }
}
