use crate::ai::denoising::DenoiseJob;
use crate::ai::models::gpu_inference;
use crate::ai::upscale::GAMMA;
use anyhow::Result;
use image::{DynamicImage, Rgb, Rgb32FImage};
use ndarray::Array4;
use ort::session::{OutputSelector, RunOptions, Session};
use ort::value::Tensor;
use rayon::prelude::*;
use std::sync::{Arc, Mutex};

#[derive(Clone, Copy)]
struct DenoiseTileParams {
    cs: usize,
    ucs: usize,
    overlap: usize,
    pad: usize,
}

impl DenoiseTileParams {
    const fn new(cs: usize, ucs: usize, overlap: usize) -> Self {
        Self {
            cs,
            ucs,
            overlap,
            pad: (cs - ucs) / 2,
        }
    }
}

const TILE_BALANCED: DenoiseTileParams = DenoiseTileParams::new(504, 424, 56);
const TILE_FASTER: DenoiseTileParams = DenoiseTileParams::new(504, 480, 24);
const TILE_HIGHER_QUALITY: DenoiseTileParams = DenoiseTileParams::new(504, 376, 64);

fn select_tile_params(quality_0_1: f32) -> DenoiseTileParams {
    let q = quality_0_1.clamp(0.0, 1.0);
    if q <= 0.25 {
        TILE_FASTER
    } else if q >= 0.75 {
        TILE_HIGHER_QUALITY
    } else {
        TILE_BALANCED
    }
}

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

fn extract_upscale_tile(img: &Rgb32FImage, x0: i32, y0: i32, cs: usize) -> Array4<f32> {
    let (w, h) = (img.width() as i32, img.height() as i32);
    let src = img.as_raw();
    let plane = cs * cs;
    let mut data = vec![0.0f32; 3 * plane];
    let (r, rest) = data.split_at_mut(plane);
    let (g, b) = rest.split_at_mut(plane);
    r.par_chunks_exact_mut(cs)
        .zip(g.par_chunks_exact_mut(cs))
        .zip(b.par_chunks_exact_mut(cs))
        .enumerate()
        .for_each(|(dy, ((r, g), b))| {
            let sy = mirror_coord(y0 + dy as i32, h) as usize;
            let row = &src[sy * w as usize * 3..(sy + 1) * w as usize * 3];
            for dx in 0..cs {
                let sx = mirror_coord(x0 + dx as i32, w) as usize * 3;
                let encode = |v: f32| v.clamp(0.0, 1.0).powf(1.0 / GAMMA);
                r[dx] = encode(row[sx]);
                g[dx] = encode(row[sx + 1]);
                b[dx] = encode(row[sx + 2]);
            }
        });
    Array4::from_shape_vec((1, 3, cs, cs), data).expect("tile buffer matches its shape")
}

