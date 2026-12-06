use crate::platform::android::is_android_content_uri;
#[cfg(target_os = "android")]
use crate::platform::android::{
    get_android_cached_lut_path, read_android_content_uri, resolve_android_content_uri_name,
};
use anyhow::anyhow;
use image::{DynamicImage, GenericImageView, Rgb, Rgb32FImage};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs::{File, copy, create_dir_all, read_dir};
use std::io::{BufRead, BufReader, Cursor};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use base64::{Engine as _, engine::general_purpose};
use mozjpeg_rs::{Encoder, Preset};
use serde_json::Value;
use tauri::{AppHandle, Manager, State, ipc::Channel};

use crate::app::state::AppState;
use crate::decode::as_shot::as_shot;
use crate::decode::baseline_exposure::BaselineOptions;
use crate::export::tasks::ensure_export_not_cancelled;
use crate::render::adjustment_utils::copy_exposure_policy;
use crate::render::gpu::context::GpuContext;
use crate::render::gpu::output::{
    process_and_get_dynamic_image, process_and_get_dynamic_image_oneshot,
};
use crate::render::gpu::processor::RenderRequest;
use crate::render::options::{RenderOptions, resolve_render_options_from_handle};
use crate::render::preview::prepare_preview_source;
use crate::render::source::RenderSource;
use crate::render::uniforms::{AllAdjustments, get_all_adjustments_from_json};

#[derive(Debug, Clone)]
pub struct Lut {
    pub size: u32,
    pub data: Vec<f32>,
    pub domain_min: [f32; 3],
    pub domain_max: [f32; 3],
}

impl Lut {
    fn byte_size(&self) -> usize {
        self.data.len() * std::mem::size_of::<f32>()
    }

    fn texel(&self, r: usize, g: usize, b: usize) -> [f32; 3] {
        let size = self.size as usize;
        let i = ((b * size + g) * size + r) * 3;
        [self.data[i], self.data[i + 1], self.data[i + 2]]
    }

    pub fn sample_tetrahedral(&self, rgb: [f32; 3]) -> [f32; 3] {
        let max = (self.size - 1) as f32;
        let mut base = [0usize; 3];
        let mut next = [0usize; 3];
        let mut f = [0f32; 3];
        for c in 0..3 {
            let scaled = rgb[c].clamp(0.0, 1.0) * max;
            let floor = scaled.floor();
            base[c] = floor as usize;
            next[c] = (base[c] + 1).min(self.size as usize - 1);
            f[c] = scaled - floor;
        }
        let at = |r: bool, g: bool, b: bool| {
            self.texel(
                if r { next[0] } else { base[0] },
                if g { next[1] } else { base[1] },
                if b { next[2] } else { base[2] },
            )
        };
        let (fr, fg, fb) = (f[0], f[1], f[2]);
        let c000 = at(false, false, false);
        let c111 = at(true, true, true);
        let (w, c1, c2) = if fr > fg {
            if fg > fb {
                (
                    [1.0 - fr, fr - fg, fg - fb, fb],
                    at(true, false, false),
                    at(true, true, false),
                )
            } else if fr > fb {
                (
                    [1.0 - fr, fr - fb, fb - fg, fg],
                    at(true, false, false),
                    at(true, false, true),
                )
            } else {
                (
                    [1.0 - fb, fb - fr, fr - fg, fg],
                    at(false, false, true),
                    at(true, false, true),
                )
            }
        } else if fb > fg {
            (
                [1.0 - fb, fb - fg, fg - fr, fr],
                at(false, false, true),
                at(false, true, true),
            )
        } else if fb > fr {
            (
                [1.0 - fg, fg - fb, fb - fr, fr],
                at(false, true, false),
                at(false, true, true),
            )
        } else {
            (
                [1.0 - fg, fg - fr, fr - fb, fb],
                at(false, true, false),
                at(true, true, false),
            )
        };
        std::array::from_fn(|c| c000[c] * w[0] + c1[c] * w[1] + c2[c] * w[2] + c111[c] * w[3])
    }

    fn resampled(&self, size: u32) -> Lut {
        if self.size <= size {
            return self.clone();
        }
        let step = 1.0 / (size - 1) as f32;
        let mut data = Vec::with_capacity((size * size * size * 3) as usize);
        for b in 0..size {
            for g in 0..size {
                for r in 0..size {
                    data.extend(self.sample_tetrahedral([
                        r as f32 * step,
                        g as f32 * step,
                        b as f32 * step,
                    ]));
                }
            }
        }
        Lut {
            size,
            data,
            domain_min: self.domain_min,
            domain_max: self.domain_max,
        }
    }
}

pub const LUT_CACHE_BUDGET_BYTES: usize = 256 * 1024 * 1024;
pub const SWATCH_LUT_CACHE_BUDGET_BYTES: usize = 64 * 1024 * 1024;
const SWATCH_LUT_SIZE: u32 = 33;

pub struct LutCache {
    entries: HashMap<String, (Arc<Lut>, u64)>,
    loading: HashMap<String, Arc<Mutex<()>>>,
    clock: u64,
    bytes: usize,
    budget: usize,
}

impl LutCache {
    pub fn new(budget: usize) -> Self {
        Self {
            entries: HashMap::new(),
            loading: HashMap::new(),
            clock: 0,
            bytes: 0,
            budget,
        }
    }

    fn get(&mut self, path: &str) -> Option<Arc<Lut>> {
        self.clock += 1;
        let clock = self.clock;
        self.entries.get_mut(path).map(|(lut, last_used)| {
            *last_used = clock;
            lut.clone()
        })
    }

