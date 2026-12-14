//! Focus map: how blurred each edge of the photo is, measured in pixels of the full-size photo, once per
//! photo and lens/perspective warp. Focus peaking draws from it instead of guessing from the screen.
//!
//! Harvested from tybiboune/RapidRAW (`a6db34f6ef`, `26526c574d`, `0ce874cc9a`, `7ebceb90`), AGPL-3.0.
//!
//! - **Brightness** is taken as the square root of linear light for raw files, which makes the noise about
//!   as strong in the shadows as in the highlights (shot noise grows with the square root of the light).
//! - **Re-blur ratio** (Zhuo & Sim, "Defocus map estimation from a single image", 2011): an edge blurred by
//!   `s` has a gradient peak proportional to `1/s`. Blurring the photo again by a known `s0` makes it
//!   `1/sqrt(s^2 + s0^2)`, so the ratio of the two peaks gives `s` back, whatever the edge's contrast.
//! - **Noise** is measured on the photo: the gradient level of its flattest areas, plus each edge's own
//!   32-pixel area against deep-shadow read noise.
//! - Kept as a mip pyramid in which each coarser level holds the sharpest of the 2x2 below it, so the
//!   display reads the level that matches its zoom and loses no edge to scaling.

use std::borrow::Cow;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use image::DynamicImage;
use rayon::prelude::*;
use serde_json::Value;

use crate::app::state::AppState;
use crate::library::sidecars::parse_virtual_path;
use crate::render::adjustment_utils::hydrate_adjustments;
use crate::render::gpu::display::DisplayTransform;
use crate::render::source::{Frame, SourceTransform};

/// Blur of an edge as stored per texel: `round(blur * BLUR_SCALE)`, up to 254 (just under 8 pixels).
pub const BLUR_SCALE: f32 = 32.0;
/// Stored where there is no edge.
pub const NO_EDGE: u8 = 255;

/// The light smoothing every gradient is read through, against noise, in pixels; taken back out of the
/// estimate at the end.
const PRE_SIGMA: f32 = 0.6;
/// The known blur added to read how much an edge already has, in pixels.
const REBLUR_SIGMA: f32 = 1.5;
/// The gradient powers are summed around each edge with a Gaussian of this size.
const POOL_SIGMA: f32 = 3.0;
/// Reading a gradient as the difference of the two neighbours blurs it by a constant 0.4 square pixels.
const DIFFERENCE_VARIANCE: f32 = 0.4;
/// An edge counts once its gradient stands this many times above the gradient of the flattest areas.
const EDGE_OVER_NOISE: f32 = 5.0;
/// ... and this many times above the gradient level of its own area, for deep shadows.
const LOCAL_OVER_NOISE: f32 = 4.0;
/// ... and above this in any case (in square-root brightness), for photos with hardly any noise.
const EDGE_FLOOR: f32 = 0.004;
/// The noise is read on blocks of this size ...
const NOISE_BLOCK: usize = 32;
/// ... as the median gradient of the block at this rank, from the flattest up.
const NOISE_RANK: f32 = 0.1;

