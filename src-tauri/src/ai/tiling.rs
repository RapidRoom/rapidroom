use crate::ai::denoising::DenoiseJob;
use crate::ai::models::{CANCELLED, INVALID_OUTPUT, ModelSession};
use crate::ai::upscale::GAMMA;
use anyhow::{Result, ensure};
use image::{DynamicImage, Rgb, Rgb32FImage};
use ndarray::Array4;
use ort::session::{OutputSelector, RunOptions};
use ort::value::Tensor;
use rayon::prelude::*;
use std::sync::Mutex;
#[path = "rapidroom_tiling.rs"]
mod rapidroom_tiling;
pub use rapidroom_tiling::run_ai_denoise_with_progress;
use rapidroom_tiling::*;

#[derive(Clone, Copy)]
struct TileParams {
    cs: usize,
    margin: usize,
    overlap: usize,
    output: &'static str,
}

pub const UPSCALE_TILE_SIZE: usize = 544;
const UPSCALE_TILE: TileParams = TileParams {
    cs: UPSCALE_TILE_SIZE,
    margin: 16,
    overlap: 16,
    output: "output",
};

const SHAKE_REDUCTION_TILE: TileParams = TileParams {
    cs: 384,
    margin: 16,
    overlap: 32,
    output: "output",
};

#[inline]
fn mirror_coord(c: i32, size: i32) -> i32 {
    if c < 0 {
        (-c).min(size - 1)
    } else if c >= size {
        (2 * size - 1 - c).max(0)
    } else {
        c
    }
}

fn tile_origins(len: usize, params: TileParams) -> Vec<i32> {
    let valid = params.cs - 2 * params.margin;
    let step = (valid - params.overlap).max(1);
    let mut origins = Vec::new();
    let mut start = 0;
    loop {
        origins.push(start as i32 - params.margin as i32);
        if start + valid >= len {
            break;
        }
        start += step;
    }
    origins
}

fn tile_blend_weights(params: TileParams) -> Vec<f32> {
    let valid = params.cs - 2 * params.margin;
    let ramp = |d: usize| ((d as f32 + 0.5) / params.overlap.max(1) as f32).min(1.0);
    (0..valid)
        .map(|i| {
            let t = ramp(i).min(ramp(valid - 1 - i));
            t * t * (3.0 - 2.0 * t)
        })
        .collect()
}

fn run_tiled(
    img: &Rgb32FImage,
    params: TileParams,
    scale: u32,
    on_progress: &(dyn Fn(f32) -> bool + Sync),
    infer_tile: impl Fn(Array4<f32>) -> Result<Array4<f32>> + Send,
) -> Result<Rgb32FImage> {
    let s = scale as usize;
    let (width, height) = (img.width() as usize, img.height() as usize);
    let (out_w, out_h) = (width * s, height * s);
    let valid = params.cs - 2 * params.margin;
    let weights = tile_blend_weights(TileParams {
        cs: params.cs * s,
        margin: params.margin * s,
        overlap: params.overlap * s,
        ..params
    });
    let xs = tile_origins(width, params);
    let ys = tile_origins(height, params);
    let total = xs.len() * ys.len();

    let mut accumulator = vec![0.0f32; out_w * out_h * 3];
    // Tiles arrive in raster order. Only rows shared with the next tile row
    // need to keep their weights, and their additions stay in the original order.
    let mut weight_sum = vec![0.0f32; out_w * (valid * s).min(out_h)];
    let mut weight_top = 0usize;
    let origins: Vec<(i32, i32)> = ys
        .iter()
        .flat_map(|&y| xs.iter().map(move |&x| (y, x)))
        .collect();

    std::thread::scope(|scope| -> Result<()> {
        let (sender, receiver) = std::sync::mpsc::sync_channel::<Result<Array4<f32>>>(1);
        let origins_ref = &origins;
        scope.spawn(move || {
            for (i, &(y0, x0)) in origins_ref.iter().enumerate() {
                let tile = if on_progress(i as f32 / total as f32) {
                    infer_tile(extract_upscale_tile(img, x0, y0, params.cs))
                } else {
                    Err(anyhow::anyhow!("Generation was cancelled"))
                };
                let failed = tile.is_err();
                if sender.send(tile).is_err() || failed {
                    break;
                }
            }
        });

        for (&(y0, x0), tile) in origins.iter().zip(receiver) {
            let tile = tile?;
            let (tile_h, tile_w) = (tile.dim().2, tile.dim().3);
            if tile_h < params.cs * s || tile_w < params.cs * s {
                return Err(anyhow::anyhow!(
                    "Unexpected output tile size {:?} for a {} px input",
                    tile.dim(),
                    params.cs
                ));
            }
            let data = tile
                .as_slice()
                .ok_or_else(|| anyhow::anyhow!("Output tile is not contiguous"))?;
            let plane = tile_h * tile_w;

            let (ox, oy, om) = (x0 * scale as i32, y0 * scale as i32, params.margin * s);
            let top = oy + om as i32;
            let first = top.max(0) as usize;
            let last = (top + (valid * s) as i32).clamp(0, out_h as i32) as usize;
            if first >= last {
                continue;
            }
            if first > weight_top {
                let finished = (first - weight_top) * out_w;
                normalize_upscale(
                    &mut accumulator[weight_top * out_w * 3..first * out_w * 3],
                    &weight_sum[..finished],
                );
                weight_sum.copy_within(finished.., 0);
                let carry = weight_sum.len() - finished;
                weight_sum[carry..].fill(0.0);
                weight_top = first;
            }
            accumulator[first * out_w * 3..last * out_w * 3]
                .par_chunks_exact_mut(out_w * 3)
                .zip(weight_sum[..(last - first) * out_w].par_chunks_exact_mut(out_w))
                .enumerate()
                .for_each(|(row, (acc, wsum))| {
                    let ty = (first + row) as i32 - top;
                    let ty = ty as usize;
                    let line = (om + ty) * tile_w + om;
                    for tx in 0..valid * s {
                        let gx = ox + (om + tx) as i32;
                        if gx < 0 || gx >= out_w as i32 {
                            continue;
                        }
                        let w = weights[ty] * weights[tx];
                        let gx = gx as usize;
                        for c in 0..3 {
                            let v = data[c * plane + line + tx].clamp(0.0, 1.0);
                            acc[gx * 3 + c] += v * w;
                        }
                        wsum[gx] += w;
                    }
                });
        }
        Ok(())
    })?;

    normalize_upscale(
        &mut accumulator[weight_top * out_w * 3..],
        &weight_sum[..(out_h - weight_top) * out_w],
    );
    Rgb32FImage::from_raw(out_w as u32, out_h as u32, accumulator)
        .ok_or_else(|| anyhow::anyhow!("Tiled output does not match its dimensions"))
}