    fn peek(&self, path: &str) -> Option<Arc<Lut>> {
        self.entries.get(path).map(|(lut, _)| lut.clone())
    }

    fn insert(&mut self, path: String, lut: Arc<Lut>) {
        self.clock += 1;
        self.bytes += lut.byte_size();
        if let Some((old, _)) = self.entries.insert(path, (lut, self.clock)) {
            self.bytes -= old.byte_size();
        }
        while self.bytes > self.budget && self.entries.len() > 1 {
            let Some(oldest) = self
                .entries
                .iter()
                .min_by_key(|(_, (_, last_used))| *last_used)
                .map(|(path, _)| path.clone())
            else {
                break;
            };
            if let Some((evicted, _)) = self.entries.remove(&oldest) {
                self.bytes -= evicted.byte_size();
            }
        }
    }

    fn remove(&mut self, path: &str) {
        if let Some((lut, _)) = self.entries.remove(path) {
            self.bytes -= lut.byte_size();
        }
    }

    fn insert_if_room(&mut self, path: &str, lut: Arc<Lut>) {
        if !self.entries.contains_key(path) && self.bytes + lut.byte_size() <= self.budget {
            self.insert(path.to_string(), lut);
        }
    }
}

fn get_or_load(
    cache: &Mutex<LutCache>,
    path: &str,
    load: impl FnOnce() -> Result<Lut, String>,
) -> Result<Arc<Lut>, String> {
    let gate = {
        let mut cache = cache.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(lut) = cache.get(path) {
            return Ok(lut);
        }
        cache.loading.entry(path.to_string()).or_default().clone()
    };
    let _loading = gate.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(lut) = cache.lock().unwrap_or_else(|e| e.into_inner()).get(path) {
        return Ok(lut);
    }
    let result = load().map(Arc::new);
    let mut cache = cache.lock().unwrap_or_else(|e| e.into_inner());
    cache.loading.remove(path);
    if let Ok(lut) = &result {
        cache.insert(path.to_string(), lut.clone());
    }
    result
}

