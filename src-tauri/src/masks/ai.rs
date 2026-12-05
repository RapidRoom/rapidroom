use crate::ai::processing::{
    AiDepthMaskParameters, AiForegroundMaskParameters, AiSkyMaskParameters, AiSubjectMaskParameters,
};

use crate::masks::morphology::{GrowFeatherParameters, apply_grow_and_feather, gaussian_blur_mask};
use crate::masks::transform::{TransformParams, transform_full_mask};
use base64::{Engine as _, engine::general_purpose};
use image::GrayImage;
use rayon::prelude::*;
use serde::Deserialize;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

const BITMAP_CACHE_BYTES: usize = 128 * 1024 * 1024;
const BITMAP_CACHE_ENTRIES: usize = 32;

#[derive(Default)]
pub struct AiBitmapCache {
    entries: HashMap<blake3::Hash, Arc<GrayImage>>,
    bytes: usize,
    generation: u64,
    #[cfg(test)]
    decodes: usize,
}

impl AiBitmapCache {
    #[cfg(test)]
    pub(crate) fn decode_count(&self) -> usize {
        self.decodes
    }

    pub fn clear(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.entries.clear();
        self.bytes = 0;
    }
}

fn cached_bitmap(cache: &Mutex<AiBitmapCache>, data_url: &str) -> Option<Arc<GrayImage>> {
    let key = blake3::hash(data_url.as_bytes());
    let generation = {
        let cache = cache.lock().unwrap_or_else(|error| error.into_inner());
        if let Some(bitmap) = cache.entries.get(&key) {
            return Some(bitmap.clone());
        }
        cache.generation
    };

    let bitmap = Arc::new(decode_ai_bitmap(data_url)?);
    let bytes = bitmap.as_raw().len();
    let mut cache = cache.lock().unwrap_or_else(|error| error.into_inner());
    #[cfg(test)]
    {
        cache.decodes += 1;
    }
    if cache.generation != generation || bytes > BITMAP_CACHE_BYTES {
        return Some(bitmap);
    }
    if let Some(existing) = cache.entries.get(&key) {
        return Some(existing.clone());
    }
    if cache.entries.len() >= BITMAP_CACHE_ENTRIES || cache.bytes + bytes > BITMAP_CACHE_BYTES {
        cache.entries.clear();
        cache.bytes = 0;
    }
    cache.entries.insert(key, bitmap.clone());
    cache.bytes += bytes;
    Some(bitmap)
}

fn generate_ai_bitmap_from_full_mask(
    full_mask_image: &GrayImage,
    tf: &TransformParams,
) -> GrayImage {
    transform_full_mask(full_mask_image, tf, false)
}

fn generate_ai_bitmap_from_base64(
    data_url: &str,
    tf: &TransformParams,
    cache: Option<&Mutex<AiBitmapCache>>,
) -> Option<GrayImage> {
    if let Some(cache) = cache {
        let full_mask = cached_bitmap(cache, data_url)?;
        Some(generate_ai_bitmap_from_full_mask(&full_mask, tf))
    } else {
        Some(generate_ai_bitmap_from_full_mask(
            &decode_ai_bitmap(data_url)?,
            tf,
        ))
    }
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
    cache: Option<&Mutex<AiBitmapCache>>,
) -> Option<GrayImage> {
    let params = AiSkyMaskParameters::deserialize(params_value).ok()?;
    let grow_feather = GrowFeatherParameters::deserialize(params_value).unwrap_or_default();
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
    let mut mask = generate_ai_bitmap_from_base64(&data_url, &tf, cache)?;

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
    cache: Option<&Mutex<AiBitmapCache>>,
) -> Option<GrayImage> {
    let params = AiDepthMaskParameters::deserialize(params_value).ok()?;
    let grow_feather = GrowFeatherParameters::deserialize(params_value).unwrap_or_default();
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

    let mut depth_map = generate_ai_bitmap_from_base64(&data_url, &tf, cache)?;
    if mask_scale < 1.0 {
        depth_map = gaussian_blur_mask(&depth_map, tf.scale * UPSAMPLED_DEPTH_SMOOTHING);
    }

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
    let mut mask = GrayImage::from_raw(w, h, data)?;

    let feather_sigma = params.feather * 0.1 * scale;
    if feather_sigma > 0.01 {
        mask = image::imageops::blur(&mask, feather_sigma);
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
    cache: Option<&Mutex<AiBitmapCache>>,
) -> Option<GrayImage> {
    let params = AiForegroundMaskParameters::deserialize(params_value).ok()?;
    let grow_feather = GrowFeatherParameters::deserialize(params_value).unwrap_or_default();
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
    let mut mask = generate_ai_bitmap_from_base64(&data_url, &tf, cache)?;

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
    cache: Option<&Mutex<AiBitmapCache>>,
) -> Option<GrayImage> {
    let params = AiSubjectMaskParameters::deserialize(params_value).ok()?;
    let grow_feather = GrowFeatherParameters::deserialize(params_value).unwrap_or_default();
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
    let mut mask = generate_ai_bitmap_from_base64(&data_url, &tf, cache)?;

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
    fn excluded_depths_stay_empty_at_native_scale() {
        let params = depth_parameters(40.0, 60.0);
        let mask = generate_ai_depth_bitmap(&params, 8, 8, 1.0, (0.0, 0.0), None).unwrap();
        assert!(mask.as_raw().iter().all(|value| *value == 0));
    }

    #[test]
    fn selected_depths_retain_partial_coverage_on_reduction() {
        let params = depth_parameters(80.0, 100.0);
        let native = generate_ai_depth_bitmap(&params, 8, 8, 1.0, (0.0, 0.0), None).unwrap();
        assert_eq!(
            native
                .as_raw()
                .iter()
                .filter(|value| **value == 255)
                .count(),
            40
        );
    }

    #[test]
    fn upsampled_depth_mask_is_smoothed() {
        let mut selected = depth_parameters(80.0, 100.0);
        selected["maskScale"] = serde_json::json!(0.5);
        let upsampled = generate_ai_depth_bitmap(&selected, 16, 16, 1.0, (0.0, 0.0), None).unwrap();
        assert!(upsampled.as_raw().contains(&0) && upsampled.as_raw().contains(&255));
        assert!(upsampled.as_raw().iter().any(|&v| v > 0 && v < 255));
    }

    #[test]
    fn depth_feather_scales_with_output_size() {
        let source = GrayImage::from_fn(256, 256, |x, _| Luma([if x < 128 { 0 } else { 255 }]));
        let mut png = Cursor::new(Vec::new());
        DynamicImage::ImageLuma8(source)
            .write_to(&mut png, ImageFormat::Png)
            .unwrap();
        let params = serde_json::json!({"maskDataBase64":base64::Engine::encode(&general_purpose::STANDARD,png.into_inner()),
            "minDepth":80.0,"maxDepth":100.0,"minFade":0.0,"maxFade":0.0,"feather":100.0,"grow":0.0});
        let full = generate_ai_depth_bitmap(&params, 256, 256, 1.0, (0.0, 0.0)).unwrap();
        let half = generate_ai_depth_bitmap(&params, 128, 128, 0.5, (0.0, 0.0)).unwrap();
        let reduced = imageops::resize(&full, 128, 128, imageops::FilterType::Triangle);
        let worst = reduced
            .as_raw()
            .iter()
            .zip(half.as_raw())
            .map(|(a, b)| a.abs_diff(*b))
            .max()
            .unwrap();
        assert!(
            worst <= 6,
            "feather differs by {worst} levels between scales"
        );
    }
}
