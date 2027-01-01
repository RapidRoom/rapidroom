use crate::ai::processing::{
    AiDepthMaskParameters, AiForegroundMaskParameters, AiSkyMaskParameters, AiSubjectMaskParameters,
};

use crate::masks::morphology::{GrowFeatherParameters, apply_grow_and_feather, gaussian_blur_mask};
use crate::masks::rapidroom_edge_feather::{Object, Outline};
use crate::masks::transform::{
    Remap, TransformParams, remapped_source, transform_depth_map, transform_full_mask,
};
use crate::merge::raster::Raster;
use crate::render::geometry::{GeometryParams, WarpModel};
use base64::{Engine as _, engine::general_purpose};
use image::{DynamicImage, GenericImageView, GrayImage};
use rayon::prelude::*;
use serde::Deserialize;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, Weak};

const BITMAP_CACHE_BYTES: usize = 128 * 1024 * 1024;
const BITMAP_CACHE_ENTRIES: usize = 32;
/// Up to about 12 MB each.
const OUTLINE_CACHE_ENTRIES: usize = 6;

/// A mask as the model made it. Depth keeps the 16 bits that its range sliders need.
enum AiMap {
    Mask(GrayImage),
    Depth(Raster),
}

impl AiMap {
    fn decode(data_url: &str, is_depth: bool) -> Option<Self> {
        let map = decode_ai_map(data_url)?;
        if !is_depth {
            return Some(Self::Mask(map.into_luma8()));
        }
        let (w, h) = map.dimensions();
        let depth = map.to_luma32f().into_raw();
        Some(Self::Depth(Raster::from_data(
            w as usize, h as usize, 1, depth,
        )))
    }

    fn dimensions(&self) -> (u32, u32) {
        match self {
            Self::Mask(map) => map.dimensions(),
            Self::Depth(map) => (map.width as u32, map.height as u32),
        }
    }

    fn bytes(&self) -> usize {
        match self {
            Self::Mask(map) => map.as_raw().len(),
            Self::Depth(map) => std::mem::size_of_val(map.data.as_slice()),
        }
    }
}

#[derive(Default)]
pub struct AiBitmapCache {
    entries: HashMap<blake3::Hash, Arc<AiMap>>,
    outlines: Vec<(Weak<AiMap>, Arc<Outline>)>,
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
        self.outlines.clear();
        self.bytes = 0;
    }
}