fn get_swatch_lut(state: &State<AppState>, path: &str) -> Result<Arc<Lut>, String> {
    get_or_load(&state.swatch_lut_cache, path, || {
        let cached = state
            .lut_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .peek(path);
        let full = match cached {
            Some(lut) => lut,
            None => {
                let lut = Arc::new(parse_lut_file(path).map_err(|e| e.to_string())?);
                state
                    .lut_cache
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert_if_room(path, lut.clone());
                lut
            }
        };
        Ok(full.resampled(SWATCH_LUT_SIZE))
    })
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LutEntry {
    pub name: String,
    pub path: String,
    pub is_built_in: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LutPreviewRequest {
    pub path: String,
    pub is_built_in: bool,
}

#[derive(Serialize)]
pub struct LutParseResult {
    pub size: u32,
}

#[derive(Serialize)]
pub struct LutPreview {
    pub path: String,
    pub thumb: Option<String>,
}

fn strip_verbatim(path: &Path) -> PathBuf {
    let s = path.to_string_lossy();
    PathBuf::from(s.strip_prefix(r"\\?\").unwrap_or(&s).to_string())
}

fn film_luts_dir(app_handle: &AppHandle) -> Option<PathBuf> {
    app_handle
        .path()
        .resolve("resources/film_luts", tauri::path::BaseDirectory::Resource)
        .ok()
        .map(|p| strip_verbatim(&p))
}

pub fn get_luts_dir(app_data_dir: &Path) -> anyhow::Result<PathBuf> {
    let luts_dir = app_data_dir.join("luts");
    if !luts_dir.exists() {
        create_dir_all(&luts_dir)?;
    }
    Ok(luts_dir)
}

pub fn list_luts_in_dir(dir: &Path, is_built_in: bool) -> anyhow::Result<Vec<LutEntry>> {
    let mut entries: Vec<LutEntry> = Vec::new();
    if !dir.exists() {
        return Ok(entries);
    }
    for entry in read_dir(dir)? {
        let path = entry?.path();
        let extension = path
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_lowercase();

        let is_supported = matches!(
            extension.as_str(),
            "cube" | "3dl" | "png" | "jpg" | "jpeg" | "tiff"
        );

        if is_supported {
            let name = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("LUT")
                .to_string();

            entries.push(LutEntry {
                name,
                path: strip_verbatim(&path).to_string_lossy().into_owned(),
                is_built_in,
            });
        }
    }
    entries.sort_by_key(|a| a.name.to_lowercase());
    Ok(entries)
}

pub fn unique_destination(dir: &Path, stem: &str, extension: &str) -> PathBuf {
    let mut candidate = dir.join(format!("{}.{}", stem, extension));
    let mut suffix = 1;
    while candidate.exists() && suffix < 1000 {
        candidate = dir.join(format!("{} ({}).{}", stem, suffix, extension));
        suffix += 1;
    }
    candidate
}

pub fn import_luts_to_dir(dir: &Path, source_paths: &[String]) -> anyhow::Result<Vec<LutEntry>> {
    for source in source_paths {
        if let Err(error) = parse_lut_file(source) {
            log::warn!("Skipping invalid LUT '{}': {}", source, error);
            continue;
        }

        #[cfg(target_os = "android")]
        if is_android_content_uri(source) {
            if let Err(error) = import_android_lut(source) {
                log::error!("Failed to import LUT from '{}': {}", source, error);
            }
            continue;
        }

        let source_path = Path::new(source);
        let stem = source_path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("LUT");
        let extension = source_path
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or("cube")
            .to_lowercase();
        let destination = unique_destination(dir, stem, &extension);
        if let Err(error) = copy(source_path, &destination) {
            log::error!("Failed to copy LUT '{}': {}", source, error);
        }
    }
    list_luts_in_dir(dir, false)
}

#[cfg(target_os = "android")]
fn import_android_lut(source: &str) -> anyhow::Result<()> {
    let resolved_name = resolve_android_content_uri_name(source)
        .map_err(|e| anyhow!("Failed to resolve content URI: {}", e))?;
    let stem = Path::new(&resolved_name)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("LUT")
        .to_string();
    let extension = Path::new(&resolved_name)
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("cube")
        .to_lowercase();
    let bytes = read_android_content_uri(source)
        .map_err(|e| anyhow!("Failed to read content URI: {}", e))?;

    let cache_path = get_android_cached_lut_path(source, &extension)?;
    let cache_dir = cache_path
        .parent()
        .ok_or_else(|| anyhow!("Invalid cache path"))?
        .to_path_buf();
    let destination = unique_destination(&cache_dir, &stem, &extension);
    std::fs::write(&destination, &bytes)?;
    Ok(())
}

fn parse_cube(reader: impl BufRead) -> anyhow::Result<Lut> {
    let mut size: Option<u32> = None;
    let mut data: Vec<f32> = Vec::new();
    let mut line_num = 0;
    let mut domain_min = None;
    let mut domain_max = None;

    for line in reader.lines() {
        line_num += 1;
        let line = line?;
        let trimmed = line.split('#').next().unwrap_or_default().trim();

        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }

        let parts: Vec<&str> = trimmed.split_whitespace().collect();
        if parts.is_empty() {
            continue;
        }

        match parts[0].to_uppercase().as_str() {
            "TITLE" => continue,
            "DOMAIN_MIN" | "DOMAIN_MAX" => {
                if parts.len() != 4 {
                    return Err(anyhow!(
                        "{} requires exactly three components on line {}",
                        parts[0],
                        line_num
                    ));
                }
                let mut values = [0.0; 3];
                for (value, part) in values.iter_mut().zip(&parts[1..]) {
                    *value = part
                        .parse::<f32>()
                        .map_err(|_| anyhow!("Invalid domain component on line {}", line_num))?;
                    if !value.is_finite() {
                        return Err(anyhow!("Non-finite domain component on line {}", line_num));
                    }
                }
                let target = if parts[0].eq_ignore_ascii_case("DOMAIN_MIN") {
                    &mut domain_min
                } else {
                    &mut domain_max
                };
                if target.replace(values).is_some() {
                    return Err(anyhow!(
                        "Duplicate {} header on line {}",
                        parts[0],
                        line_num
                    ));
                }
            }

            "LUT_1D_SIZE" | "LUT_1D_INPUT_RANGE" => {
                return Err(anyhow!(
                    "1D and shaper LUTs are not supported (line {})",
                    line_num
                ));
            }
            "LUT_3D_INPUT_RANGE" => {
                if parts.len() != 3 {
                    return Err(anyhow!(
                        "LUT_3D_INPUT_RANGE requires a minimum and a maximum on line {}",
                        line_num
                    ));
                }
                let mut range = [0.0f32; 2];
                for (value, part) in range.iter_mut().zip(&parts[1..]) {
                    *value = part
                        .parse::<f32>()
                        .map_err(|_| anyhow!("Invalid input range on line {}", line_num))?;
                    if !value.is_finite() {
                        return Err(anyhow!("Non-finite input range on line {}", line_num));
                    }
                }
                if domain_min.replace([range[0]; 3]).is_some()
                    || domain_max.replace([range[1]; 3]).is_some()
                {
                    return Err(anyhow!("Duplicate input range header on line {}", line_num));
                }
            }

            "LUT_3D_SIZE" => {
                if parts.len() < 2 {
                    return Err(anyhow!(
                        "Malformed LUT_3D_SIZE on line {}: '{}'",
                        line_num,
                        line
                    ));
                }
                size = Some(parts[1].parse().map_err(|e| {
                    anyhow!(
                        "Failed to parse LUT_3D_SIZE on line {}: '{}'. Error: {}",
                        line_num,
                        line,
                        e
                    )
                })?);
            }
            _ => {
                if size.is_some() {
                    if parts.len() < 3 {
                        return Err(anyhow!(
                            "Invalid data line on line {}: '{}'. Expected 3 float values, found {}",
                            line_num,
                            line,
                            parts.len()
                        ));
                    }
                    let r: f32 = parts[0].parse().map_err(|e| {
                        anyhow!(
                            "Failed to parse R value on line {}: '{}'. Error: {}",
                            line_num,
                            line,
                            e
                        )
                    })?;
                    let g: f32 = parts[1].parse().map_err(|e| {
                        anyhow!(
                            "Failed to parse G value on line {}: '{}'. Error: {}",
                            line_num,
                            line,
                            e
                        )
                    })?;
                    let b: f32 = parts[2].parse().map_err(|e| {
                        anyhow!(
                            "Failed to parse B value on line {}: '{}'. Error: {}",
                            line_num,
                            line,
                            e
                        )
                    })?;
                    if !(r.is_finite() && g.is_finite() && b.is_finite()) {
                        return Err(anyhow!("Non-finite value on line {}: '{}'", line_num, line));
                    }
                    data.push(r);
                    data.push(g);
                    data.push(b);
                }
            }
        }
    }

    let lut_size = size.ok_or(anyhow!("LUT_3D_SIZE not found in .cube file"))?;
    if lut_size < 2 {
        return Err(anyhow!("3D LUT size must be at least 2"));
    }
    let domain_min = domain_min.unwrap_or([0.0; 3]);
    let domain_max = domain_max.unwrap_or([1.0; 3]);
    for channel in 0..3 {
        let span = domain_max[channel] - domain_min[channel];
        if domain_min[channel] >= domain_max[channel]
            || !span.is_finite()
            || !(1.0 / span).is_finite()
        {
            return Err(anyhow!(
                "LUT domain bounds must be finite, strictly ordered and have a representable span (component {})",
                channel
            ));
        }
    }
    let expected_len = (lut_size as usize)
        .checked_pow(3)
        .and_then(|n| n.checked_mul(3))
        .ok_or_else(|| anyhow!("LUT size exceeds supported bounds"))?;
    if data.len() != expected_len {
        return Err(anyhow!(
            "LUT data size mismatch. Expected {} float values (for size {}), but found {}. The file may be corrupt or incomplete.",
            expected_len,
            lut_size,
            data.len()
        ));
    }

    Ok(Lut {
        size: lut_size,
        data,
        domain_min,
        domain_max,
    })
}

fn parse_3dl(reader: impl BufRead) -> anyhow::Result<Lut> {
    let mut data: Vec<f32> = Vec::new();
    let mut output_scale = None;

    for line in reader.lines() {
        let line = line?;
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let parts: Vec<&str> = trimmed.split_whitespace().collect();
        if let ["Mesh", _, bits] = parts.as_slice() {
            let bits: u32 = bits.parse()?;
            if !(1..=16).contains(&bits) {
                return Err(anyhow!("Invalid 3DL output bit depth: {bits}"));
            }
            output_scale = Some(((1u32 << bits) - 1) as f32);
        } else if parts.len() == 3 {
            let r: f32 = parts[0].parse()?;
            let g: f32 = parts[1].parse()?;
            let b: f32 = parts[2].parse()?;
            data.push(r);
            data.push(g);
            data.push(b);
        }
    }

    // A three-knot shaper has the same width as an RGB row.
    if data.len() == (3usize.pow(3) + 1) * 3 {
        data.drain(..3);
    }
    let total_values = data.len();
    if total_values == 0 {
        return Err(anyhow!("No data found in 3DL file"));
    }
    let num_entries = total_values / 3;
    let size = (num_entries as f64).cbrt().round() as usize;

    if size < 2 || size * size * size != num_entries {
        return Err(anyhow!(
            "Invalid 3DL LUT data size: the number of entries ({}) must form a cube of size 2 or larger.",
            num_entries
        ));
    }

    let scale = output_scale.unwrap_or_else(|| {
        if data.iter().any(|value| value.fract() != 0.0) {
            return 1.0;
        }
        let peak = data.iter().copied().fold(0.0_f32, f32::max);
        match peak {
            p if p <= 511.0 => 255.0,
            p if p <= 2047.0 => 1023.0,
            p if p <= 8191.0 => 4095.0,
            _ => 65535.0,
        }
    });

    // .3dl stores blue fastest. The LUT texture stores red fastest.
    let mut reordered = Vec::with_capacity(data.len());
    for b in 0..size {
        for g in 0..size {
            for r in 0..size {
                let offset = ((r * size + g) * size + b) * 3;
                reordered.extend(data[offset..offset + 3].iter().map(|code| code / scale));
            }
        }
    }

    Ok(Lut {
        size: size as u32,
        data: reordered,
        domain_min: [0.0; 3],
        domain_max: [1.0; 3],
    })
}

fn parse_hald(image: DynamicImage) -> anyhow::Result<Lut> {
    let (width, height) = image.dimensions();
    if width != height {
        return Err(anyhow!(
            "HALD image must be square, but dimensions are {}x{}",
            width,
            height
        ));
    }

    let total_pixels = width * height;
    let size = (total_pixels as f64).cbrt().round() as u32;

    if size * size * size != total_pixels {
        return Err(anyhow!(
            "Invalid HALD image dimensions: total pixels ({}) is not a perfect cube.",
            total_pixels
        ));
    }

    let mut data = Vec::with_capacity((total_pixels * 3) as usize);
    let rgb_image = image.to_rgb8();

    for pixel in rgb_image.pixels() {
        data.push(pixel[0] as f32 / 255.0);
        data.push(pixel[1] as f32 / 255.0);
        data.push(pixel[2] as f32 / 255.0);
    }

    Ok(Lut {
        size,
        data,
        domain_min: [0.0; 3],
        domain_max: [1.0; 3],
    })
}

pub(crate) fn validate_lut_path(path_str: &str) -> anyhow::Result<()> {
    let normalized_path_str = path_str.strip_prefix(r"\\?\").unwrap_or(path_str);

    if normalized_path_str.starts_with(r"\\") || normalized_path_str.starts_with("//") {
        return Err(anyhow!("Network paths (UNC) are not allowed for LUTs"));
    }

    let path = std::path::Path::new(path_str);
    if path
        .components()
        .any(|component| component == std::path::Component::ParentDir)
    {
        return Err(anyhow!("Directory traversal (..) is not allowed"));
    }

    if let Some(std::path::Component::Prefix(prefix)) = path.components().next() {
        match prefix.kind() {
            std::path::Prefix::UNC(_, _)
            | std::path::Prefix::VerbatimUNC(_, _)
            | std::path::Prefix::DeviceNS(_) => {
                return Err(anyhow!("Device/UNC prefix paths are not allowed"));
            }
            _ => {}
        }
    }
    Ok(())
}

/// Parse the same supported formats from the bytes bound to a render recipe.
pub(crate) fn parse_lut_bytes(path_str: &str, bytes: &[u8]) -> anyhow::Result<Lut> {
    validate_lut_path(path_str)?;
    let extension = Path::new(path_str)
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_lowercase();
    match extension.as_str() {
        "cube" => parse_cube(BufReader::new(Cursor::new(bytes))),
        "3dl" => parse_3dl(BufReader::new(Cursor::new(bytes))),
        "png" | "jpg" | "jpeg" | "tiff" => parse_hald(image::load_from_memory(bytes)?),
        _ => Err(anyhow!("Unsupported LUT file format: {}", extension)),
    }
}

pub fn parse_lut_file(path_str: &str) -> anyhow::Result<Lut> {
    validate_lut_path(path_str)?;

    let (extension, bytes): (String, Option<Vec<u8>>) =
        if cfg!(target_os = "android") && is_android_content_uri(path_str) {
            #[cfg(target_os = "android")]
            {
                let resolved_name = resolve_android_content_uri_name(path_str)
                    .unwrap_or_else(|_| path_str.to_string());
                let ext = Path::new(&resolved_name)
                    .extension()
                    .and_then(|s| s.to_str())
                    .unwrap_or("cube")
                    .to_lowercase();
                let uri_bytes = read_android_content_uri(path_str).map_err(|e| anyhow!("{}", e))?;
                (ext, Some(uri_bytes))
            }
            #[cfg(not(target_os = "android"))]
            {
                (String::new(), None)
            }
        } else {
            let ext = Path::new(path_str)
                .extension()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_lowercase();
            (ext, None)
        };

    match extension.as_str() {
        "cube" => {
            if let Some(b) = bytes {
                parse_cube(BufReader::new(Cursor::new(b)))
            } else {
                let file = File::open(path_str)?;
                parse_cube(BufReader::new(file))
            }
        }
        "3dl" => {
            if let Some(b) = bytes {
                parse_3dl(BufReader::new(Cursor::new(b)))
            } else {
                let file = File::open(path_str)?;
                parse_3dl(BufReader::new(file))
            }
        }
        "png" | "jpg" | "jpeg" | "tiff" => {
            let img = if let Some(b) = bytes {
                image::load_from_memory(&b)?
            } else {
                image::open(path_str)?
            };
            parse_hald(img)
        }
        _ => Err(anyhow!("Unsupported LUT file format: {}", extension)),
    }
}

pub fn generate_identity_lut_image(size: u32) -> DynamicImage {
    let width = size;
    let height = size * size;
    let mut img = Rgb32FImage::new(width, height);

    for z in 0..size {
        for y in 0..size {
            for x in 0..size {
                let r = x as f32 / (size - 1) as f32;
                let g = y as f32 / (size - 1) as f32;
                let b = z as f32 / (size - 1) as f32;

                img.put_pixel(x, z * size + y, Rgb([r, g, b]));
            }
        }
    }

    DynamicImage::ImageRgb32F(img)
}

pub fn convert_image_to_cube_lut(image: &DynamicImage, size: u32) -> Result<Vec<u8>, String> {
    let f32_image = image.to_rgb32f();
    let mut out = String::new();

    out.push_str(&format!("LUT_3D_SIZE {}\n", size));
    out.push_str("DOMAIN_MIN 0.0 0.0 0.0\n");
    out.push_str("DOMAIN_MAX 1.0 1.0 1.0\n");

    for z in 0..size {
        for y in 0..size {
            for x in 0..size {
                let pixel = f32_image.get_pixel(x, z * size + y);
                out.push_str(&format!(
                    "{:.6} {:.6} {:.6}\n",
                    pixel[0].clamp(0.0, 1.0),
                    pixel[1].clamp(0.0, 1.0),
                    pixel[2].clamp(0.0, 1.0)
                ));
            }
        }
    }

    Ok(out.into_bytes())
}

pub fn get_or_load_lut(state: &State<AppState>, path: &str) -> Result<Arc<Lut>, String> {
    get_or_load(&state.lut_cache, path, || {
        parse_lut_file(path).map_err(|e| e.to_string())
    })
}

#[tauri::command]
pub fn list_luts(app_handle: AppHandle) -> Result<Vec<LutEntry>, String> {
    let mut all_luts = Vec::new();

    if let Some(resource_path) = film_luts_dir(&app_handle)
        && let Ok(built_in) = list_luts_in_dir(&resource_path, true)
    {
        all_luts.extend(built_in);
    }

    let data_dir = app_handle
        .path()
        .app_data_dir()
        .map_err(|e| e.to_string())?;
    let luts_dir = get_luts_dir(&data_dir).map_err(|e| e.to_string())?;

    #[cfg(target_os = "android")]
    {
        if let Ok(user_luts) = list_luts_in_dir(&luts_dir, false) {
            all_luts.extend(user_luts);
        }
        if let Ok(cached) = list_luts_in_cache() {
            all_luts.extend(cached);
        }
    }
    #[cfg(not(target_os = "android"))]
    {
        if let Ok(user_luts) = list_luts_in_dir(&luts_dir, false) {
            all_luts.extend(user_luts);
        }
    }

    Ok(all_luts)
}

#[cfg(target_os = "android")]
fn get_lut_cache_dir() -> anyhow::Result<PathBuf> {
    let cache_path = get_android_cached_lut_path("_", "tmp")?;
    cache_path
        .parent()
        .ok_or_else(|| anyhow!("Invalid cache path"))
        .map(|p| p.to_path_buf())
}

#[cfg(target_os = "android")]
fn list_luts_in_cache() -> anyhow::Result<Vec<LutEntry>> {
    let cache_dir = get_lut_cache_dir()?;

    if !cache_dir.exists() {
        return Ok(Vec::new());
    }

    let mut entries: Vec<LutEntry> = Vec::new();
    for entry in read_dir(&cache_dir)? {
        let path = entry?.path();
        let extension = path
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_lowercase();

        let is_supported = matches!(
            extension.as_str(),
            "cube" | "3dl" | "png" | "jpg" | "jpeg" | "tiff"
        );

        if is_supported {
            let name = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("LUT")
                .to_string();
            entries.push(LutEntry {
                name,
                path: strip_verbatim(&path).to_string_lossy().into_owned(),
                is_built_in: false,
            });
        }
    }
    entries.sort_by_key(|a| a.name.to_lowercase());
    Ok(entries)
}

#[tauri::command]
pub async fn import_luts(
    app_handle: AppHandle,
    source_paths: Vec<String>,
) -> Result<Vec<LutEntry>, String> {
    // Every file is parsed in full to validate it: a folder of film LUTs must not freeze the window.
    tokio::task::spawn_blocking(move || {
        let data_dir = app_handle
            .path()
            .app_data_dir()
            .map_err(|e| e.to_string())?;
        let luts_dir = get_luts_dir(&data_dir).map_err(|e| e.to_string())?;
        import_luts_to_dir(&luts_dir, &source_paths).map_err(|e| e.to_string())?;

        list_luts(app_handle)
    })
    .await
    .map_err(|e| format!("Task execution failed: {}", e))?
}

#[tauri::command]
pub fn remove_lut(app_handle: AppHandle, path: String) -> Result<Vec<LutEntry>, String> {
    let data_dir = app_handle
        .path()
        .app_data_dir()
        .map_err(|e| e.to_string())?;
    let luts_dir = strip_verbatim(&get_luts_dir(&data_dir).map_err(|e| e.to_string())?);
    let target_path = strip_verbatim(Path::new(&path));

    if let Some(resource_path) = film_luts_dir(&app_handle)
        && target_path.starts_with(&resource_path)
    {
        return Err("Cannot delete built-in film emulations".to_string());
    }

    #[cfg(target_os = "android")]
    {
        let cache_dir = strip_verbatim(&get_lut_cache_dir().map_err(|e| e.to_string())?);
        if !target_path.starts_with(&luts_dir) && !target_path.starts_with(&cache_dir) {
            return Err(
                "Access denied: Cannot remove files outside the user LUT directory".to_string(),
            );
        }
    }
    #[cfg(not(target_os = "android"))]
    if !target_path.starts_with(&luts_dir) {
        return Err(
            "Access denied: Cannot remove files outside the user LUT directory".to_string(),
        );
    }

    if target_path.exists() {
        std::fs::remove_file(&target_path).map_err(|e| e.to_string())?;
    } else {
        return Err("LUT file not found".to_string());
    }
    let state = app_handle.state::<AppState>();
    for cache in [&state.lut_cache, &state.swatch_lut_cache] {
        cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&path);
    }

    list_luts(app_handle)
}

fn render_lut_swatch(
    context: &crate::render::gpu::context::GpuContext,
    state: &State<AppState>,
    source: &crate::render::source::RenderSource,
    adjustments: AllAdjustments,
    lut_path: &str,
) -> Option<String> {
    let lut = get_swatch_lut(state, lut_path).ok()?;
    let processed = process_and_get_dynamic_image(
        context,
        state,
        source,
        RenderRequest {
            adjustments,
            mask_bitmaps: &[],
            mask_cache_key: None,
            lut: Some(lut),
            roi: None,
            hsl_probe: false,
            motion_blur: Default::default(),
        },
        "generate_lut_previews",
    )
    .ok()?;

    let rgb = processed.to_rgb8();
    let (width, height) = rgb.dimensions();
    let bytes = Encoder::new(Preset::BaselineFastest)
        .quality(80)
        .encode_rgb(&rgb.into_vec(), width, height)
        .ok()?;
    Some(format!(
        "data:image/jpeg;base64,{}",
        general_purpose::STANDARD.encode(&bytes)
    ))
}

static LUT_PREVIEW_RUN: AtomicU64 = AtomicU64::new(0);

#[tauri::command]
pub async fn generate_lut_previews(
    luts: Vec<LutPreviewRequest>,
    size: u32,
    js_adjustments: Option<serde_json::Value>,
    on_preview: Channel<LutPreview>,
    app_handle: AppHandle,
) -> Result<(), String> {
    let run = LUT_PREVIEW_RUN.fetch_add(1, Ordering::SeqCst) + 1;
    tauri::async_runtime::spawn_blocking(move || {
        let state = app_handle.state::<AppState>();
        let context = crate::render::gpu::context::get_or_init_gpu_context(&state, &app_handle)?;
        let loaded_image = state
            .original_image
            .lock()
            .unwrap()
            .clone()
            .ok_or("No original image loaded for LUT previews")?;
        let is_raw = loaded_image.is_raw;
        let generation = state.load_image_generation.load(Ordering::SeqCst);
        let source_adjustments = js_adjustments.unwrap_or_else(|| {
            let (_, sidecar) = crate::library::sidecars::parse_virtual_path(&loaded_image.path);
            crate::metadata::sidecar::load_sidecar(&sidecar).adjustments
        });

        let base_json = serde_json::json!({});
        let preview =
            prepare_preview_source(&state, &context, &loaded_image, &base_json, size, None)?;
        let source = preview.render_source(&base_json);

        let render = resolve_render_options_from_handle(&app_handle, is_raw);

        for request in luts {
            if LUT_PREVIEW_RUN.load(Ordering::SeqCst) != run
                || state.load_image_generation.load(Ordering::SeqCst) != generation
            {
                return Err("LUT previews cancelled".to_string());
            }
            let mut swatch_lut_json = serde_json::json!({
                "lutPath": "preview",
                "lutIntensity": 100,
                "lutIsSceneReferred": request.is_built_in,
                "sectionVisibility": { "effects": true }
            });
            copy_exposure_policy(&source_adjustments, &mut swatch_lut_json);
            let swatch_adjustments = get_all_adjustments_from_json(
                &swatch_lut_json,
                is_raw,
                loaded_image.as_shot,
                render,
            );

            let thumb =
                render_lut_swatch(&context, &state, &source, swatch_adjustments, &request.path);
            on_preview
                .send(LutPreview {
                    path: request.path,
                    thumb,
                })
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn load_and_parse_lut(
    path: String,
    app_handle: AppHandle,
) -> Result<LutParseResult, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app_handle.state::<AppState>();
        let lut = get_or_load_lut(&state, &path)?;
        Ok(LutParseResult { size: lut.size })
    })
    .await
    .map_err(|e| e.to_string())?
}

pub fn export_adjustments_as_lut(
    js_adjustments: &Value,
    source_path_str: &str,
    context: &Arc<GpuContext>,
    state: &tauri::State<AppState>,
    app_handle: &tauri::AppHandle,
    cancellation_token: &AtomicBool,
) -> Result<Vec<u8>, String> {
    ensure_export_not_cancelled(cancellation_token)?;
    let lut_size = 33;
    let identity_image = generate_identity_lut_image(lut_size);

    let render = RenderOptions {
        baseline: BaselineOptions::default(),
        ..resolve_render_options_from_handle(app_handle, false)
    };
    let mut all_adjustments =
        get_all_adjustments_from_json(js_adjustments, false, as_shot(source_path_str), render);

    all_adjustments.global.show_clipping = 0;
    all_adjustments.global.vignette_amount = 0.0;
    all_adjustments.global.grain_amount = 0.0;
    all_adjustments.global.grain_softness = 0.0;
    all_adjustments.global.sharpness = 0.0;
    all_adjustments.global.clarity = 0.0;
    all_adjustments.global.dehaze = 0.0;
    all_adjustments.global.structure = 0.0;
    all_adjustments.global.centré = 0.0;
    all_adjustments.global.glow_amount = 0.0;
    all_adjustments.global.pixelate = 0.0;
    all_adjustments.global.halation_amount = 0.0;
    all_adjustments.global.flare_amount = 0.0;
    all_adjustments.global.luma_noise_reduction = 0.0;
    all_adjustments.global.color_noise_reduction = 0.0;
    all_adjustments.global.chromatic_aberration_red_cyan = 0.0;
    all_adjustments.global.chromatic_aberration_blue_yellow = 0.0;

    let lut_path = js_adjustments["lutPath"].as_str();
    let lut = lut_path.and_then(|p| get_or_load_lut(state, p).ok());
    let processed_lut = process_and_get_dynamic_image_oneshot(
        context,
        state,
        &RenderSource::plain(&identity_image),
        RenderRequest {
            adjustments: all_adjustments,
            mask_bitmaps: &[],
            mask_cache_key: None,
            lut,
            roi: None,
            hsl_probe: false,
            motion_blur: Default::default(),
        },
        "export_lut",
    )?;
    ensure_export_not_cancelled(cancellation_token)?;

    let cube_lut = convert_image_to_cube_lut(&processed_lut, lut_size)?;
    ensure_export_not_cancelled(cancellation_token)?;
    Ok(cube_lut)
}

#[cfg(test)]
mod domain_tests {
    use super::*;
    fn cube(headers: &str) -> String {
        format!(
            "{headers}\nLUT_3D_SIZE 2\n0 0 0\n0 0 1\n0 1 0\n0 1 1\n1 0 0\n1 0 1\n1 1 0\n1 1 1\n"
        )
    }
    #[test]
    fn cube_domains_default_and_parse_asymmetric_bounds() {
        let unit = parse_cube(Cursor::new(cube(""))).unwrap();
        assert_eq!(unit.domain_min, [0.0; 3]);
        assert_eq!(unit.domain_max, [1.0; 3]);
        let lut = parse_cube(Cursor::new(cube(
            "DOMAIN_MIN -1 0 2\nDOMAIN_MAX 1 4 6 # domain comment",
        )))
        .unwrap();
        assert_eq!(lut.domain_min, [-1.0, 0.0, 2.0]);
        assert_eq!(lut.domain_max, [1.0, 4.0, 6.0]);
        assert_eq!(unit.data, lut.data, "Do not normalize LUT output samples");
        let max_only = parse_cube(Cursor::new(cube("DOMAIN_MAX 2 3 4"))).unwrap();
        assert_eq!(max_only.domain_min, [0.0; 3]);
        assert_eq!(max_only.domain_max, [2.0, 3.0, 4.0]);
        let min_only = parse_cube(Cursor::new(cube("DOMAIN_MIN -1 -2 -3"))).unwrap();
        assert_eq!(min_only.domain_max, [1.0; 3]);
    }
    #[test]
    fn rejects_invalid_or_ambiguous_domain_headers() {
        for headers in [
            "DOMAIN_MIN 0 0",
            "DOMAIN_MAX 1 1 1 2",
            "DOMAIN_MIN nan 0 0",
            "DOMAIN_MAX inf 1 1",
            "DOMAIN_MIN 1 0 0",
            "DOMAIN_MIN 2 0 0",
            "DOMAIN_MAX 0 1 1",
            "DOMAIN_MAX -1 1 1",
            "DOMAIN_MIN 0 0 0\nDOMAIN_MIN 0 0 0",
            "DOMAIN_MAX 1 1 1\nDOMAIN_MAX 2 2 2",
            "DOMAIN_MIN -3.4e38 0 0\nDOMAIN_MAX 3.4e38 1 1",
            "DOMAIN_MAX 1e-40 1 1",
        ] {
            assert!(parse_cube(Cursor::new(cube(headers))).is_err(), "{headers}");
        }
        assert!(parse_cube(Cursor::new("LUT_3D_SIZE 0")).is_err());
        assert!(parse_cube(Cursor::new("LUT_3D_SIZE 4294967295")).is_err());
    }
    #[test]
    fn cube_keyword_after_size_and_unsupported_or_non_finite_files() {
        let rows = "0 0 0\n0 0 1\n0 1 0\n0 1 1\n1 0 0\n1 0 1\n1 1 0\n1 1 1\n";
        // DaVinci Resolve writes the input range after LUT_3D_SIZE.
        let resolve = format!("LUT_3D_SIZE 2\nLUT_3D_INPUT_RANGE -0.5 1.5\n{rows}");
        let lut = parse_cube(Cursor::new(resolve)).unwrap();
        assert_eq!(lut.domain_min, [-0.5; 3]);
        assert_eq!(lut.domain_max, [1.5; 3]);
        assert_eq!(lut.data.len(), 24);
        // A 1D shaper before the 3D table must be refused, not silently dropped.
        let shaper = format!("LUT_1D_SIZE 2\n0 0 0\n1 1 1\nLUT_3D_SIZE 2\n{rows}");
        let error = parse_cube(Cursor::new(shaper)).unwrap_err().to_string();
        assert!(error.contains("not supported"), "{error}");
        // Non-finite samples never reach the 3D texture.
        for bad in ["nan 0 0", "0 inf 0", "0 0 -inf"] {
            let text =
                format!("LUT_3D_SIZE 2\n{bad}\n0 0 1\n0 1 0\n0 1 1\n1 0 0\n1 0 1\n1 1 0\n1 1 1\n");
            assert!(parse_cube(Cursor::new(text)).is_err(), "{bad}");
        }
        for headers in [
            "LUT_3D_INPUT_RANGE 0",
            "LUT_3D_INPUT_RANGE nan 1",
            "LUT_3D_INPUT_RANGE 1 0",
            "LUT_3D_INPUT_RANGE 0 1\nLUT_3D_INPUT_RANGE 0 1",
            "DOMAIN_MIN 0 0 0\nLUT_3D_INPUT_RANGE 0 1",
        ] {
            assert!(parse_cube(Cursor::new(cube(headers))).is_err(), "{headers}");
        }
    }
    #[test]
    fn ocio_baked_lustre_identity_preserves_asymmetric_colors() {
        // OpenColorIO 2.6.0 Baker, raw-to-raw, lustre format, cube size 5.
        let fixture = include_str!("testdata/ocio-lustre-identity.3dl");
        let lut = parse_3dl(Cursor::new(fixture)).unwrap();
        assert_eq!(lut.size, 5);
        for rgb in [[1.0, 0.0, 0.25], [0.125, 0.8, 0.6], [0.25, 0.5, 1.0]] {
            for (actual, expected) in lut.sample_tetrahedral(rgb).into_iter().zip(rgb) {
                assert!((actual - expected).abs() <= 0.5 / 4095.0 + f32::EPSILON);
            }
        }
    }

    #[test]
    fn headerless_3dl_scale_follows_ocio_rules() {
        let rows = |hi: &str| {
            let mut out = String::new();
            for r in 0..2 {
                for g in 0..2 {
                    for b in 0..2 {
                        let v = |c: i32| if c == 1 { hi } else { "0" };
                        out.push_str(&format!("{} {} {}\n", v(r), v(g), v(b)));
                    }
                }
            }
            out
        };
        let eight_bit = parse_3dl(Cursor::new(rows("255"))).unwrap();
        assert!(eight_bit.data.iter().all(|v| *v == 0.0 || *v == 1.0));
        assert_eq!(eight_bit.data.iter().cloned().fold(0.0, f32::max), 1.0);
        let float = parse_3dl(Cursor::new(rows("1.2"))).unwrap();
        assert_eq!(float.data.iter().cloned().fold(0.0, f32::max), 1.2);
        let ten_bit = parse_3dl(Cursor::new(rows("1023"))).unwrap();
        assert_eq!(ten_bit.data.iter().cloned().fold(0.0, f32::max), 1.0);
    }

    #[test]
    fn hald_and_3dl_keep_unit_domains() {
        let hald = parse_hald(DynamicImage::new_rgb8(8, 8)).unwrap();
        assert_eq!(hald.domain_min, [0.0; 3]);
        assert_eq!(hald.domain_max, [1.0; 3]);
        let lut = parse_3dl(Cursor::new(
            "0 0 0\n0 0 1\n0 1 0\n0 1 1\n1 0 0\n1 0 1\n1 1 0\n1 1 1",
        ))
        .unwrap();
        assert_eq!(lut.domain_min, [0.0; 3]);
        assert_eq!(lut.domain_max, [1.0; 3]);
    }
}

#[cfg(test)]
#[path = "lut_shader_tests.rs"]
mod lut_shader_tests;
