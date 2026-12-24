use super::*;
pub(super) use crate::ai::device_fallback::went_flat;
use crate::ai::models::DENOISE_OUTPUT;

#[derive(Clone, Copy)]
pub(super) struct DenoiseTileParams {
    pub(super) cs: usize,
    pub(super) ucs: usize,
    pub(super) overlap: usize,
    pub(super) pad: usize,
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
pub(super) const TILE_BALANCED: DenoiseTileParams = DenoiseTileParams::new(504, 424, 56);
pub(super) const TILE_FASTER: DenoiseTileParams = DenoiseTileParams::new(504, 480, 24);
pub(super) const TILE_HIGHER_QUALITY: DenoiseTileParams = DenoiseTileParams::new(504, 376, 64);
pub(super) fn select_tile_params(quality_0_1: f32) -> DenoiseTileParams {
    let q = quality_0_1.clamp(0.0, 1.0);
    if q <= 0.25 {
        TILE_FASTER
    } else if q >= 0.75 {
        TILE_HIGHER_QUALITY
    } else {
        TILE_BALANCED
    }
}
pub(super) fn extract_upscale_tile(img: &Rgb32FImage, x0: i32, y0: i32, cs: usize) -> Array4<f32> {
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
pub(super) fn extract_tile_reflect(img: &Rgb32FImage, x0: i32, y0: i32, cs: usize) -> Array4<f32> {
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
pub(super) fn normalize_upscale(pixels: &mut [f32], weights: &[f32]) {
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
pub(super) fn run_native_denoise(
    img: &Rgb32FImage,
    session: &Mutex<ModelSession>,
    accumulator: &mut [f32],
    width: usize,
    height: usize,
    job: &DenoiseJob,
    params: DenoiseTileParams,
    on_progress: &(dyn Fn(f32) -> bool + Sync),
) -> std::result::Result<(), String> {
    // The app's session renames the output, but `ort` still lists the one in the model file.
    // Options with a named output can't be shared, so a cancel takes effect before the next tile.
    let run_options = RunOptions::new()
        .map_err(|e| e.to_string())?
        .with_outputs(OutputSelector::no_default().with(DENOISE_OUTPUT));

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

        if !on_progress(i as f32 / total as f32) {
            return Err(CANCELLED.into());
        }
        if i % 10 == 0 {
            let pct = (i as f32 / total as f32) * 100.0;
            job.progress(format!("Denoising… {:.0}%", pct));
        }

        let crop = extract_tile_reflect(img, x0, y0, params.cs);
        let input_values = crop.as_standard_layout().to_owned();
        let t_input = Tensor::from_array(input_values).map_err(|e| e.to_string())?;

        let out = session.lock().unwrap().run(|session| {
            let outputs = session
                .run_with_options(ort::inputs![&t_input], &run_options)
                .map_err(|e| match job.check() {
                    Ok(()) => anyhow::Error::from(e),
                    Err(_) => anyhow::anyhow!(CANCELLED),
                })?;
            let out = outputs[0]
                .try_extract_array::<f32>()?
                .to_owned()
                .into_dimensionality::<ndarray::Ix4>()
                .map_err(|e| anyhow::anyhow!("Unexpected output shape: {}", e))?;
            anyhow::ensure!(
                out.shape() == [1, 3, params.cs, params.cs],
                "Unexpected NIND output shape"
            );
            anyhow::ensure!(out.iter().all(|p| p.is_finite()), INVALID_OUTPUT);
            anyhow::ensure!(!went_flat(&crop, &out), INVALID_OUTPUT);
            Ok(out)
        });
        let out = match out {
            Ok(out) => out,
            Err(e) => {
                job.check()?;
                return Err(e.to_string());
            }
        };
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
/// Entry point for upstream's non-destructive AI denoise (`ai::denoise`). It uses
/// RapidRoom's tiling and whole-image colour restoration (#172) and stops when `on_progress` returns false.
pub fn run_ai_denoise_with_progress(
    rgb_img: &Rgb32FImage,
    intensity: f32,
    session: &Mutex<ModelSession>,
    on_progress: &(dyn Fn(f32) -> bool + Sync),
) -> std::result::Result<DynamicImage, String> {
    run_ai_denoise_reporting(
        rgb_img,
        intensity,
        session,
        &DenoiseJob::detached(),
        on_progress,
    )
}
pub(super) fn run_ai_denoise_reporting(
    rgb_img: &Rgb32FImage,
    intensity: f32,
    session: &Mutex<ModelSession>,
    job: &DenoiseJob,
    on_progress: &(dyn Fn(f32) -> bool + Sync),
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