pub fn run_ai_denoise(
    rgb_img: &Rgb32FImage,
    intensity: f32,
    session: &Mutex<ModelSession>,
    job: &DenoiseJob,
) -> std::result::Result<DynamicImage, String> {
    run_ai_denoise_reporting(rgb_img, intensity, session, job, &|_| true)
}

pub fn run_ai_upscale(
    rgb_img: &Rgb32FImage,
    session: &Mutex<ModelSession>,
    scale: u32,
    on_progress: &(dyn Fn(f32) -> bool + Sync),
) -> Result<Rgb32FImage> {
    run_tiled(rgb_img, UPSCALE_TILE, scale, on_progress, |crop| {
        let t_input = Tensor::from_array(crop.clone())?;
        let run_options =
            RunOptions::new()?.with_outputs(OutputSelector::no_default().with(UPSCALE_TILE.output));
        session.lock().unwrap().run(|session| {
            let outputs = session.run_with_options(ort::inputs![&t_input], &run_options)?;
            let output = outputs[0].try_extract_array::<f32>()?;
            ensure!(output.iter().all(|v| v.is_finite()), INVALID_OUTPUT);
            ensure!(!went_flat(&crop, &output), INVALID_OUTPUT);
            output
                .as_standard_layout()
                .into_owned()
                .into_dimensionality::<ndarray::Ix4>()
                .map_err(|e| anyhow::anyhow!("Unexpected output shape: {}", e))
        })
    })
}

#[cfg(test)]
#[path = "rapidroom_tiling_nind_margin_tests.rs"]
mod nind_margin_tests;

#[cfg(test)]
#[path = "rapidroom_tiling_denoise_quality_tests.rs"]
mod denoise_quality_tests;

#[cfg(test)]
#[path = "rapidroom_tiling_upscale_memory_tests.rs"]
mod upscale_memory_tests;

pub fn run_ai_shake_reduction(
    rgb_img: &Rgb32FImage,
    session: &Mutex<ModelSession>,
    on_progress: &(dyn Fn(f32) -> bool + Sync),
) -> Result<Rgb32FImage> {
    run_tiled(rgb_img, SHAKE_REDUCTION_TILE, 1, on_progress, |crop| {
        let t_input = Tensor::from_array(crop.clone())?;
        let run_options = RunOptions::new()?
            .with_outputs(OutputSelector::no_default().with(SHAKE_REDUCTION_TILE.output));
        session.lock().unwrap().run(|session| {
            let outputs = session.run_with_options(ort::inputs![&t_input], &run_options)?;
            let output = outputs[0].try_extract_array::<f32>()?;
            ensure!(output.iter().all(|v| v.is_finite()), INVALID_OUTPUT);
            ensure!(!went_flat(&crop, &output), INVALID_OUTPUT);
            output
                .as_standard_layout()
                .into_owned()
                .into_dimensionality::<ndarray::Ix4>()
                .map_err(|e| anyhow::anyhow!("Unexpected output shape: {}", e))
        })
    })
}
