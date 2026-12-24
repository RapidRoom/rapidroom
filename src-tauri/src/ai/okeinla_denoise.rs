//! Okeinla 1.1 Bayer raw denoise and demosaic, through the RawNIND Bayer adapter
//! (`rawnind-bayer-v1`): black/white-normalised RGGB packed into four planes, 512-pixel tiles,
//! linear camera RGB out at twice the packed size, fitted back to the source per tile.
//! The weights are by Ayéda Okambawa, GPL-3.0-only (NAFNet parts MIT); they are downloaded on
//! request, never bundled. Notices: src-tauri/resources/raw-denoise-licenses/.
//! Adapter contract from Okeinla `benchmark/benchmark.py` (from AyedaOk/okeinla@8ce1e395, GPL-3.0).
use crate::ai::denoise_quality::{Axis, reflect_index};
use crate::ai::denoising::DenoiseJob;
use crate::ai::tree_denoise::{
    Area, CacheRecord, Model, ModelSession, area, black, black_levels, cache_hit, evict,
};
use anyhow::{Result, anyhow, ensure};
use ort::session::{RunOptions, Session};
use ort::value::Tensor;
use rawler::{
    decoders::RawDecodeParams,
    dng::opcodes::{Opcode, OpcodeList},
    imgop::{Dim2, Point, Rect},
    rawimage::{BlackLevel, RawImage, RawImageData, RawPhotometricInterpretation, WhiteLevel},
    rawsource::RawSource,
};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};
use tauri::{Emitter, Manager};

pub const MODEL: Model = Model {
    name: "Okeinla 1.1",
    file: "okeinla-1.1-model_bayer.onnx",
    sha256: "7ea8dc9e562eb554e11ad808f551bdc8989258e222bb3846c23d21ce8acf9543",
};
pub const BYTES: u64 = 117_179_233;
/// Immutable revision of the author's Hugging Face repository, not a branch.
pub const URL: &str = "https://huggingface.co/AyedaOk/okeinla/resolve/699e832c7af22515b7d746b23ad2fce9c678608d/onnx/model_bayer.onnx";
pub(crate) const PIPELINE: &str =
    "okeinla-rggb-f32-t512-gain-channel-offset-linear-dng-deflate16-v2";
/// Packed input tile, and the output overlap at twice that scale (64 packed pixels).
const TILE: usize = 512;
const OUTPUT_OVERLAP: usize = 128;
/// Normalised source samples at or above this are clipped and say nothing about the fit.
const CLIP: f32 = 0.999;

pub(crate) fn installed(path: &Path) -> Result<bool> {
    Ok(
        fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() == BYTES)
            && crate::ai::models::verify_sha256(path, MODEL.sha256)?,
    )
}

#[tauri::command]
pub fn okeinla_model_installed(app_handle: tauri::AppHandle) -> Result<bool, String> {
    let dir = crate::ai::models::get_models_dir(&app_handle).map_err(|e| e.to_string())?;
    installed(&dir.join(MODEL.file)).map_err(|e| e.to_string())
}

/// OpenVINO on the GPU in FP32 (FP16 gave NaN for the RawNIND family), when the staged OpenVINO
/// runtime has a GPU plugin next to it; otherwise the same CPU choice as Best and Fast. A GPU
/// that fails later is retried on the CPU by `cached_linear`.
fn model_session(path: &Path, allow_gpu: bool) -> Result<ModelSession> {
    crate::ai::tree_denoise::model_session_on(path, allow_gpu, "FP32")
}

/// Loads the model, downloading it first only when `allow_download` says the person agreed to.
pub async fn model(
    app: &tauri::AppHandle,
    state: &crate::app::state::AppState,
    job: &DenoiseJob,
    allow_download: bool,
) -> Result<ModelSession> {
    let acquire = state.ai_init_lock.lock();
    tokio::pin!(acquire);
    let _guard = loop {
        tokio::select! {
            guard = &mut acquire => break guard,
            _ = tokio::time::sleep(std::time::Duration::from_millis(100)) => { job.check().map_err(anyhow::Error::msg)?; }
        }
    };
    let cached = state
        .ai_state
        .lock()
        .unwrap()
        .as_ref()
        .and_then(|s| s.tree_models.get(MODEL.file).cloned());
    if let Some(session) = cached {
        // A session that ran on a GPU which has failed since is replaced by its CPU twin.
        let session =
            tokio::task::spawn_blocking(move || crate::ai::tree_denoise::usable(session)).await??;
        state
            .ai_state
            .lock()
            .unwrap()
            .get_or_insert_with(crate::ai::models::AiState::default)
            .tree_models
            .insert(MODEL.file, session.clone());
        return Ok(session);
    }
    let dir = crate::ai::models::get_models_dir(app)?;
    let path = dir.join(MODEL.file);
    job.progress(format!("Preparing {} model…", MODEL.name));
    if !installed(&path)? {
        ensure!(
            allow_download,
            "{} is not installed. Allow its one-time download (about 117 MB from Hugging Face) in the Denoise dialog, or copy it into the model cache (rapidroom/OFFLINE-MODELS.md).",
            MODEL.name
        );
        let asset = crate::ai::models::ModelAsset {
            filename: MODEL.file,
            url: URL.into(),
            sha256: Some(MODEL.sha256),
            name: MODEL.name,
        };
        let download = crate::ai::models::download_and_verify_model(app, &dir, &asset);
        tokio::pin!(download);
        loop {
            tokio::select! {
                r = &mut download => {
                    r.map_err(|e| anyhow!("Could not download {} from Hugging Face (huggingface.co). Check the internet connection, or copy the model into the offline cache (rapidroom/OFFLINE-MODELS.md). {e}", MODEL.name))?;
                    break;
                }
                _ = tokio::time::sleep(std::time::Duration::from_millis(100)) => {
                    if let Err(e) = job.check() {
                        let _ = app.emit(
                            "ai-model-download-finish",
                            serde_json::json!({ "name": MODEL.name, "error": "cancelled" }),
                        );
                        return Err(anyhow::Error::msg(e));
                    }
                }
            }
        }
        ensure!(
            installed(&path)?,
            "Downloaded {} has the wrong size or checksum",
            MODEL.name
        );
    }
    job.check().map_err(anyhow::Error::msg)?;
    let allow_gpu = crate::ai::models::gpu_acceleration_enabled(app);
    let session = tokio::task::spawn_blocking(move || model_session(&path, allow_gpu)).await??;
    job.check().map_err(anyhow::Error::msg)?;
    state
        .ai_state
        .lock()
        .unwrap()
        .get_or_insert_with(crate::ai::models::AiState::default)
        .tree_models
        .insert(MODEL.file, session.clone());
    crate::register_exit_handler();
    Ok(session)
}

