//! RawForge's MIT model/preprocessing contract. Third-party notices: src-tauri/resources/raw-denoise-licenses/.
use crate::ai::denoising::DenoiseJob;
use crate::ai::rapidroom_denoise_session::DenoiseSession;
use anyhow::{Result, anyhow, ensure};
use half::f16;
use nalgebra::{Matrix3, Vector3};
use ort::session::{RunOptions, Session};
use rawler::{
    decoders::RawDecodeParams,
    rawimage::{RawImage, RawImageData, RawPhotometricInterpretation},
    rawsource::RawSource,
};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{BufWriter, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};
use tauri::Emitter;
use tauri::Manager;

/// Best, Fast and DeepSharpen stay on the CPU. Measured on the Arc 140V iGPU (Lunar Lake), whole
/// denoise of a 24 MP raw: Best 70-82 s on the GPU and 53-96 s on the CPU, so no gain; Fast
/// 50-62 s on the GPU and 17-28 s on the CPU, so 2-3x slower. The GPU path, its precision and the
/// CPU retry work for these graphs, so flip this to try another GPU. Okeinla, which is far
/// heavier, is 2x faster on the GPU and uses it.
const TREE_MODELS_ON_GPU: bool = false;
/// OpenVINO GPU precision for the float16 TreeNet graphs, when `TREE_MODELS_ON_GPU` is set.
const TREE_GPU_PRECISION: &str = "FP16";
const TILE: usize = 256;
const OVERLAP: usize = 64;
pub(crate) const PIPELINE: &str = "rawforge-bayer-malvar-f16-cpu-colour-cosine-v5";
const CACHE_LIMIT: u64 = 2 * 1024 * 1024 * 1024;

pub struct Model {
    pub name: &'static str,
    pub file: &'static str,
    pub sha256: &'static str,
}
pub const BEST: Model = Model {
    name: "TreeNet Best",
    file: "ShadowWeightedL1.onnx",
    sha256: "76a07047a33dba3fa27330cec483b43bb57ecb1c1f10db8d979355ce110e34c9",
};
pub const FAST: Model = Model {
    name: "TreeNet Fast",
    file: "ShadowWeightedL1_super_light.onnx",
    sha256: "1684f549fec52812ffacc3020bfd61c5fde610e77460fcc03b2a7003f61e60dd",
};
pub const SHARPEN: Model = Model {
    name: "DeepSharpen",
    file: "Deblur_deep_24.onnx",
    sha256: "4b714af59026352990f5cc1b84af5dc01cf4a66abd0b5f8d845b0c43d99511a7",
};
#[derive(Clone)]
pub struct ModelSession {
    pub session: Arc<Mutex<DenoiseSession>>,
    pub profile: String,
    /// Set when the session runs on the GPU: the model file, to build a CPU session from if the
    /// GPU fails. `None` for CPU sessions.
    pub gpu_path: Option<PathBuf>,
    /// The same for OpenVINO without its plugin: the model file for ONNX Runtime's CPU provider.
    pub direct_path: Option<PathBuf>,
}
impl ModelSession {
    fn new(session: DenoiseSession, profile: String) -> Self {
        Self {
            session: Arc::new(Mutex::new(session)),
            profile,
            gpu_path: None,
            direct_path: None,
        }
    }

    /// Marks an error as this session's engine's when another engine can take over.
    pub(super) fn engine_error(&self, error: anyhow::Error) -> anyhow::Error {
        let replaceable = self.gpu_path.is_some() || self.direct_path.is_some();
        crate::ai::device_fallback::engine_error(replaceable, error)
    }
}
pub type Models = Vec<ModelSession>;

#[cfg(all(
    feature = "native-openvino",
    target_os = "linux",
    target_arch = "x86_64"
))]
fn force_cpu_probe() -> bool {
    #[cfg(test)]
    {
        std::env::var_os("RAPIDROOM_OPENVINO_TEST_CPU").is_some()
    }
    #[cfg(not(test))]
    {
        false
    }
}

pub(super) fn session_profile(provider: &str) -> String {
    #[cfg(all(
        feature = "native-openvino",
        target_os = "linux",
        target_arch = "x86_64"
    ))]
    let bundle = crate::ai::openvino_runtime::fingerprint().unwrap_or("stock");
    #[cfg(not(all(
        feature = "native-openvino",
        target_os = "linux",
        target_arch = "x86_64"
    )))]
    let bundle = "stock";
    bundle_profile(provider, bundle)
}
fn bundle_profile(provider: &str, bundle: &str) -> String {
    format!("{provider}:{bundle}:{}", ort::info())
}

/// OpenVINO through ONNX Runtime's plugin on an Intel processor, called directly on others, else
/// ONNX Runtime's own CPU provider.
pub(super) fn model_session(path: &Path) -> Result<ModelSession> {
    #[cfg(all(
        feature = "native-openvino",
        target_os = "linux",
        target_arch = "x86_64"
    ))]
    if let Some((folder, fingerprint)) = crate::ai::openvino_runtime::direct()
        && !force_cpu_probe()
        && !crate::ai::device_fallback::DIRECT_OPENVINO.failed()
    {
        match crate::ai::rapidroom_openvino_direct::Session::new(folder, path, cpu_threads()) {
            Ok(session) => {
                log::info!(
                    "AI denoise model {} runs on OpenVINO without the plugin",
                    path.display()
                );
                // The tag of the plugin: same libraries, same settings and, wherever both ran on
                // the same instruction set, the same bits.
                let profile = bundle_profile("OpenVINO CPU", fingerprint);
                let mut model = ModelSession::new(DenoiseSession::OpenVino(session), profile);
                model.direct_path = Some(path.to_path_buf());
                return Ok(model);
            }
            Err(error) => {
                log::warn!("OpenVINO model initialization failed; using ORT CPU: {error:#}")
            }
        }
        return onnx_cpu_session(path);
    }
    #[cfg(all(
        feature = "native-openvino",
        target_os = "linux",
        target_arch = "x86_64"
    ))]
    if crate::ai::openvino_runtime::has_cpu() && !force_cpu_probe() {
        let accelerated = (|| {
            let builder = crate::ai::models::session_builder().map_err(ort_anyhow)?;
            crate::ai::openvino_runtime::with_openvino(
                builder,
                ort::memory::DeviceType::CPU,
                // Without the hint OpenVINO computes in bf16 on processors that have it (server Xeons),
                // and the result differs from every other computer's.
                serde_json::json!({
                    "INFERENCE_NUM_THREADS": cpu_threads().to_string(),
                    "INFERENCE_PRECISION_HINT": "f32",
                    "NUM_STREAMS": "1",
                }),
            )?
            .with_intra_threads(cpu_threads())
            .map_err(ort_anyhow)?
            .commit_from_file(path)
            .map_err(ort_anyhow)
        })();
        match accelerated {
            Ok(session) => {
                return Ok(ModelSession::new(
                    DenoiseSession::OnnxRuntime(session),
                    session_profile("OpenVINO CPU"),
                ));
            }
            Err(error) => {
                log::warn!("OpenVINO model initialization failed; using ORT CPU: {error}")
            }
        }
    }
    onnx_cpu_session(path)
}

fn onnx_cpu_session(path: &Path) -> Result<ModelSession> {
    Ok(ModelSession::new(
        DenoiseSession::OnnxRuntime(cpu_session(path)?),
        session_profile("CPU"),
    ))
}

/// The Intel GPU through the OpenVINO plugin, or the graphics card through WebGPU on a computer
/// OpenVINO does not support (an AMD processor), when the GPU Acceleration setting is on and the
/// GPU has not failed this session; otherwise (or if the
/// model does not compile there) the CPU choice of `model_session`. A GPU that cannot compile
/// the model is remembered like a mid-run failure, so later models skip the attempt.
pub(super) fn model_session_on(
    path: &Path,
    allow_gpu: bool,
    precision: &str,
) -> Result<ModelSession> {
    #[cfg(all(
        feature = "native-openvino",
        target_os = "linux",
        target_arch = "x86_64"
    ))]
    if allow_gpu && !crate::ai::device_fallback::DENOISE_GPU.failed() {
        let attempt = if crate::ai::openvino_runtime::has_gpu() {
            let name = format!("OpenVINO GPU {precision}");
            Some((name, openvino_gpu_session(path, precision)))
        } else if precision == "FP32" && !crate::ai::openvino_runtime::has_cpu() {
            // No Intel processor or graphics card. ONNX Runtime's own CPU provider is about twice as
            // slow with Okeinla as OpenVINO was, so use the graphics card. Never the
            // float16 TreeNet graphs: WebGPU 0.6.0 returns black tiles for them without an error.
            crate::ai::models::webgpu_session(path)
                .map(|session| ("WebGPU".to_string(), session.map_err(ort_anyhow)))
        } else {
            None
        };
        match attempt {
            Some((name, Ok(session))) => {
                log::info!("AI denoise model {} runs on {name}", path.display());
                let session = DenoiseSession::OnnxRuntime(session);
                let mut model = ModelSession::new(session, session_profile(&name));
                model.gpu_path = Some(path.to_path_buf());
                return Ok(model);
            }
            Some((name, Err(error))) => {
                let cpu = model_session(path)?;
                // No OpenCL runtime or an unsupported graph: expected on many machines.
                if crate::ai::device_fallback::DENOISE_GPU.record_failure() {
                    log::info!("{name} unavailable, using the CPU for AI denoise: {error:#}");
                }
                return Ok(cpu);
            }
            None => {}
        }
    }
    let _ = (allow_gpu, precision);
    model_session(path)
}

#[cfg(all(
    feature = "native-openvino",
    target_os = "linux",
    target_arch = "x86_64"
))]
pub(super) fn openvino_gpu_session(path: &Path, precision: &str) -> Result<Session> {
    let builder = crate::ai::models::session_builder().map_err(ort_anyhow)?;
    let hint = match precision {
        "FP16" => "f16",
        _ => "f32",
    };
    crate::ai::openvino_runtime::with_openvino(
        builder,
        ort::memory::DeviceType::GPU,
        serde_json::json!({ "INFERENCE_PRECISION_HINT": hint, "NUM_STREAMS": "1" }),
    )?
    .commit_from_file(path)
    .map_err(ort_anyhow)
}