fn cached_map(cache: &Mutex<AiBitmapCache>, data_url: &str, is_depth: bool) -> Option<Arc<AiMap>> {
    let mut hasher = blake3::Hasher::new();
    hasher
        .update(data_url.as_bytes())
        .update(&[is_depth.into()]);
    let key = hasher.finalize();
    let generation = {
        let cache = cache.lock().unwrap_or_else(|error| error.into_inner());
        if let Some(bitmap) = cache.entries.get(&key) {
            return Some(bitmap.clone());
        }
        cache.generation
    };

    let bitmap = Arc::new(AiMap::decode(data_url, is_depth)?);
    let bytes = bitmap.bytes();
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

fn load_ai_map(
    params_value: &Value,
    data_url: &str,
    cache: Option<&Mutex<AiBitmapCache>>,
    is_depth: bool,
) -> Option<(Arc<AiMap>, Option<Remap>)> {
    let map = match cache {
        Some(cache) => cached_map(cache, data_url, is_depth)?,
        None => Arc::new(AiMap::decode(data_url, is_depth)?),
    };
    let dims = map.dimensions();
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

    Some((map, remap))
}

fn cached_outline(
    cache: Option<&Mutex<AiBitmapCache>>,
    map: &Arc<AiMap>,
    mask: &GrayImage,
    object: Object,
) -> Option<Arc<Outline>> {
    let Some(cache) = cache else {
        return Outline::measure(mask, object).map(Arc::new);
    };
    let key = Arc::downgrade(map);
    let locked = || cache.lock().unwrap_or_else(|error| error.into_inner());
    let find = |cache: &AiBitmapCache| {
        cache
            .outlines
            .iter()
            .find(|(of, outline)| of.ptr_eq(&key) && outline.object == object)
            .map(|(_, outline)| outline.clone())
    };
    if let Some(outline) = find(&locked()) {
        return Some(outline);
    }
    let outline = Arc::new(Outline::measure(mask, object)?);
    let mut cache = locked();
    if let Some(existing) = find(&cache) {
        return Some(existing);
    }
    cache.outlines.retain(|(of, _)| of.strong_count() > 0);
    if cache.outlines.len() >= OUTLINE_CACHE_ENTRIES {
        cache.outlines.remove(0);
    }
    cache.outlines.push((key, outline.clone()));
    Some(outline)
}

/// A stored mask in the pixels of the output, with its Grow and Feather.
fn generate_shaped_bitmap(
    params_value: &Value,
    data_url: &str,
    tf: &TransformParams,
    object: Object,
    cache: Option<&Mutex<AiBitmapCache>>,
) -> Option<GrayImage> {
    let shape = GrowFeatherParameters::deserialize(params_value).unwrap_or_default();
    let (map, remap) = load_ai_map(params_value, data_url, cache, false)?;
    let AiMap::Mask(stored) = &*map else {
        return None;
    };
    let mut mask = transform_full_mask(stored, tf, false, remap.as_ref());
    let mut blur = shape.feather;
    if shape.edge_feather {
        blur = 0.0;
        if shape.feather > 0.0
            && let Some(outline) = cached_outline(cache, &map, stored, object)
        {
            let to_source = remapped_source(tf, stored.dimensions(), remap.as_ref());
            outline.feather(&mut mask, shape.feather, to_source);
        }
    }
    apply_grow_and_feather(&mut mask, shape.grow, blur, tf.width, tf.height);
    Some(mask)
}

fn generate_ai_bitmap(
    params_value: &Value,
    data_url: &str,
    tf: &TransformParams,
    cache: Option<&Mutex<AiBitmapCache>>,
) -> Option<GrayImage> {
    let (map, remap) = load_ai_map(params_value, data_url, cache, false)?;
    let AiMap::Mask(mask) = &*map else {
        return None;
    };
    Some(transform_full_mask(mask, tf, false, remap.as_ref()))
}

/// The stored mask in the pixels of the photo as the model sees it, `size` large: not rotated or
/// flipped, but following a lens or perspective correction that was changed since.
pub(crate) fn stored_mask(params_value: &Value, size: (u32, u32)) -> Option<GrayImage> {
    let data_url = crate::ai::jobs::mask_data(params_value)?;
    let (map, remap) = load_ai_map(params_value, data_url, None, false)?;
    let AiMap::Mask(mask) = &*map else {
        return None;
    };
    let dims = mask.dimensions();
    let mask = match &remap {
        None => mask.clone(),
        Some(_) => transform_full_mask(
            mask,
            &TransformParams {
                rotation: 0.0,
                flip_horizontal: false,
                flip_vertical: false,
                orientation_steps: 0,
                width: dims.0,
                height: dims.1,
                scale: 1.0,
                crop_offset: (0.0, 0.0),
            },
            false,
            remap.as_ref(),
        ),
    };
    Some(if dims == size {
        mask
    } else {
        image::imageops::resize(&mask, size.0, size.1, image::imageops::FilterType::Triangle)
    })
}

#[cfg(test)]
fn generate_ai_bitmap_from_full_mask(
    full_mask_image: &GrayImage,
    tf: &TransformParams,
) -> GrayImage {
    transform_full_mask(full_mask_image, tf, false, None)
}

/// In place of a mask's bitmap: it was made and selects nothing, not even inverted.
pub const NO_BITMAP: &str = "data:,";

fn decode_ai_map(data_url: &str) -> Option<DynamicImage> {
    if data_url == NO_BITMAP {
        return None;
    }
    let b64_data = if let Some(idx) = data_url.find(',') {
        &data_url[idx + 1..]
    } else {
        data_url
    };
    let decoded_bytes = general_purpose::STANDARD.decode(b64_data).ok()?;
    image::load_from_memory(&decoded_bytes).ok()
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
    generate_shaped_bitmap(params_value, &data_url, &tf, Object::NotSelected, cache)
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
    let mask_scale = params.mask_scale.unwrap_or(1.0);
    let uniform_range = params_value["uniformRange"].as_bool().unwrap_or(false);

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

    fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
        let t = ((x - edge0) / (edge1 - edge0).max(0.0001)).clamp(0.0, 1.0);
        t * t * (3.0 - 2.0 * t)
    }

    let min_fade = if uniform_range {
        params.min_fade.max(0.0001)
    } else {
        params.min_fade
    };
    let max_fade = params.max_fade;

    let mask_value = |depth: f32| {
        let val_pct = depth * 100.0;

        let lower_bound = smoothstep(params.min_depth - min_fade, params.min_depth, val_pct);
        let upper_bound = 1.0 - smoothstep(params.max_depth, params.max_depth + max_fade, val_pct);
        let bandpass_weight = lower_bound * upper_bound;

        let depth_intensity = if uniform_range { 1.0 } else { val_pct / 100.0 };
        let final_intensity = bandpass_weight * depth_intensity;

        (final_intensity * 255.0) as u8
    };

    let mut mask = if uniform_range {
        let (map, remap) = load_ai_map(params_value, &data_url, cache, true)?;
        let AiMap::Depth(depth_map) = &*map else {
            return None;
        };
        transform_depth_map(depth_map, &tf, remap.as_ref(), mask_value)
    } else {
        let mut depth_map = generate_ai_bitmap(params_value, &data_url, &tf, cache)?;
        if mask_scale < 1.0 {
            depth_map = gaussian_blur_mask(&depth_map, tf.scale * UPSAMPLED_DEPTH_SMOOTHING);
        }
        depth_map
            .par_iter_mut()
            .for_each(|p| *p = mask_value(*p as f32 / 255.0));
        depth_map
    };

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
    generate_shaped_bitmap(params_value, &data_url, &tf, Object::Selected, cache)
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
    generate_shaped_bitmap(params_value, &data_url, &tf, Object::Selected, cache)
}

#[cfg(test)]
#[path = "rapidroom_ai_ai_transform_sampling_tests.rs"]
mod ai_transform_sampling_tests;