/// Black/white-normalised RGGB of the aligned active area as four planes (R, G1, G2, B).
/// No white balance and no clamping: noise below black is signal for the fit.
fn packed(raw: &RawImage, a: Area, job: &DenoiseJob) -> Result<Vec<f32>> {
    let data = raw.data.as_f32();
    let white = raw.whitelevel.0[0] as f32;
    let (w, h) = (a.w / 2, a.h / 2);
    let mut planes = vec![0f32; 4 * w * h];
    for y in 0..h {
        job.check().map_err(anyhow::Error::msg)?;
        for x in 0..w {
            for (k, (dy, dx)) in [(0, 0), (0, 1), (1, 0), (1, 1)].into_iter().enumerate() {
                let (sy, sx) = (a.y + 2 * y + dy, a.x + 2 * x + dx);
                let b = black(raw, sy, sx);
                ensure!(white > b && b.is_finite(), "Invalid RAW normalization");
                planes[k * w * h + y * w + x] = (data[sy * raw.width + sx] - b) / (white - b);
            }
        }
    }
    ensure!(planes.iter().all(|v| v.is_finite()), "Nonfinite RAW data");
    Ok(planes)
}

/// One gain shared by all channels plus one offset per CFA channel (R, G1, G2, B).
#[derive(Clone, Copy, Debug, PartialEq)]
struct Fit {
    gain: f64,
    offsets: [f64; 4],
}

impl Fit {
    /// Offsets of the output's R, G and B planes.
    fn rgb_offsets(&self) -> [f32; 3] {
        [
            self.offsets[0] as f32,
            ((self.offsets[1] + self.offsets[2]) / 2.) as f32,
            self.offsets[3] as f32,
        ]
    }
}

/// Least-squares fit of the model's CFA-sampled output to the source over one tile.
///
/// The raw model output has an arbitrary scale (negative for Okeinla 1.1) and a small offset per
/// channel. The fit uses every unclipped sample: selecting on the noisy source near black (the
/// adapter's `source > 0.001`) drops the negative half of the shadow noise and lifted deep
/// shadows by 5-27% (#627). With a shared gain the closed form is the pooled within-channel
/// covariance over the pooled variance, and each offset restores its channel mean.
fn fit(source: &[f32], model: &[f32], tile: (usize, usize), stride: usize, out_w: usize) -> Fit {
    let fit_with = |mask: &dyn Fn(f32) -> bool| -> Option<Fit> {
        let (th, tw) = tile;
        let mut n = [0f64; 4];
        let mut sum_m = [0f64; 4];
        let mut sum_s = [0f64; 4];
        let mut sum_mm = [0f64; 4];
        let mut sum_ms = [0f64; 4];
        let plane = out_w * out_w;
        for y in 0..th {
            for x in 0..tw {
                for (k, (dy, dx, c)) in [(0, 0, 0), (0, 1, 1), (1, 0, 1), (1, 1, 2)]
                    .into_iter()
                    .enumerate()
                {
                    let s = source[k * stride * stride + y * stride + x];
                    if !mask(s) {
                        continue;
                    }
                    let m = model[c * plane + (2 * y + dy) * out_w + 2 * x + dx] as f64;
                    let s = s as f64;
                    n[k] += 1.;
                    sum_m[k] += m;
                    sum_s[k] += s;
                    sum_mm[k] += m * m;
                    sum_ms[k] += m * s;
                }
            }
        }
        if n.iter().any(|&count| count < 16.) {
            return None;
        }
        let (mut cov, mut var) = (0., 0.);
        for (k, count) in n.iter().enumerate() {
            cov += sum_ms[k] - sum_m[k] * sum_s[k] / count;
            var += sum_mm[k] - sum_m[k] * sum_m[k] / count;
        }
        let gain = if var > 1e-20 * n.iter().sum::<f64>() {
            cov / var
        } else {
            0.
        };
        let offsets = std::array::from_fn(|k| (sum_s[k] - gain * sum_m[k]) / n[k]);
        (gain.is_finite() && offsets.iter().all(|o: &f64| o.is_finite()))
            .then_some(Fit { gain, offsets })
    };
    fit_with(&|s| s < CLIP)
        // A tile that is (nearly) all clipped: fit everything, clipped samples included.
        .or_else(|| fit_with(&|_| true))
        .unwrap_or(Fit {
            gain: 0.,
            offsets: [0.; 4],
        })
}

/// Tiled inference over the packed planes. Returns interleaved camera RGB at twice the packed
/// size. `run` maps one `[4, TILE, TILE]` input to a `[3, 2 TILE, 2 TILE]` output.
fn denoise_packed(
    planes: &[f32],
    w: usize,
    h: usize,
    mut run: impl FnMut(Vec<f32>) -> Result<Vec<f32>>,
    job: &DenoiseJob,
    label: &str,
) -> Result<Vec<f32>> {
    let out_tile = 2 * TILE;
    let (out_w, out_h) = (2 * w, 2 * h);
    let xs = Axis::new(out_w, out_tile, OUTPUT_OVERLAP).map_err(anyhow::Error::msg)?;
    let ys = Axis::new(out_h, out_tile, OUTPUT_OVERLAP).map_err(anyhow::Error::msg)?;
    let total = xs.starts.len() * ys.starts.len();
    let mut output = vec![0f32; 3 * out_w * out_h];
    let plane = w * h;
    for (yi, &oy) in ys.starts.iter().enumerate() {
        for (xi, &ox) in xs.starts.iter().enumerate() {
            job.check().map_err(anyhow::Error::msg)?;
            // Output starts are even, so they map to whole packed pixels.
            let (py, px) = (oy / 2, ox / 2);
            let (th, tw) = (ys.weights[yi].len() / 2, xs.weights[xi].len() / 2);
            // Mirror padding up to the model size when the image is smaller than one tile.
            let mut input = vec![0f32; 4 * TILE * TILE];
            for k in 0..4 {
                for y in 0..TILE {
                    let sy = reflect_index(y as i64, th) + py;
                    for x in 0..TILE {
                        let sx = reflect_index(x as i64, tw) + px;
                        input[k * TILE * TILE + y * TILE + x] = planes[k * plane + sy * w + sx];
                    }
                }
            }
            let tile = run(input.clone())?;
            ensure!(
                tile.len() == 3 * out_tile * out_tile,
                "Unexpected {label} output size"
            );
            ensure!(
                tile.iter().all(|v| v.is_finite()),
                "{label} returned nonfinite pixels"
            );
            ensure!(
                !crate::ai::device_fallback::went_flat(&input, &tile),
                "{label} returned a flat tile"
            );
            let fitted = fit(&input, &tile, (th, tw), TILE, out_tile);
            let gain = fitted.gain as f32;
            let offsets = fitted.rgb_offsets();
            for dy in 0..2 * th {
                let wy = ys.weights[yi][dy];
                let row = (oy + dy) * out_w;
                for dx in 0..2 * tw {
                    let weight = wy * xs.weights[xi][dx];
                    let o = 3 * (row + ox + dx);
                    for (c, offset) in offsets.iter().enumerate() {
                        output[o + c] +=
                            (tile[c * out_tile * out_tile + dy * out_tile + dx] * gain + offset)
                                * weight;
                    }
                }
            }
            job.progress(format!(
                "{label}: {} / {total} tiles",
                yi * xs.starts.len() + xi + 1
            ));
        }
    }
    Ok(output)
}