/// CPU sessions built after a failure, one per model file, shared by every later job. The first
/// map is for a failed GPU, the second for a failed OpenVINO without its plugin.
type Fallbacks = Mutex<std::collections::BTreeMap<PathBuf, ModelSession>>;
static CPU_FALLBACKS: Fallbacks = Mutex::new(std::collections::BTreeMap::new());
static ONNX_FALLBACKS: Fallbacks = Mutex::new(std::collections::BTreeMap::new());

pub(crate) fn clear_cpu_fallbacks() {
    CPU_FALLBACKS.lock().unwrap().clear();
    ONNX_FALLBACKS.lock().unwrap().clear();
    crate::ai::device_fallback::DIRECT_OPENVINO.reset();
}

fn fallback(
    sessions: &Fallbacks,
    path: &Path,
    build: impl FnOnce(&Path) -> Result<ModelSession>,
) -> Result<ModelSession> {
    if let Some(cpu) = sessions.lock().unwrap().get(path) {
        return Ok(cpu.clone());
    }
    let cpu = build(path)?;
    sessions
        .lock()
        .unwrap()
        .insert(path.to_path_buf(), cpu.clone());
    Ok(cpu)
}

/// The same model on the CPU, for a session that ran (or would run) on the GPU. CPU sessions
/// are returned unchanged.
pub(super) fn cpu_equivalent(session: &ModelSession) -> Result<ModelSession> {
    match &session.gpu_path {
        Some(path) => fallback(&CPU_FALLBACKS, path, model_session),
        None => Ok(session.clone()),
    }
}

/// The same model on ONNX Runtime's CPU provider, for a session that calls OpenVINO directly.
/// Others are returned unchanged.
fn onnx_equivalent(session: &ModelSession) -> Result<ModelSession> {
    match &session.direct_path {
        Some(path) => fallback(&ONNX_FALLBACKS, path, onnx_cpu_session),
        None => Ok(session.clone()),
    }
}

/// A session fit to use now: one whose engine has failed since is replaced by its equivalent.
pub(super) fn usable(mut session: ModelSession) -> Result<ModelSession> {
    use crate::ai::device_fallback::{DENOISE_GPU, DIRECT_OPENVINO};
    if DENOISE_GPU.failed() {
        session = cpu_equivalent(&session)?;
    }
    if DIRECT_OPENVINO.failed() {
        session = onnx_equivalent(&session)?;
    }
    Ok(session)
}

/// Runs a job on CPU sessions. If OpenVINO without its plugin fails, the whole job is repeated
/// once on ONNX Runtime's CPU provider, so one result never mixes the two.
pub(super) fn run_on_cpu<T>(
    models: &[ModelSession],
    what: &str,
    job: &DenoiseJob,
    run: impl Fn(&[ModelSession]) -> Result<T>,
) -> Result<T> {
    crate::ai::device_fallback::run_with_cpu_retry(
        &crate::ai::device_fallback::DIRECT_OPENVINO,
        models.iter().any(|model| model.direct_path.is_some()),
        || job.is_cancelled(),
        what,
        |direct| {
            if direct {
                return run(models);
            }
            let onnx = models
                .iter()
                .map(onnx_equivalent)
                .collect::<Result<Models>>()?;
            run(&onnx)
        },
    )
}

pub(super) fn cpu_threads() -> usize {
    std::thread::available_parallelism()
        .map_or(1, usize::from)
        .min(4)
}
pub(super) fn ort_anyhow(error: impl std::fmt::Display) -> anyhow::Error {
    anyhow!("{error}")
}

pub(super) fn cpu_session(path: &Path) -> Result<Session> {
    crate::ai::models::session_builder()
        .and_then(crate::rapidroom::runtime::on_ort_cpu)
        .map_err(ort_anyhow)?
        .with_execution_providers([ort::ep::CPU::default().build()])
        .map_err(ort_anyhow)?
        .with_intra_threads(cpu_threads())
        .map_err(ort_anyhow)?
        .commit_from_file(path)
        .map_err(ort_anyhow)
}

pub async fn models(
    app: &tauri::AppHandle,
    state: &crate::app::state::AppState,
    fast: bool,
    sharpen: bool,
    job: &DenoiseJob,
) -> Result<Models> {
    models_with_download(app, state, fast, sharpen, job, true).await
}

pub(crate) async fn cached_models(
    app: &tauri::AppHandle,
    state: &crate::app::state::AppState,
    fast: bool,
    sharpen: bool,
    job: &DenoiseJob,
) -> Result<Models> {
    models_with_download(app, state, fast, sharpen, job, false).await
}

