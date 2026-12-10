use crate::ai::processing::{
    AiDepthMaskParameters, AiForegroundMaskParameters, AiSkyMaskParameters, AiSubjectMaskParameters,
};

use crate::masks::morphology::{GrowFeatherParameters, apply_grow_and_feather, gaussian_blur_mask};
use crate::masks::transform::{Remap, TransformParams, transform_full_mask};
use crate::render::geometry::{GeometryParams, WarpModel};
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

#[derive(Deserialize)]
struct SourceWarp {
    from: Option<GeometryParams>,
    to: Option<GeometryParams>,
}

fn generate_ai_bitmap(
    params_value: &Value,
    data_url: &str,
    tf: &TransformParams,
    cache: Option<&Mutex<AiBitmapCache>>,
) -> Option<GrayImage> {
    let full_mask_image = match cache {
        Some(cache) => cached_bitmap(cache, data_url)?,
        None => Arc::new(decode_ai_bitmap(data_url)?),
    };
    let dims = full_mask_image.dimensions();
    let remap = params_value
        .get("sourceWarp")
        .and_then(|warp| SourceWarp::deserialize(warp).ok())
        .map(|warp| {
            let model = |params: &Option<GeometryParams>| {
                params
                    .as_ref()
                    .map(|params| WarpModel::new(params, dims.0, dims.1))
            };
            Remap::new(model(&warp.from).as_ref(), model(&warp.to).as_ref(), dims)
        });

    Some(transform_full_mask(
        &full_mask_image,
        tf,
        false,
        remap.as_ref(),
    ))
}

#[cfg(test)]
fn generate_ai_bitmap_from_full_mask(
    full_mask_image: &GrayImage,
    tf: &TransformParams,
) -> GrayImage {
    transform_full_mask(full_mask_image, tf, false, None)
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
    let mut mask = generate_ai_bitmap(params_value, &data_url, &tf, cache)?;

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

    let mut depth_map = generate_ai_bitmap(params_value, &data_url, &tf, cache)?;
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
    let mut mask = generate_ai_bitmap(params_value, &data_url, &tf, cache)?;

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
    let mut mask = generate_ai_bitmap(params_value, &data_url, &tf, cache)?;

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
#[path = "rapidroom_ai_ai_transform_sampling_tests.rs"]
mod ai_transform_sampling_tests;