fn infer(
    planes: &[f32],
    w: usize,
    h: usize,
    session: &Arc<Mutex<Session>>,
    job: &DenoiseJob,
) -> Result<Vec<f32>> {
    let options = Arc::new(RunOptions::new()?);
    job.attach_run_options(options.clone())
        .map_err(anyhow::Error::msg)?;
    denoise_packed(
        planes,
        w,
        h,
        |input| {
            let input = Tensor::from_array(([1usize, 4, TILE, TILE], input.into_boxed_slice()))?;
            let mut model = session.lock().unwrap();
            job.check().map_err(anyhow::Error::msg)?;
            let name = model.inputs()[0].name().to_string();
            let values = match model.run_with_options(ort::inputs![name => input], &*options) {
                Ok(v) => v,
                Err(e) => {
                    job.check().map_err(anyhow::Error::msg)?;
                    return Err(e.into());
                }
            };
            let (shape, values) = values[0].try_extract_tensor::<f32>()?;
            ensure!(
                shape.as_ref() == [1, 3, 2 * TILE as i64, 2 * TILE as i64],
                "Unexpected Okeinla output shape"
            );
            Ok(values.to_vec())
        },
        job,
        "Denoising",
    )
}

/// The denoised camera RGB as a LinearRaw image: same camera, colour matrices, white balance,
/// orientation and crop as the source; black 0 and white 1 on Float32 samples, which is rawler's
/// own scaled representation.
/// Takes the source by value so its sensor buffer is replaced, not copied.
fn linear_raw(mut raw: RawImage, a: Area, rgb: Vec<f32>) -> Result<RawImage> {
    ensure!(rgb.len() == 3 * a.w * a.h, "Invalid denoised image size");
    let stage = raw
        .active_area
        .unwrap_or_else(|| Rect::new(Point::zero(), Dim2::new(raw.width, raw.height)));
    raw.width = a.w;
    raw.height = a.h;
    raw.cpp = 3;
    raw.bps = 32;
    raw.data = RawImageData::Float(rgb);
    raw.photometric = RawPhotometricInterpretation::LinearRaw;
    raw.blacklevel = BlackLevel::zero(1, 1, 3);
    raw.whitelevel = WhiteLevel::new(vec![1; 3]);
    raw.scaled_from_integer = false;
    raw.long_integer = false;
    raw.active_area = None;
    let full = Rect::new(Point::new(0, 0), Dim2::new(a.w, a.h));
    // The source's crop, moved into the aligned area that was denoised.
    raw.crop_area = raw.crop_area.and_then(|crop| {
        let x = crop.p.x.max(a.x);
        let y = crop.p.y.max(a.y);
        let right = (crop.p.x + crop.d.w).min(a.x + a.w);
        let bottom = (crop.p.y + crop.d.h).min(a.y + a.h);
        (right > x && bottom > y)
            .then(|| {
                Rect::new(
                    Point::new(x - a.x, y - a.y),
                    Dim2::new(right - x, bottom - y),
                )
            })
            .filter(|crop| *crop != full)
    });
    raw.default_crop = None;
    raw.default_user_crop = None;
    raw.default_crop_area = None;
    raw.blackareas.clear();
    raw.linearization_table = None;
    // OpcodeList1 and 2 address the sensor layout of the source; they don't apply to this image.
    // Sources with an OpcodeList2 (a lens-shading gain map) are refused by `check_source`.
    raw.dng_opcodes_1 = None;
    raw.dng_opcodes_2 = None;
    // OpcodeList3 works on the demosaiced active area, which this image is. Aligning to the Bayer
    // pattern can trim a row or column; the lens corrections are relative to the picture and
    // hold for that, the other opcodes address pixels.
    if (a.x, a.y, a.w, a.h) != (stage.p.x, stage.p.y, stage.d.w, stage.d.h) {
        raw.dng_opcodes_3 = raw.dng_opcodes_3.map(|list| {
            OpcodeList::new(
                list.opcodes()
                    .iter()
                    .filter(|op| {
                        matches!(
                            op,
                            Opcode::WarpRectilinear(_)
                                | Opcode::WarpRectilinear2(_)
                                | Opcode::WarpFisheye(_)
                                | Opcode::GainMap(_)
                                | Opcode::FixVignetteRadial(_)
                        )
                    })
                    .cloned()
                    .collect(),
            )
        });
    }
    raw.gain_table_map = None;
    raw.transparency_mask = None;
    raw.semantic_masks.clear();
    Ok(raw)
}

/// A DNG OpcodeList2 (e.g. a phone's lens-shading GainMap) corrects the mosaic before
/// demosaicing. Okeinla demosaics itself and can't carry it over, so its corners would come out
/// shaded; Best and Fast keep the list in their sensor DNG.
fn check_source(raw: &RawImage) -> Result<()> {
    ensure!(
        raw.dng_opcodes_2
            .as_ref()
            .is_none_or(|list| list.is_empty()),
        "This DNG has a sensor gain map (lens shading correction) that Okeinla can't keep. Choose Best or Fast for this file."
    );
    Ok(())
}