async fn models_with_download(
    app: &tauri::AppHandle,
    state: &crate::app::state::AppState,
    fast: bool,
    sharpen: bool,
    job: &DenoiseJob,
    allow_download: bool,
) -> Result<Models> {
    let wanted: Vec<&Model> = if sharpen {
        vec![if fast { &FAST } else { &BEST }, &SHARPEN]
    } else {
        vec![if fast { &FAST } else { &BEST }]
    };
    let acquire = state.ai_init_lock.lock();
    tokio::pin!(acquire);
    let _guard = loop {
        tokio::select! {
            guard = &mut acquire => break guard,
            _ = tokio::time::sleep(std::time::Duration::from_millis(100)) => { job.check().map_err(anyhow::Error::msg)?; }
        }
    };
    let dir = crate::ai::models::get_models_dir(app)?;
    let mut result = Vec::new();
    for model in wanted {
        job.check().map_err(anyhow::Error::msg)?;
        let cached = state
            .ai_state
            .lock()
            .unwrap()
            .as_ref()
            .and_then(|s| s.tree_models.get(model.file).cloned());
        if let Some(session) = cached {
            let session = tokio::task::spawn_blocking(move || usable(session)).await??;
            state
                .ai_state
                .lock()
                .unwrap()
                .get_or_insert_with(crate::ai::models::AiState::default)
                .tree_models
                .insert(model.file, session.clone());
            result.push(session);
            continue;
        }
        job.progress(format!("Preparing {} model…", model.name));
        if !allow_download {
            ensure!(
                crate::ai::models::verify_sha256(&dir.join(model.file), model.sha256)?,
                "Required denoise model is missing or invalid: {}",
                model.file
            );
        } else {
            let url = format!(
                "https://github.com/rymuelle/RawForge/releases/download/onnx_v1.0.0/{}",
                model.file
            );
            let asset = crate::ai::models::ModelAsset {
                filename: model.file,
                url: url.into(),
                sha256: Some(model.sha256),
                name: model.name,
            };
            let download = crate::ai::models::download_and_verify_model(app, &dir, &asset);
            tokio::pin!(download);
            loop {
                tokio::select! {
                    r = &mut download => { r?; break; }
                    _ = tokio::time::sleep(std::time::Duration::from_millis(100)) => {
                        if let Err(e) = job.check() {
                            let _ = app.emit(
                                "ai-model-download-finish",
                                crate::ai::models::cancelled_download(model.name),
                            );
                            return Err(anyhow::Error::msg(e));
                        }
                    }
                }
            }
        }
        job.check().map_err(anyhow::Error::msg)?;
        let path = dir.join(model.file);
        let allow_gpu = TREE_MODELS_ON_GPU && crate::ai::models::gpu_acceleration_enabled(app);
        let session = tokio::task::spawn_blocking(move || {
            model_session_on(&path, allow_gpu, TREE_GPU_PRECISION)
        })
        .await??;
        job.check().map_err(anyhow::Error::msg)?;
        let mut ai = state.ai_state.lock().unwrap();
        ai.get_or_insert_with(crate::ai::models::AiState::default)
            .tree_models
            .insert(model.file, session.clone());
        result.push(session);
    }
    crate::register_exit_handler();
    Ok(result)
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Area {
    pub(crate) x: usize,
    pub(crate) y: usize,
    pub(crate) w: usize,
    pub(crate) h: usize,
}
/// Best, Fast and Okeinla work on the mosaic of an RGB Bayer sensor only.
pub(super) fn bayer(raw: &RawImage) -> Result<&rawler::rawimage::CFAConfig> {
    ensure!(
        raw.cpp == 1,
        "AI raw denoise requires a Bayer RAW, not a linear DNG or RGB image. Choose More methods for this file."
    );
    let RawPhotometricInterpretation::Cfa(cfa) = &raw.photometric else {
        return Err(anyhow!(
            "AI raw denoise requires a Bayer RAW. Choose More methods for this file."
        ));
    };
    ensure!(
        cfa.cfa.width == 2 && cfa.cfa.height == 2 && cfa.cfa.is_rgb(),
        "AI raw denoise currently supports RGB Bayer sensors, not X-Trans. Choose More methods for this file."
    );
    Ok(cfa)
}
pub(super) fn iso(metadata: &rawler::decoders::RawMetadata) -> Result<u32> {
    let iso = metadata
        .exif
        .iso_speed
        .or(metadata.exif.iso_speed_ratings.map(u32::from))
        .ok_or_else(|| anyhow!("RAW has no ISO metadata for TreeNet conditioning."))?;
    ensure!(iso > 0, "RAW ISO must be positive");
    Ok(iso)
}
pub(super) fn area(raw: &RawImage) -> Result<Area> {
    let cfa = bayer(raw)?;
    let active = raw.active_area;
    let (mut x, mut y, right, bottom) = active.map_or((0, 0, raw.width, raw.height), |r| {
        (r.p.x, r.p.y, r.p.x + r.d.w, r.p.y + r.d.h)
    });
    ensure!(
        right <= raw.width && bottom <= raw.height && right >= x + 2 && bottom >= y + 2,
        "Invalid RAW active area"
    );
    let red = (0..2)
        .flat_map(|dy| (0..2).map(move |dx| (dx, dy)))
        .find(|&(dx, dy)| cfa.cfa.color_at(y + dy, x + dx) == 0)
        .ok_or_else(|| anyhow!("Invalid Bayer pattern"))?;
    x += red.0;
    y += red.1;
    let w = (right - x) / 2 * 2;
    let h = (bottom - y) / 2 * 2;
    ensure!(
        w >= TILE && h >= TILE && w <= 20000 && h <= 20000 && w * h <= 200_000_000,
        "Unsupported Bayer dimensions for AI raw denoise"
    );
    ensure!(
        cfa.cfa.color_at(y + 1, x + 1) == 2
            && cfa.cfa.color_at(y, x + 1) == 1
            && cfa.cfa.color_at(y + 1, x) == 1,
        "Unsupported Bayer arrangement"
    );
    ensure!(
        raw.blacklevel.cpp == 1
            && [1, 2].contains(&raw.blacklevel.width)
            && [1, 2].contains(&raw.blacklevel.height)
            && raw.blacklevel.levels.len() == raw.blacklevel.width * raw.blacklevel.height
            && raw.whitelevel.0.len() == 1,
        "Unsupported RAW black/white levels"
    );
    // Pinned rawler reads repeating DNG black levels relative to the full buffer.
    let (left, top) = raw.active_area.map_or((0, 0), |r| (r.p.x, r.p.y));
    ensure!(
        raw.blacklevel.shift_pattern(left, top).levels == raw.blacklevel.levels,
        "This sensor's black-level layout is unsupported by AI raw denoise. Choose More methods."
    );
    let pixels = match &raw.data {
        RawImageData::Integer(data) => data.len(),
        RawImageData::Float(data) => data.len(),
    };
    ensure!(pixels == raw.width * raw.height, "Invalid RAW buffer");
    Ok(Area { x, y, w, h })
}
pub(super) fn black(raw: &RawImage, y: usize, x: usize) -> f32 {
    raw.blacklevel.levels
        [(y % raw.blacklevel.height) * raw.blacklevel.width + x % raw.blacklevel.width]
        .as_f32()
}
pub(super) fn black_levels(black: &rawler::decoders::BlackLevel) -> Vec<f32> {
    black.levels.iter().map(|level| level.as_f32()).collect()
}

pub(super) fn orientation_tag(orientation: Option<rawler::decoders::Orientation>) -> u16 {
    orientation
        .unwrap_or(rawler::decoders::Orientation::Normal)
        .to_u16()
}

pub(super) fn colour_matrix(raw: &RawImage) -> Result<Matrix3<f64>> {
    let matrix = crate::decode::raw_processing::daylight_color_matrix(raw)
        .ok_or_else(|| anyhow!("This camera has no daylight colour calibration for AI denoise."))?;
    ensure!(
        matrix.len() == 9,
        "AI denoise requires a three-colour camera calibration."
    );
    let xyz_to_cam = Matrix3::from_fn(|r, c| matrix[r * 3 + c] as f64);
    let cam_to_xyz = xyz_to_cam
        .try_inverse()
        .ok_or_else(|| anyhow!("This camera has no usable colour calibration for AI denoise."))?;
    let xyz_to_rec2020 = Matrix3::from_row_slice(&[
        1.71666343,
        -0.35567332,
        -0.25336809,
        -0.66667384,
        1.61645574,
        0.0157683,
        0.01764248,
        -0.04277698,
        0.94224328,
    ]);
    let matrix = xyz_to_rec2020 * cam_to_xyz;
    ensure!(
        matrix.iter().copied().all(f64::is_finite),
        "Invalid camera colour calibration"
    );
    Ok(matrix)
}
fn normalized_mosaic(
    raw: &RawImage,
    a: Area,
    matrix: &Matrix3<f64>,
    job: &DenoiseJob,
) -> Result<Vec<f64>> {
    let data = raw.data.as_f32();
    let white = raw.whitelevel.0[0] as f32;
    let mut mosaic = vec![0.; a.w * a.h];
    for y in (0..a.h).step_by(2) {
        job.check().map_err(anyhow::Error::msg)?;
        for x in (0..a.w).step_by(2) {
            let mut v = [0.; 4];
            for (i, (dy, dx)) in [(0, 0), (0, 1), (1, 0), (1, 1)].iter().enumerate() {
                let b = black(raw, a.y + y + dy, a.x + x + dx);
                ensure!(white > b && b.is_finite(), "Invalid RAW normalization");
                v[i] = ((data[(a.y + y + dy) * raw.width + a.x + x + dx] - b) / (white - b)) as f64;
            }
            let green = (v[1] + v[2]) * 0.5;
            mosaic[y * a.w + x] =
                matrix[(0, 0)] * v[0] + matrix[(0, 1)] * green + matrix[(0, 2)] * v[3];
            mosaic[y * a.w + x + 1] =
                matrix[(1, 0)] * v[0] + matrix[(1, 1)] * v[1] + matrix[(1, 2)] * v[3];
            mosaic[(y + 1) * a.w + x] =
                matrix[(1, 0)] * v[0] + matrix[(1, 1)] * v[2] + matrix[(1, 2)] * v[3];
            mosaic[(y + 1) * a.w + x + 1] =
                matrix[(2, 0)] * v[0] + matrix[(2, 1)] * green + matrix[(2, 2)] * v[3];
        }
    }
    ensure!(mosaic.iter().all(|v| v.is_finite()), "Nonfinite RAW data");
    Ok(mosaic)
}
fn reflected(i: isize, n: usize) -> usize {
    if i < 0 {
        (-i - 1) as usize
    } else if i >= n as isize {
        (2 * n as isize - i - 1) as usize
    } else {
        i as usize
    }
}
fn convolve(
    data: &[f64],
    w: usize,
    h: usize,
    x: usize,
    y: usize,
    kernel: &[f64; 25],
    transpose: bool,
) -> f64 {
    let mut sum = 0.;
    for ky in 0..5 {
        for kx in 0..5 {
            let k = if transpose {
                kernel[kx * 5 + ky]
            } else {
                kernel[ky * 5 + kx]
            };
            if k != 0. {
                sum += k * data[reflected(y as isize + ky as isize - 2, h) * w
                    + reflected(x as isize + kx as isize - 2, w)];
            }
        }
    }
    sum / 8.
}
/// Malvar demosaic to planar RGB. The result is not clamped: out-of-range samples are real signal
/// (noise below black, channels beyond the matrix's white), and `restore_colour` needs them unbiased.
fn malvar(mosaic: &[f64], w: usize, h: usize, job: &DenoiseJob) -> Result<Vec<f32>> {
    // Malvar 5x5 kernels, adapted from colour-demosaicing (BSD-3-Clause).
    const G: [f64; 25] = [
        0., 0., -1., 0., 0., 0., 0., 2., 0., 0., -1., 2., 4., 2., -1., 0., 0., 2., 0., 0., 0., 0.,
        -1., 0., 0.,
    ];
    const RB: [f64; 25] = [
        0., 0., 0.5, 0., 0., 0., -1., 0., -1., 0., -1., 4., 5., 4., -1., 0., -1., 0., -1., 0., 0.,
        0., 0.5, 0., 0.,
    ];
    const CROSS: [f64; 25] = [
        0., 0., -1.5, 0., 0., 0., 2., 0., 2., 0., -1.5, 0., 6., 0., -1.5, 0., 2., 0., 2., 0., 0.,
        0., -1.5, 0., 0.,
    ];
    let mut rgb = vec![0f32; 3 * w * h];
    for y in 0..h {
        job.check().map_err(anyhow::Error::msg)?;
        for x in 0..w {
            let v = mosaic[y * w + x];
            let channels = match (y % 2, x % 2) {
                (0, 0) => [
                    v,
                    convolve(mosaic, w, h, x, y, &G, false),
                    convolve(mosaic, w, h, x, y, &CROSS, false),
                ],
                (1, 1) => [
                    convolve(mosaic, w, h, x, y, &CROSS, false),
                    convolve(mosaic, w, h, x, y, &G, false),
                    v,
                ],
                (0, 1) => [
                    convolve(mosaic, w, h, x, y, &RB, false),
                    v,
                    convolve(mosaic, w, h, x, y, &RB, true),
                ],
                _ => [
                    convolve(mosaic, w, h, x, y, &RB, true),
                    v,
                    convolve(mosaic, w, h, x, y, &RB, false),
                ],
            };
            for c in 0..3 {
                rgb[c * w * h + y * w + x] = channels[c] as f32;
            }
        }
    }
    Ok(rgb)
}
/// The model was trained on [0, 1] input, so only its input is clamped.
fn model_input(rgb: &[f32]) -> Vec<f16> {
    rgb.iter().map(|v| f16::from_f32(v.clamp(0., 1.))).collect()
}

fn infer(
    rgb: &[f16],
    w: usize,
    h: usize,
    iso: u32,
    session: &Arc<Mutex<DenoiseSession>>,
    label: &str,
    job: &DenoiseJob,
) -> Result<Vec<f16>> {
    let xs = crate::ai::denoise_quality::Axis::new(w, TILE, OVERLAP).map_err(anyhow::Error::msg)?;
    let ys = crate::ai::denoise_quality::Axis::new(h, TILE, OVERLAP).map_err(anyhow::Error::msg)?;
    let total = xs.starts.len() * ys.starts.len();
    let options = Arc::new(RunOptions::new()?);
    job.attach_run_options(options.clone())
        .map_err(anyhow::Error::msg)?;
    let cond = f16::from_f32(iso.min(65535) as f32 / 6400.);
    let mut output = vec![0.0f32; rgb.len()];
    for (yi, &y) in ys.starts.iter().enumerate() {
        for (xi, &x) in xs.starts.iter().enumerate() {
            job.check().map_err(anyhow::Error::msg)?;
            let mut input = Vec::with_capacity(3 * TILE * TILE);
            for c in 0..3 {
                for row in y..y + TILE {
                    input.extend_from_slice(
                        &rgb[c * w * h + row * w + x..c * w * h + row * w + x + TILE],
                    );
                }
            }
            // The three models share these inputs, in this order: `input` and `cond`.
            let inputs = vec![(vec![1, 3, TILE, TILE], input), (vec![1, 1], vec![cond])];
            let (shape, tile) = session.lock().unwrap().run(inputs, &options, job)?;
            ensure!(
                shape == [1, 3, TILE as i64, TILE as i64],
                "Unexpected TreeNet output shape"
            );
            ensure!(
                tile.iter().all(|v| v.is_finite()),
                "TreeNet returned nonfinite pixels"
            );
            for dy in 0..TILE {
                for dx in 0..TILE {
                    let mask = ys.weights[yi][dy] * xs.weights[xi][dx];
                    for c in 0..3 {
                        let i = c * w * h + (y + dy) * w + x + dx;
                        output[i] += tile[c * TILE * TILE + dy * TILE + dx].to_f32() * mask;
                    }
                }
            }
            job.progress(format!(
                "{}: {} / {} tiles",
                label,
                yi * xs.starts.len() + xi + 1,
                total
            ));
        }
    }
    Ok(output.into_iter().map(f16::from_f32).collect())
}
/// What `sharp` does to the brightness of `rgb`, as a factor per pixel. DeepSharpen moves red, green
/// and blue apart at hard edges: branches got blue-green rims and a roof tile turned green (#1346).
/// So it sets the brightness, and the colour stays the denoised one. Large areas keep theirs.
fn sharpen_gain(
    rgb: &[f16],
    sharp: &[f16],
    w: usize,
    h: usize,
    job: &DenoiseJob,
) -> Result<Vec<f16>> {
    /// Keeps the factor calm near black. At a hundredth of white it took half the sharpness of the
    /// shadows, which shows as soon as they are lifted.
    const CALM: f32 = 0.004;
    /// DeepSharpen takes small stars for noise and halves their light. Edges hardly need more.
    const DARKEST: f32 = 0.7;
    let plane = w * h;
    // The 3x3 mean is the same for all four places of a Bayer block: no stairs along edges.
    let brightness = |rgb: &[f16]| -> Vec<f32> {
        let at = |x: usize, y: usize| {
            let i = y * w + x;
            (rgb[i].to_f32() + 2. * rgb[plane + i].to_f32() + rgb[2 * plane + i].to_f32()) / 4.
        };
        (0..plane)
            .into_par_iter()
            .map(|i| {
                let (x, y) = (i % w, i / w);
                let row = |y: usize| {
                    at(x.saturating_sub(1), y) + 2. * at(x, y) + at((x + 1).min(w - 1), y)
                };
                (row(y.saturating_sub(1)) + 2. * row(y) + row((y + 1).min(h - 1))) / 16.
            })
            .collect()
    };
    let before = brightness(rgb);
    let after = brightness(sharp);
    let mut shift: Vec<f32> = before.iter().zip(&after).map(|(b, a)| b - a).collect();
    crate::ai::denoise_quality::low_frequency(&mut shift, &mut vec![0.; plane], w, h, &|| {
        job.check()
    })
    .map_err(anyhow::Error::msg)?;
    Ok(before
        .iter()
        .zip(&after)
        .zip(&shift)
        .map(|((before, after), shift)| {
            let gain = ((after + shift).max(0.) + CALM) / (before.max(0.) + CALM);
            f16::from_f32(gain.clamp(DARKEST, 4.))
        })
        .collect())
}
/// Put the whole-image low frequencies of the unclamped source back into the model output, then
/// write it into the CFA.
fn restore_sensor(
    raw: &mut RawImage,
    a: Area,
    matrix: &Matrix3<f64>,
    rgb: Vec<f16>,
    gain: Option<&[f16]>,
    job: &DenoiseJob,
) -> Result<()> {
    job.progress("Restoring whole-image colour…");
    let reference = malvar(&normalized_mosaic(raw, a, matrix, job)?, a.w, a.h, job)?;
    let mut corrected: Vec<f32> = rgb.into_iter().map(f16::to_f32).collect();
    crate::ai::denoise_quality::restore_colour(&mut corrected, &reference, a.w, a.h, || {
        job.check()
    })
    .map_err(anyhow::Error::msg)?;
    drop(reference);
    restore(raw, a, matrix, &corrected, gain, job)
}
/// Undo `normalized_mosaic`: every 2x2 block goes back from its own four samples, the way it came.
/// Colours interpolated at one pixel are not what was mixed there, and gave hard edges green and
/// purple lines (#1346).
fn restore(
    raw: &mut RawImage,
    a: Area,
    matrix: &Matrix3<f64>,
    rgb: &[f32],
    gain: Option<&[f16]>,
    job: &DenoiseJob,
) -> Result<()> {
    let inverse = matrix
        .try_inverse()
        .ok_or_else(|| anyhow!("Invalid camera matrix"))?;
    let mut data = raw.data.as_f32().into_owned();
    let white = raw.whitelevel.0[0] as f32;
    let sample = |c: usize, x: usize, y: usize| rgb[(c * a.h + y) * a.w + x] as f64;
    for y in (0..a.h).step_by(2) {
        job.check().map_err(anyhow::Error::msg)?;
        for x in (0..a.w).step_by(2) {
            let greens = [sample(1, x + 1, y), sample(1, x, y + 1)];
            let v = inverse
                * Vector3::new(
                    sample(0, x, y),
                    (greens[0] + greens[1]) * 0.5,
                    sample(2, x + 1, y + 1),
                );
            // Both greens were mixed with the same red and blue.
            let apart = (greens[0] - greens[1]) * 0.5 / matrix[(1, 1)];
            let block = [
                (0, 0, v[0]),
                (1, 0, v[1] + apart),
                (0, 1, v[1] - apart),
                (1, 1, v[2]),
            ];
            // Sharpening ends where the block's first colour reaches white, or the rest would
            // catch up and tint it.
            let brightest = block.iter().fold(1e-6f64, |most, (_, _, v)| most.max(*v));
            let most = (1. / brightest).max(1.);
            for (dx, dy, camera) in block {
                let camera = match gain {
                    Some(gain) => camera * most.min(gain[(y + dy) * a.w + x + dx].to_f64()),
                    None => camera,
                };
                // Float DNG: keep noise below black instead of clamping it up to black.
                let camera = (camera as f32).min(1.);
                let b = black(raw, a.y + y + dy, a.x + x + dx);
                data[(a.y + y + dy) * raw.width + a.x + x + dx] = camera * (white - b) + b;
            }
        }
    }
    raw.data = RawImageData::Float(data);
    Ok(())
}

#[derive(Serialize, Deserialize)]
pub(super) struct CacheRecord {
    pub(super) key: String,
    pub(super) hash: String,
}
pub(super) fn cache_hit(dir: &Path, key: &str) -> Option<PathBuf> {
    let record: CacheRecord =
        serde_json::from_slice(&fs::read(dir.join("cache.json")).ok()?).ok()?;
    if record.key != key {
        return None;
    }
    let path = dir.join("sensor.dng");
    let bytes = fs::read(&path).ok()?;
    (blake3::hash(&bytes).to_hex().as_str() == record.hash).then_some(path)
}
/// Best and Fast write `Uncompressed`; their DNGs must stay byte-identical, except for the `note`
/// of `baseline_exposure::note_of`.
pub(crate) fn write_dng(
    path: &Path,
    raw: &RawImage,
    metadata: &rawler::decoders::RawMetadata,
    compression: rawler::dng::DngCompression,
    note: Option<Vec<u8>>,
) -> Result<()> {
    use rawler::{
        dng::{
            CompressionParams, CropMode, DNG_VERSION_V1_4, DngPhotometricConversion,
            writer::DngWriter,
        },
        formats::tiff::Value,
        tags::{DngTag, ExifTag, TiffCommonTag},
    };
    let mut file = fs::File::create(path)?;
    // rawler writes Float32 samples individually; buffer those tiny writes.
    let mut buffered = BufWriter::with_capacity(1024 * 1024, &mut file);
    let mut writer = DngWriter::new(&mut buffered, DNG_VERSION_V1_4)?;
    let mut frame = writer.subframe_on_root(0);
    frame.raw_image(
        raw,
        CropMode::Best,
        compression,
        DngPhotometricConversion::Original,
        &CompressionParams::default(),
    )?;
    // Pinned rawler emits a vector here; TIFF requires one scalar strip height.
    let threshold = std::env::var("RAWLER_DNG_MULTISTRIP_THRESHOLD")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(100);
    let rows = if raw.height > threshold {
        std::env::var("RAWLER_DNG_ROWS_PER_STRIP")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(256)
    } else {
        raw.height
    };
    frame
        .ifd_mut()
        .add_tag(TiffCommonTag::RowsPerStrip, rows as u32);
    // The black level is always written, so readers need no masked pixels to measure it.
    // RawSpeed (darktable) measures them anyway and takes float samples for 0..1: violet (#1364).
    frame.ifd_mut().remove_tag(DngTag::MaskedAreas);
    frame.finalize()?;
    writer.load_base_tags(raw)?;
    writer.load_metadata(metadata)?;
    writer.root_ifd_mut().add_tag(
        ExifTag::Orientation,
        metadata
            .exif
            .orientation
            .unwrap_or_else(|| orientation_tag(raw.orientation)),
    );
    writer.exif_ifd_mut().remove_tag(ExifTag::MakerNotes);
    if let Some(note) = note {
        writer
            .root_ifd_mut()
            .add_tag(DngTag::DNGPrivateData, Value::Byte(note));
    }
    writer.close()?;
    buffered.flush()?;
    drop(buffered);
    file.sync_all()?;
    Ok(())
}
pub(super) fn evict(root: &Path, keep: &Path) {
    let mut entries = Vec::new();
    let mut size = 0;
    if let Ok(dirs) = fs::read_dir(root) {
        for entry in dirs.flatten() {
            let p = entry.path();
            if !entry.file_type().is_ok_and(|t| t.is_dir())
                || p.file_name()
                    .is_some_and(|s| s.to_string_lossy().starts_with('.'))
            {
                continue;
            }
            if let Ok(metadata) = fs::metadata(p.join("sensor.dng")) {
                size += metadata.len();
                entries.push((metadata.modified().ok(), metadata.len(), p));
            }
        }
    }
    entries.sort_by_key(|e| e.0);
    for (_, bytes, p) in entries {
        if size <= CACHE_LIMIT {
            break;
        }
        if p != keep && fs::remove_dir_all(p).is_ok() {
            size = size.saturating_sub(bytes);
        }
    }
}

pub fn cached_sensor(
    bytes: &[u8],
    app: &tauri::AppHandle,
    fast: bool,
    sharpen: bool,
    models: &Models,
    job: &DenoiseJob,
) -> Result<PathBuf> {
    let root = app.path().app_cache_dir()?.join("raw-denoise");
    let on_gpu = models.iter().any(|m| m.gpu_path.is_some());
    crate::ai::device_fallback::run_with_cpu_retry(
        &crate::ai::device_fallback::DENOISE_GPU,
        on_gpu,
        || job.check().is_err(),
        "AI raw denoise",
        |gpu| {
            if gpu {
                return cached_sensor_at(bytes, &root, fast, sharpen, models, job);
            }
            let cpu = models
                .iter()
                .map(cpu_equivalent)
                .collect::<Result<Models>>()?;
            run_on_cpu(&cpu, "AI raw denoise", job, |models| {
                cached_sensor_at(bytes, &root, fast, sharpen, models, job)
            })
        },
    )
}
fn cached_sensor_at(
    bytes: &[u8],
    root: &Path,
    fast: bool,
    sharpen: bool,
    models: &[ModelSession],
    job: &DenoiseJob,
) -> Result<PathBuf> {
    job.check().map_err(anyhow::Error::msg)?;
    job.progress("Reading RAW sensor…");
    let source = RawSource::new_from_slice(bytes);
    let decoder = crate::decode::rapidroom_raw_size::get_decoder(&source)?;
    let mut raw = decoder.raw_image(&source, &RawDecodeParams::default(), false)?;
    let metadata = decoder.raw_metadata(&source, &RawDecodeParams::default())?;
    let a = area(&raw)?;
    let matrix = colour_matrix(&raw)?;
    let mut identity = serde_json::json!({"pipeline":PIPELINE,"providers":models.iter().map(|m|m.profile.as_str()).collect::<Vec<_>>(),"cpu_threads":cpu_threads(),"source":blake3::hash(bytes).to_hex().as_str(),"model":if fast {FAST.sha256} else {BEST.sha256},"sharpen":sharpen.then_some(SHARPEN.sha256),"shape":[raw.width,raw.height,a.x,a.y,a.w,a.h],"matrix":matrix.as_slice(),"black":black_levels(&raw.blacklevel),"white":raw.whitelevel.0});
    // Copies of these photos cached before #1364 are violet in darktable.
    if !raw.blackareas.is_empty() {
        identity["masked_areas"] = false.into();
    }
    let compression = rawler::dng::DngCompression::Uncompressed;
    cached_copy(bytes, root, identity, &metadata, compression, job, || {
        let iso = iso(&metadata)?;
        ensure!(
            models.len() == if sharpen { 2 } else { 1 },
            "Incomplete TreeNet model chain"
        );
        job.progress("Preparing linear RAW model input…");
        let mosaic = normalized_mosaic(&raw, a, &matrix, job)?;
        let mut rgb = model_input(&malvar(&mosaic, a.w, a.h, job)?);
        drop(mosaic);
        let run = |model: &ModelSession, rgb: &[f16], label: &str| {
            infer(rgb, a.w, a.h, iso, &model.session, label, job).map_err(|e| model.engine_error(e))
        };
        rgb = run(&models[0], &rgb, "Denoising")?;
        let gain = match models.get(1) {
            Some(model) => {
                let sharp = run(model, &rgb, "Sharpening")?;
                Some(sharpen_gain(&rgb, &sharp, a.w, a.h, job)?)
            }
            None => None,
        };
        restore_sensor(&mut raw, a, &matrix, rgb, gain.as_deref(), job)?;
        Ok(raw)
    })
}

/// The DNG of a raw denoised with these settings (`identity`), from the cache or made by `denoise`.
pub(super) fn cached_copy(
    source: &[u8],
    root: &Path,
    mut identity: serde_json::Value,
    metadata: &rawler::decoders::RawMetadata,
    compression: rawler::dng::DngCompression,
    job: &DenoiseJob,
    denoise: impl FnOnce() -> Result<RawImage>,
) -> Result<PathBuf> {
    let note = crate::decode::baseline_exposure::note_of(source);
    // Copies cached before #1189 lack the note and would come out darker.
    if let Some(note) = &note {
        identity["note"] = String::from_utf8_lossy(note).into();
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
    let raw = denoise()?;
    job.check().map_err(anyhow::Error::msg)?;
    let staging = tempfile::Builder::new().prefix(".copy-").tempdir_in(root)?;
    let path = staging.path().join("sensor.dng");
    write_dng(&path, &raw, metadata, compression, note)?;
    drop(raw);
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

#[cfg(all(
    test,
    feature = "native-openvino",
    target_os = "linux",
    target_arch = "x86_64"
))]
#[path = "rapidroom_tree_denoise_direct_tests.rs"]
mod direct_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use rawler::{
        cfa::CFA,
        decoders::Camera,
        pixarray::PixU16,
        rawimage::{BlackLevel, CFAConfig, WhiteLevel},
    };
    fn sensor(pattern: &str) -> RawImage {
        let mut camera = Camera::new();
        camera.cfa = CFA::new(pattern);
        let photometric = RawPhotometricInterpretation::Cfa(CFAConfig::new_from_camera(&camera));
        let levels = [100u16, 200, 300, 400];
        let pixels = (0..258 * 258)
            .map(|i| {
                let b = levels[(i / 258 % 2) * 2 + i % 2];
                b + (4100 - b) / 4
            })
            .collect();
        RawImage::new(
            camera,
            PixU16::new_with(pixels, 258, 258),
            1,
            [2., 1., 1.5, 1.],
            photometric,
            Some(BlackLevel::new(&levels, 2, 2, 1)),
            Some(WhiteLevel::new(vec![4100])),
            false,
        )
    }
    #[test]
    fn every_bayer_pattern_aligns_without_moving_sensor_metadata() {
        for pattern in ["RGGB", "BGGR", "GBRG", "GRBG"] {
            let raw = sensor(pattern);
            let a = area(&raw).unwrap();
            let mosaic =
                normalized_mosaic(&raw, a, &Matrix3::identity(), &DenoiseJob::testing()).unwrap();
            assert!(mosaic.iter().all(|v| (*v - 0.25).abs() < 1e-6));
            assert_eq!((raw.width, raw.height), (258, 258));
        }
    }
    #[test]
    fn odd_active_area_black_pattern_is_rejected_before_inference() {
        use rawler::imgop::{Dim2, Point, Rect};
        let mut raw = sensor("RGGB");
        raw.active_area = Some(Rect::new(Point::new(1, 1), Dim2::new(257, 257)));
        assert!(
            area(&raw)
                .unwrap_err()
                .to_string()
                .contains("black-level layout")
        );
        raw.blacklevel = BlackLevel::new(&[100_u16; 4], 2, 2, 1);
        assert!(area(&raw).is_ok());
    }

    #[test]
    fn malvar_matches_published_small_image_including_reflected_edges() {
        let input = [
            0.30980393, 0.36078432, 0.30588236, 0.3764706, 0.35686275, 0.39607844, 0.36078432,
            0.40000001,
        ];
        let expected = [
            [0.30980393, 0.31666668, 0.32941177],
            [0.33039216, 0.36078432, 0.38112746],
            [0.30588236, 0.32794118, 0.34877452],
            [0.36274511, 0.3764706, 0.38480393],
            [0.34828432, 0.35686275, 0.36568628],
            [0.35318628, 0.38186275, 0.39607844],
            [0.3379902, 0.36078432, 0.3754902],
            [0.37769609, 0.39558825, 0.40000001],
        ];
        let actual = malvar(&input, 4, 2, &DenoiseJob::testing()).unwrap();
        for (i, pixel) in expected.iter().enumerate() {
            for c in 0..3 {
                assert!((actual[c * 8 + i] as f64 - pixel[c]).abs() < 0.0002);
            }
        }
    }
    /// Mean of each CFA colour (R, G, B) of the active area, normalised by black/white. The
    /// 64-pixel border is skipped: the whole-image low-pass reaches 62 pixels past an edge.
    fn channel_means(raw: &RawImage, a: Area) -> [f64; 3] {
        channel_means_where(raw, a, |x, y| {
            (64..a.w - 64).contains(&x) && (64..a.h - 64).contains(&y)
        })
    }
    fn channel_means_where(
        raw: &RawImage,
        a: Area,
        wanted: impl Fn(usize, usize) -> bool,
    ) -> [f64; 3] {
        let data = raw.data.as_f32();
        let (mut sum, mut count) = ([0f64; 3], [0f64; 3]);
        for y in 0..a.h {
            for x in (0..a.w).filter(|x| wanted(*x, y)) {
                let c = match (y % 2, x % 2) {
                    (0, 0) => 0,
                    (1, 1) => 2,
                    _ => 1,
                };
                let b = black(raw, a.y + y, a.x + x);
                let white = raw.whitelevel.0[0] as f32;
                sum[c] += ((data[(a.y + y) * raw.width + a.x + x] - b) / (white - b)) as f64;
                count[c] += 1.;
            }
        }
        [sum[0] / count[0], sum[1] / count[1], sum[2] / count[2]]
    }
    /// Run the pipeline around the model on a synthetic Bayer frame, with a 5x5 box blur standing
    /// in for the model. `scene` gives the camera's R, G, B at a pixel; 1 is white, where the
    /// sensor ends. Returns the frame before and after.
    fn denoise_scene(
        scene: impl Fn(usize, usize) -> [f64; 3],
        noise: f64,
    ) -> (RawImage, RawImage, Area) {
        // Rec2020 from a camera whose red is strong and blue weak (the matrix has no white balance).
        let matrix = Matrix3::from_row_slice(&[
            1.861, 0.036, -0.115, -0.125, 1.488, -0.762, -0.031, -0.42, 2.127,
        ]);
        let mut raw = sensor("RGGB");
        let a = area(&raw).unwrap();
        let mut state = 0x2545_f491_4f6c_dd1du64;
        let mut data = raw.data.as_f32().into_owned();
        for y in 0..a.h {
            for x in 0..a.w {
                state = state
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                // Sum of two uniforms, scaled to a standard deviation of `noise`.
                let u = (state >> 40) as f64 / (1u64 << 24) as f64;
                let v = ((state >> 8) & 0xff_ffff) as f64 / (1u64 << 24) as f64;
                let n = (u + v - 1.) * 6f64.sqrt() * noise;
                let c = match (y % 2, x % 2) {
                    (0, 0) => 0,
                    (1, 1) => 2,
                    _ => 1,
                };
                let b = black(&raw, a.y + y, a.x + x);
                data[(a.y + y) * raw.width + a.x + x] =
                    b + ((scene(x, y)[c] + n).min(1.) * (4100. - b as f64)) as f32;
            }
        }
        raw.data = RawImageData::Float(data);
        let before = raw.clone();
        let job = DenoiseJob::testing();
        let mosaic = normalized_mosaic(&raw, a, &matrix, &job).unwrap();
        let rgb = model_input(&malvar(&mosaic, a.w, a.h, &job).unwrap());
        let mut blurred = rgb.clone();
        for (plane, out) in rgb.chunks(a.w * a.h).zip(blurred.chunks_mut(a.w * a.h)) {
            for y in 0..a.h {
                for x in 0..a.w {
                    let mut sum = 0.;
                    for dy in -2isize..=2 {
                        for dx in -2isize..=2 {
                            let yy = (y as isize + dy).clamp(0, a.h as isize - 1) as usize;
                            let xx = (x as isize + dx).clamp(0, a.w as isize - 1) as usize;
                            sum += plane[yy * a.w + xx].to_f32();
                        }
                    }
                    out[y * a.w + x] = f16::from_f32(sum / 25.);
                }
            }
        }
        restore_sensor(&mut raw, a, &matrix, blurred, None, &job).unwrap();
        (before, raw, a)
    }
    /// Channel means must survive: a denoiser only removes zero-mean noise, and the restored low
    /// frequencies must come from the unclamped source, not from the model's [0, 1] input.
    fn identity_denoise_means(signal: [f64; 3], noise: f64) -> ([f64; 3], [f64; 3]) {
        let (before, after, a) = denoise_scene(|_, _| signal, noise);
        (channel_means(&before, a), channel_means(&after, a))
    }
    /// A round light of 24 pixels radius on a dark, warm field (#1204). Compares the means of the
    /// light, of its edge and of the ring 8 to 60 pixels outside it with the original.
    fn a_light_stays_in_its_place(light: [f64; 3]) {
        const RADIUS: f64 = 24.;
        let field = [0.012, 0.014, 0.004];
        let distance = |x: usize, y: usize| (x as f64 - 128.).hypot(y as f64 - 128.);
        let (before, after, a) = denoise_scene(
            |x, y| {
                let share = 1. / (1. + (distance(x, y) - RADIUS).exp());
                std::array::from_fn(|c| field[c] + (light[c] - field[c]) * share)
            },
            0.004,
        );
        let means = |raw: &RawImage, from: f64, to: f64| {
            channel_means_where(raw, a, |x, y| (from..to).contains(&distance(x, y)))
        };
        for (place, from, to, allowed) in [
            ("ring", RADIUS + 8., RADIUS + 60., 0.0015),
            ("edge", RADIUS + 1., RADIUS + 5., 0.025),
            ("light", 0., RADIUS - 4., 0.015),
        ] {
            let (was, is) = (means(&before, from, to), means(&after, from, to));
            for c in 0..3 {
                assert!(
                    (is[c] - was[c]).abs() < allowed,
                    "{place}, channel {c}: {was:?} -> {is:?}"
                );
            }
        }
    }
    #[test]
    fn a_blown_out_lamp_gets_no_glow_and_stays_blown_out() {
        // All three channels full is 1.78, 0.60, 1.68 in Rec2020. Before the fix the field around the
        // lamp got twice its red and more than three times its blue, and the lamp lost a quarter.
        a_light_stays_in_its_place([1., 1., 1.]);
    }
    #[test]
    fn a_saturated_light_gets_no_glow_and_keeps_its_colour() {
        // Blue is 2.0 and green -0.39 in Rec2020: outside the model's range on both sides.
        a_light_stays_in_its_place([0.02, 0.25, 1.]);
    }
    #[test]
    fn a_dim_saturated_light_keeps_its_colour() {
        // Only below black: -0.02, -0.19, 0.82 in Rec2020.
        a_light_stays_in_its_place([0.01, 0.08, 0.4]);
    }
    #[test]
    fn a_bright_sky_with_strong_noise_is_no_lamp() {
        // Red is 0.91 in Rec2020, and many of its noisy pixels are above 1. Taken for lamps,
        // they bring back noise: 0.07 here, where the blur in place of the model leaves 0.03.
        let (_, after, a) = denoise_scene(|_, _| [0.5, 0.8, 0.45], 0.1);
        let data = after.data.as_f32();
        let green: Vec<f64> = (64..a.h - 64)
            .step_by(2)
            .flat_map(|y| (65..a.w - 64).step_by(2).map(move |x| (x, y)))
            .map(|(x, y)| {
                let b = black(&after, a.y + y, a.x + x);
                ((data[(a.y + y) * after.width + a.x + x] - b) / (4100. - b)) as f64
            })
            .collect();
        let mean = green.iter().sum::<f64>() / green.len() as f64;
        let noise =
            (green.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / green.len() as f64).sqrt();
        assert!(noise < 0.05, "{noise}");
    }
    #[test]
    fn a_hard_edge_comes_back_as_it_was_without_a_model() {
        // Dark brick against a bright sky, the edge inside the 2x2 blocks. Undone pixel by pixel,
        // the samples beside the edge were up to a fifth of white off (#1346).
        let matrix = Matrix3::from_row_slice(&[
            1.861, 0.036, -0.115, -0.125, 1.488, -0.762, -0.031, -0.42, 2.127,
        ]);
        let mut raw = sensor("RGGB");
        let a = area(&raw).unwrap();
        let mut data = raw.data.as_f32().into_owned();
        for y in 0..a.h {
            for x in 0..a.w {
                let c = y % 2 + x % 2;
                let light = if x * 2 + y < 381 {
                    [0.02, 0.015, 0.008]
                } else {
                    [0.45, 0.9, 0.6]
                };
                let b = black(&raw, a.y + y, a.x + x);
                data[(a.y + y) * raw.width + a.x + x] = b + light[c] * (4100. - b);
            }
        }
        raw.data = RawImageData::Float(data.clone());
        let job = DenoiseJob::testing();
        let rgb = malvar(
            &normalized_mosaic(&raw, a, &matrix, &job).unwrap(),
            a.w,
            a.h,
            &job,
        )
        .unwrap();
        restore(&mut raw, a, &matrix, &rgb, None, &job).unwrap();
        let after = raw.data.as_f32();
        let worst = data
            .iter()
            .zip(after.iter())
            .map(|(was, is)| (was - is).abs())
            .fold(0., f32::max);
        assert!(worst < 0.1, "{worst} of 4100");
    }
    #[test]
    fn the_way_back_is_exact_for_every_pattern_and_odd_sensor() {
        use rawler::imgop::{Dim2, Point, Rect};
        let matrix = Matrix3::from_row_slice(&[
            1.861, 0.036, -0.115, -0.125, 1.488, -0.762, -0.031, -0.42, 2.127,
        ]);
        let (width, height) = (267usize, 263usize);
        for pattern in ["RGGB", "BGGR", "GBRG", "GRBG"] {
            for (x, y) in [(0, 0), (1, 0), (0, 1), (3, 5)] {
                let mut camera = Camera::new();
                camera.cfa = CFA::new(pattern);
                let photometric =
                    RawPhotometricInterpretation::Cfa(CFAConfig::new_from_camera(&camera));
                let mut raw = RawImage::new(
                    camera,
                    PixU16::new_with(vec![0; width * height], width, height),
                    1,
                    [2., 1., 1.5, 1.],
                    photometric,
                    Some(BlackLevel::new(&[200u16; 4], 2, 2, 1)),
                    Some(WhiteLevel::new(vec![4100])),
                    false,
                );
                raw.active_area = Some(Rect::new(
                    Point::new(x, y),
                    Dim2::new(width - x - 1, height - y - 1),
                ));
                // Noise from below black up to white: nothing is smooth, every pixel differs.
                let mut seed = 7u32;
                let data: Vec<f32> = (0..width * height)
                    .map(|_| {
                        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                        100. + (seed >> 8) as f32 / (1u32 << 24) as f32 * 4000.
                    })
                    .collect();
                raw.data = RawImageData::Float(data.clone());
                let a = area(&raw).unwrap();
                let job = DenoiseJob::testing();
                let mosaic = normalized_mosaic(&raw, a, &matrix, &job).unwrap();
                let rgb = malvar(&mosaic, a.w, a.h, &job).unwrap();
                restore(&mut raw, a, &matrix, &rgb, None, &job).unwrap();
                let after = raw.data.as_f32();
                for (i, (was, is)) in data.iter().zip(after.iter()).enumerate() {
                    let inside = (a.x..a.x + a.w).contains(&(i % width))
                        && (a.y..a.y + a.h).contains(&(i / width));
                    let limit = if inside { 0.02 } else { 0. };
                    assert!(
                        (was - is).abs() <= limit,
                        "{pattern} {x},{y} at {i}: {was} {is}"
                    );
                }
            }
        }
    }
    #[test]
    fn sharpening_reaches_the_shadows_and_leaves_black_and_stars() {
        // The same line, a fifth brighter after sharpening, in the light, in the shadows (a
        // hundredth of white) and in black.
        let (w, h) = (256, 256);
        let job = DenoiseJob::testing();
        let gain = |level: f32, factor: f32| {
            let rgb = vec![f16::from_f32(level); 3 * w * h];
            let sharp: Vec<f16> = (0..3 * w * h)
                .map(|i| {
                    let line = (120..126).contains(&(i % w));
                    f16::from_f32(if line { level * factor } else { level })
                })
                .collect();
            sharpen_gain(&rgb, &sharp, w, h, &job).unwrap()[100 * w + 122].to_f32()
        };
        let [light, shadow, black] = [0.2, 0.01, 0.0001].map(|level| gain(level, 1.2) - 1.);
        assert!(light > 0.15, "{light}");
        assert!(shadow > 0.65 * light, "{shadow} of {light}");
        assert!(black.abs() < 0.02, "{black}");
        // The sharpener may not put out a star.
        assert!(gain(0.2, 0.1) > 0.69, "{}", gain(0.2, 0.1));
    }
    #[test]
    fn sharpening_sets_the_brightness_and_leaves_the_colour() {
        // A line where the sharpener takes red away and adds green and blue, in a warm wall and
        // beside white (#1346).
        let matrix = Matrix3::from_row_slice(&[
            1.861, 0.036, -0.115, -0.125, 1.488, -0.762, -0.031, -0.42, 2.127,
        ]);
        let job = DenoiseJob::testing();
        for (camera, factor) in [
            ([0.2, 0.16, 0.05], [0.5, 1.6, 1.6]),
            ([0.2, 0.16, 0.05], [0.9, 0.4, 0.3]),
            ([0.5, 0.95, 0.6], [0.9, 1.5, 1.5]),
        ] {
            let mut raw = sensor("RGGB");
            let a = area(&raw).unwrap();
            let colour = matrix * Vector3::from(camera);
            let rgb: Vec<f16> = (0..3 * a.w * a.h)
                .map(|i| f16::from_f64(colour[i / (a.w * a.h)]))
                .collect();
            let mut sharp = rgb.clone();
            for (i, v) in sharp.iter_mut().enumerate() {
                if (120..126).contains(&(i % a.w)) {
                    *v = f16::from_f64(v.to_f64() * factor[i / (a.w * a.h)]);
                }
            }
            let gain = sharpen_gain(&rgb, &sharp, a.w, a.h, &job).unwrap();
            let plain: Vec<f32> = rgb.iter().map(|v| v.to_f32()).collect();
            restore(&mut raw, a, &matrix, &plain, Some(&gain), &job).unwrap();
            let data = raw.data.as_f32();
            let at = |x: usize, y: usize| {
                let b = black(&raw, a.y + y, a.x + x);
                ((data[(a.y + y) * raw.width + a.x + x] - b) / (4100. - b)) as f64
            };
            let [red, green, blue] = [at(122, 100), at(123, 100), at(123, 101)];
            assert!((red / green / (camera[0] / camera[1]) - 1.).abs() < 0.01);
            assert!((blue / green / (camera[2] / camera[1]) - 1.).abs() < 0.01);
            assert!(
                green <= 1. && (green / camera[1] - 1.).abs() > 0.04,
                "{green}"
            );
            assert!((at(21, 100) / camera[1] - 1.).abs() < 0.01);
        }
    }
    #[test]
    fn noisy_deep_shadows_keep_their_channel_balance() {
        // Mean 0.5-1.4% of white with 1.5% noise: a third of Rec2020 blue is below zero. Before the
        // fix this read +50% red, +40% green and +100% blue.
        let (before, after) = identity_denoise_means([0.007, 0.014, 0.0055], 0.015);
        for c in 0..3 {
            assert!(
                (after[c] / before[c] - 1.).abs() < 0.05,
                "channel {c}: {before:?} -> {after:?}"
            );
        }
    }
    #[test]
    fn warm_highlights_keep_their_red() {
        // Camera red 0.8 is 1.49 in Rec2020 and is clamped for the model; red must come back.
        let (before, after) = identity_denoise_means([0.8, 0.4, 0.1], 0.004);
        for c in 0..3 {
            assert!(
                (after[c] / before[c] - 1.).abs() < 0.01,
                "channel {c}: {before:?} -> {after:?}"
            );
        }
    }
    #[test]
    fn restore_keeps_inactive_edge_and_black_white_metadata() {
        let mut raw = sensor("BGGR");
        let before = raw.data.as_f32().into_owned();
        let a = area(&raw).unwrap();
        restore(
            &mut raw,
            a,
            &Matrix3::identity(),
            &vec![0.25; 3 * a.w * a.h],
            None,
            &DenoiseJob::testing(),
        )
        .unwrap();
        assert_eq!(raw.data.as_f32()[0], before[0]);
        assert_eq!(black_levels(&raw.blacklevel), vec![100., 200., 300., 400.]);
        assert_eq!(raw.whitelevel.0, vec![4100]);
        let b = black(&raw, a.y, a.x);
        let expected = b + 0.25 * (4100. - b);
        assert!((raw.data.as_f32()[a.y * raw.width + a.x] - expected).abs() < 0.001);
    }
    #[test]
    fn sensor_dng_roundtrip_preserves_cfa_crop_levels_and_orientation() {
        use rawler::imgop::{Dim2, Point, Rect};
        let mut raw = sensor("BGGR");
        raw.clean_make = "RapidRoom".into();
        raw.clean_model = "Test Bayer".into();
        raw.active_area = Some(Rect::new(Point::new(2, 2), Dim2::new(256, 256)));
        raw.crop_area = Some(Rect::new(Point::new(4, 4), Dim2::new(252, 250)));
        raw.camera.color_matrix.insert(
            rawler::imgop::xyz::Illuminant::D65,
            vec![1., 0., 0., 0., 1., 0., 0., 0., 1.],
        );
        raw.data = RawImageData::Float(raw.data.as_f32().into_owned());
        let exif = rawler::exif::Exif {
            orientation: Some(6),
            iso_speed: Some(12800),
            ..Default::default()
        };
        let metadata = rawler::decoders::RawMetadata {
            exif,
            make: raw.clean_make.clone(),
            model: raw.clean_model.clone(),
            lens: None,
            unique_image_id: None,
            rating: None,
        };
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sensor.dng");
        write_dng(
            &path,
            &raw,
            &metadata,
            rawler::dng::DngCompression::Uncompressed,
            None,
        )
        .unwrap();
        let bytes = fs::read(path).unwrap();
        let source = RawSource::new_from_slice(&bytes);
        let decoder = crate::decode::rapidroom_raw_size::get_decoder(&source).unwrap();
        let restored = decoder
            .raw_image(&source, &RawDecodeParams::default(), false)
            .unwrap();
        assert_eq!(restored.active_area, raw.active_area);
        assert_eq!(restored.crop_area, raw.crop_area);
        assert_eq!(
            black_levels(&restored.blacklevel),
            black_levels(&raw.blacklevel)
        );
        assert_eq!(restored.whitelevel.0, raw.whitelevel.0);
        assert_eq!(orientation_tag(restored.orientation), 6);
        assert_eq!(restored.data.as_f32().as_ref(), raw.data.as_f32().as_ref());
        let RawPhotometricInterpretation::Cfa(config) = restored.photometric else {
            panic!("CFA became RGB");
        };
        assert_eq!(config.cfa.color_at(0, 0), 2);
        assert_eq!(config.cfa.color_at(1, 1), 0);
    }

    #[test]
    fn sensor_dng_names_its_black_level_and_no_masked_areas() {
        use rawler::imgop::{Dim2, Point, Rect};
        let mut raw = sensor("RGGB");
        raw.active_area = Some(Rect::new(Point::new(8, 2), Dim2::new(250, 256)));
        raw.blackareas = vec![Rect::new(Point::new(0, 2), Dim2::new(6, 256))];
        raw.camera.color_matrix.insert(
            rawler::imgop::xyz::Illuminant::D65,
            vec![1., 0., 0., 0., 1., 0., 0., 0., 1.],
        );
        raw.data = RawImageData::Float(raw.data.as_f32().into_owned());
        // Like a DNG of a Canon EOS 30D: the black level is 0, and every row has its own on top.
        let rows = vec![rawler::formats::tiff::SRational::new(128, 1); 256];
        for black in [
            raw.blacklevel.clone(),
            BlackLevel::new(&[0u16], 1, 1, 1).with_deltas(Vec::new(), rows),
        ] {
            raw.blacklevel = black;
            let metadata = rawler::decoders::RawMetadata {
                exif: Default::default(),
                make: "RapidRoom".into(),
                model: "Test Bayer".into(),
                lens: None,
                unique_image_id: None,
                rating: None,
            };
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("sensor.dng");
            let uncompressed = rawler::dng::DngCompression::Uncompressed;
            write_dng(&path, &raw, &metadata, uncompressed, None).unwrap();
            let bytes = fs::read(path).unwrap();
            let source = RawSource::new_from_slice(&bytes);
            let copy = crate::decode::rapidroom_raw_size::get_decoder(&source)
                .unwrap()
                .raw_image(&source, &RawDecodeParams::default(), false)
                .unwrap();
            assert!(copy.blackareas.is_empty(), "{:?}", copy.blackareas);
            assert_eq!(copy.active_area, raw.active_area);
            assert_eq!(copy.blacklevel.levels, raw.blacklevel.levels);
            assert_eq!(copy.blacklevel.delta_v, raw.blacklevel.delta_v);
            assert_eq!(copy.whitelevel.0, raw.whitelevel.0);
            assert_eq!(copy.data.as_f32().as_ref(), raw.data.as_f32().as_ref());
        }
    }
    #[test]
    fn corrupt_or_wrong_identity_cache_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let pixels = dir.path().join("sensor.dng");
        fs::write(&pixels, b"sensor data").unwrap();
        let record = CacheRecord {
            key: "settings-a".into(),
            hash: blake3::hash(b"sensor data").to_hex().to_string(),
        };
        fs::write(
            dir.path().join("cache.json"),
            serde_json::to_vec(&record).unwrap(),
        )
        .unwrap();
        assert!(cache_hit(dir.path(), "settings-a").is_some());
        assert!(cache_hit(dir.path(), "settings-b").is_none());
        fs::write(pixels, b"corrupted sensor data").unwrap();
        assert!(cache_hit(dir.path(), "settings-a").is_none());
    }
    #[test]
    fn cancellation_stops_preprocessing_and_raw_decode_token() {
        let job = DenoiseJob::testing();
        let token = job.decode_cancel_token();
        job.cancel_for_test();
        assert_ne!(token.0.load(std::sync::atomic::Ordering::SeqCst), token.1);
        assert!(malvar(&[0.25; 8], 4, 2, &job).is_err());
    }
    #[test]
    #[ignore = "Local model integration; set RAPIDROOM_TREE_MODELS, under flock"]
    fn real_model_tile_smoke() {
        let root = PathBuf::from(std::env::var("RAPIDROOM_TREE_MODELS").unwrap());
        let input = vec![f16::from_f32(0.2); 3 * TILE * TILE];
        for model in [&BEST, &FAST, &SHARPEN] {
            let session = onnx_cpu_session(&root.join(model.file)).unwrap().session;
            let output = infer(
                &input,
                TILE,
                TILE,
                12800,
                &session,
                model.name,
                &DenoiseJob::testing(),
            )
            .unwrap();
            assert_eq!(output.len(), input.len());
            assert!(output.iter().all(|v| v.is_finite()));
            println!("{}: CPU float16 model tile passed", model.name);
            let job = DenoiseJob::testing_cancel_on_progress();
            assert!(
                infer(
                    &vec![f16::from_f32(0.2); 3 * 448 * TILE],
                    448,
                    TILE,
                    12800,
                    &session,
                    model.name,
                    &job
                )
                .is_err()
            );
            assert!(job.is_cancelled());
            println!(
                "{}: cancellation stopped before the second tile",
                model.name
            );
        }
    }

    #[test]
    #[ignore = "Local CPU thread tuning; set RAPIDROOM_TREE_MODELS and RAPIDROOM_TREE_SAMPLES, under flock"]
    fn real_cpu_thread_sweep() {
        let root = PathBuf::from(std::env::var("RAPIDROOM_TREE_MODELS").unwrap());
        let input = vec![f16::from_f32(0.2); 3 * TILE * TILE];
        let mut timings = Vec::new();
        for threads in [1, 2, 4, 8] {
            for model in [&FAST, &BEST, &SHARPEN] {
                let session = Arc::new(Mutex::new(DenoiseSession::OnnxRuntime(
                    crate::ai::models::session_builder()
                        .unwrap()
                        .with_intra_threads(threads)
                        .unwrap()
                        .commit_from_file(root.join(model.file))
                        .unwrap(),
                )));
                let job = DenoiseJob::testing();
                infer(&input, TILE, TILE, 12800, &session, model.name, &job).unwrap();
                let start = std::time::Instant::now();
                for _ in 0..10 {
                    infer(&input, TILE, TILE, 12800, &session, model.name, &job).unwrap();
                }
                let row = serde_json::json!({"threads":threads,"model":model.file,"seconds_per_tile":start.elapsed().as_secs_f64()/10.});
                println!("{row}");
                timings.push(row);
            }
        }
        fs::write(
            PathBuf::from(std::env::var("RAPIDROOM_TREE_SAMPLES").unwrap())
                .join("cpu-threads.json"),
            serde_json::to_vec_pretty(&timings).unwrap(),
        )
        .unwrap();
    }

    #[test]
    #[ignore = "Local real-RAW/model integration; set RAPIDROOM_TREE_RAW and RAPIDROOM_TREE_MODELS, under flock"]
    fn real_raw_chain_cache_smoke() {
        #[cfg(all(
            feature = "native-openvino",
            target_os = "linux",
            target_arch = "x86_64"
        ))]
        if let Some(resources) = std::env::var_os("RAPIDROOM_OPENVINO_RESOURCES") {
            crate::ai::openvino_runtime::configure(Path::new(&resources));
            assert!(
                crate::ai::openvino_runtime::has_cpu()
                    || crate::ai::openvino_runtime::direct().is_some()
            );
        }

        let source = std::env::var("RAPIDROOM_TREE_RAW").unwrap();
        let root = PathBuf::from(std::env::var("RAPIDROOM_TREE_MODELS").unwrap());
        let bytes = fs::read(source).unwrap();
        let cache = tempfile::Builder::new()
            .prefix("tree-91-")
            .tempdir_in(std::env::var("RAPIDROOM_TREE_SAMPLES").unwrap())
            .unwrap();
        let fast =
            std::env::var("RAPIDROOM_TREE_PRESET").unwrap_or_else(|_| "fast".into()) == "fast";
        let sharpen =
            std::env::var("RAPIDROOM_TREE_SHARPEN").unwrap_or_else(|_| "on".into()) == "on";
        let mut wanted = vec![if fast { &FAST } else { &BEST }];
        if sharpen {
            wanted.push(&SHARPEN);
        }
        let models = wanted
            .into_iter()
            .map(|m| model_session(&root.join(m.file)).unwrap())
            .collect::<Models>();
        let job = DenoiseJob::testing();
        let started = std::time::Instant::now();
        let path = cached_sensor_at(&bytes, cache.path(), fast, sharpen, &models, &job).unwrap();
        let inference_seconds = started.elapsed().as_secs_f64();
        let started = std::time::Instant::now();
        let before = fs::metadata(&path).unwrap().modified().unwrap();
        let hit = cached_sensor_at(&bytes, cache.path(), fast, sharpen, &models, &job).unwrap();
        assert_eq!(hit, path);
        assert_eq!(fs::metadata(&hit).unwrap().modified().unwrap(), before);
        let cache_seconds = started.elapsed().as_secs_f64();
        assert!(cached_sensor_at(&bytes, cache.path(), !fast, sharpen, &Vec::new(), &job).is_err());
        assert!(cached_sensor_at(&bytes, cache.path(), fast, !sharpen, &Vec::new(), &job).is_err());
        let output = fs::read(path).unwrap();
        let source = RawSource::new_from_slice(&output);
        let decoder = crate::decode::rapidroom_raw_size::get_decoder(&source).unwrap();
        let raw = decoder
            .raw_image(&source, &RawDecodeParams::default(), false)
            .unwrap();
        assert!(matches!(raw.data, RawImageData::Float(_)));
        assert!(raw.data.as_f32().iter().all(|v| v.is_finite()));
        let metadata = decoder
            .raw_metadata(&source, &RawDecodeParams::default())
            .unwrap();
        assert!(
            metadata
                .exif
                .iso_speed
                .or(metadata.exif.iso_speed_ratings.map(u32::from))
                .is_some()
        );
        let original_source = RawSource::new_from_slice(&bytes);
        let original_decoder =
            crate::decode::rapidroom_raw_size::get_decoder(&original_source).unwrap();
        let original_metadata = original_decoder
            .raw_metadata(&original_source, &RawDecodeParams::default())
            .unwrap();
        let original = original_decoder
            .raw_image(&original_source, &RawDecodeParams::default(), false)
            .unwrap();
        let iso = |m: &rawler::decoders::RawMetadata| {
            m.exif.iso_speed.or(m.exif.iso_speed_ratings.map(u32::from))
        };
        assert_eq!(iso(&metadata), iso(&original_metadata));
        assert_eq!(metadata.make, original_metadata.make);
        assert_eq!(metadata.model, original_metadata.model);
        assert_eq!(
            orientation_tag(raw.orientation),
            original_metadata
                .exif
                .orientation
                .unwrap_or_else(|| orientation_tag(original.orientation))
        );
        assert_eq!((raw.width, raw.height), (original.width, original.height));
        assert_eq!(raw.active_area, original.active_area);
        assert_eq!(raw.crop_area, original.crop_area);
        assert_eq!(
            black_levels(&raw.blacklevel),
            black_levels(&original.blacklevel)
        );
        assert_eq!(raw.whitelevel.0, original.whitelevel.0);
        assert!(
            raw.wb_coeffs
                .iter()
                .zip(original.wb_coeffs)
                .all(|(a, b)| (a.is_nan() && b.is_nan()) || (*a - b).abs() < 0.0001)
        );
        let name = format!(
            "{}-{}",
            if fast { "fast" } else { "best" },
            if sharpen { "sharpen" } else { "plain" }
        );
        let samples = PathBuf::from(std::env::var("RAPIDROOM_TREE_SAMPLES").unwrap());
        fs::write(samples.join(format!("{name}.dng")), output).unwrap();
        let report = serde_json::json!({"preset":name,"inference_seconds":inference_seconds,"cache_seconds":cache_seconds,"shape":[raw.width,raw.height],"matrix":colour_matrix(&original).unwrap().as_slice(),"metadata_preserved":true,"cache_hit":true,"setting_invalidation":true});
        fs::write(
            samples.join(format!("{name}.json")),
            serde_json::to_vec_pretty(&report).unwrap(),
        )
        .unwrap();
        println!("{report}");
    }
}