fn extract_tile_reflect(img: &Rgb32FImage, x0: i32, y0: i32, cs: usize) -> Array4<f32> {
    let (w, h) = (img.width() as usize, img.height() as usize);
    let src = img.as_raw();
    let plane = cs * cs;
    let mut data = vec![0.0f32; 3 * plane];
    let (r, rest) = data.split_at_mut(plane);
    let (g, b) = rest.split_at_mut(plane);
    r.par_chunks_exact_mut(cs)
        .zip(g.par_chunks_exact_mut(cs))
        .zip(b.par_chunks_exact_mut(cs))
        .enumerate()
        .for_each(|(dy, ((r, g), b))| {
            let sy = crate::ai::denoise_quality::reflect_index((y0 + dy as i32) as i64, h);
            let row = &src[sy * w * 3..(sy + 1) * w * 3];
            for dx in 0..cs {
                let sx = crate::ai::denoise_quality::reflect_index((x0 + dx as i32) as i64, w) * 3;
                r[dx] = row[sx];
                g[dx] = row[sx + 1];
                b[dx] = row[sx + 2];
            }
        });
    Array4::from_shape_vec((1, 3, cs, cs), data).expect("tile buffer matches its shape")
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
    on_progress: &dyn Fn(f32),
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
            for &(y0, x0) in origins_ref {
                let tile = infer_tile(extract_upscale_tile(img, x0, y0, params.cs));
                let failed = tile.is_err();
                if sender.send(tile).is_err() || failed {
                    break;
                }
            }
        });

        for (i, (&(y0, x0), tile)) in origins.iter().zip(receiver).enumerate() {
            on_progress(i as f32 / total as f32);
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

fn normalize_upscale(pixels: &mut [f32], weights: &[f32]) {
    pixels
        .par_chunks_exact_mut(3)
        .zip(weights.par_iter())
        .for_each(|(px, &w)| {
            let inv = if w > 0.0 { 1.0 / w } else { 0.0 };
            for v in px {
                *v = (*v * inv).clamp(0.0, 1.0);
            }
        });
}

#[allow(clippy::too_many_arguments)]
fn run_native_denoise(
    img: &Rgb32FImage,
    session: &Mutex<Session>,
    accumulator: &mut [f32],
    width: usize,
    height: usize,
    job: &DenoiseJob,
    params: DenoiseTileParams,
    on_progress: &dyn Fn(f32),
) -> std::result::Result<(), String> {
    let run_options = Arc::new(RunOptions::new().map_err(|e| e.to_string())?);
    job.attach_run_options(run_options.clone())?;

    let xs = crate::ai::denoise_quality::Axis::new(width, params.ucs, params.overlap)?;
    let ys = crate::ai::denoise_quality::Axis::new(height, params.ucs, params.overlap)?;
    let total = xs.starts.len() * ys.starts.len();

    for i in 0..total {
        job.check()?;
        let yi = i / xs.starts.len();
        let xi = i % xs.starts.len();
        let x = xs.starts[xi];
        let y = ys.starts[yi];
        let x0 = x as i32 - params.pad as i32;
        let y0 = y as i32 - params.pad as i32;

        on_progress(i as f32 / total as f32);
        if i % 10 == 0 {
            let pct = (i as f32 / total as f32) * 100.0;
            job.progress(format!("Denoising… {:.0}%", pct));
        }

        let crop = extract_tile_reflect(img, x0, y0, params.cs);
        let input_values = crop.as_standard_layout().to_owned();
        let t_input = Tensor::from_array(input_values).map_err(|e| e.to_string())?;

        let out = {
            let mut sess = session.lock().unwrap();
            let outputs = match sess.run_with_options(ort::inputs![t_input], &*run_options) {
                Ok(outputs) => outputs,
                Err(e) => {
                    job.check()?;
                    return Err(e.to_string());
                }
            };
            let arr = outputs[0]
                .try_extract_array::<f32>()
                .map_err(|e| e.to_string())?
                .to_owned();
            arr.into_dimensionality::<ndarray::Ix4>()
                .map_err(|e| format!("Unexpected output shape: {}", e))?
        };

        if out.shape() != [1, 3, params.cs, params.cs] {
            return Err("Unexpected NIND output shape".into());
        }
        if out.iter().any(|p| !p.is_finite()) {
            return Err("NIND returned nonfinite pixels".into());
        }
        for (cy, &wy) in ys.weights[yi].iter().enumerate() {
            for (cx, &wx) in xs.weights[xi].iter().enumerate() {
                let pixel = (y + cy) * width + x + cx;
                for c in 0..3 {
                    accumulator[c * width * height + pixel] +=
                        out[[0, c, params.pad + cy, params.pad + cx]] * wx * wy;
                }
            }
        }
    }
    Ok(())
}

pub fn run_ai_denoise(
    rgb_img: &Rgb32FImage,
    intensity: f32,
    session: &Mutex<Session>,
    job: &DenoiseJob,
) -> std::result::Result<DynamicImage, String> {
    run_ai_denoise_reporting(rgb_img, intensity, session, job, &|_| {})
}

/// Entry point for upstream's non-destructive AI denoise (`ai::denoise`). It uses
/// RapidRoom's tiling and whole-image colour restoration (#172) and cannot be cancelled.
pub fn run_ai_denoise_with_progress(
    rgb_img: &Rgb32FImage,
    intensity: f32,
    session: &Mutex<Session>,
    on_progress: &dyn Fn(f32),
) -> std::result::Result<DynamicImage, String> {
    run_ai_denoise_reporting(
        rgb_img,
        intensity,
        session,
        &DenoiseJob::detached(),
        on_progress,
    )
}

fn run_ai_denoise_reporting(
    rgb_img: &Rgb32FImage,
    intensity: f32,
    session: &Mutex<Session>,
    job: &DenoiseJob,
    on_progress: &dyn Fn(f32),
) -> std::result::Result<DynamicImage, String> {
    let (width, height) = rgb_img.dimensions();
    let params = select_tile_params(intensity);

    job.progress("Denoising (AI NIND)...");
    let mut accumulator = vec![0.0f32; width as usize * height as usize * 3];
    run_native_denoise(
        rgb_img,
        session,
        &mut accumulator,
        width as usize,
        height as usize,
        job,
        params,
        on_progress,
    )?;

    job.progress("Restoring whole-image colour…");
    let plane = width as usize * height as usize;
    let mut reference = vec![0.0; 3 * plane];
    for (i, pixel) in rgb_img.pixels().enumerate() {
        for c in 0..3 {
            reference[c * plane + i] = pixel[c];
        }
    }
    crate::ai::denoise_quality::restore_colour(
        &mut accumulator,
        &reference,
        width as usize,
        height as usize,
        || job.check(),
    )?;
    let out = Rgb32FImage::from_fn(width, height, |x, y| {
        let i = y as usize * width as usize + x as usize;
        Rgb(std::array::from_fn(|c| accumulator[c * plane + i]))
    });
    Ok(DynamicImage::ImageRgb32F(out))
}

pub fn run_ai_upscale(
    rgb_img: &Rgb32FImage,
    session: &Mutex<Session>,
    scale: u32,
    on_progress: &dyn Fn(f32),
) -> Result<Rgb32FImage> {
    run_tiled(rgb_img, UPSCALE_TILE, scale, on_progress, |crop| {
        let t_input = Tensor::from_array(crop)?;
        let run_options =
            RunOptions::new()?.with_outputs(OutputSelector::no_default().with(UPSCALE_TILE.output));
        let mut sess = session.lock().unwrap();
        let outputs = gpu_inference(sess.run_with_options(ort::inputs![t_input], &run_options))?;
        outputs[0]
            .try_extract_array::<f32>()?
            .as_standard_layout()
            .into_owned()
            .into_dimensionality::<ndarray::Ix4>()
            .map_err(|e| anyhow::anyhow!("Unexpected output shape: {}", e))
    })
}

#[cfg(test)]
mod nind_margin_tests {
    use super::*;

    #[test]
    fn every_nind_quality_uses_a_context_halo_and_overlap() {
        let mut previous_halo = 0;
        for quality in [0.0, 0.25, 0.5, 0.75, 1.0] {
            let params = select_tile_params(quality);
            assert_eq!(params.cs, 504);
            assert!(params.overlap > 0 && params.overlap < params.ucs);
            assert!(params.pad >= 12 && params.pad >= previous_halo);
            assert_eq!(params.ucs + 2 * params.pad, params.cs);
            previous_halo = params.pad;
        }
    }
}

#[cfg(test)]
mod denoise_quality_tests {
    use super::*;

    #[test]
    fn extraction_reflects_repeatedly_on_tiny_images() {
        let input = Rgb32FImage::from_fn(3, 2, |x, y| Rgb([x as f32, y as f32, 0.0]));
        let tile = extract_tile_reflect(&input, -32, -32, 504);
        assert!(tile.iter().all(|p| p.is_finite()));
        for y in 0..504 {
            for x in 0..504 {
                assert_eq!(
                    tile[[0, 0, y, x]],
                    crate::ai::denoise_quality::reflect_index(x as i64 - 32, 3) as f32
                );
                assert_eq!(
                    tile[[0, 1, y, x]],
                    crate::ai::denoise_quality::reflect_index(y as i64 - 32, 2) as f32
                );
            }
        }
    }

    #[test]
    #[ignore = "Local real NIND checkpoint integration; set RAPIDROOM_NIND_MODEL and RAPIDROOM_NIND_OUTPUT, under flock"]
    fn real_nind_irregular_image_smoke() {
        let model = std::env::var("RAPIDROOM_NIND_MODEL").unwrap();
        let session = crate::ai::models::session_builder()
            .unwrap()
            .with_intra_threads(4)
            .unwrap()
            .commit_from_file(model)
            .unwrap();
        let session = Mutex::new(session);
        let input = Rgb32FImage::from_fn(513, 257, |x, y| {
            let spot = if (x as i32 - 448).pow(2) + (y as i32 - 192).pow(2) < 5 {
                0.05
            } else {
                0.0
            };
            Rgb([
                0.03 + x as f32 / 5130.0 + spot,
                0.04 + y as f32 / 2570.0 + spot,
                0.08 + spot,
            ])
        });
        for intensity in [0.1, 0.5, 0.9] {
            let result = run_ai_denoise(&input, intensity, &session, &DenoiseJob::testing())
                .unwrap()
                .to_rgb32f();
            assert_eq!(result.dimensions(), input.dimensions());
            assert!(result.pixels().all(|p| p.0.iter().all(|v| v.is_finite())));
            let name = format!("nind-{}.tiff", (intensity * 100.0) as u32);
            DynamicImage::ImageRgb16(DynamicImage::ImageRgb32F(result).to_rgb16())
                .save(
                    std::path::Path::new(&std::env::var("RAPIDROOM_NIND_OUTPUT").unwrap())
                        .join(name),
                )
                .unwrap();
        }
    }
}

#[cfg(test)]
mod upscale_memory_tests {
    use super::*;

    // A deterministic substitute for the neural net. Tile-local variation makes
    // the overlaps exercise weighted blending even on a mirrored edge.
    fn predict(tile: Array4<f32>) -> Result<Array4<f32>> {
        let edge = tile.dim().2 * 2;
        Ok(Array4::from_shape_fn((1, 3, edge, edge), |(_, c, y, x)| {
            tile[[0, c, y / 2, x / 2]] * 0.875 + ((x + y * 3) % 11) as f32 / 100.0
        }))
    }

    fn full_frame_reference(input: &Rgb32FImage, params: TileParams) -> Rgb32FImage {
        let width = input.width() as usize;
        let height = input.height() as usize;
        let (out_w, out_h) = (width * 2, height * 2);
        let encoded: Vec<_> = input
            .iter()
            .map(|v| v.clamp(0.0, 1.0).powf(1.0 / GAMMA))
            .collect();
        let valid = (params.cs - 2 * params.margin) * 2;
        let margin = params.margin * 2;
        let weights = tile_blend_weights(TileParams {
            cs: params.cs * 2,
            margin,
            overlap: params.overlap * 2,
            ..params
        });
        let mut sums = vec![[0.0f32; 3]; out_w * out_h];
        let mut weights_sum = vec![0.0f32; out_w * out_h];
        for y0 in tile_origins(height, params) {
            for x0 in tile_origins(width, params) {
                let crop = Array4::from_shape_fn((1, 3, params.cs, params.cs), |(_, c, y, x)| {
                    let x = mirror_coord(x0 + x as i32, width as i32) as usize;
                    let y = mirror_coord(y0 + y as i32, height as i32) as usize;
                    encoded[(y * width + x) * 3 + c]
                });
                let tile = predict(crop).unwrap();
                let (start_x, start_y) = (x0 * 2 + margin as i32, y0 * 2 + margin as i32);
                for ty in 0..valid.min(out_h - start_y as usize) {
                    for tx in 0..valid.min(out_w - start_x as usize) {
                        let i = (start_y as usize + ty) * out_w + start_x as usize + tx;
                        let weight = weights[ty] * weights[tx];
                        for c in 0..3 {
                            sums[i][c] +=
                                tile[[0, c, margin + ty, margin + tx]].clamp(0.0, 1.0) * weight;
                        }
                        weights_sum[i] += weight;
                    }
                }
            }
        }
        let values = sums
            .into_iter()
            .zip(weights_sum)
            .flat_map(|(sum, weight)| {
                let inverse = if weight > 0.0 { 1.0 / weight } else { 0.0 };
                sum.map(|v| (v * inverse).clamp(0.0, 1.0))
            })
            .collect();
        Rgb32FImage::from_raw(out_w as u32, out_h as u32, values).unwrap()
    }

    #[test]
    fn upscale_rolling_weights_and_tile_gamma_match_full_frame_bits() {
        let params = TileParams {
            cs: 12,
            margin: 2,
            overlap: 3,
            ..UPSCALE_TILE
        };
        for (w, h) in [(1, 1), (4, 17), (19, 3), (18, 23), (13, 18)] {
            let input = Rgb32FImage::from_fn(w, h, |x, y| {
                Rgb([
                    x as f32 / 13.0,
                    y as f32 / 16.0,
                    (x as f32 - y as f32) / 29.0,
                ])
            });
            let expected = full_frame_reference(&input, params);
            let actual = run_tiled(&input, params, 2, &|_| {}, predict).unwrap();
            assert_eq!(actual.dimensions(), expected.dimensions());
            for (i, (&actual, &expected)) in actual.iter().zip(expected.iter()).enumerate() {
                assert_eq!(actual.to_bits(), expected.to_bits(), "{w}x{h} sample {i}");
            }
        }
    }
}

pub fn run_ai_shake_reduction(
    rgb_img: &Rgb32FImage,
    session: &Mutex<Session>,
    on_progress: &dyn Fn(f32),
) -> Result<Rgb32FImage> {
    run_tiled(rgb_img, SHAKE_REDUCTION_TILE, 1, on_progress, |crop| {
        let t_input = Tensor::from_array(crop)?;
        let run_options = RunOptions::new()?
            .with_outputs(OutputSelector::no_default().with(SHAKE_REDUCTION_TILE.output));
        let mut sess = session.lock().unwrap();
        let outputs = gpu_inference(sess.run_with_options(ort::inputs![t_input], &run_options))?;
        outputs[0]
            .try_extract_array::<f32>()?
            .as_standard_layout()
            .into_owned()
            .into_dimensionality::<ndarray::Ix4>()
            .map_err(|e| anyhow::anyhow!("Unexpected output shape: {}", e))
    })
}