/// Half floats with Deflate (DNG 1.4): about 3.5 times smaller than Float32 for a relative
/// error under 0.05%, well below the model's own error.
fn write(path: &Path, raw: &RawImage, metadata: &rawler::decoders::RawMetadata) -> Result<()> {
    crate::ai::tree_denoise::write_dng(path, raw, metadata, rawler::dng::DngCompression::Deflate)
}

pub fn cached_linear(
    bytes: &[u8],
    app: &tauri::AppHandle,
    model: &ModelSession,
    job: &DenoiseJob,
) -> Result<PathBuf> {
    let root = app.path().app_cache_dir()?.join("raw-denoise");
    crate::ai::device_fallback::run_with_cpu_retry(
        &crate::ai::device_fallback::DENOISE_GPU,
        model.gpu_path.is_some(),
        || job.check().is_err(),
        "Okeinla",
        |gpu| {
            if gpu {
                return cached_linear_at(bytes, &root, model, job);
            }
            cached_linear_at(
                bytes,
                &root,
                &crate::ai::tree_denoise::cpu_equivalent(model)?,
                job,
            )
        },
    )
}

fn cached_linear_at(
    bytes: &[u8],
    root: &Path,
    model: &ModelSession,
    job: &DenoiseJob,
) -> Result<PathBuf> {
    job.check().map_err(anyhow::Error::msg)?;
    job.progress("Reading RAW sensor…");
    let source = RawSource::new_from_slice(bytes);
    let decoder = rawler::get_decoder(&source)?;
    let raw = decoder.raw_image(&source, &RawDecodeParams::default(), false)?;
    let metadata = decoder.raw_metadata(&source, &RawDecodeParams::default())?;
    let a = area(&raw)?;
    check_source(&raw)?;
    let mut identity = serde_json::json!({"pipeline":PIPELINE,"providers":[model.profile.as_str()],"source":blake3::hash(bytes).to_hex().as_str(),"model":MODEL.sha256,"shape":[raw.width,raw.height,a.x,a.y,a.w,a.h],"black":black_levels(&raw.blacklevel),"white":raw.whitelevel.0});
    // Copies cached before OpcodeList3 was kept lack the lens corrections of their source.
    if raw
        .dng_opcodes_3
        .as_ref()
        .is_some_and(|list| !list.is_empty())
    {
        identity["opcodes3"] = true.into();
    }
    let key = blake3::hash(&serde_json::to_vec(&identity)?)
        .to_hex()
        .to_string();
    fs::create_dir_all(root)?;
    let cached = root.join(&key);
    if let Some(path) = cache_hit(&cached, &key) {
        job.check().map_err(anyhow::Error::msg)?;
        job.progress("Using cached AI raw denoise…");
        return Ok(path);
    }
    if cached.exists() {
        fs::remove_dir_all(&cached)?;
    }
    job.progress("Preparing Bayer model input…");
    let planes = packed(&raw, a, job)?;
    let rgb = infer(&planes, a.w / 2, a.h / 2, &model.session, job)
        .map_err(|e| crate::ai::device_fallback::gpu_error(model.gpu_path.is_some(), e))?;
    drop(planes);
    let linear = linear_raw(raw, a, rgb)?;
    job.check().map_err(anyhow::Error::msg)?;
    let staging = tempfile::Builder::new()
        .prefix(".okeinla-")
        .tempdir_in(root)?;
    let path = staging.path().join("sensor.dng");
    write(&path, &linear, &metadata)?;
    drop(linear);
    job.check().map_err(anyhow::Error::msg)?;
    let record = CacheRecord {
        key: key.clone(),
        hash: blake3::hash(&fs::read(&path)?).to_hex().to_string(),
    };
    fs::write(
        staging.path().join("cache.json"),
        serde_json::to_vec(&record)?,
    )?;
    job.check().map_err(anyhow::Error::msg)?;
    if let Err(e) = fs::rename(staging.path(), &cached)
        && cache_hit(&cached, &key).is_none()
    {
        return Err(e.into());
    }
    evict(root, &cached);
    Ok(cached.join("sensor.dng"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rawler::{
        cfa::CFA,
        decoders::Camera,
        formats::tiff::{GenericTiffReader, reader::TiffReader},
        pixarray::PixU16,
        rawimage::CFAConfig,
        tags::{DngTag, ExifTag, TiffCommonTag},
    };

    /// A stand-in for the model: nearest-neighbour demosaic of the packed planes, scaled by a
    /// negative gain plus a per-channel offset, as Okeinla's raw output is.
    const FAKE_GAIN: f32 = -4400.;
    const FAKE_OFFSETS: [f32; 3] = [3., -2., 7.];
    fn fake_model(input: Vec<f32>) -> Result<Vec<f32>> {
        let out = 2 * TILE;
        let mut tile = vec![0f32; 3 * out * out];
        for y in 0..out {
            for x in 0..out {
                let p = (y / 2) * TILE + x / 2;
                let g = (input[TILE * TILE + p] + input[2 * TILE * TILE + p]) / 2.;
                for (c, v) in [input[p], g, input[3 * TILE * TILE + p]]
                    .into_iter()
                    .enumerate()
                {
                    tile[c * out * out + y * out + x] = v * FAKE_GAIN + FAKE_OFFSETS[c];
                }
            }
        }
        Ok(tile)
    }

    fn sensor(pattern: &str, w: usize, h: usize) -> RawImage {
        let mut camera = Camera::new();
        camera.cfa = CFA::new(pattern);
        camera.make = "SONY".into();
        camera.model = "ILCE-7CM2".into();
        camera.clean_make = "Sony".into();
        camera.clean_model = "ILCE-7CM2".into();
        camera.color_matrix.insert(
            rawler::imgop::xyz::Illuminant::D65,
            vec![
                0.7374, -0.2389, -0.0551, -0.5435, 1.3162, 0.2519, -0.1006, 0.1795, 0.6552,
            ],
        );
        let photometric = RawPhotometricInterpretation::Cfa(CFAConfig::new_from_camera(&camera));
        let pixels = (0..w * h)
            .map(|i| {
                let (x, y) = (i % w, i / w);
                512 + ((x * 7 + y * 13) % 4000) as u16 + if (x + y) % 2 == 0 { 300 } else { 0 }
            })
            .collect();
        RawImage::new(
            camera,
            PixU16::new_with(pixels, w, h),
            1,
            [2.4, 1., 1.6, f32::NAN],
            photometric,
            Some(BlackLevel::new(&[512u16, 512, 512, 512], 2, 2, 1)),
            Some(WhiteLevel::new(vec![16383])),
            false,
        )
    }

    #[test]
    fn packing_starts_at_red_for_every_bayer_phase() {
        for pattern in ["RGGB", "BGGR", "GBRG", "GRBG"] {
            let mut raw = sensor(pattern, 260, 260);
            // Mark each colour with its own level so the planes can be told apart.
            let RawPhotometricInterpretation::Cfa(cfa) = raw.photometric.clone() else {
                unreachable!()
            };
            let mut data = raw.data.as_f32().into_owned();
            for y in 0..260 {
                for x in 0..260 {
                    data[y * 260 + x] = 512.
                        + match cfa.cfa.color_at(y, x) {
                            0 => 1000.,
                            2 => 3000.,
                            _ => 2000.,
                        };
                }
            }
            raw.data = RawImageData::Float(data);
            let a = area(&raw).unwrap();
            let planes = packed(&raw, a, &DenoiseJob::testing()).unwrap();
            let plane = a.w / 2 * a.h / 2;
            for (k, level) in [1000., 2000., 2000., 3000.].into_iter().enumerate() {
                let want = level / (16383. - 512.);
                assert!(
                    planes[k * plane..(k + 1) * plane]
                        .iter()
                        .all(|v| (v - want).abs() < 1e-6),
                    "{pattern} plane {k}"
                );
            }
        }
    }

    #[test]
    fn fit_recovers_negative_gain_and_channel_offsets() {
        let mut state = 7u64;
        let source: Vec<f32> = (0..4 * TILE * TILE)
            .map(|_| {
                state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
                (state >> 40) as f32 / (1u64 << 24) as f32 * 0.5 - 0.01
            })
            .collect();
        // The model sees the samples, scaled by -1/4400 and shifted per channel.
        let out = 2 * TILE;
        let mut model = vec![0f32; 3 * out * out];
        let offsets = [0.003f64, -0.001, 0.002, 0.0005];
        for y in 0..TILE {
            for x in 0..TILE {
                for (k, (dy, dx, c)) in [(0, 0, 0), (0, 1, 1), (1, 0, 1), (1, 1, 2)]
                    .into_iter()
                    .enumerate()
                {
                    let s = source[k * TILE * TILE + y * TILE + x] as f64;
                    model[c * out * out + (2 * y + dy) * out + 2 * x + dx] =
                        ((s - offsets[k]) * -4400.) as f32;
                }
            }
        }
        let fitted = fit(&source, &model, (TILE, TILE), TILE, out);
        assert!((fitted.gain * -4400. - 1.).abs() < 1e-4, "{fitted:?}");
        for (got, want) in fitted.offsets.iter().zip(offsets) {
            assert!((got - want).abs() < 1e-5, "{fitted:?}");
        }
    }

    #[test]
    fn shadow_noise_below_black_keeps_the_mean() {
        // Deep shadow: mean 0.002, noise 0.01, so a third of the samples are below black. A model
        // that returns the clean value must be fitted to it, not lifted (#627).
        let mut state = 99u64;
        let clean = 0.002f32;
        let source: Vec<f32> = (0..4 * TILE * TILE)
            .map(|_| {
                state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
                let u = (state >> 40) as f32 / (1u64 << 24) as f32;
                let v = ((state >> 8) & 0xff_ffff) as f32 / (1u64 << 24) as f32;
                clean + (u + v - 1.) * 6f32.sqrt() * 0.01
            })
            .collect();
        let out = 2 * TILE;
        // Smooth "denoised" output with a little structure so the gain is defined.
        let model: Vec<f32> = (0..3 * out * out)
            .map(|i| {
                let x = (i % out) as f32 / out as f32;
                (clean + 0.0005 * x) * FAKE_GAIN
            })
            .collect();
        let mean =
            |values: &[f32]| values.iter().map(|&v| v as f64).sum::<f64>() / values.len() as f64;
        let fitted = fit(&source, &model, (TILE, TILE), TILE, out);
        let restored: Vec<f32> = model[..out * out]
            .iter()
            .map(|&m| (m as f64 * fitted.gain + fitted.offsets[0]) as f32)
            .collect();
        let before = mean(&source[..TILE * TILE]);
        assert!(
            (mean(&restored) / before - 1.).abs() < 0.02,
            "{before} -> {}",
            mean(&restored)
        );
        // The old adapter mask (source > 0.001), gain only, lifts this shadow.
        let (mut num, mut den) = (0f64, 0f64);
        for y in 0..TILE {
            for x in 0..TILE {
                let s = source[y * TILE + x];
                if s > 0.001 && s < CLIP {
                    let m = model[2 * y * out + 2 * x] as f64;
                    num += m * s as f64;
                    den += m * m;
                }
            }
        }
        let lifted = mean(&model[..out * out]) * num / den;
        assert!(lifted / before > 1.5, "{before} -> {lifted}");
    }

    #[test]
    fn tiles_join_without_seams_and_cover_small_images() {
        // Larger than one tile on both axes (two overlaps) and smaller than one tile.
        for (w, h) in [(1000, 600), (300, 200)] {
            let planes: Vec<f32> = (0..4 * w * h)
                .map(|i| {
                    let (k, p) = (i / (w * h), i % (w * h));
                    let (x, y) = ((p % w) as f32, (p / w) as f32);
                    0.1 + 0.05 * k as f32 + 0.0002 * x + 0.0003 * y
                })
                .collect();
            let job = DenoiseJob::testing();
            let rgb = denoise_packed(&planes, w, h, fake_model, &job, "test").unwrap();
            assert_eq!(rgb.len(), 3 * 4 * w * h);
            let at = |plane: usize, x: usize, y: usize| planes[plane * w * h + y * w + x];
            for oy in 0..2 * h {
                for ox in 0..2 * w {
                    let (x, y) = (ox / 2, oy / 2);
                    let want = [at(0, x, y), (at(1, x, y) + at(2, x, y)) / 2., at(3, x, y)];
                    for (c, want) in want.into_iter().enumerate() {
                        let got = rgb[3 * (oy * 2 * w + ox) + c];
                        assert!(
                            (got - want).abs() < 2e-4,
                            "{w}x{h} ({ox},{oy}) c{c}: {got} vs {want}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn cancellation_stops_before_the_next_tile() {
        let planes = vec![0.2f32; 4 * 1000 * 600];
        let job = DenoiseJob::testing_cancel_on_progress();
        let mut calls = 0;
        let result = denoise_packed(
            &planes,
            1000,
            600,
            |input| {
                calls += 1;
                fake_model(input)
            },
            &job,
            "test",
        );
        assert!(result.is_err());
        assert_eq!(calls, 1);
    }

    /// WebGPU returned all zeros for some graphs without an error (#858). That must fail the
    /// tile, so the job runs again on the CPU and nothing reaches the cache.
    #[test]
    fn a_black_tile_fails_instead_of_becoming_a_flat_block() {
        let (w, h) = (TILE, TILE);
        let run = |planes: &[f32]| {
            let black = |_| Ok(vec![0f32; 3 * 4 * TILE * TILE]);
            denoise_packed(planes, w, h, black, &DenoiseJob::testing(), "test")
        };
        let picture: Vec<f32> = (0..4 * w * h).map(|i| (i % w) as f32 / w as f32).collect();
        let error = run(&picture).unwrap_err().to_string();
        assert!(error.contains("flat tile"), "{error}");
        assert!(run(&vec![0.25; 4 * w * h]).is_ok());
    }

    fn write_linear(raw: &RawImage) -> (tempfile::TempDir, PathBuf, RawImage) {
        let a = area(raw).unwrap();
        let rgb: Vec<f32> = (0..a.w * a.h)
            .flat_map(|i| {
                let v = (i % 997) as f32 / 997.;
                [v * 0.5, v * 0.8 - 0.01, v * 0.3]
            })
            .collect();
        let linear = linear_raw(raw.clone(), a, rgb).unwrap();
        let metadata = rawler::decoders::RawMetadata {
            exif: rawler::exif::Exif {
                orientation: Some(6),
                iso_speed: Some(12800),
                ..Default::default()
            },
            make: raw.clean_make.clone(),
            model: raw.clean_model.clone(),
            lens: None,
            unique_image_id: None,
            rating: None,
        };
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sensor.dng");
        write(&path, &linear, &metadata).unwrap();
        (dir, path, linear)
    }

    #[test]
    fn linear_dng_carries_camera_colour_and_reads_back() {
        let mut raw = sensor("GRBG", 262, 260);
        raw.active_area = Some(Rect::new(Point::new(2, 0), Dim2::new(260, 260)));
        raw.crop_area = Some(Rect::new(Point::new(6, 4), Dim2::new(250, 240)));
        let a = area(&raw).unwrap();
        let (_dir, path, linear) = write_linear(&raw);
        let bytes = fs::read(&path).unwrap();

        let tiff = GenericTiffReader::new_with_buffer(&bytes, 0, 0, None).unwrap();
        let tag = |t: DngTag| {
            tiff.get_entry(t)
                .unwrap_or_else(|| panic!("missing {t:?}"))
                .value
                .clone()
        };
        let f32_at = |v: &rawler::formats::tiff::Value, i| v.get_f32(i).ok().flatten().unwrap();
        let u32_at = |v: &rawler::formats::tiff::Value, i| v.get_u32(i).ok().flatten().unwrap();
        assert_eq!(
            tag(DngTag::UniqueCameraModel).as_string().unwrap(),
            "Sony ILCE-7CM2"
        );
        let matrix = tag(DngTag::ColorMatrix1);
        assert_eq!(matrix.count(), 9);
        assert!((f32_at(&matrix, 0) - 0.7374).abs() < 1e-4);
        assert!((f32_at(&matrix, 8) - 0.6552).abs() < 1e-4);
        // EXIF LightSource D65
        assert_eq!(u32_at(&tag(DngTag::CalibrationIlluminant1), 0), 21);
        let neutral = tag(DngTag::AsShotNeutral);
        assert_eq!(neutral.count(), 3);
        for (i, wb) in [2.4f32, 1., 1.6].into_iter().enumerate() {
            assert!((f32_at(&neutral, i) - 1. / wb).abs() < 1e-4);
        }
        let black = tag(DngTag::BlackLevel);
        assert!((0..black.count()).all(|i| u32_at(&black, i) == 0));
        let white = tag(DngTag::WhiteLevel);
        assert_eq!(white.count(), 3);
        assert!((0..3).all(|i| u32_at(&white, i) == 1));
        let entry = |t: TiffCommonTag| tiff.get_entry(t).unwrap().value.clone();
        assert_eq!(u32_at(&entry(TiffCommonTag::PhotometricInt), 0), 34892);
        assert_eq!(u32_at(&entry(TiffCommonTag::SamplesPerPixel), 0), 3);
        // Deflate (8) with the floating-point predictor (3) on 16-bit floats.
        assert_eq!(u32_at(&entry(TiffCommonTag::Compression), 0), 8);
        assert_eq!(u32_at(&entry(TiffCommonTag::Predictor), 0), 3);
        assert_eq!(u32_at(&entry(TiffCommonTag::BitsPerSample), 0), 16);
        assert_eq!(u32_at(&entry(TiffCommonTag::SampleFormat), 0), 3);
        assert_eq!(entry(TiffCommonTag::Make).as_string().unwrap(), "Sony");
        assert_eq!(
            entry(TiffCommonTag::Model).as_string().unwrap(),
            "ILCE-7CM2"
        );
        assert_eq!(
            u32_at(&tiff.get_entry(ExifTag::Orientation).unwrap().value, 0),
            6
        );

        let source = RawSource::new_from_slice(&bytes);
        let decoder = rawler::get_decoder(&source).unwrap();
        let restored = decoder
            .raw_image(&source, &RawDecodeParams::default(), false)
            .unwrap();
        assert!(matches!(
            restored.photometric,
            RawPhotometricInterpretation::LinearRaw
        ));
        assert_eq!(
            (restored.width, restored.height, restored.cpp),
            (a.w, a.h, 3)
        );
        // Half floats: relative error below 2^-11, plus the subnormal step near zero.
        for (got, want) in restored
            .data
            .as_f32()
            .iter()
            .zip(linear.data.as_f32().iter())
        {
            assert!(
                (got - want).abs() <= want.abs() / 2048. + 1e-7,
                "{got} vs {want}"
            );
        }
        // The crop is the source's, moved by the aligned area's origin.
        assert_eq!(
            restored.crop_area,
            Some(Rect::new(Point::new(6 - a.x, 4 - a.y), Dim2::new(250, 240)))
        );
        let metadata = decoder
            .raw_metadata(&source, &RawDecodeParams::default())
            .unwrap();
        assert_eq!(metadata.exif.iso_speed, Some(12800));
        let matrix = |r: &RawImage| {
            crate::decode::raw_processing::daylight_color_matrix(r)
                .unwrap()
                .clone()
        };
        for (got, want) in matrix(&restored).iter().zip(matrix(&raw).iter()) {
            assert!((got - want).abs() < 1e-4);
        }
        for (got, want) in restored.wb_coeffs.iter().zip(raw.wb_coeffs).take(3) {
            assert!((got / restored.wb_coeffs[1] - want).abs() < 1e-3);
        }
    }

    /// RapidRoom's own development of the LinearRaw DNG must match the source raw's: a flat
    /// colour developed from the CFA and from its exact demosaic land on the same pixels.
    #[test]
    fn rapidroom_develops_linear_dng_like_the_source() {
        let (w, h) = (300, 260);
        let mut raw = sensor("RGGB", w, h);
        let level = [0.21f32, 0.43, 0.12];
        let mut data = raw.data.as_f32().into_owned();
        for y in 0..h {
            for x in 0..w {
                let c = match (y % 2, x % 2) {
                    (0, 0) => 0,
                    (1, 1) => 2,
                    _ => 1,
                };
                data[y * w + x] = 512. + level[c] * (16383. - 512.);
            }
        }
        raw.data = RawImageData::Float(data);
        let a = area(&raw).unwrap();
        let linear = linear_raw(raw.clone(), a, level.repeat(a.w * a.h)).unwrap();
        let metadata = rawler::decoders::RawMetadata {
            exif: Default::default(),
            make: raw.clean_make.clone(),
            model: raw.clean_model.clone(),
            lens: None,
            unique_image_id: None,
            rating: None,
        };
        let dir = tempfile::tempdir().unwrap();
        let (cfa, lin) = (dir.path().join("cfa.dng"), dir.path().join("linear.dng"));
        crate::ai::tree_denoise::write_dng(
            &cfa,
            &raw,
            &metadata,
            rawler::dng::DngCompression::Uncompressed,
        )
        .unwrap();
        write(&lin, &linear, &metadata).unwrap();
        let settings = crate::app::settings::AppSettings::default();
        let develop = |path: &Path| {
            crate::decode::image_loader::load_base_image_from_bytes(
                &fs::read(path).unwrap(),
                &path.to_string_lossy(),
                false,
                &settings,
                None,
            )
            .unwrap()
            .to_rgb32f()
        };
        let (from_cfa, from_linear) = (develop(&cfa), develop(&lin));
        let centre = |image: &image::Rgb32FImage| {
            let (cw, ch) = image.dimensions();
            *image.get_pixel(cw / 2, ch / 2)
        };
        let (a_px, b_px) = (centre(&from_cfa), centre(&from_linear));
        for (a, b) in a_px.0.iter().zip(b_px.0) {
            assert!((a - b).abs() < 0.01 * a.max(0.05), "{a_px:?} vs {b_px:?}");
        }
    }

    #[test]
    fn dng_with_a_lens_shading_gain_map_is_refused() {
        use rawler::dng::opcodes::{AreaSpec, GainMap, Opcode, OpcodeList};
        let mut raw = sensor("RGGB", 260, 260);
        assert!(check_source(&raw).is_ok());
        raw.dng_opcodes_2 = Some(OpcodeList::default());
        assert!(check_source(&raw).is_ok());
        let area = AreaSpec {
            top: 0,
            left: 0,
            bottom: 260,
            right: 260,
            plane: 0,
            planes: 1,
            row_pitch: 2,
            col_pitch: 2,
        };
        raw.dng_opcodes_2 = Some(OpcodeList::new(vec![Opcode::GainMap(GainMap {
            version: 0x0103_0000,
            flags: 0,
            area,
            map_points_v: 2,
            map_points_h: 2,
            map_spacing_v: 1.,
            map_spacing_h: 1.,
            map_origin_v: 0.,
            map_origin_h: 0.,
            map_planes: 1,
            gain_map: vec![1.6, 1.6, 1.6, 1.6],
        })]));
        let error = check_source(&raw).unwrap_err().to_string();
        assert!(
            error.contains("gain map") && error.contains("Best or Fast"),
            "{error}"
        );
    }

    /// Drone DNGs keep warp and vignetting in OpcodeList3. The copy must give the lens
    /// correction the same profile as its original, also when Bayer alignment trims a row.
    #[test]
    fn a_copy_keeps_the_lens_corrections_of_its_dng() {
        use rawler::dng::opcodes::{FixVignetteRadial, WarpRectilinear, WarpRectilinearCoeffs};
        let auto = serde_json::json!({
            "lensCorrectionMode": "auto", "cameraLensCorrectionVersion": 2,
        });
        for pattern in ["RGGB", "GBRG"] {
            let mut raw = sensor(pattern, 602, 402);
            raw.dng_opcodes_3 = Some(OpcodeList::new(vec![
                Opcode::WarpRectilinear(WarpRectilinear {
                    version: 0x0103_0000,
                    flags: 1,
                    coeffs: vec![WarpRectilinearCoeffs {
                        k_r0: 1.,
                        k_r1: -0.08,
                        k_r2: 0.02,
                        k_r3: 0.,
                        k_t0: 0.,
                        k_t1: 0.,
                    }],
                    c_x: 0.5,
                    c_y: 0.5,
                }),
                Opcode::FixVignetteRadial(FixVignetteRadial {
                    version: 0x0103_0000,
                    flags: 1,
                    k: [0.6, 0., 0., 0., 0.],
                    c_x: 0.5,
                    c_y: 0.5,
                }),
            ]));
            assert!(check_source(&raw).is_ok());
            let a = area(&raw).unwrap();
            assert_eq!((a.w, a.h) == (602, 402), pattern == "RGGB");
            let copy = linear_raw(raw.clone(), a, vec![0.3; 3 * a.w * a.h]).unwrap();
            let metadata = rawler::decoders::RawMetadata {
                exif: Default::default(),
                make: "DJI".into(),
                model: "FC7303".into(),
                lens: None,
                unique_image_id: None,
                rating: None,
            };
            let dir = tempfile::tempdir().unwrap();
            let [original, copy] =
                [("original.dng", &raw), ("copy.dng", &copy)].map(|(name, image)| {
                    let path = dir.path().join(name);
                    let compression = rawler::dng::DngCompression::Uncompressed;
                    crate::ai::tree_denoise::write_dng(&path, image, &metadata, compression)
                        .unwrap();
                    crate::adjustments::lens_correction::lens_profile(path.to_str().unwrap(), &auto)
                        .unwrap_or_else(|| panic!("{pattern}: {name} has no lens profile"))
                });
            assert_eq!(copy.distortion, original.distortion);
            assert!((copy.distortion_scale - original.distortion_scale).abs() < 1e-6);
            let (copy, original) = (copy.gain_map.unwrap(), original.gain_map.unwrap());
            for (a, b) in copy
                .gains
                .iter()
                .flatten()
                .zip(original.gains.iter().flatten())
            {
                assert!((a - b).abs() < 0.003, "{pattern}: {a} vs {b}");
            }
        }
    }

    #[test]
    fn deflate_half_float_is_smaller_than_float32() {
        let raw = sensor("RGGB", 520, 520);
        let a = area(&raw).unwrap();
        let rgb: Vec<f32> = (0..3 * a.w * a.h)
            .map(|i| 0.2 + 0.1 * ((i % 7919) as f32 / 7919.))
            .collect();
        let linear = linear_raw(raw, a, rgb).unwrap();
        let metadata = rawler::decoders::RawMetadata {
            exif: Default::default(),
            make: linear.clean_make.clone(),
            model: linear.clean_model.clone(),
            lens: None,
            unique_image_id: None,
            rating: None,
        };
        let dir = tempfile::tempdir().unwrap();
        let (small, plain) = (dir.path().join("deflate.dng"), dir.path().join("plain.dng"));
        write(&small, &linear, &metadata).unwrap();
        crate::ai::tree_denoise::write_dng(
            &plain,
            &linear,
            &metadata,
            rawler::dng::DngCompression::Uncompressed,
        )
        .unwrap();
        let (small, plain) = (
            fs::metadata(small).unwrap().len(),
            fs::metadata(plain).unwrap().len(),
        );
        assert!(small * 2 < plain, "{small} vs {plain}");
    }

    #[test]
    fn corrupt_or_short_model_is_not_installed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(MODEL.file);
        assert!(!installed(&path).unwrap());
        fs::write(&path, b"not a model").unwrap();
        assert!(!installed(&path).unwrap());
    }

    /// Real model on a small crop. The model is 117 MB and is not fetched in CI:
    /// RAPIDROOM_OKEINLA_MODEL=<model_bayer.onnx> RAPIDROOM_OKEINLA_RAW=<Bayer raw>
    /// [RAPIDROOM_OKEINLA_OUT=<dir for the DNG>] and ORT_DYLIB_PATH=<libonnxruntime.so>; add
    /// RAPIDROOM_OPENVINO_RESOURCES=<resources with openvino-cpu/runtime> for the GPU, under the
    /// GPU lock.
    #[test]
    #[ignore = "Local model integration; see the doc comment"]
    fn real_model_crop_smoke() {
        let model_path = PathBuf::from(std::env::var("RAPIDROOM_OKEINLA_MODEL").unwrap());
        assert!(installed(&model_path).unwrap(), "wrong model file");
        #[allow(unused_mut)]
        let mut device = "CPU";
        #[cfg(all(
            feature = "native-openvino",
            target_os = "linux",
            target_arch = "x86_64"
        ))]
        if let Some(resources) = std::env::var_os("RAPIDROOM_OPENVINO_RESOURCES") {
            crate::ai::openvino_runtime::configure(Path::new(&resources));
            device = "GPU";
        }
        let session = match device {
            #[cfg(all(
                feature = "native-openvino",
                target_os = "linux",
                target_arch = "x86_64"
            ))]
            "GPU" => crate::ai::tree_denoise::openvino_gpu_session(&model_path, "FP32").unwrap(),
            _ => crate::ai::tree_denoise::cpu_session(&model_path).unwrap(),
        };
        let model = ModelSession {
            session: Arc::new(Mutex::new(session)),
            profile: device.into(),
            gpu_path: None,
        };
        let bytes = fs::read(std::env::var("RAPIDROOM_OKEINLA_RAW").unwrap()).unwrap();
        let source = RawSource::new_from_slice(&bytes);
        let decoder = rawler::get_decoder(&source).unwrap();
        let raw = decoder
            .raw_image(&source, &RawDecodeParams::default(), false)
            .unwrap();
        let a = area(&raw).unwrap();
        // A centre crop of 1200 x 900 sensor pixels: two tiles by one.
        let crop = Area {
            x: a.x + (a.w / 2 - 600) / 2 * 2,
            y: a.y + (a.h / 2 - 450) / 2 * 2,
            w: 1200,
            h: 900,
        };
        let job = DenoiseJob::testing();
        let planes = packed(&raw, crop, &job).unwrap();
        let started = std::time::Instant::now();
        let rgb = infer(&planes, crop.w / 2, crop.h / 2, &model.session, &job).unwrap();
        let seconds = started.elapsed().as_secs_f64();
        assert!(rgb.iter().all(|v| v.is_finite()));
        // Channel means survive within a few percent.
        let plane = crop.w / 2 * crop.h / 2;
        let src = |k: usize| planes[k * plane..(k + 1) * plane].iter().sum::<f32>() / plane as f32;
        let want = [src(0), (src(1) + src(2)) / 2., src(3)];
        for (c, want) in want.into_iter().enumerate() {
            let got = rgb.iter().skip(c).step_by(3).sum::<f32>() / (rgb.len() / 3) as f32;
            assert!(
                (got / want - 1.).abs() < 0.05,
                "channel {c}: {got} vs {want}"
            );
        }
        println!("Okeinla {device}: {seconds:.2} s for a 1200x900 crop");
        if let Some(out) = std::env::var_os("RAPIDROOM_OKEINLA_OUT") {
            let linear = linear_raw(raw.clone(), crop, rgb).unwrap();
            let metadata = decoder
                .raw_metadata(&source, &RawDecodeParams::default())
                .unwrap();
            write(
                &PathBuf::from(out).join("okeinla-crop.dng"),
                &linear,
                &metadata,
            )
            .unwrap();
        }
    }
}