pub struct FocusLevel {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

pub struct FocusMap {
    /// Level 0 is the full photo; each next one is half the size and holds the sharpest of the 2x2 below.
    /// Sizes follow the GPU's mip rule, `max(1, size >> level)`.
    pub levels: Vec<FocusLevel>,
    /// Gradient level of the flattest areas, in square-root brightness per pixel.
    pub noise: f32,
    /// How many edge texels were measured.
    pub edges: usize,
}

/// A photo's focus map on the GPU, with the photo and the lens/perspective warp it was made for.
pub struct FocusMapTexture {
    _texture: wgpu::Texture,
    pub view: wgpu::TextureView,
    pub content: u64,
    pub warp_key: u64,
    pub levels: u32,
}

/// How the picture on screen is framed from its warped source: the matrix from its uv to the source's,
/// and which warp that source had. Set with every frame so the focus map follows crops and rotations at
/// once without being rebuilt.
#[derive(Clone, Copy)]
pub struct FocusFrame {
    pub uv_to_map: [[f32; 4]; 2],
    pub warp_key: u64,
}

impl FocusFrame {
    pub fn from_matrix(uv_to_map: [[f64; 3]; 2], warp_key: u64) -> Self {
        let row = |r: [f64; 3]| [r[0] as f32, r[1] as f32, r[2] as f32, 0.0];
        Self {
            uv_to_map: [row(uv_to_map[0]), row(uv_to_map[1])],
            warp_key,
        }
    }
}

pub fn create_blank_focus_map(device: &wgpu::Device) -> (wgpu::Texture, wgpu::TextureView) {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("No Focus Map"),
        size: wgpu::Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::R8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let view = texture.create_view(&Default::default());
    (texture, view)
}

/// Uploads a photo's focus map to the GPU. Levels larger than the device limit are skipped while uv stays
/// invariant.
pub fn upload_focus_map(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    content: u64,
    warp_key: u64,
    map: &FocusMap,
) -> Option<FocusMapTexture> {
    let max = device.limits().max_texture_dimension_2d;
    let levels: Vec<_> = map
        .levels
        .iter()
        .skip_while(|level| level.width > max || level.height > max)
        .collect();
    let first = levels.first()?;
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("Focus Map"),
        size: wgpu::Extent3d {
            width: first.width,
            height: first.height,
            depth_or_array_layers: 1,
        },
        mip_level_count: levels.len() as u32,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::R8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    for (mip, level) in levels.iter().enumerate() {
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &texture,
                mip_level: mip as u32,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &level.data,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(level.width),
                rows_per_image: Some(level.height),
            },
            wgpu::Extent3d {
                width: level.width,
                height: level.height,
                depth_or_array_layers: 1,
            },
        );
    }
    let view = texture.create_view(&Default::default());
    Some(FocusMapTexture {
        _texture: texture,
        view,
        content,
        warp_key,
        levels: levels.len() as u32,
    })
}

/// Updates the focus-map uniform fields on `transform`. The map is active only while it matches the shown
/// photo (`content_key`) and the rendered frame's warp (`warp_key`).
pub fn sync_display_transform(
    transform: &mut DisplayTransform,
    content_key: Option<u64>,
    focus_map: Option<&FocusMapTexture>,
    focus_frame: Option<&FocusFrame>,
) {
    match (focus_map, focus_frame) {
        (Some(map), Some(frame))
            if content_key == Some(map.content) && frame.warp_key == map.warp_key =>
        {
            transform.peak_map = [1.0, map.levels as f32, 0.0, 0.0];
            transform.peak_u = frame.uv_to_map[0];
            transform.peak_v = frame.uv_to_map[1];
        }
        _ => transform.peak_map = [0.0; 4],
    }
}

/// Rows of a 2x3 matrix taking `(u, v, 1)` on the framed picture to `(u, v)` on the warped source, both
/// in `0..1`. Follows the exact steps of `tf_frame`: crop origin, rotation about centre, flips, then
/// quarter turns.
pub fn frame_uv_to_source(frame: &Frame, src: (u32, u32)) -> [[f64; 3]; 2] {
    type M = [[f64; 3]; 3];
    fn mul(a: M, b: M) -> M {
        let mut out = [[0.0; 3]; 3];
        for (r, row) in out.iter_mut().enumerate() {
            for (c, v) in row.iter_mut().enumerate() {
                *v = (0..3).map(|k| a[r][k] * b[k][c]).sum();
            }
        }
        out
    }
    let oriented = frame.oriented_size(src);
    let (cx, cy, cw, ch) = frame.crop_rect(oriented);
    let (ow, oh) = (oriented.0 as f64, oriented.1 as f64);
    let (sw, sh) = (src.0 as f64, src.1 as f64);
    let mut m: M = [
        [cw as f64, 0.0, cx as f64 - 0.5],
        [0.0, ch as f64, cy as f64 - 0.5],
        [0.0, 0.0, 1.0],
    ];
    if frame.rotates() {
        let (sin, cos) = (frame.rotation as f64 * std::f64::consts::PI / 180.0).sin_cos();
        let (ccx, ccy) = (ow / 2.0, oh / 2.0);
        let offset = [
            ccx - (cos * ccx + sin * ccy),
            ccy - (-sin * ccx + cos * ccy),
        ];
        m = mul(
            [
                [cos, sin, offset[0]],
                [-sin, cos, offset[1]],
                [0.0, 0.0, 1.0],
            ],
            m,
        );
    }
    if frame.flip_horizontal {
        m = mul([[-1.0, 0.0, ow - 1.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]], m);
    }
    if frame.flip_vertical {
        m = mul([[1.0, 0.0, 0.0], [0.0, -1.0, oh - 1.0], [0.0, 0.0, 1.0]], m);
    }
    let turn: M = match frame.orientation {
        1 => [[0.0, 1.0, 0.0], [-1.0, 0.0, sh - 1.0], [0.0, 0.0, 1.0]],
        2 => [
            [-1.0, 0.0, sw - 1.0],
            [0.0, -1.0, sh - 1.0],
            [0.0, 0.0, 1.0],
        ],
        3 => [[0.0, -1.0, sw - 1.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]],
        _ => [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
    };
    m = mul(turn, m);
    m = mul(
        [
            [1.0 / sw, 0.0, 0.5 / sw],
            [0.0, 1.0 / sh, 0.5 / sh],
            [0.0, 0.0, 1.0],
        ],
        m,
    );
    [m[0], m[1]]
}

/// Hash of the lens and perspective corrections alone (excluding framing: crop, rotation, flips).
pub fn source_warp_key(transform: &SourceTransform) -> u64 {
    let mut hasher = DefaultHasher::new();
    format!("{:?}", transform.warp).hash(&mut hasher);
    hasher.finish()
}

/// Builds the shown photo's focus map and hands it to the WGPU display for focus peaking.
#[tauri::command]
pub async fn compute_focus_map(
    path: String,
    js_adjustments: Value,
    state: tauri::State<'_, AppState>,
) -> Result<(), String> {
    let loaded = state
        .original_image
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
        .ok_or("No original image loaded")?;
    if parse_virtual_path(&path).0 != parse_virtual_path(&loaded.path).0 {
        return Err(format!("'{path}' is not the loaded image"));
    }
    let mut adjustments = js_adjustments;
    hydrate_adjustments(&state, &mut adjustments);
    let Some(context) = crate::render::gpu::context::current_gpu_context(&state) else {
        return Ok(());
    };
    let has_display = context
        .display
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .is_some();
    if !has_display {
        return Ok(());
    }

    tokio::task::spawn_blocking(move || {
        let started = std::time::Instant::now();
        let lens_path = loaded.lens_path();
        let warp_key = source_warp_key(&SourceTransform::from_adjustments(lens_path, &adjustments));
        let warped = crate::render::geometry::apply_geometry_warp_to(
            &loaded.image,
            lens_path,
            &adjustments,
            loaded.lateral_ca,
        );
        let map = build(&warped, loaded.is_raw);
        log::info!(
            "Focus map of '{}': {}x{}, {} edge texels, gradient noise {:.4}, in {:.2}s",
            loaded.path,
            map.levels[0].width,
            map.levels[0].height,
            map.edges,
            map.noise,
            started.elapsed().as_secs_f32(),
        );
        if let Some(display) = context
            .display
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_mut()
        {
            display.set_focus_map(
                &context.device,
                &context.queue,
                crate::render::gpu::display::display_content_key(&path),
                warp_key,
                &map,
            );
        }
    })
    .await
    .map_err(|e| format!("Task panicked: {}", e))
}

pub fn build(image: &DynamicImage, is_raw: bool) -> FocusMap {
    let (width, height, plane) = brightness(image, is_raw);
    let (data, noise, edges) = blur_map(plane, width as usize, height as usize);
    let mut levels = vec![FocusLevel {
        width,
        height,
        data,
    }];
    while let Some(last) = levels.last()
        && (last.width > 1 || last.height > 1)
    {
        let next = halve(last);
        levels.push(next);
    }
    FocusMap {
        levels,
        noise,
        edges,
    }
}

fn brightness(image: &DynamicImage, is_raw: bool) -> (u32, u32, Vec<f32>) {
    let rgb = match image.as_rgb32f() {
        Some(buffer) => Cow::Borrowed(buffer),
        None => Cow::Owned(image.to_rgb32f()),
    };
    let (width, height) = rgb.dimensions();
    let plane = rgb
        .as_raw()
        .par_chunks_exact(3)
        .map(|p| {
            let light = (0.2126 * p[0] + 0.7152 * p[1] + 0.0722 * p[2]).max(0.0);
            if is_raw { light.sqrt() } else { light }
        })
        .collect();
    (width, height, plane)
}

fn kernel(sigma: f32) -> Vec<f32> {
    let radius = (3.0 * sigma).ceil() as i32;
    let mut weights: Vec<f32> = (-radius..=radius)
        .map(|x| (-(x * x) as f32 / (2.0 * sigma * sigma)).exp())
        .collect();
    let total: f32 = weights.iter().sum();
    weights.iter_mut().for_each(|w| *w /= total);
    weights
}

fn gaussian(src: &[f32], width: usize, height: usize, sigma: f32) -> Vec<f32> {
    let weights = kernel(sigma);
    let radius = (weights.len() / 2) as isize;
    let last_x = width as isize - 1;
    let last_y = height as isize - 1;

    let mut across = vec![0.0f32; width * height];
    across
        .par_chunks_mut(width)
        .enumerate()
        .for_each(|(y, row)| {
            let line = &src[y * width..(y + 1) * width];
            for (x, out) in row.iter_mut().enumerate() {
                let mut sum = 0.0;
                for (i, w) in weights.iter().enumerate() {
                    let sx = (x as isize + i as isize - radius).clamp(0, last_x) as usize;
                    sum += w * line[sx];
                }
                *out = sum;
            }
        });

    let mut out = vec![0.0f32; width * height];
    out.par_chunks_mut(width).enumerate().for_each(|(y, row)| {
        for (i, w) in weights.iter().enumerate() {
            let sy = (y as isize + i as isize - radius).clamp(0, last_y) as usize;
            let line = &across[sy * width..(sy + 1) * width];
            for (o, v) in row.iter_mut().zip(line) {
                *o += w * v;
            }
        }
    });
    out
}

fn gradient_magnitude(plane: &[f32], width: usize, height: usize) -> Vec<f32> {
    let mut out = vec![0.0f32; width * height];
    out.par_chunks_mut(width).enumerate().for_each(|(y, row)| {
        if y == 0 || y + 1 == height {
            return;
        }
        let inner = width.saturating_sub(2);
        for (x, out) in row.iter_mut().enumerate().skip(1).take(inner) {
            let i = y * width + x;
            let gx = 0.5 * (plane[i + 1] - plane[i - 1]);
            let gy = 0.5 * (plane[i + width] - plane[i - width]);
            *out = (gx * gx + gy * gy).sqrt();
        }
    });
    out
}

struct NoiseBlocks {
    medians: Vec<f32>,
    across: usize,
    down: usize,
    block_width: usize,
    block_height: usize,
}

impl NoiseBlocks {
    fn measure(magnitude: &[f32], width: usize, height: usize) -> Self {
        let across = (width / NOISE_BLOCK).max(1);
        let down = (height / NOISE_BLOCK).max(1);
        let (block_width, block_height) = (width / across, height / down);
        let medians = (0..across * down)
            .into_par_iter()
            .map(|b| {
                let (bx, by) = (b % across, b / across);
                let xs = bx * block_width..if bx + 1 == across {
                    width
                } else {
                    (bx + 1) * block_width
                };
                let ys = by * block_height..if by + 1 == down {
                    height
                } else {
                    (by + 1) * block_height
                };
                let mut values = Vec::with_capacity(xs.len() * ys.len());
                for y in ys {
                    values.extend_from_slice(&magnitude[y * width + xs.start..y * width + xs.end]);
                }
                let mid = values.len() / 2;
                *values.select_nth_unstable_by(mid, f32::total_cmp).1
            })
            .collect();
        Self {
            medians,
            across,
            down,
            block_width,
            block_height,
        }
    }

    fn flattest(&self) -> f32 {
        let mut medians = self.medians.clone();
        let rank = ((medians.len() as f32 * NOISE_RANK) as usize).min(medians.len() - 1);
        *medians.select_nth_unstable_by(rank, f32::total_cmp).1
    }

    fn around(&self, x: usize, y: usize) -> f32 {
        let place = |p: usize, size: usize, count: usize| {
            let f = (p as f32 / size as f32 - 0.5).clamp(0.0, (count - 1) as f32);
            let first = f.floor() as usize;
            (first, (first + 1).min(count - 1), f - first as f32)
        };
        let (x0, x1, tx) = place(x, self.block_width, self.across);
        let (y0, y1, ty) = place(y, self.block_height, self.down);
        let at = |bx: usize, by: usize| self.medians[by * self.across + bx];
        let top = at(x0, y0) * (1.0 - tx) + at(x1, y0) * tx;
        let bottom = at(x0, y1) * (1.0 - tx) + at(x1, y1) * tx;
        top * (1.0 - ty) + bottom * ty
    }
}

fn blur_map(plane: Vec<f32>, width: usize, height: usize) -> (Vec<u8>, f32, usize) {
    if width < 3 || height < 3 {
        return (vec![NO_EDGE; width * height], 0.0, 0);
    }
    let fine = gaussian(&plane, width, height, PRE_SIGMA);
    let coarse = gaussian(
        &plane,
        width,
        height,
        (PRE_SIGMA * PRE_SIGMA + REBLUR_SIGMA * REBLUR_SIGMA).sqrt(),
    );
    drop(plane);
    let magnitude = gradient_magnitude(&fine, width, height);
    let blocks = NoiseBlocks::measure(&magnitude, width, height);
    let noise = blocks.flattest();
    let noise_power = |median: f32| 2.0 * (median / 1.177).powi(2);
    let fine_noise = noise_power(noise);
    let coarse_magnitude = gradient_magnitude(&coarse, width, height);
    let coarse_noise =
        noise_power(NoiseBlocks::measure(&coarse_magnitude, width, height).flattest());
    drop(coarse);
    let threshold = (EDGE_OVER_NOISE * noise).max(EDGE_FLOOR);

    let fine_pooled = gaussian(
        &magnitude
            .par_iter()
            .map(|m| m * m - fine_noise)
            .collect::<Vec<f32>>(),
        width,
        height,
        POOL_SIGMA,
    );
    let coarse_pooled = gaussian(
        &coarse_magnitude
            .par_iter()
            .map(|m| m * m - coarse_noise)
            .collect::<Vec<f32>>(),
        width,
        height,
        POOL_SIGMA,
    );
    drop(coarse_magnitude);
    let ratios = pooled_ratios();

    let mut out = vec![NO_EDGE; width * height];
    let edges: usize = out
        .par_chunks_mut(width)
        .enumerate()
        .map(|(y, row)| {
            if y == 0 || y + 1 == height {
                return 0;
            }
            let mut count = 0;
            for (x, texel) in row.iter_mut().enumerate().skip(1).take(width - 2) {
                let i = y * width + x;
                let m = magnitude[i];
                if m < threshold || m < LOCAL_OVER_NOISE * blocks.around(x, y) {
                    continue;
                }
                let gx = fine[i + 1] - fine[i - 1];
                let gy = fine[i + width] - fine[i - width];
                let (before, after) = if gx.abs() > 2.414 * gy.abs() {
                    (magnitude[i - 1], magnitude[i + 1])
                } else if gy.abs() > 2.414 * gx.abs() {
                    (magnitude[i - width], magnitude[i + width])
                } else if gx * gy > 0.0 {
                    (magnitude[i - width - 1], magnitude[i + width + 1])
                } else {
                    (magnitude[i - width + 1], magnitude[i + width - 1])
                };
                if m < before || m <= after {
                    continue;
                }
                *texel = if coarse_pooled[i] <= 0.0 || fine_pooled[i] <= 0.0 {
                    254
                } else {
                    stored_blur(&ratios, fine_pooled[i] / coarse_pooled[i])
                };
                count += 1;
            }
            count
        })
        .sum();
    (out, noise, edges)
}

fn pooled_ratios() -> Vec<f32> {
    let pooled = |seen_squared: f32| {
        1.0 / (seen_squared.sqrt() * (1.0 + seen_squared / (2.0 * POOL_SIGMA * POOL_SIGMA)).sqrt())
    };
    (0..=254)
        .map(|code| {
            let blur = code as f32 / BLUR_SCALE;
            let fine = blur * blur + PRE_SIGMA * PRE_SIGMA + DIFFERENCE_VARIANCE;
            pooled(fine) / pooled(fine + REBLUR_SIGMA * REBLUR_SIGMA)
        })
        .collect()
}

fn stored_blur(ratios: &[f32], ratio: f32) -> u8 {
    ratios.partition_point(|&r| r > ratio).min(254) as u8
}

fn halve(level: &FocusLevel) -> FocusLevel {
    let (w, h) = (level.width as usize, level.height as usize);
    let (w2, h2) = ((w / 2).max(1), (h / 2).max(1));
    let span = |i: usize, half: usize, full: usize| {
        let start = (2 * i).min(full - 1);
        let end = if i + 1 == half {
            full
        } else {
            (2 * i + 2).min(full)
        };
        start..end
    };
    let mut data = vec![NO_EDGE; w2 * h2];
    data.par_chunks_mut(w2).enumerate().for_each(|(y2, row)| {
        for (x2, out) in row.iter_mut().enumerate() {
            let mut sharpest = NO_EDGE;
            for y in span(y2, h2, h) {
                for x in span(x2, w2, w) {
                    sharpest = sharpest.min(level.data[y * w + x]);
                }
            }
            *out = sharpest;
        }
    });
    FocusLevel {
        width: w2 as u32,
        height: h2 as u32,
        data,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::geometry::Crop;
    use serde_json::json;

    // Abramowitz & Stegun 7.1.26, good to 1.5e-7
    fn erf(x: f32) -> f32 {
        let x = f64::from(x);
        let t = 1.0 / (1.0 + 0.3275911 * x.abs());
        let y = 1.0
            - (((((1.061405429 * t - 1.453152027) * t) + 1.421413741) * t - 0.284496736) * t
                + 0.254829592)
                * t
                * (-x * x).exp();
        (if x < 0.0 { -y } else { y }) as f32
    }

    struct Noise(u64);
    impl Noise {
        fn uniform(&mut self) -> f32 {
            self.0 = self
                .0
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            ((self.0 >> 40) as f32 + 0.5) / (1u64 << 24) as f32
        }
        fn normal(&mut self) -> f32 {
            let (u, v) = (self.uniform(), self.uniform());
            (-2.0 * u.ln()).sqrt() * (2.0 * std::f32::consts::PI * v).cos()
        }
    }

    const W: usize = 128;
    const H: usize = 96;

    fn edge(blur: f32, contrast: f32, sigma: f32, seed: u64) -> Vec<f32> {
        let mut noise = Noise(seed);
        let mut plane = Vec::with_capacity(W * H);
        for _y in 0..H {
            for x in 0..W {
                let d = x as f32 - W as f32 / 2.0 + 0.3;
                let step = 0.5 * (1.0 + erf(d / (blur * std::f32::consts::SQRT_2)));
                plane.push(0.3 + contrast * step + sigma * noise.normal());
            }
        }
        plane
    }

    fn measured(map: &[u8]) -> Vec<f32> {
        let mut found: Vec<f32> = (10..H - 10)
            .filter_map(|y| {
                (W / 2 - 4..W / 2 + 4)
                    .map(|x| map[y * W + x])
                    .filter(|&v| v != NO_EDGE)
                    .min()
            })
            .map(|v| v as f32 / BLUR_SCALE)
            .collect();
        found.sort_by(f32::total_cmp);
        found
    }

    #[test]
    fn an_edge_reads_as_blurred_as_it_is_whatever_its_contrast() {
        for &blur in &[0.7f32, 1.0, 2.0, 3.0] {
            for &contrast in &[0.05f32, 0.4] {
                let (map, _, _) = blur_map(edge(blur, contrast, 0.0, 1), W, H);
                let found = measured(&map);
                assert!(
                    found.len() > (H - 20) * 9 / 10,
                    "edge of blur {blur} not found"
                );
                let median = found[found.len() / 2];
                assert!(
                    (median - blur).abs() <= 0.2 + 0.1 * blur,
                    "blur {blur} at contrast {contrast} read as {median}"
                );
            }
        }
    }

    #[test]
    fn noise_alone_has_no_edges() {
        let mut noise = Noise(7);
        let plane: Vec<f32> = (0..W * H).map(|_| 0.3 + 0.02 * noise.normal()).collect();
        let (_, _, edges) = blur_map(plane, W, H);
        assert!(
            edges <= W * H / 1000,
            "{edges} texels of noise taken for edges"
        );
    }

    #[test]
    fn noise_in_a_noisier_area_is_not_taken_for_edges() {
        let mut noise = Noise(11);
        let plane: Vec<f32> = (0..W * H)
            .map(|i| {
                let sigma = if i % W < W / 2 { 0.003 } else { 0.03 };
                0.3 + sigma * noise.normal()
            })
            .collect();
        let (_, _, edges) = blur_map(plane, W, H);
        assert!(
            edges <= W * H / 1000,
            "{edges} texels of noise taken for edges"
        );
    }

    #[test]
    fn an_edge_in_noise_is_still_found_and_measured() {
        let (map, _, _) = blur_map(edge(1.0, 0.2, 0.005, 3), W, H);
        let found = measured(&map);
        assert!(found.len() > (H - 20) * 8 / 10, "edge lost in the noise");
        let median = found[found.len() / 2];
        assert!(
            (median - 1.0).abs() <= 0.4,
            "blur 1 in noise read as {median}"
        );
    }

    #[test]
    fn a_blurred_edge_in_noise_does_not_read_sharp() {
        let (map, _, _) = blur_map(edge(2.0, 0.1, 0.01, 9), W, H);
        let found = measured(&map);
        if !found.is_empty() {
            let median = found[found.len() / 2];
            assert!(median >= 1.5, "blur 2 in noise read as {median}");
        }
    }

    #[test]
    fn each_level_keeps_the_sharpest_below_it_and_follows_the_gpu_sizes() {
        let mut data = vec![NO_EDGE; 5 * 3];
        data[2 * 5 + 4] = 40;
        data[0] = 90;
        data[1] = 30;
        let level = FocusLevel {
            width: 5,
            height: 3,
            data,
        };
        let next = halve(&level);
        assert_eq!((next.width, next.height), (2, 1));
        assert_eq!(next.data, vec![30, 40]);
    }

    // tf_frame's own steps for one texel of the framed picture: the source position it reads
    fn frame_source(frame: &Frame, src: (u32, u32), id: (u32, u32)) -> (f64, f64) {
        let oriented = frame.oriented_size(src);
        let (cx, cy, _, _) = frame.crop_rect(oriented);
        let (ow, oh) = (oriented.0 as f64, oriented.1 as f64);
        let mut p = ((id.0 + cx) as f64, (id.1 + cy) as f64);
        if frame.rotates() {
            let (sin, cos) = (frame.rotation as f64 * std::f64::consts::PI / 180.0).sin_cos();
            let (ccx, ccy) = (ow / 2.0, oh / 2.0);
            let offset = (
                ccx - (cos * ccx + sin * ccy),
                ccy - (-sin * ccx + cos * ccy),
            );
            p = (
                cos * p.0 + sin * p.1 + offset.0,
                -sin * p.0 + cos * p.1 + offset.1,
            );
        }
        if frame.flip_horizontal {
            p.0 = ow - 1.0 - p.0;
        }
        if frame.flip_vertical {
            p.1 = oh - 1.0 - p.1;
        }
        let (sw, sh) = (src.0 as f64, src.1 as f64);
        match frame.orientation {
            1 => (p.1, sh - 1.0 - p.0),
            2 => (sw - 1.0 - p.0, sh - 1.0 - p.1),
            3 => (sw - 1.0 - p.1, p.0),
            _ => p,
        }
    }

    #[test]
    fn the_uv_matrix_lands_where_the_frame_shader_reads() {
        let src = (9, 6);
        for orientation in 0..4u8 {
            for flips in 0..4u8 {
                for rotation in [0.0f32, 7.5] {
                    for crop in [
                        None,
                        Some(Crop {
                            x: 1.0,
                            y: 2.0,
                            width: 4.0,
                            height: 3.0,
                        }),
                    ] {
                        let frame = Frame {
                            orientation,
                            flip_horizontal: flips & 1 != 0,
                            flip_vertical: flips & 2 != 0,
                            rotation,
                            crop,
                        };
                        let m = frame_uv_to_source(&frame, src);
                        let (w, h) = frame.size(src);
                        for y in 0..h {
                            for x in 0..w {
                                let (u, v) =
                                    ((x as f64 + 0.5) / w as f64, (y as f64 + 0.5) / h as f64);
                                let su = m[0][0] * u + m[0][1] * v + m[0][2];
                                let sv = m[1][0] * u + m[1][1] * v + m[1][2];
                                let got = (su * src.0 as f64 - 0.5, sv * src.1 as f64 - 0.5);
                                let want = frame_source(&frame, src, (x, y));
                                assert!(
                                    (got.0 - want.0).abs() < 1e-9 && (got.1 - want.1).abs() < 1e-9,
                                    "{frame:?} texel ({x},{y}): matrix {got:?}, shader {want:?}"
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn display_transform_matches_the_shader_block() {
        assert_eq!(std::mem::size_of::<DisplayTransform>(), 320);
        assert_eq!(std::mem::offset_of!(DisplayTransform, peak), 224);
        assert_eq!(std::mem::offset_of!(DisplayTransform, peak_color), 240);
        assert_eq!(std::mem::offset_of!(DisplayTransform, peak_map), 256);
        assert_eq!(std::mem::offset_of!(DisplayTransform, peak_u), 272);
        assert_eq!(std::mem::offset_of!(DisplayTransform, peak_v), 288);
    }

    #[test]
    fn source_warp_key_ignores_framing_and_tracks_warp() {
        let base = SourceTransform::from_adjustments("", &json!({}));
        let framed = SourceTransform::from_adjustments(
            "",
            &json!({
                "rotation": 12.5,
                "orientationSteps": 1,
                "flipHorizontal": true,
                "crop": { "x": 10.0, "y": 20.0, "width": 100.0, "height": 80.0 }
            }),
        );
        let warped = SourceTransform::from_adjustments("", &json!({ "transformVertical": 15.0 }));
        assert_eq!(source_warp_key(&base), source_warp_key(&framed));
        assert_ne!(source_warp_key(&base), source_warp_key(&warped));
    }
}
