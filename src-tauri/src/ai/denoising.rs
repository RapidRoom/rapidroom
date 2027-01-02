#[path = "denoise_queue.rs"]
pub mod queue;
use crate::app::settings::load_settings;
use crate::app::state::AppState;
use crate::decode::formats::is_raw_file;
use crate::decode::image_loader::load_base_image_from_bytes;
use crate::library::sidecars::parse_virtual_path;
use crate::library::thumbnails::RawCurve;
use crate::metadata::sidecar::write_new_sidecar;
use base64::{Engine as _, engine::general_purpose};
use image::{DynamicImage, GenericImageView, ImageFormat, Rgb, Rgb32FImage};
use ort::session::RunOptions;
use rayon::prelude::*;
use std::cmp::Ordering;
use std::collections::HashMap;
use std::fs;
use std::hash::{Hash, Hasher};
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::atomic::{
    AtomicBool, AtomicI64, AtomicU64, AtomicUsize, Ordering as AtomicOrdering,
};
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Emitter, Manager};

pub const DENOISE_CANCELLED: &str = "Denoise cancelled";

type EventSink = Arc<dyn Fn(&str, serde_json::Value) + Send + Sync>;
pub enum DenoisedOutput {
    Image(DynamicImage),
    Raw(Vec<u8>),
}

impl DenoisedOutput {
    fn extension(&self, is_raw: bool) -> &'static str {
        match self {
            Self::Raw(_) => "dng",
            Self::Image(_) if is_raw => "tiff",
            Self::Image(_) => "png",
        }
    }
}

pub type DenoiseResult = Arc<Mutex<Option<StoredResult>>>;

pub struct StoredResult {
    job_id: u64,
    // A result being saved keeps its job ID but transfers ownership of the image.
    output: Option<DenoisedOutput>,
}

#[derive(Default)]
struct CancelToken {
    decode_cancel: Arc<AtomicUsize>,
    started: AtomicBool,
    cancelled: AtomicBool,
    run_options: Mutex<Option<Arc<RunOptions>>>,
}

impl CancelToken {
    fn cancel(&self) {
        self.cancelled.store(true, AtomicOrdering::SeqCst);
        self.decode_cancel.fetch_add(1, AtomicOrdering::SeqCst);
        if let Some(run_options) = self.run_options.lock().unwrap().as_ref() {
            let _ = run_options.terminate();
        }
    }
}

#[derive(Default)]
pub struct DenoiseJobs {
    next_id: AtomicU64,
    active: Mutex<HashMap<u64, Arc<CancelToken>>>,
}

impl DenoiseJobs {
    pub fn create(&self) -> u64 {
        let id = self.next_id.fetch_add(1, AtomicOrdering::SeqCst) + 1;
        self.active.lock().unwrap().insert(id, Arc::default());
        id
    }

    pub fn cancel(&self, id: u64) {
        if let Some(token) = self.active.lock().unwrap().remove(&id) {
            token.cancel();
        }
    }

    fn start(&self, id: u64, sink: Option<EventSink>) -> Option<DenoiseJob> {
        let token = self.active.lock().unwrap().get(&id).cloned()?;
        if token.started.swap(true, AtomicOrdering::SeqCst) {
            return None;
        }
        Some(DenoiseJob { id, token, sink })
    }

    fn finish(&self, id: u64) {
        self.active.lock().unwrap().remove(&id);
    }
}

pub struct DenoiseJob {
    pub id: u64,
    token: Arc<CancelToken>,
    sink: Option<EventSink>,
}

impl DenoiseJob {
    /// A job with no events and no cancellation, for callers outside the denoise queue.
    pub fn detached() -> Self {
        Self {
            id: 0,
            token: Arc::default(),
            sink: None,
        }
    }

    #[cfg(test)]
    pub(crate) fn testing() -> Self {
        Self {
            id: 1,
            token: Arc::default(),
            sink: None,
        }
    }
    #[cfg(test)]
    pub(crate) fn testing_cancel_on_progress() -> Self {
        let token = Arc::new(CancelToken::default());
        let cancellation = token.clone();
        Self {
            id: 1,
            token,
            sink: Some(Arc::new(move |_, _| cancellation.cancel())),
        }
    }

    #[cfg(test)]
    pub(crate) fn cancel_for_test(&self) {
        self.token.cancel();
    }

    pub fn decode_cancel_token(&self) -> (Arc<AtomicUsize>, usize) {
        (self.token.decode_cancel.clone(), 0)
    }

    pub fn is_cancelled(&self) -> bool {
        self.token.cancelled.load(AtomicOrdering::SeqCst)
    }

    pub fn check(&self) -> Result<(), String> {
        if self.is_cancelled() {
            Err(DENOISE_CANCELLED.to_string())
        } else {
            Ok(())
        }
    }

    fn emit(&self, event: &str, mut payload: serde_json::Value) {
        if let Some(sink) = &self.sink {
            payload["jobId"] = self.id.into();
            sink(event, payload);
        }
    }

    pub fn progress(&self, message: impl Into<String>) {
        self.emit(
            "denoise-progress",
            serde_json::json!({ "message": message.into() }),
        );
    }

    fn error(&self, message: String) {
        self.emit("denoise-error", serde_json::json!({ "message": message }));
    }

    /// Lets `cancel_denoise` terminate an ONNX run that is already in progress.
    pub fn attach_run_options(&self, run_options: Arc<RunOptions>) -> Result<(), String> {
        *self.token.run_options.lock().unwrap() = Some(run_options);
        self.check()
    }
}

struct ProgressReporter<'a> {
    counter: &'a Arc<AtomicUsize>,
    total_work: usize,
    job: Option<&'a DenoiseJob>,
}

impl ProgressReporter<'_> {
    fn is_cancelled(&self) -> bool {
        self.job.is_some_and(DenoiseJob::is_cancelled)
    }
}

const BLOCK_SIZE: usize = 8;
const BLOCK_AREA: usize = 64;
const MAX_GROUP_SIZE: usize = 16;
const STRIDE: usize = 6;
const SEARCH_WINDOW: usize = 19;
const FIXED_POINT_SCALE: f32 = 100_000.0;

#[derive(Clone, Copy)]
struct Bm3dParams {
    sigma: f32,
    hard_th_lambda: f32,
    max_dist_hard: f32,
    chroma_sigma_scale: f32,
}

impl Bm3dParams {
    fn from_intensity(i: f32) -> Self {
        let val = i.clamp(0.001, 1.0);
        Self {
            sigma: val * 80.0,
            hard_th_lambda: 2.0 + (val * 2.5),
            max_dist_hard: 3000.0 + (val * 20000.0),
            chroma_sigma_scale: 1.8,
        }
    }
}

fn event_sink(app_handle: &AppHandle) -> EventSink {
    let app_handle = app_handle.clone();
    Arc::new(move |event, payload| {
        let _ = app_handle.emit(event, payload);
    })
}

#[derive(Clone)]
enum DenoiseModels {
    Basic,
    LegacyAi(Arc<Mutex<crate::ai::models::ModelSession>>),
    Tree {
        sessions: crate::ai::tree_denoise::Models,
        fast: bool,
        sharpen: bool,
    },
    Okeinla(crate::ai::tree_denoise::ModelSession),
}

struct DenoiseOptions {
    intensity: f32,
    method: String,
    sharpen: bool,
    exposure_policies: HashMap<String, serde_json::Value>,
    /// The person agreed to download a model that needs explicit consent (Okeinla).
    allow_model_download: bool,
}

fn selected_exposure_policy(
    path: &str,
    overrides: &HashMap<String, serde_json::Value>,
) -> serde_json::Value {
    overrides.get(path).cloned().unwrap_or_else(|| {
        let (_, sidecar) = parse_virtual_path(path);
        crate::metadata::sidecar::load_sidecar(&sidecar).adjustments
    })
}

async fn denoise_session(
    options: &DenoiseOptions,
    job: &DenoiseJob,
    app_handle: &AppHandle,
    state: &AppState,
) -> Result<DenoiseModels, String> {
    let (method, sharpen) = (options.method.as_str(), options.sharpen);
    if method == "okeinla" {
        let session =
            crate::ai::okeinla_denoise::model(app_handle, state, job, options.allow_model_download)
                .await
                .map_err(|e| e.to_string())?;
        return Ok(DenoiseModels::Okeinla(session));
    }
    if matches!(method, "tree_best" | "tree_fast") {
        let fast = method == "tree_fast";
        let sessions = crate::ai::tree_denoise::models(app_handle, state, fast, sharpen, job)
            .await
            .map_err(|e| e.to_string())?;
        return Ok(DenoiseModels::Tree {
            sessions,
            fast,
            sharpen,
        });
    }
    if method != "ai" {
        return Ok(DenoiseModels::Basic);
    }
    let session = crate::ai::models::get_or_init_denoise_model(
        app_handle,
        &state.ai_state,
        &state.ai_init_lock,
    )
    .await
    .map_err(|e| e.to_string())?;
    job.check()?;
    Ok(DenoiseModels::LegacyAi(session))
}

fn store_result(
    slot: &DenoiseResult,
    job: &DenoiseJob,
    image: DenoisedOutput,
) -> Result<(), String> {
    let mut slot = slot.lock().unwrap();
    job.check()?;
    if slot.as_ref().is_some_and(|stored| stored.job_id > job.id) {
        return Err(DENOISE_CANCELLED.to_string());
    }
    *slot = Some(StoredResult {
        job_id: job.id,
        output: Some(image),
    });
    Ok(())
}

#[tauri::command]
pub fn create_denoise_job(state: tauri::State<'_, AppState>) -> u64 {
    state.denoise_jobs.create()
}

fn cancel_job(jobs: &DenoiseJobs, result: &DenoiseResult, job_id: u64) {
    jobs.cancel(job_id);
    let mut result = result.lock().unwrap();
    if result
        .as_ref()
        .is_some_and(|stored| stored.job_id == job_id)
    {
        *result = None;
    }
}

#[tauri::command]
pub fn cancel_denoise(job_id: u64, state: tauri::State<'_, AppState>) {
    cancel_job(&state.denoise_jobs, &state.denoise_result, job_id);
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn apply_denoising(
    job_id: u64,
    path: String,
    intensity: f32,
    method: String,
    sharpen: Option<bool>,
    exposure_policies: Option<HashMap<String, serde_json::Value>>,
    allow_model_download: Option<bool>,
    app_handle: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
) -> Result<(), String> {
    let Some(job) = state
        .denoise_jobs
        .start(job_id, Some(event_sink(&app_handle)))
    else {
        return Ok(());
    };
    let result = run_single_denoise(
        job,
        path,
        DenoiseOptions {
            intensity,
            method,
            sharpen: sharpen.unwrap_or(true),
            exposure_policies: exposure_policies.unwrap_or_default(),
            allow_model_download: allow_model_download.unwrap_or(false),
        },
        app_handle,
        &state,
    )
    .await;
    state.denoise_jobs.finish(job_id);
    match result {
        Err(e) if e == DENOISE_CANCELLED => Ok(()),
        other => other,
    }
}

async fn run_single_denoise(
    job: DenoiseJob,
    path: String,
    options: DenoiseOptions,
    app_handle: AppHandle,
    state: &AppState,
) -> Result<(), String> {
    let ai_session = denoise_session(&options, &job, &app_handle, state).await?;
    let denoise_result_handle = state.denoise_result.clone();

    tokio::task::spawn_blocking(move || {
        let outcome = denoise_image(&path, &options, &app_handle, ai_session, &job).and_then(
            |(image, original, raw)| {
                let payload = build_previews(&image, original, &job)?;
                store_result(
                    &denoise_result_handle,
                    &job,
                    raw.map_or_else(|| DenoisedOutput::Image(image), DenoisedOutput::Raw),
                )?;
                job.emit("denoise-complete", payload);
                Ok(())
            },
        );
        if let Err(e) = outcome
            && e != DENOISE_CANCELLED
        {
            job.error(e);
        }
    })
    .await
    .map_err(|e| format!("Denoising task failed: {}", e))
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn batch_denoise_images(
    job_id: u64,
    paths: Vec<String>,
    intensity: f32,
    method: String,
    sharpen: Option<bool>,
    exposure_policies: Option<HashMap<String, serde_json::Value>>,
    allow_model_download: Option<bool>,
    app_handle: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
) -> Result<Vec<String>, String> {
    let Some(job) = state
        .denoise_jobs
        .start(job_id, Some(event_sink(&app_handle)))
    else {
        return Ok(Vec::new());
    };
    let result = run_batch_denoise(
        job,
        paths,
        DenoiseOptions {
            intensity,
            method,
            sharpen: sharpen.unwrap_or(true),
            exposure_policies: exposure_policies.unwrap_or_default(),
            allow_model_download: allow_model_download.unwrap_or(false),
        },
        app_handle,
        &state,
    )
    .await;
    state.denoise_jobs.finish(job_id);
    match result {
        Err(e) if e == DENOISE_CANCELLED => Ok(Vec::new()),
        other => other,
    }
}

async fn run_batch_denoise(
    job: DenoiseJob,
    paths: Vec<String>,
    options: DenoiseOptions,
    app_handle: AppHandle,
    state: &AppState,
) -> Result<Vec<String>, String> {
    crate::library::file_ops::ensure_card_writable_for_paths(&paths)?;
    let ai_session = denoise_session(&options, &job, &app_handle, state).await?;

    tokio::task::spawn_blocking(move || {
        run_batch(&job, &paths, |path| {
            denoise_for_save(
                path,
                &options,
                &app_handle,
                ai_session.clone(),
                &job,
                load_settings(app_handle.clone()).unwrap_or_default(),
                None,
            )
        })
    })
    .await
    .map_err(|e| format!("Batch denoising task failed: {}", e))
}

/// Stops at the first file after cancellation. Files already finished are kept; the file being
/// written goes to a hidden partial file that is removed, so no output is ever left half-written.
fn run_batch(
    job: &DenoiseJob,
    paths: &[String],
    mut denoise: impl FnMut(&str) -> Result<DenoisedOutput, String>,
) -> Vec<String> {
    let mut results = Vec::new();

    for (i, path_str) in paths.iter().enumerate() {
        if job.is_cancelled() {
            break;
        }
        job.emit(
            "denoise-batch-progress",
            serde_json::json!({
                "current": i + 1,
                "total": paths.len(),
                "path": path_str
            }),
        );

        let (source_path, source_sidecar_path) = parse_virtual_path(path_str);
        let real_path = source_path.to_string_lossy().to_string();

        let image = match denoise(path_str) {
            Ok(image) => image,
            Err(e) if e == DENOISE_CANCELLED => break,
            Err(e) => {
                job.error(format!("Failed to denoise {}: {}", real_path, e));
                continue;
            }
        };

        let parent_dir = source_path.parent().unwrap_or(Path::new(""));
        let stem = source_path
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy();

        let is_raw = is_raw_file(&real_path);
        let output_path = match write_denoised_output(
            &image,
            parent_dir,
            &format!("{}_Denoised", stem),
            is_raw,
            Some(job),
        ) {
            Ok(path) => path,
            Err(e) if e == DENOISE_CANCELLED => break,
            Err(e) => {
                job.error(format!("Failed to save {}: {}", real_path, e));
                continue;
            }
        };

        let developed = is_raw && matches!(image, DenoisedOutput::Image(_));
        if let Err(e) = copy_edits_to_output(&source_sidecar_path, &output_path, developed) {
            log::warn!("Failed to copy sidecar file for denoised image: {}", e);
        }

        let _ = crate::metadata::exif_processing::write_rrexif_sidecar(&real_path, &output_path);
        crate::export::derivatives::record(
            &output_path,
            Path::new(&real_path),
            crate::export::derivatives::DerivativeKind::Denoise,
        );

        results.push(output_path.to_string_lossy().to_string());
    }

    results
}

fn denoised_sidecar_contents(source: &Path) -> std::io::Result<Vec<u8>> {
    let bytes = crate::library::file_ops::copied_sidecar_without_stack(source)?;
    Ok(match serde_json::from_slice::<serde_json::Value>(&bytes) {
        Ok(serde_json::Value::Object(mut metadata)) if metadata.contains_key("denoise") => {
            metadata.remove("denoise");
            serde_json::to_vec_pretty(&metadata).map_err(std::io::Error::other)?
        }
        _ => bytes,
    })
}

#[cfg(test)]
fn copy_denoised_sidecar(source: &Path, destination: &Path) -> std::io::Result<()> {
    let contents = denoised_sidecar_contents(source)?;
    // The regular atomic writer preserves any queue state already owned by the target.
    crate::library::file_ops::write_file_atomic(destination, &contents)?;
    fs::set_permissions(destination, fs::metadata(source)?.permissions())
}

/// Gives a freshly written output the source's edits. A `developed` output already has the raw's
/// tone mapper in it, so neither the edits, nor a snapshot, nor the develop defaults may apply AgX again.
fn copy_edits_to_output(source: &Path, output: &Path, developed: bool) -> std::io::Result<()> {
    use crate::adjustments::develop_defaults::{TONE_MAPPER_KEY, resolve_in_place};
    use crate::metadata::sidecar::{copy_xmp_only_values, has_sidecar, xmp_only_metadata};
    let (_, destination) = parse_virtual_path(&output.to_string_lossy());
    let edited = has_sidecar(source);
    if developed {
        let mut metadata = if edited {
            serde_json::from_slice(&denoised_sidecar_contents(source)?)?
        } else {
            serde_json::to_value(xmp_only_metadata(source)?.unwrap_or_default())?
        };
        let without_agx = |adjustments: &serde_json::Value| {
            let mut adjustments = adjustments.clone();
            resolve_in_place(&mut adjustments, output);
            (adjustments[TONE_MAPPER_KEY] == "agx").then(|| {
                adjustments[TONE_MAPPER_KEY] = "basic".into();
                adjustments
            })
        };
        let mut changed = crate::metadata::history::change_snapshots(&mut metadata, without_agx)?;
        if let Some(adjustments) = without_agx(&metadata["adjustments"]) {
            metadata["adjustments"] = adjustments;
            changed = true;
        }
        if changed {
            write_new_sidecar(&destination, &serde_json::to_vec_pretty(&metadata)?)?;
            return if edited {
                fs::set_permissions(destination, fs::metadata(source)?.permissions())
            } else {
                Ok(())
            };
        }
    }
    if edited {
        copy_sidecar_to_new_output(source, &destination)
    } else {
        copy_xmp_only_values(source, &destination)
    }
}

fn copy_sidecar_to_new_output(source: &Path, destination: &Path) -> std::io::Result<()> {
    write_new_sidecar(destination, &denoised_sidecar_contents(source)?)?;
    fs::set_permissions(destination, fs::metadata(source)?.permissions())
}

/// The picture BM3D gets when its copy stays a raw (#1186). Opening the copy aligns red and blue, so
/// that is not done yet, and neither is colour noise reduction: before the alignment it hides the
/// shift in the brightness, where nothing can take it out again (#672).
fn for_linear_copy(settings: &mut crate::app::settings::AppSettings) {
    settings.decode_lateral_ca = None;
    settings.raw_preprocessing_color_nr = Some(0.0);
    // Apple's own development has other colours than the matrix that leads back to the camera.
    settings.use_apple_raw9 = Some(false);
}

/// Writes the result next to the source as `<stem>.<ext>`, or `<stem>_1.<ext>`, `<stem>_2.<ext>`...
/// when that name is taken (or has edits saved for it). Never replaces an existing file; the new
/// file appears under its final name only once it is complete.
fn write_denoised_output(
    output: &DenoisedOutput,
    dir: &Path,
    stem: &str,
    is_raw: bool,
    job: Option<&DenoiseJob>,
) -> Result<PathBuf, String> {
    let partial = crate::library::file_ops::new_output_tempfile(dir, ".rr-denoise-", ".partial")
        .map_err(|e| e.to_string())?;
    match output {
        DenoisedOutput::Raw(bytes) => {
            fs::write(partial.path(), bytes).map_err(|e| e.to_string())?
        }
        DenoisedOutput::Image(image) => {
            let (image, format) = if is_raw {
                (
                    DynamicImage::ImageRgb16(image.to_rgb16()),
                    ImageFormat::Tiff,
                )
            } else {
                (DynamicImage::ImageRgb8(image.to_rgb8()), ImageFormat::Png)
            };
            image
                .save_with_format(partial.path(), format)
                .map_err(|e| e.to_string())?;
        }
    }
    if let Some(job) = job {
        job.check()?;
    }
    let extension = output.extension(is_raw);
    crate::library::file_ops::persist_unique_output(partial, dir, stem, extension)
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn save_denoised_image(
    job_id: u64,
    original_path_str: String,
    state: tauri::State<'_, AppState>,
) -> Result<String, String> {
    crate::library::file_ops::ensure_card_writable_for_paths(&[&original_path_str])?;
    save_result(&state.denoise_result, job_id, |output| {
        save_denoised_next_to(&original_path_str, output)
    })
}

fn save_result(
    result: &DenoiseResult,
    job_id: u64,
    save: impl FnOnce(&DenoisedOutput) -> Result<String, String>,
) -> Result<String, String> {
    let output = result
        .lock()
        .unwrap()
        .as_mut()
        .filter(|stored| stored.job_id == job_id)
        .and_then(|stored| stored.output.take())
        .ok_or_else(|| {
            "No denoised image found in memory. It might have already been saved or cleared."
                .to_string()
        })?;
    let saved = save(&output);
    let mut result = result.lock().unwrap();
    if let Some(stored) = result.as_mut().filter(|stored| stored.job_id == job_id) {
        if saved.is_ok() {
            *result = None;
        } else {
            // A failed save is retryable while this job still owns the slot.
            stored.output = Some(output);
        }
    }
    saved
}

fn save_denoised_next_to(
    original_path_str: &str,
    denoised_image: &DenoisedOutput,
) -> Result<String, String> {
    let is_raw = crate::decode::formats::is_raw_file(original_path_str);

    let (first_path, source_sidecar_path) =
        crate::library::sidecars::parse_virtual_path(original_path_str);
    let parent_dir = first_path
        .parent()
        .ok_or_else(|| "Could not determine parent directory.".to_string())?;
    let stem = first_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("denoised");

    let output_path = write_denoised_output(
        denoised_image,
        parent_dir,
        &format!("{}_Denoised", stem),
        is_raw,
        None,
    )?;

    let (real_path, _) = crate::library::sidecars::parse_virtual_path(original_path_str);
    let developed = is_raw && matches!(denoised_image, DenoisedOutput::Image(_));
    if let Err(e) = copy_edits_to_output(&source_sidecar_path, &output_path, developed) {
        log::warn!("Failed to copy sidecar file for denoised image: {}", e);
    }

    let _ = crate::metadata::exif_processing::write_rrexif_sidecar(
        &real_path.to_string_lossy(),
        &output_path,
    );
    crate::export::derivatives::record(
        &output_path,
        &real_path,
        crate::export::derivatives::DerivativeKind::Denoise,
    );

    Ok(output_path.to_string_lossy().to_string())
}

/// `ceiling` is the most light the result keeps: 1 is white.
fn bm3d_denoise(
    rgb_img: &Rgb32FImage,
    intensity: f32,
    ceiling: f32,
    job: Option<&DenoiseJob>,
) -> Result<Rgb32FImage, String> {
    let (width, height) = rgb_img.dimensions();
    let params = Bm3dParams::from_intensity(intensity);
    let dct_tables = Arc::new(DctTables::new());
    let check = || job.map_or(Ok(()), DenoiseJob::check);

    let rgb_channels = split_channels(rgb_img);
    let (y, cb, cr) = rgb_to_ycbcr(&rgb_channels[0], &rgb_channels[1], &rgb_channels[2]);
    let original_y = y.clone();
    let channels = vec![y, cb, cr];

    let patches_x = (width as usize).saturating_sub(BLOCK_SIZE) / STRIDE + 1;
    let patches_y = (height as usize).saturating_sub(BLOCK_SIZE) / STRIDE + 1;
    let total_work_units = (patches_x * patches_y) * 2;
    let progress_counter = Arc::new(AtomicUsize::new(0));

    if let Some(job) = job {
        job.progress("Processing (Step 1/2)...");
    }

    let progress = ProgressReporter {
        counter: &progress_counter,
        total_work: total_work_units,
        job,
    };
    let mut denoised_channels =
        bm3d_process_joint(&channels, width, height, &params, &dct_tables, &progress)
            .ok_or_else(|| DENOISE_CANCELLED.to_string())?;
    check()?;

    {
        if let Some(job) = job {
            job.progress("Blending detail...");
        }
        let blurred_y = gaussian_blur_1ch(&original_y, width as usize, height as usize, 3.0);
        let detail_strength = (intensity * 0.5).min((1.0 - intensity) * 0.25).max(0.0);
        let y_ch = &mut denoised_channels[0];
        for i in 0..y_ch.len() {
            let hf = original_y[i] - blurred_y[i];
            y_ch[i] = (y_ch[i] + detail_strength * hf).clamp(0.0, ceiling * 255.0);
        }
    }
    check()?;

    let (r, g, b) = ycbcr_to_rgb(
        &denoised_channels[0],
        &denoised_channels[1],
        &denoised_channels[2],
    );

    Ok(merge_channels(&[r, g, b], width, height, ceiling))
}

// Both the default-developed RAW view and normal RGB files are encoded.
fn nind_model_input(image: DynamicImage) -> Result<Rgb32FImage, String> {
    let mut model_view = image.into_rgb32f();
    if model_view.as_raw().iter().any(|sample| !sample.is_finite()) {
        return Err("Legacy NIND requires finite RGB input samples".into());
    }
    // The original RGB loader normalizes uint8/uint16 files to [0, 1]. This
    // bounded model view does not change the physical source or other methods.
    for sample in model_view.as_mut() {
        *sample = sample.clamp(0.0, 1.0);
    }
    Ok(model_view)
}

fn uses_default_raw_tone(is_raw: bool, method: &str) -> bool {
    is_raw && method != "ai"
}

fn nind_raw_defaults(source_adjustments: &serde_json::Value) -> serde_json::Value {
    use crate::adjustments::dcp::library::ProfileChoice;
    use crate::render::adjustment_utils::{CAMERA_MATCH_KEY, copy_camera_look};
    let mut defaults = crate::render::adjustment_utils::base_default_adjustments();
    crate::render::adjustment_utils::copy_exposure_policy(source_adjustments, &mut defaults);
    let is_matched = source_adjustments[CAMERA_MATCH_KEY] == true;
    if is_matched {
        defaults[CAMERA_MATCH_KEY] = true.into();
    }
    if is_matched || ProfileChoice::of(source_adjustments).is_some() {
        copy_camera_look(source_adjustments, &mut defaults);
    }
    crate::render::rapidroom_color_fit::copy_color_fit(source_adjustments, &mut defaults);
    defaults
}

/// The look a photo without edits is shown with, or the look below its edits: exposure policy,
/// camera match and tone mapper. The saved TIFF has it baked in, so it opens looking like the original.
fn source_look(
    image_path: &str,
    overrides: &HashMap<String, serde_json::Value>,
) -> serde_json::Value {
    use crate::adjustments::develop_defaults::TONE_MAPPER_KEY;
    let (source, _) = parse_virtual_path(image_path);
    let adjustments = selected_exposure_policy(image_path, overrides);
    let adjustments = crate::adjustments::develop_defaults::resolve(&adjustments, &source);
    let mut look = nind_raw_defaults(&adjustments);
    if adjustments[TONE_MAPPER_KEY] == "agx" {
        look[TONE_MAPPER_KEY] = "agx".into();
    }
    look
}

/// Develops the linear result of a denoiser that worked on the decoded raw.
fn develop_source_look(
    image: DynamicImage,
    path: &str,
    look: &serde_json::Value,
    settings: &crate::app::settings::AppSettings,
) -> DynamicImage {
    let mut image = crate::library::thumbnails::render_unedited(
        image,
        path,
        look,
        settings,
        true,
        RawCurve::Simple,
    );
    // The TIFF and the dialog's PNGs carry no profile, so readers take them as sRGB.
    crate::render::image_processing::apply_output_transform(
        &mut image,
        &crate::render::rapidroom_color_fit::srgb_output(look, true),
    );
    image
}

fn nind_raw_view(
    path: &str,
    source_adjustments: &serde_json::Value,
    image: &DynamicImage,
    settings: &crate::app::settings::AppSettings,
    app_handle: &AppHandle,
    job: &DenoiseJob,
) -> Result<DynamicImage, String> {
    use crate::render::gpu::processor::{RenderOutputPrecision, RenderRequest};

    job.check()?;
    job.progress("Developing legacy NIND RGB view...");
    let invalid = match image {
        DynamicImage::ImageRgb32F(rgb) => rgb.as_raw().iter().any(|v| !v.is_finite()),
        DynamicImage::ImageRgba32F(rgba) => rgba.as_raw().iter().any(|v| !v.is_finite()),
        _ => false,
    };
    if invalid {
        return Err("Legacy NIND requires finite RGB input samples".into());
    }
    let state = app_handle.state::<AppState>();
    let context = crate::render::gpu::context::get_or_init_gpu_context(&state, app_handle)?;
    let (width, height) = image.dimensions();
    if width > context.limits.max_texture_dimension_2d
        || height > context.limits.max_texture_dimension_2d
    {
        return Err("Legacy NIND RAW development exceeds the GPU image limit".into());
    }
    // Reuse the RAW renderer rather than approximating its display curve in
    // the save path. NIND receives the same encoded, default-developed look
    // that the original photo displays; its TIFF needs no second tone curve.
    let default_adjustments = source_adjustments;
    let mut adjustments = crate::render::uniforms::get_all_adjustments_from_json(
        default_adjustments,
        true,
        crate::decode::as_shot::as_shot_for(path, default_adjustments),
        crate::render::options::resolve_render_options(settings, true),
    );
    adjustments.global.show_clipping = 0;
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    "nind-default-raw-view".hash(&mut hash);
    default_adjustments.to_string().hash(&mut hash);
    job.id.hash(&mut hash);
    image.as_bytes().hash(&mut hash);
    let mut source = crate::render::source::RenderSource::plain(image);
    source.id = hash.finish();
    let developed = crate::render::gpu::output::process_and_get_dynamic_image_with_precision(
        &context,
        &state,
        &source,
        RenderRequest {
            adjustments,
            mask_bitmaps: &[],
            mask_cache_key: None,
            lut: None,
            camera_profile: crate::adjustments::dcp::library::table_lut(
                default_adjustments,
                true,
                crate::decode::as_shot::as_shot_for(path, default_adjustments),
            ),
            roi: None,
            hsl_probe: false,
            motion_blur: Default::default(),
        },
        "nind_default_raw_view",
        RenderOutputPrecision::SixteenBit,
    )?;
    job.check()?;
    Ok(developed)
}

fn denoise_image(
    image_path: &str,
    options: &DenoiseOptions,
    app_handle: &AppHandle,
    ai_session: DenoiseModels,
    job: &DenoiseJob,
) -> Result<(DynamicImage, DynamicImage, Option<Vec<u8>>), String> {
    let settings = load_settings(app_handle.clone()).unwrap_or_default();
    let (image, original, raw) = denoise_image_with_settings(
        image_path,
        options,
        app_handle,
        ai_session,
        job,
        settings.clone(),
        None,
    )?;
    let (source, _) = parse_virtual_path(image_path);
    let original = DynamicImage::ImageRgb32F(original);
    let original = if uses_default_raw_tone(is_raw_file(&source), &options.method) {
        develop_source_look(
            original,
            &source.to_string_lossy(),
            &source_look(image_path, &options.exposure_policies),
            &settings,
        )
    } else {
        original
    };
    Ok((image, original, raw))
}

fn denoise_for_save(
    path: &str,
    options: &DenoiseOptions,
    app_handle: &AppHandle,
    models: DenoiseModels,
    job: &DenoiseJob,
    settings: crate::app::settings::AppSettings,
    recipe: Option<&queue::RenderedRecipe>,
) -> Result<DenoisedOutput, String> {
    let source_bytes = || {
        let (source, _) = parse_virtual_path(path);
        if !source.exists() {
            return Err("File not found".to_string());
        }
        job.progress("Loading image...");
        fs::read(source).map_err(|e| e.to_string())
    };
    prepare_output_for_save(
        models,
        |sessions, fast, sharpen| {
            let (_, dng) =
                read_tree_dng(&source_bytes()?, app_handle, sessions, fast, sharpen, job)?;
            Ok(dng)
        },
        |session| {
            let (_, dng) = read_okeinla_dng(&source_bytes()?, app_handle, session, job)?;
            Ok(dng)
        },
        |models| {
            denoise_image_with_settings(path, options, app_handle, models, job, settings, recipe)
                .map(|(image, _, raw)| {
                    raw.map_or(DenoisedOutput::Image(image), DenoisedOutput::Raw)
                })
        },
    )
}

/// Best, Fast and Okeinla save their DNG as is; BM3D gives a linear DNG where it can, the other
/// methods save a developed image.
fn prepare_output_for_save(
    models: DenoiseModels,
    tree_dng: impl FnOnce(&crate::ai::tree_denoise::Models, bool, bool) -> Result<Vec<u8>, String>,
    okeinla_dng: impl FnOnce(&crate::ai::tree_denoise::ModelSession) -> Result<Vec<u8>, String>,
    develop: impl FnOnce(DenoiseModels) -> Result<DenoisedOutput, String>,
) -> Result<DenoisedOutput, String> {
    match models {
        DenoiseModels::Tree {
            sessions,
            fast,
            sharpen,
        } => tree_dng(&sessions, fast, sharpen).map(DenoisedOutput::Raw),
        DenoiseModels::Okeinla(session) => okeinla_dng(&session).map(DenoisedOutput::Raw),
        other => develop(other),
    }
}

fn read_tree_dng(
    source: &[u8],
    app: &AppHandle,
    sessions: &crate::ai::tree_denoise::Models,
    fast: bool,
    sharpen: bool,
    job: &DenoiseJob,
) -> Result<(PathBuf, Vec<u8>), String> {
    job.check()?;
    let cached = crate::ai::tree_denoise::cached_sensor(source, app, fast, sharpen, sessions, job)
        .map_err(|e| {
            if job.is_cancelled() {
                DENOISE_CANCELLED.to_string()
            } else {
                e.to_string()
            }
        })?;
    let bytes = fs::read(&cached).map_err(|e| e.to_string())?;
    job.check()?;
    // Added outside the cache, so the sensor DNGs and the queue's receipts stay valid.
    let bytes = crate::ai::denoise_preview::with_camera_preview(bytes, source);
    Ok((cached, bytes))
}

fn read_okeinla_dng(
    source: &[u8],
    app: &AppHandle,
    session: &crate::ai::tree_denoise::ModelSession,
    job: &DenoiseJob,
) -> Result<(PathBuf, Vec<u8>), String> {
    job.check()?;
    let cached =
        crate::ai::okeinla_denoise::cached_linear(source, app, session, job).map_err(|e| {
            if job.is_cancelled() {
                DENOISE_CANCELLED.to_string()
            } else {
                e.to_string()
            }
        })?;
    let bytes = fs::read(&cached).map_err(|e| e.to_string())?;
    job.check()?;
    // Added outside the cache, so the sensor DNGs and the queue's receipts stay valid.
    let bytes = crate::ai::denoise_preview::with_camera_preview(bytes, source);
    Ok((cached, bytes))
}

fn denoise_image_with_settings(
    image_path: &str,
    options: &DenoiseOptions,
    app_handle: &AppHandle,
    ai_session: DenoiseModels,
    job: &DenoiseJob,
    settings: crate::app::settings::AppSettings,
    source_recipe: Option<&queue::RenderedRecipe>,
) -> Result<(DynamicImage, Rgb32FImage, Option<Vec<u8>>), String> {
    let method = options.method.as_str();
    let intensity = options.intensity;
    let (source_path, _) = parse_virtual_path(image_path);
    let path = source_path.as_path();
    let path_string = source_path.to_string_lossy();
    let path_str = path_string.as_ref();
    if !path.exists() {
        return Err("File not found".to_string());
    }

    let is_raw = is_raw_file(path_str);
    job.progress("Loading image...");

    let file_bytes = fs::read(path).map_err(|e| e.to_string())?;
    job.check()?;

    // #672: decode with the lateral-CA alignment the photo's recipe renders with.
    let mut original_settings = match source_recipe {
        Some(recipe) => crate::adjustments::rapidroom_lateral_ca::settings_for(
            &settings,
            image_path,
            recipe.adjustments(),
        ),
        None => {
            let recipe = selected_exposure_policy(image_path, &options.exposure_policies);
            crate::adjustments::rapidroom_lateral_ca::settings_for(
                &settings,
                image_path,
                &crate::adjustments::rapidroom_lateral_ca::with_editor_defaults(&recipe),
            )
        }
    };
    if method == "raw9"
        || matches!(
            ai_session,
            DenoiseModels::Tree { .. } | DenoiseModels::Okeinla(_)
        )
    {
        original_settings.use_apple_raw9 = Some(false);
    }
    // #1186: BM3D's copy stays a raw. Opening it aligns red and blue, so that must not be done yet.
    // The queue bakes all edits into a finished picture instead.
    let linear_copy = (is_raw && method == "bm3d" && source_recipe.is_none())
        .then(|| crate::decode::raw_processing::LinearCopy::of(&file_bytes))
        .flatten();
    if linear_copy.is_some() {
        for_linear_copy(&mut original_settings);
    }

    let dynamic_img = load_base_image_from_bytes(
        &file_bytes,
        path_str,
        false,
        &original_settings,
        Some(job.decode_cancel_token()),
    )
    .map_err(|e| e.to_string())?;
    job.check()?;

    let rgb_img_for_denoiser = if method == "ai" {
        let encoded = if is_raw {
            if let Some(recipe) = source_recipe {
                recipe.render(path_str, &dynamic_img, &original_settings, app_handle, job)?
            } else {
                nind_raw_view(
                    path_str,
                    &source_look(image_path, &options.exposure_policies),
                    &dynamic_img,
                    &original_settings,
                    app_handle,
                    job,
                )?
            }
        } else {
            dynamic_img
        };
        nind_model_input(encoded)?
    } else {
        dynamic_img.to_rgb32f()
    };

    let mut raw_output = None;
    let sensor = match &ai_session {
        DenoiseModels::Tree {
            sessions,
            fast,
            sharpen,
        } => Some(read_tree_dng(
            &file_bytes,
            app_handle,
            sessions,
            *fast,
            *sharpen,
            job,
        )?),
        DenoiseModels::Okeinla(session) => {
            Some(read_okeinla_dng(&file_bytes, app_handle, session, job)?)
        }
        _ => None,
    };
    let mut out_dynamic = if let Some((cached, bytes)) = sensor {
        let developed = load_base_image_from_bytes(
            &bytes,
            &cached.to_string_lossy(),
            false,
            &original_settings,
            Some(job.decode_cancel_token()),
        )
        .map_err(|e| {
            if job.is_cancelled() {
                DENOISE_CANCELLED.to_string()
            } else {
                e.to_string()
            }
        })?;
        raw_output = Some(bytes);
        developed
    } else if method == "ai" {
        let DenoiseModels::LegacyAi(session_arc) = ai_session else {
            return Err("AI Session not provided".to_string());
        };
        crate::ai::tiling::run_ai_denoise(&rgb_img_for_denoiser, intensity, &session_arc, job)?
    } else if method == "raw9" {
        if !is_raw {
            return Err("Apple RAW 9 denoising only works on RAW files.".to_string());
        }
        job.progress("Developing with Apple RAW 9...");
        crate::decode::apple_raw::denoise_raw9(&file_bytes, path_str, intensity)
            .map_err(|e| e.to_string())?
    } else {
        // A raw copy keeps the light above white, a finished picture ends there.
        let ceiling = if linear_copy.is_some() {
            f32::INFINITY
        } else {
            1.0
        };
        let denoised = bm3d_denoise(&rgb_img_for_denoiser, intensity, ceiling, Some(job))?;
        if let Some(copy) = linear_copy {
            let dng = copy
                .write(denoised.clone())
                .map_err(|e| format!("The denoised DNG could not be written: {e}"))?;
            raw_output = Some(crate::ai::denoise_preview::with_camera_preview(
                dng,
                &file_bytes,
            ));
        }
        DynamicImage::ImageRgb32F(denoised)
    };
    job.check()?;

    if is_raw
        && method != "ai"
        && let Some(recipe) = source_recipe
    {
        // BM3D keeps linear RGB input; RAW9 keeps sensor input. Develop their
        // linear result with the source recipe only after the native denoiser.
        out_dynamic = recipe.render(path_str, &out_dynamic, &original_settings, app_handle, job)?;
    } else if uses_default_raw_tone(is_raw, method) {
        out_dynamic = develop_source_look(
            out_dynamic,
            path_str,
            &source_look(image_path, &options.exposure_policies),
            &original_settings,
        );
    }

    Ok((out_dynamic, rgb_img_for_denoiser, raw_output))
}

fn build_previews(
    out_dynamic: &DynamicImage,
    original_dynamic: DynamicImage,
    job: &DenoiseJob,
) -> Result<serde_json::Value, String> {
    job.progress("Finalizing data...");
    job.progress("Generating previews...");

    let (width, height) = out_dynamic.dimensions();
    let (new_width, new_height) = if width > height {
        if width > 4000 {
            (4000, (4000.0 * height as f32 / width as f32).round() as u32)
        } else {
            (width, height)
        }
    } else {
        if height > 4000 {
            ((4000.0 * width as f32 / height as f32).round() as u32, 4000)
        } else {
            (width, height)
        }
    };

    let denoised_preview = if new_width != width {
        out_dynamic.resize(new_width, new_height, image::imageops::FilterType::Lanczos3)
    } else {
        out_dynamic.clone()
    };

    let mut buf_denoised = Cursor::new(Vec::new());
    denoised_preview
        .to_rgb8()
        .write_to(&mut buf_denoised, ImageFormat::Png)
        .map_err(|e| format!("Failed to encode preview: {}", e))?;
    let base64_str_denoised = general_purpose::STANDARD.encode(buf_denoised.get_ref());
    let data_url_denoised = format!("data:image/png;base64,{}", base64_str_denoised);
    job.check()?;

    let original_preview = if new_width != width {
        original_dynamic.resize(new_width, new_height, image::imageops::FilterType::Lanczos3)
    } else {
        original_dynamic
    };

    let mut buf_orig = Cursor::new(Vec::new());
    original_preview
        .to_rgb8()
        .write_to(&mut buf_orig, ImageFormat::Png)
        .map_err(|e| format!("Failed to encode original preview: {}", e))?;
    let base64_str_orig = general_purpose::STANDARD.encode(buf_orig.get_ref());
    let data_url_orig = format!("data:image/png;base64,{}", base64_str_orig);

    Ok(serde_json::json!({
        "denoised": data_url_denoised,
        "original": data_url_orig
    }))
}

fn rgb_to_ycbcr(r: &[f32], g: &[f32], b: &[f32]) -> (Vec<f32>, Vec<f32>, Vec<f32>) {
    let n = r.len();
    let mut y = vec![0.0f32; n];
    let mut cb = vec![0.0f32; n];
    let mut cr = vec![0.0f32; n];
    for i in 0..n {
        let rv = r[i];
        let gv = g[i];
        let bv = b[i];
        y[i] = 0.299 * rv + 0.587 * gv + 0.114 * bv;
        cb[i] = -0.168736 * rv - 0.331264 * gv + 0.5 * bv + 128.0;
        cr[i] = 0.5 * rv - 0.418688 * gv - 0.081312 * bv + 128.0;
    }
    (y, cb, cr)
}

fn ycbcr_to_rgb(y: &[f32], cb: &[f32], cr: &[f32]) -> (Vec<f32>, Vec<f32>, Vec<f32>) {
    let n = y.len();
    let mut r = vec![0.0f32; n];
    let mut g = vec![0.0f32; n];
    let mut b = vec![0.0f32; n];
    for i in 0..n {
        let yv = y[i];
        let cbv = cb[i] - 128.0;
        let crv = cr[i] - 128.0;
        r[i] = yv + 1.402 * crv;
        g[i] = yv - 0.344136 * cbv - 0.714136 * crv;
        b[i] = yv + 1.772 * cbv;
    }
    (r, g, b)
}

fn bm3d_process_joint(
    noisy_channels: &[Vec<f32>],
    width: u32,
    height: u32,
    params: &Bm3dParams,
    tables: &DctTables,
    progress: &ProgressReporter,
) -> Option<Vec<Vec<f32>>> {
    let basic_estimate = run_bm3d_step_joint(
        noisy_channels,
        noisy_channels,
        width,
        height,
        params,
        true,
        tables,
        progress,
    )?;

    run_bm3d_step_joint(
        noisy_channels,
        &basic_estimate,
        width,
        height,
        params,
        false,
        tables,
        progress,
    )
}

#[allow(clippy::too_many_arguments)]
fn run_bm3d_step_joint(
    noisy: &[Vec<f32>],
    guide: &[Vec<f32>],
    width: u32,
    height: u32,
    params: &Bm3dParams,
    is_step_1: bool,
    tables: &DctTables,
    progress: &ProgressReporter,
) -> Option<Vec<Vec<f32>>> {
    let w = width as usize;
    let h = height as usize;
    let count = w * h;
    let num_channels = 3;

    let mut numerators = Vec::new();
    let mut denominators = Vec::new();
    for _ in 0..num_channels {
        numerators.push(Arc::new(AtomicAccumulator::new(count)));
        denominators.push(Arc::new(AtomicAccumulator::new(count)));
    }

    let mut ref_patches = Vec::with_capacity((w / STRIDE) * (h / STRIDE));
    for y in (0..h.saturating_sub(BLOCK_SIZE)).step_by(STRIDE) {
        for x in (0..w.saturating_sub(BLOCK_SIZE)).step_by(STRIDE) {
            ref_patches.push((x, y));
        }
    }

    ref_patches.par_iter().for_each(|&(rx, ry)| {
        if progress.is_cancelled() {
            return;
        }
        let c = progress.counter.fetch_add(1, AtomicOrdering::Relaxed);
        if let Some(job) = progress.job
            && c.is_multiple_of(200)
        {
            let pct = (c as f32 / progress.total_work as f32) * 100.0;
            let step_str = if is_step_1 { "Step 1/2" } else { "Step 2/2" };
            job.progress(format!("{} - {:.0}%", step_str, pct));
        }

        let mut group_locs_buf = [(0, 0); MAX_GROUP_SIZE];
        let group_size =
            block_matching_joint(guide, w, h, rx, ry, is_step_1, params, &mut group_locs_buf);
        let group_locs = &group_locs_buf[0..group_size];

        for ch in 0..num_channels {
            let guide_ch = &guide[ch];
            let noisy_ch = &noisy[ch];

            let ch_sigma = if ch == 0 {
                params.sigma
            } else {
                params.sigma * params.chroma_sigma_scale
            };

            let mut guide_stack = build_3d_group(guide_ch, w, group_locs);
            let mut noisy_stack = if is_step_1 {
                guide_stack.clone()
            } else {
                build_3d_group(noisy_ch, w, group_locs)
            };

            transform_3d(&mut guide_stack, group_size, tables);
            if !is_step_1 {
                transform_3d(&mut noisy_stack, group_size, tables);
            }

            let weight;
            if is_step_1 {
                let threshold = params.hard_th_lambda * ch_sigma;
                let nonzero = hard_threshold(&mut guide_stack, threshold);
                weight = if nonzero > 0 {
                    1.0 / (nonzero as f32)
                } else {
                    1.0
                };
                noisy_stack = guide_stack;
            } else {
                weight = wiener_filter(&mut noisy_stack, &guide_stack, ch_sigma);
            }

            inverse_transform_3d(&mut noisy_stack, group_size, tables);

            let num_acc = &numerators[ch];
            let den_acc = &denominators[ch];

            for (k, &(lx, ly)) in group_locs.iter().enumerate() {
                let patch_offset = k * BLOCK_AREA;
                for dy in 0..BLOCK_SIZE {
                    let row_global = (ly + dy) * w + lx;
                    let row_patch = dy * BLOCK_SIZE;
                    for dx in 0..BLOCK_SIZE {
                        let idx = row_global + dx;
                        let val = noisy_stack[patch_offset + row_patch + dx];
                        let w_val = tables.kaiser[row_patch + dx] * weight;
                        num_acc.add(idx, val * w_val);
                        den_acc.add(idx, w_val);
                    }
                }
            }
        }
    });

    if progress.is_cancelled() {
        return None;
    }

    let mut results = Vec::new();
    for ch in 0..num_channels {
        let num_vec = numerators[ch].to_vec();
        let den_vec = denominators[ch].to_vec();
        let final_ch = num_vec
            .iter()
            .zip(den_vec.iter())
            .zip(noisy[ch].iter())
            .map(|((&n, &d), &orig)| if d > 1e-6 { n / d } else { orig })
            .collect();
        results.push(final_ch);
    }
    Some(results)
}

fn hard_threshold(stack: &mut [f32], th: f32) -> usize {
    let mut c = 0;
    for (i, x) in stack.iter_mut().enumerate() {
        if i == 0 {
            c += 1;
            continue;
        }

        if x.abs() < th {
            *x = 0.0;
        } else {
            c += 1;
        }
    }
    c
}

fn wiener_filter(noisy: &mut [f32], guide: &[f32], sigma: f32) -> f32 {
    let mut sum = 0.0;
    let s2 = sigma * sigma;
    for (i, (n, g)) in noisy.iter_mut().zip(guide).enumerate() {
        if i == 0 {
            sum += 1.0;
            continue;
        }

        let energy = g * g;
        let coef = energy / (energy + s2 + 1e-5);
        *n *= coef;
        sum += coef * coef;
    }
    if sum > 0.0 { 1.0 / sum } else { 1.0 }
}

#[derive(Clone, Copy)]
struct Match {
    dist: f32,
    x: u16,
    y: u16,
}

#[allow(clippy::too_many_arguments)]
#[inline(always)]
fn block_matching_joint(
    channels: &[Vec<f32>],
    w: usize,
    h: usize,
    rx: usize,
    ry: usize,
    is_step_1: bool,
    params: &Bm3dParams,
    out_buf: &mut [(usize, usize)],
) -> usize {
    const MAX_CANDIDATES: usize = 1024;
    let mut candidates: [Match; MAX_CANDIDATES] = [Match {
        dist: f32::MAX,
        x: 0,
        y: 0,
    }; MAX_CANDIDATES];
    let mut cand_count = 0;

    let threshold = if is_step_1 {
        params.max_dist_hard
    } else {
        params.max_dist_hard * 0.5
    };

    let mut ref_r = [0.0; 64];
    let mut ref_g = [0.0; 64];
    let mut ref_b = [0.0; 64];
    extract_patch(&channels[0], w, rx, ry, &mut ref_r);
    extract_patch(&channels[1], w, rx, ry, &mut ref_g);
    extract_patch(&channels[2], w, rx, ry, &mut ref_b);

    let half_sw = SEARCH_WINDOW / 2;
    let sx_start = rx.saturating_sub(half_sw);
    let sx_end = (rx + half_sw).min(w.saturating_sub(BLOCK_SIZE));
    let sy_start = ry.saturating_sub(half_sw);
    let sy_end = (ry + half_sw).min(h.saturating_sub(BLOCK_SIZE));

    candidates[0] = Match {
        dist: 0.0,
        x: rx as u16,
        y: ry as u16,
    };
    cand_count += 1;

    for y in sy_start..=sy_end {
        for x in sx_start..=sx_end {
            if x == rx && y == ry {
                continue;
            }
            let d_r = compute_ssd_flat(&channels[0], w, x, y, &ref_r, threshold);
            if d_r > threshold {
                continue;
            }
            let d_g = compute_ssd_flat(&channels[1], w, x, y, &ref_g, threshold - d_r);
            if d_r + d_g > threshold {
                continue;
            }
            let d_b = compute_ssd_flat(&channels[2], w, x, y, &ref_b, threshold - (d_r + d_g));
            let total_dist = d_r + d_g + d_b;

            if total_dist < threshold && cand_count < MAX_CANDIDATES {
                candidates[cand_count] = Match {
                    dist: total_dist,
                    x: x as u16,
                    y: y as u16,
                };
                cand_count += 1;
            }
        }
    }

    let valid_slice = &mut candidates[0..cand_count];
    valid_slice.sort_unstable_by(|a, b| a.dist.partial_cmp(&b.dist).unwrap_or(Ordering::Equal));

    let limit = MAX_GROUP_SIZE.min(cand_count);
    let p2_limit = prev_power_of_two(limit);

    for i in 0..p2_limit {
        out_buf[i] = (valid_slice[i].x as usize, valid_slice[i].y as usize);
    }
    p2_limit
}

#[inline(always)]
fn compute_ssd_flat(
    img: &[f32],
    w: usize,
    x: usize,
    y: usize,
    ref_patch: &[f32],
    stop_thr: f32,
) -> f32 {
    let mut dist = 0.0;
    for dy in 0..8 {
        let img_base = (y + dy) * w + x;
        let ref_base = dy * 8;
        for dx in 0..8 {
            let diff = img[img_base + dx] - ref_patch[ref_base + dx];
            dist += diff * diff;
        }
        if dist > stop_thr {
            return dist;
        }
    }
    dist / BLOCK_AREA as f32
}

#[inline(always)]
fn extract_patch(img: &[f32], w: usize, x: usize, y: usize, out: &mut [f32]) {
    for dy in 0..8 {
        let src_idx = (y + dy) * w + x;
        let dst_idx = dy * 8;
        out[dst_idx..dst_idx + 8].copy_from_slice(&img[src_idx..src_idx + 8]);
    }
}

fn build_3d_group(img: &[f32], w: usize, locs: &[(usize, usize)]) -> Vec<f32> {
    let mut stack = vec![0.0; locs.len() * 64];
    for (i, &(lx, ly)) in locs.iter().enumerate() {
        let offset = i * 64;
        extract_patch(img, w, lx, ly, &mut stack[offset..offset + 64]);
    }
    stack
}

struct DctTables {
    dct_coeff: [f32; 64],
    idct_coeff: [f32; 64],
    kaiser: Vec<f32>,
}

impl DctTables {
    fn new() -> Self {
        let mut dct_coeff = [0.0; 64];
        let mut idct_coeff = [0.0; 64];
        for k in 0..8 {
            for n in 0..8 {
                let c = k as f32 * std::f32::consts::PI / 8.0;
                let val = ((n as f32 + 0.5) * c).cos();
                let scale = if k == 0 { 0.35355339 } else { 0.5 };
                dct_coeff[k * 8 + n] = val * scale;
            }
        }
        for n in 0..8 {
            for k in 0..8 {
                let theta = (std::f32::consts::PI / 8.0) * (n as f32 + 0.5) * (k as f32);
                let scale = if k == 0 { 0.35355339 } else { 0.5 };
                idct_coeff[n * 8 + k] = scale * theta.cos();
            }
        }
        let mut kaiser = vec![0.0; 64];
        for y in 0..8 {
            for x in 0..8 {
                let wx = (std::f32::consts::PI * x as f32 / 7.0).sin();
                let wy = (std::f32::consts::PI * y as f32 / 7.0).sin();
                kaiser[y * 8 + x] = wx * wy;
            }
        }
        Self {
            dct_coeff,
            idct_coeff,
            kaiser,
        }
    }
}

struct AtomicAccumulator {
    data: Vec<AtomicI64>,
}

impl AtomicAccumulator {
    fn new(size: usize) -> Self {
        let mut data = Vec::with_capacity(size);
        for _ in 0..size {
            data.push(AtomicI64::new(0));
        }
        Self { data }
    }
    #[inline(always)]
    fn add(&self, index: usize, value: f32) {
        if index < self.data.len() {
            let fixed = (value * FIXED_POINT_SCALE) as i64;
            self.data[index].fetch_add(fixed, AtomicOrdering::Relaxed);
        }
    }
    fn to_vec(&self) -> Vec<f32> {
        self.data
            .iter()
            .map(|a| a.load(AtomicOrdering::Relaxed) as f32 / FIXED_POINT_SCALE)
            .collect()
    }
}

#[inline(always)]
fn transform_3d(stack: &mut [f32], group_size: usize, tables: &DctTables) {
    for i in 0..group_size {
        let offset = i * 64;
        dct_2d_8x8(&mut stack[offset..offset + 64], &tables.dct_coeff);
    }
    for i in 0..64 {
        let mut col = [0.0; MAX_GROUP_SIZE];
        for k in 0..group_size {
            col[k] = stack[k * 64 + i];
        }
        walsh_hadamard_1d(&mut col[0..group_size]);
        for k in 0..group_size {
            stack[k * 64 + i] = col[k];
        }
    }
}

#[inline(always)]
fn inverse_transform_3d(stack: &mut [f32], group_size: usize, tables: &DctTables) {
    for i in 0..64 {
        let mut col = [0.0; MAX_GROUP_SIZE];
        for k in 0..group_size {
            col[k] = stack[k * 64 + i];
        }
        walsh_hadamard_1d(&mut col[0..group_size]);
        for k in 0..group_size {
            stack[k * 64 + i] = col[k];
        }
    }
    for i in 0..group_size {
        let offset = i * 64;
        idct_2d_8x8(&mut stack[offset..offset + 64], &tables.idct_coeff);
    }
}

#[inline]
fn dct_2d_8x8(block: &mut [f32], coeffs: &[f32; 64]) {
    for i in 0..8 {
        dct_1d_8(&mut block[i * 8..(i + 1) * 8], coeffs);
    }
    transpose_8x8(block);
    for i in 0..8 {
        dct_1d_8(&mut block[i * 8..(i + 1) * 8], coeffs);
    }
    transpose_8x8(block);
}

#[inline]
fn idct_2d_8x8(block: &mut [f32], coeffs: &[f32; 64]) {
    transpose_8x8(block);
    for i in 0..8 {
        idct_1d_8(&mut block[i * 8..(i + 1) * 8], coeffs);
    }
    transpose_8x8(block);
    for i in 0..8 {
        idct_1d_8(&mut block[i * 8..(i + 1) * 8], coeffs);
    }
}

#[inline]
fn dct_1d_8(x: &mut [f32], coeffs: &[f32; 64]) {
    let mut tmp = [0.0; 8];
    tmp.copy_from_slice(x);
    for (k, x_k) in x[..8].iter_mut().enumerate() {
        let mut s = 0.0;
        let row_start = k * 8;
        for (n, &tmp_n) in tmp.iter().enumerate() {
            s += tmp_n * coeffs[row_start + n];
        }
        *x_k = s;
    }
}

#[inline]
fn idct_1d_8(x: &mut [f32], coeffs: &[f32; 64]) {
    let mut tmp = [0.0; 8];
    tmp.copy_from_slice(x);
    for (n, x_n) in x[..8].iter_mut().enumerate() {
        let mut s = 0.0;
        let row_start = n * 8;
        for (k, &tmp_k) in tmp.iter().enumerate() {
            s += tmp_k * coeffs[row_start + k];
        }
        *x_n = s;
    }
}

#[inline]
fn transpose_8x8(b: &mut [f32]) {
    for y in 0..8 {
        for x in (y + 1)..8 {
            b.swap(y * 8 + x, x * 8 + y);
        }
    }
}

#[inline]
fn walsh_hadamard_1d(data: &mut [f32]) {
    let n = data.len();
    let mut h = 1;
    while h < n {
        for i in (0..n).step_by(h * 2) {
            for j in i..i + h {
                let x = data[j];
                let y = data[j + h];
                data[j] = x + y;
                data[j + h] = x - y;
            }
        }
        h *= 2;
    }
    let scale = 1.0 / (n as f32).sqrt();
    for x in data {
        *x *= scale;
    }
}

fn split_channels(img: &Rgb32FImage) -> Vec<Vec<f32>> {
    let (w, h) = img.dimensions();
    let size = (w * h) as usize;
    let mut r = vec![0.0; size];
    let mut g = vec![0.0; size];
    let mut b = vec![0.0; size];
    for (i, p) in img.pixels().enumerate() {
        r[i] = p[0] * 255.0;
        g[i] = p[1] * 255.0;
        b[i] = p[2] * 255.0;
    }
    vec![r, g, b]
}

fn merge_channels(channels: &[Vec<f32>], w: u32, h: u32, ceiling: f32) -> Rgb32FImage {
    let most = ceiling * 255.0;
    let mut img = Rgb32FImage::new(w, h);
    for (i, p) in img.pixels_mut().enumerate() {
        let r = channels[0][i].clamp(0.0, most) / 255.0;
        let g = channels[1][i].clamp(0.0, most) / 255.0;
        let b = channels[2][i].clamp(0.0, most) / 255.0;
        *p = Rgb([r, g, b]);
    }
    img
}

fn prev_power_of_two(x: usize) -> usize {
    if x == 0 {
        return 0;
    }
    let mut p = 1;
    while p * 2 <= x {
        p *= 2;
    }
    p
}

fn gaussian_blur_1ch(data: &[f32], width: usize, height: usize, sigma: f32) -> Vec<f32> {
    let radius = (3.0 * sigma).ceil() as usize;
    let klen = 2 * radius + 1;
    let mut kernel = vec![0.0f32; klen];
    let two_s2 = 2.0 * sigma * sigma;
    for (i, kernel_val) in kernel.iter_mut().enumerate() {
        let k = i as f32 - radius as f32;
        *kernel_val = (-k * k / two_s2).exp();
    }
    let ksum: f32 = kernel.iter().sum();
    for k in &mut kernel {
        *k /= ksum;
    }

    let mut tmp = vec![0.0f32; width * height];
    for y in 0..height {
        let row_in = &data[y * width..(y + 1) * width];
        let row_out = &mut tmp[y * width..(y + 1) * width];
        for (x, out_val) in row_out.iter_mut().enumerate() {
            let mut val = 0.0f32;
            let mut wsum = 0.0f32;
            let x0 = x as isize - radius as isize;
            for (ki, &kernel_val) in kernel.iter().enumerate() {
                let kx = x0 + ki as isize;
                if kx >= 0 && kx < width as isize {
                    val += row_in[kx as usize] * kernel_val;
                    wsum += kernel_val;
                }
            }
            *out_val = val / wsum;
        }
    }

    let mut out = vec![0.0f32; width * height];
    for y in 0..height {
        let y0 = y as isize - radius as isize;
        for x in 0..width {
            let mut val = 0.0f32;
            let mut wsum = 0.0f32;
            for (ki, &kernel_val) in kernel.iter().enumerate() {
                let ky = y0 + ki as isize;
                if ky >= 0 && ky < height as isize {
                    val += tmp[ky as usize * width + x] * kernel_val;
                    wsum += kernel_val;
                }
            }
            out[y * width + x] = val / wsum;
        }
    }

    out
}

#[cfg(test)]
#[path = "rapidroom_bm3d_copy_tests.rs"]
mod bm3d_copy_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adjustments::develop_defaults::with_factory_settings;
    use crate::render::adjustment_utils::CAMERA_MATCH_KEY;

    /// A raw with a camera preview, decoded once, so its camera match is known.
    fn matched_raw(dir: &Path) -> String {
        let source = dir.join("photo.dng");
        let bytes = crate::ai::denoise_preview::tests::original(1);
        fs::write(&source, &bytes).unwrap();
        let path = source.to_string_lossy().into_owned();
        let camera_match = crate::decode::raw_processing::read_camera_match(&bytes);
        assert!(camera_match.is_some());
        crate::decode::as_shot::record_camera_match(&path, &bytes, camera_match);
        path
    }

    #[test]
    fn a_baked_copy_takes_the_look_its_source_is_shown_with() {
        let dir = tempfile::tempdir().unwrap();
        let path = matched_raw(dir.path());
        let none = HashMap::new();
        let matched = |look: serde_json::Value| look[CAMERA_MATCH_KEY] == true;
        // Never edited: the default decides.
        assert!(with_factory_settings(|| matched(source_look(&path, &none))));
        assert!(!matched(source_look(&path, &none)));
        // Edited: the recipe decides, the open editor's before the saved one.
        let sidecar = parse_virtual_path(&path).1;
        for (recipe, expected) in [
            (serde_json::json!({"exposure": 0.5}), false),
            (
                serde_json::json!({"exposure": 0.5, "cameraMatch": false}),
                false,
            ),
            (
                serde_json::json!({"exposure": 0.5, "cameraMatch": true}),
                true,
            ),
        ] {
            let metadata = crate::metadata::sidecar::ImageMetadata {
                adjustments: recipe,
                ..Default::default()
            };
            fs::write(&sidecar, serde_json::to_string(&metadata).unwrap()).unwrap();
            with_factory_settings(|| {
                assert_eq!(matched(source_look(&path, &none)), expected);
                let open = serde_json::json!({"baselineExposure": true, "cameraMatch": !expected});
                let overrides = HashMap::from([(path.clone(), open)]);
                assert_eq!(matched(source_look(&path, &overrides)), !expected);
            });
        }
    }

    #[test]
    fn a_baked_copy_takes_the_camera_profile_with_match_camera_off() {
        let dir = tempfile::tempdir().unwrap();
        let path = matched_raw(dir.path());
        let profile = serde_json::json!({ "name": "Standard", "digest": "a1" });
        let open = serde_json::json!({
            "cameraMatch": false, "cameraProfile": profile, "cameraProfileAmount": 40
        });
        let look = source_look(&path, &HashMap::from([(path.clone(), open)]));
        assert_eq!(look["cameraProfile"], profile);
        assert_eq!(look["cameraProfileAmount"], 40);
        assert_ne!(look[CAMERA_MATCH_KEY], true);
    }

    /// Timelapses prepared before camera profiles stored what they knew of their photos.
    #[test]
    fn a_raw_remembered_without_its_camera_still_finds_it() {
        use crate::decode::as_shot::{AsShot, as_shot, as_shot_for, remember};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("frame.dng");
        let bytes = crate::ai::denoise_preview::tests::original(1);
        fs::write(&path, &bytes).unwrap();
        let path = path.to_string_lossy().into_owned();
        let read = crate::decode::raw_processing::read_as_shot(&bytes).unwrap();
        assert!(read.camera.is_some());
        let mut stored = serde_json::to_value(read).unwrap();
        stored.as_object_mut().unwrap().remove("camera");
        let stored: AsShot = serde_json::from_value(stored).unwrap();
        assert!(stored.camera.is_none());
        remember(&path, stored);
        assert_eq!(as_shot(&path).camera, read.camera);
        assert_eq!(
            as_shot_for(&path, &serde_json::json!({})).camera,
            read.camera
        );
    }

    #[test]
    fn a_bm3d_copy_looks_like_its_original_and_gets_the_look_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = matched_raw(dir.path());
        let settings = crate::app::settings::AppSettings::default();
        let scene = DynamicImage::ImageRgb32F(Rgb32FImage::from_fn(16, 16, |x, y| {
            let light = 0.004 + 0.5 * (x as f32 / 15.0).powi(2);
            Rgb([light, light * (0.7 + y as f32 / 50.0), light * 0.8])
        }));
        let mut copies = Vec::new();
        for with_match in [true, false] {
            let original = |adjustments: serde_json::Value| {
                // What the library shows for the untouched photo.
                let mut shown = crate::library::thumbnails::render_unedited(
                    scene.clone(),
                    &path,
                    &adjustments,
                    &settings,
                    true,
                    RawCurve::Simple,
                );
                crate::render::image_processing::apply_working_display_to_srgb(&mut shown, true);
                shown.to_rgb32f()
            };
            let develop = || {
                let source = Path::new(&path);
                let shown = original(crate::render::adjustment_utils::default_adjustments(source));
                let look = source_look(&path, &HashMap::new());
                (
                    shown,
                    develop_source_look(scene.clone(), &path, &look, &settings),
                )
            };
            let (shown, developed) = if with_match {
                with_factory_settings(develop)
            } else {
                develop()
            };
            let saved = write_denoised_output(
                &DenoisedOutput::Image(developed),
                dir.path(),
                &format!("copy-{with_match}"),
                true,
                None,
            )
            .unwrap();
            let saved_path = saved.to_string_lossy().into_owned();
            // Even a recipe that asks for the match adds nothing to a developed file.
            let reopened = crate::library::thumbnails::render_unedited(
                image::open(&saved).unwrap(),
                &saved_path,
                &serde_json::json!({"cameraMatch": true}),
                &settings,
                false,
                RawCurve::Simple,
            )
            .to_rgb32f();
            for (a, b) in shown.as_raw().iter().zip(reopened.as_raw()) {
                assert!(
                    (a.clamp(0.0, 1.0) - b).abs() < 1e-3,
                    "{with_match}: {a} {b}"
                );
            }
            copies.push(reopened);
        }
        let apart = copies[0]
            .as_raw()
            .iter()
            .zip(copies[1].as_raw())
            .map(|(a, b)| (a - b).abs())
            .fold(0.0, f32::max);
        assert!(apart > 0.02, "match on and off look the same: {apart}");
    }

    fn agx_defaults() -> crate::adjustments::develop_defaults::DevelopDefaultsSettings {
        crate::adjustments::develop_defaults::DevelopDefaultsSettings {
            preset_id: Some("agx".into()),
            apply_to_non_raw: true,
            ..Default::default()
        }
    }

    #[test]
    fn a_developed_copy_gets_its_tone_mapper_once_from_single_and_batch() {
        use crate::adjustments::develop_defaults::{resolve, with_preset_settings};
        let settings = crate::app::settings::AppSettings::default();
        let scene = DynamicImage::ImageRgb32F(Rgb32FImage::from_fn(16, 16, |x, y| {
            let light = 0.004 + 0.5 * (x as f32 / 15.0).powi(2);
            Rgb([light, light * (0.7 + y as f32 / 50.0), light * 0.8])
        }));
        let render = |image: DynamicImage, path: &str, is_raw: bool| {
            let sidecar = parse_virtual_path(path).1;
            let edits = crate::metadata::sidecar::load_sidecar(&sidecar).adjustments;
            let look = resolve(&edits, Path::new(path));
            crate::library::thumbnails::render_unedited(
                image,
                path,
                &look,
                &settings,
                is_raw,
                RawCurve::Simple,
            )
        };
        let agx = serde_json::json!({"toneMapper": "agx"});
        let mut looks = Vec::new();
        // No recipe: AgX comes from the develop defaults, which non-raw files get as well.
        for recipe in [
            Some(serde_json::json!({"toneMapper": "basic", "cameraMatch": true})),
            Some(serde_json::json!({"toneMapper": "basic", "cameraMatch": false})),
            Some(serde_json::json!({"toneMapper": "agx", "cameraMatch": true})),
            Some(serde_json::json!({"toneMapper": "agx", "cameraMatch": false})),
            None,
        ] {
            let dir = tempfile::tempdir().unwrap();
            let path = matched_raw(dir.path());
            if let Some(recipe) = &recipe {
                let metadata = serde_json::json!({"adjustments": recipe, "rating": 4});
                fs::write(parse_virtual_path(&path).1, metadata.to_string()).unwrap();
            }
            with_preset_settings(&agx_defaults(), &agx, || {
                let mut shown = render(scene.clone(), &path, true);
                crate::render::image_processing::apply_working_display_to_srgb(&mut shown, true);
                let shown = shown.to_rgb32f();
                let develop = || {
                    let look = source_look(&path, &HashMap::new());
                    DenoisedOutput::Image(develop_source_look(
                        scene.clone(),
                        &path,
                        &look,
                        &settings,
                    ))
                };
                let single = save_denoised_next_to(&path, &develop()).unwrap();
                let batch = run_batch(&DenoiseJob::testing(), std::slice::from_ref(&path), |_| {
                    Ok(develop())
                });
                for copy in [&single, &batch[0]] {
                    let reopened = render(image::open(copy).unwrap(), copy, false).to_rgb32f();
                    for (a, b) in shown.as_raw().iter().zip(reopened.as_raw()) {
                        assert!((a.clamp(0.0, 1.0) - b).abs() < 1e-3, "{recipe:?}: {a} {b}");
                    }
                    let sidecar = parse_virtual_path(copy).1;
                    let rating = crate::metadata::sidecar::load_sidecar(&sidecar).rating;
                    assert_eq!(rating, if recipe.is_some() { 4 } else { 0 });
                }
                looks.push(shown);
            });
        }
        // The recipes really look different, or this would prove nothing.
        for (a, b) in [(0, 1), (0, 2), (1, 3), (2, 3)] {
            let apart = looks[a].as_raw().iter().zip(looks[b].as_raw());
            assert!(apart.map(|(a, b)| (a - b).abs()).fold(0.0, f32::max) > 0.02);
        }
    }

    #[test]
    fn nind_develops_a_raw_the_way_its_original_is_shown() {
        let dir = tempfile::tempdir().unwrap();
        let path = matched_raw(dir.path());
        let source = Path::new(&path);
        let settings = crate::app::settings::AppSettings::default();
        let developed = |look: &serde_json::Value| {
            crate::render::uniforms::get_all_adjustments_from_json(
                look,
                true,
                crate::decode::as_shot::as_shot_for(&path, look),
                crate::render::options::resolve_render_options(&settings, true),
            )
        };
        let views = || {
            let look = source_look(&path, &HashMap::new());
            let shown = crate::render::adjustment_utils::uncropped_default_adjustments(source);
            (developed(&look), developed(&shown))
        };
        let (nind_on, shown_on) = with_factory_settings(views);
        let (nind_off, shown_off) = views();
        assert!(bytemuck::bytes_of(&nind_on) == bytemuck::bytes_of(&shown_on));
        assert!(bytemuck::bytes_of(&nind_off) == bytemuck::bytes_of(&shown_off));
        assert!(bytemuck::bytes_of(&nind_on) != bytemuck::bytes_of(&nind_off));

        let agx = serde_json::json!({"toneMapper": "agx"});
        let (nind_agx, shown_agx) = crate::adjustments::develop_defaults::with_preset_settings(
            &agx_defaults(),
            &agx,
            views,
        );
        assert_eq!(nind_agx.global.tonemapper_mode, 1);
        assert!(bytemuck::bytes_of(&nind_agx) == bytemuck::bytes_of(&shown_agx));
    }

    #[test]
    fn nind_preserves_prepared_encoded_rgb() {
        let encoded = Rgb32FImage::from_pixel(2, 2, Rgb([0.0, 0.01292, 0.4613561]));
        let unchanged = nind_model_input(DynamicImage::ImageRgb32F(encoded.clone())).unwrap();
        assert_eq!(unchanged, encoded);
    }

    #[test]
    fn nind_model_view_bounds_hdr_without_mutating_the_source_and_rejects_nonfinite() {
        let source = Rgb32FImage::from_pixel(2, 2, Rgb([-0.1, 1.0, 4.0]));
        let view = nind_model_input(DynamicImage::ImageRgb32F(source.clone())).unwrap();
        assert_eq!(view.get_pixel(0, 0)[0], 0.0);
        assert!((view.get_pixel(0, 0)[1] - 1.0).abs() < 1e-6);
        assert_eq!(view.get_pixel(0, 0)[2], 1.0);
        assert_eq!(source.get_pixel(0, 0).0, [-0.1, 1.0, 4.0]);
        for invalid in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let image = Rgb32FImage::from_pixel(1, 1, Rgb([invalid, 0.18, 0.2]));
            assert!(nind_model_input(DynamicImage::ImageRgb32F(image)).is_err());
        }
    }

    #[test]
    fn nind_prepared_shadow_save_does_not_apply_another_tone_curve() {
        let prepared = Rgb32FImage::from_pixel(2, 2, Rgb([0.0, 0.001292, 0.4613561]));
        let encoded = nind_model_input(DynamicImage::ImageRgb32F(prepared)).unwrap();
        assert!(!uses_default_raw_tone(true, "ai"));
        assert!(!uses_default_raw_tone(false, "ai"));
        assert!(uses_default_raw_tone(true, "bm3d"));
        assert!(uses_default_raw_tone(true, "raw9"));
        assert!(uses_default_raw_tone(true, "tree_best"));
        let directory = tempfile::tempdir().unwrap();
        let result = DenoisedOutput::Image(DynamicImage::ImageRgb32F(encoded));
        let path = write_denoised_output(&result, directory.path(), "result", true, None).unwrap();
        let pixel = *image::open(&path).unwrap().to_rgb16().get_pixel(0, 0);
        assert_eq!(pixel[0], 0);
        assert!(
            (pixel[1] as i32 - 85).abs() <= 1,
            "faint signal was crushed: {pixel:?}"
        );
        assert!(
            (pixel[2] as i32 - 30235).abs() <= 1,
            "tone curve baked into save: {pixel:?}"
        );
    }

    #[test]
    #[ignore = "Local NIND encoding integration; set RAPIDROOM_NIND_MODEL and RAPIDROOM_NIND_OUTPUT, under flock"]
    fn real_nind_encoded_rgb_smoke() {
        let model = std::env::var("RAPIDROOM_NIND_MODEL").unwrap();
        let session = Mutex::new(crate::ai::models::nind_test_session(model.as_ref()));
        let input = Rgb32FImage::from_fn(513, 257, |x, y| {
            Rgb([
                0.0001 + x as f32 / 6412.5,
                0.0002 + y as f32 / 3212.5,
                0.003,
            ])
        });
        let encoded = nind_model_input(DynamicImage::ImageRgb32F(input)).unwrap();
        let root = std::path::PathBuf::from(std::env::var("RAPIDROOM_NIND_OUTPUT").unwrap());
        let original = DenoisedOutput::Image(DynamicImage::ImageRgb32F(encoded.clone()));
        write_denoised_output(&original, &root, "nind-encoded-input", true, None).unwrap();
        for intensity in [0.1, 0.5, 0.9] {
            let result = crate::ai::tiling::run_ai_denoise(
                &encoded,
                intensity,
                &session,
                &DenoiseJob::testing(),
            )
            .unwrap();
            let output = result.to_rgb32f();
            assert_eq!(output.dimensions(), encoded.dimensions());
            assert!(output.pixels().all(|p| p.0.iter().all(|v| v.is_finite())));
            write_denoised_output(
                &DenoisedOutput::Image(result),
                &root,
                &format!("nind-encoded-{}", (intensity * 100.0) as u32),
                true,
                None,
            )
            .unwrap();
        }
    }

    struct Lcg(u64);

    impl Lcg {
        fn uniform(&mut self) -> f32 {
            self.0 = self
                .0
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            ((self.0 >> 40) as f32 + 0.5) / (1u64 << 24) as f32
        }

        fn gaussian(&mut self) -> f32 {
            let u1 = self.uniform();
            let u2 = self.uniform();
            (-2.0 * u1.ln()).sqrt() * (2.0 * std::f32::consts::PI * u2).cos()
        }
    }

    fn clean_image(w: u32, h: u32, checker: bool) -> Rgb32FImage {
        Rgb32FImage::from_fn(w, h, |x, y| {
            let fx = x as f32 / w as f32;
            let fy = y as f32 / h as f32;
            let square = if checker && (x / 24 + y / 24) % 2 == 0 {
                0.15
            } else {
                0.0
            };
            Rgb([
                0.25 + 0.4 * fx + square,
                0.3 + 0.3 * fy + square,
                0.55 - 0.3 * fx + square,
            ])
        })
    }

    fn add_noise(img: &Rgb32FImage, sigma: f32, seed: u64) -> Rgb32FImage {
        let mut rng = Lcg(seed);
        let mut out = img.clone();
        for p in out.pixels_mut() {
            for c in 0..3 {
                p[c] = (p[c] + rng.gaussian() * sigma).clamp(0.0, 1.0);
            }
        }
        out
    }

    fn rmse(a: &Rgb32FImage, b: &Rgb32FImage) -> f32 {
        let mut sum = 0.0f64;
        for (pa, pb) in a.pixels().zip(b.pixels()) {
            for c in 0..3 {
                let d = (pa[c] - pb[c]) as f64 * 255.0;
                sum += d * d;
            }
        }
        (sum / (a.len() as f64)).sqrt() as f32
    }

    #[test]
    fn bm3d_strength_does_not_add_noise_back() {
        let clean = clean_image(128, 128, false);
        for sigma in [20.0, 35.0] {
            let noisy = add_noise(&clean, sigma / 255.0, 27);
            let mut prev = f32::MAX;
            for step in 3..=10 {
                let intensity = step as f32 / 10.0;
                let err = rmse(&bm3d_denoise(&noisy, intensity, 1.0, None).unwrap(), &clean);
                assert!(
                    err <= prev + 0.1,
                    "sigma {sigma}: RMSE rose from {prev:.2} to {err:.2} at intensity {intensity:.1}"
                );
                prev = err;
            }
        }
    }

    #[test]
    fn bm3d_output_is_closer_to_clean_than_input() {
        let clean = clean_image(128, 128, true);
        let noisy = add_noise(&clean, 20.0 / 255.0, 27);
        let noisy_err = rmse(&noisy, &clean);
        for step in 1..=10 {
            let intensity = step as f32 / 10.0;
            let err = rmse(&bm3d_denoise(&noisy, intensity, 1.0, None).unwrap(), &clean);
            assert!(
                err < noisy_err,
                "intensity {intensity:.1}: RMSE {err:.2} not below noisy input {noisy_err:.2}"
            );
        }
    }

    type Events = Arc<Mutex<Vec<(String, serde_json::Value)>>>;

    fn job_with_events(
        jobs: &Arc<DenoiseJobs>,
        cancel_when: impl Fn(&str, &serde_json::Value) -> bool + Send + Sync + 'static,
    ) -> (DenoiseJob, Events) {
        let id = jobs.create();
        let events: Events = Arc::default();
        let (jobs_ref, events_ref) = (jobs.clone(), events.clone());
        let sink: EventSink = Arc::new(move |event, payload| {
            if cancel_when(event, &payload) {
                jobs_ref.cancel(id);
            }
            events_ref
                .lock()
                .unwrap()
                .push((event.to_string(), payload));
        });
        (jobs.start(id, Some(sink)).unwrap(), events)
    }

    fn messages(events: &Events) -> Vec<String> {
        events
            .lock()
            .unwrap()
            .iter()
            .filter_map(|(_, p)| p["message"].as_str().map(str::to_string))
            .collect()
    }

    #[test]
    fn job_ids_are_unique_and_start_once() {
        let jobs = DenoiseJobs::default();
        let (a, b) = (jobs.create(), jobs.create());
        assert_ne!(a, b);
        assert!(jobs.start(a, None).is_some());
        assert!(jobs.start(a, None).is_none());
        jobs.cancel(b);
        assert!(jobs.start(b, None).is_none());
        assert!(jobs.start(999, None).is_none());
    }

    #[test]
    fn events_carry_the_job_id() {
        let jobs = Arc::new(DenoiseJobs::default());
        let (job, events) = job_with_events(&jobs, |_, _| false);
        job.progress("Loading image...");
        let events = events.lock().unwrap();
        assert_eq!(events[0].0, "denoise-progress");
        assert_eq!(events[0].1["jobId"], job.id);
        assert_eq!(events[0].1["message"], "Loading image...");
    }

    #[test]
    fn bm3d_stops_between_tiles_when_cancelled() {
        let noisy = add_noise(&clean_image(160, 160, true), 20.0 / 255.0, 27);
        let jobs = Arc::new(DenoiseJobs::default());
        let (job, events) = job_with_events(&jobs, |_, p| {
            p["message"]
                .as_str()
                .is_some_and(|m| m.starts_with("Step 1/2 - "))
        });
        let result = bm3d_denoise(&noisy, 0.5, 1.0, Some(&job));
        assert_eq!(result.unwrap_err(), DENOISE_CANCELLED);
        let messages = messages(&events);
        assert!(messages.iter().any(|m| m.starts_with("Step 1/2 - ")));
        assert!(
            !messages
                .iter()
                .any(|m| m.starts_with("Step 2/2") || m == "Blending detail..."),
            "work continued after cancellation: {messages:?}"
        );
    }

    #[test]
    fn bm3d_does_no_tile_work_when_cancelled_before_start() {
        let noisy = add_noise(&clean_image(64, 64, false), 20.0 / 255.0, 3);
        let jobs = Arc::new(DenoiseJobs::default());
        let (job, events) =
            job_with_events(&jobs, |_, p| p["message"] == "Processing (Step 1/2)...");
        assert_eq!(
            bm3d_denoise(&noisy, 0.5, 1.0, Some(&job)).unwrap_err(),
            DENOISE_CANCELLED
        );
        assert_eq!(messages(&events), vec!["Processing (Step 1/2)..."]);
    }

    #[test]
    fn cancelled_or_older_jobs_cannot_overwrite_the_stored_result() {
        let slot: DenoiseResult = Arc::default();
        let jobs = Arc::new(DenoiseJobs::default());
        let (old, _) = job_with_events(&jobs, |_, _| false);
        let (new, _) = job_with_events(&jobs, |_, _| false);
        let image = || DenoisedOutput::Image(DynamicImage::new_rgb8(1, 1));

        store_result(&slot, &new, image()).unwrap();
        assert_eq!(
            store_result(&slot, &old, image()).unwrap_err(),
            DENOISE_CANCELLED
        );
        assert_eq!(slot.lock().unwrap().as_ref().unwrap().job_id, new.id);

        let (newest, _) = job_with_events(&jobs, |_, _| false);
        jobs.cancel(newest.id);
        assert_eq!(
            store_result(&slot, &newest, image()).unwrap_err(),
            DENOISE_CANCELLED
        );
        assert_eq!(slot.lock().unwrap().as_ref().unwrap().job_id, new.id);
    }

    #[test]
    fn closing_a_completed_denoise_releases_its_image_only() {
        let slot: DenoiseResult = Arc::default();
        let jobs = Arc::new(DenoiseJobs::default());
        let (job, _) = job_with_events(&jobs, |_, _| false);
        let (other, _) = job_with_events(&jobs, |_, _| false);
        let image = Rgb32FImage::new(6000, 4000);
        let bytes = std::mem::size_of_val(image.as_raw().as_slice());
        store_result(
            &slot,
            &job,
            DenoisedOutput::Image(DynamicImage::ImageRgb32F(image)),
        )
        .unwrap();
        jobs.finish(job.id);

        cancel_job(&jobs, &slot, other.id);
        assert_eq!(slot.lock().unwrap().as_ref().unwrap().job_id, job.id);
        cancel_job(&jobs, &slot, job.id);
        assert!(slot.lock().unwrap().is_none());
        println!("24 MP denoise result retained after close: {bytes} bytes before, 0 bytes after");
    }

    #[test]
    fn failed_denoise_save_retries_unless_the_dialog_closed() {
        let slot: DenoiseResult = Arc::default();
        let jobs = Arc::new(DenoiseJobs::default());
        let (job, _) = job_with_events(&jobs, |_, _| false);
        store_result(&slot, &job, DenoisedOutput::Raw(vec![1, 2, 3])).unwrap();

        assert_eq!(
            save_result(&slot, job.id, |_| Err("disk full".into())).unwrap_err(),
            "disk full"
        );
        assert_eq!(
            save_result(&slot, job.id, |output| {
                assert!(matches!(output, DenoisedOutput::Raw(bytes) if bytes == &[1, 2, 3]));
                assert!(save_result(&slot, job.id, |_| panic!("duplicate save")).is_err());
                cancel_job(&jobs, &slot, job.id);
                Err("disk still full".into())
            })
            .unwrap_err(),
            "disk still full"
        );
        assert!(slot.lock().unwrap().is_none());
    }

    #[test]
    fn tree_batch_publishes_sensor_bytes_without_developing_previews() {
        let _card = crate::library::file_ops::card_mode_test_support::CardMode::off();
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("sample.arw");
        fs::write(&source, b"RAW fixture").unwrap();
        let path = source.to_string_lossy().into_owned();
        let output = b"DNG bytes from the sensor pipeline";
        let job = DenoiseJob::testing();
        let mut developments = 0;
        let saved = run_batch(&job, &[path], |_| {
            prepare_output_for_save(
                DenoiseModels::Tree {
                    sessions: Vec::new(),
                    fast: true,
                    sharpen: false,
                },
                |_, fast, sharpen| {
                    assert!(fast);
                    assert!(!sharpen);
                    Ok(output.to_vec())
                },
                |_| Err("not Okeinla".into()),
                |_| {
                    developments += 1;
                    Err("Batch Tree output should not be developed".into())
                },
            )
        });

        assert_eq!(developments, 0);
        assert_eq!(saved.len(), 1);
        assert_eq!(fs::read(&saved[0]).unwrap(), output);
        assert_eq!(fs::read(source).unwrap(), b"RAW fixture");
    }

    fn batch_dir() -> (tempfile::TempDir, Vec<String>) {
        let dir = tempfile::tempdir().unwrap();
        let paths = ["a", "b", "c"]
            .iter()
            .map(|name| {
                let path = dir.path().join(format!("{name}.png"));
                DynamicImage::new_rgb8(4, 4).save(&path).unwrap();
                path.to_string_lossy().to_string()
            })
            .collect();
        (dir, paths)
    }

    fn partial_files(dir: &Path) -> Vec<String> {
        fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
            .filter(|name| name.ends_with(".partial"))
            .collect()
    }

    #[test]
    fn virtual_copy_batch_keeps_its_sidecar_and_pending_exposure_policy() {
        let (dir, paths) = batch_dir();
        let original_pixels = fs::read(&paths[0]).unwrap();
        let selected = format!("{}?vc=legacy-look", paths[0]);
        let (_, base_sidecar) = parse_virtual_path(&paths[0]);
        let (_, selected_sidecar) = parse_virtual_path(&selected);
        let base = crate::metadata::sidecar::ImageMetadata {
            adjustments: serde_json::json!({
                "baselineExposure": true, "cameraExposureCompensation": true,
            }),
            ..Default::default()
        };
        let virtual_copy = crate::metadata::sidecar::ImageMetadata {
            adjustments: serde_json::json!({
                "exposure": 1.25, "baselineExposure": true,
                "cameraExposureCompensation": false,
            }),
            ..Default::default()
        };
        let base_bytes = serde_json::to_vec(&base).unwrap();
        let copy_bytes = serde_json::to_vec(&virtual_copy).unwrap();
        fs::write(&base_sidecar, &base_bytes).unwrap();
        fs::write(&selected_sidecar, &copy_bytes).unwrap();
        let pending_reset = HashMap::from([(
            selected.clone(),
            serde_json::json!({
                "baselineExposure": true, "cameraExposureCompensation": true,
            }),
        )]);
        let jobs = Arc::new(DenoiseJobs::default());
        let (job, _) = job_with_events(&jobs, |_, _| false);
        let saved = run_batch(&job, std::slice::from_ref(&selected), |path| {
            assert_eq!(
                selected_exposure_policy(path, &HashMap::new()),
                virtual_copy.adjustments
            );
            assert_eq!(
                selected_exposure_policy(path, &pending_reset),
                pending_reset[&selected]
            );
            assert_eq!(
                selected_exposure_policy(&paths[0], &pending_reset),
                base.adjustments
            );
            Ok(DenoisedOutput::Image(image::open(&paths[0]).unwrap()))
        });
        let output = dir.path().join("a_Denoised.png");
        assert_eq!(saved, vec![output.to_string_lossy().to_string()]);
        assert_eq!(
            image::open(output).unwrap().to_rgb8(),
            image::open(&paths[0]).unwrap().to_rgb8()
        );
        let (_, output_sidecar) = parse_virtual_path(&saved[0]);
        assert_eq!(fs::read(output_sidecar).unwrap(), copy_bytes);
        assert_eq!(fs::read(&base_sidecar).unwrap(), base_bytes);
        assert_eq!(fs::read(&selected_sidecar).unwrap(), copy_bytes);
        assert_eq!(fs::read(&paths[0]).unwrap(), original_pixels);
    }

    #[test]
    fn batch_stops_between_files_and_keeps_finished_and_existing_files() {
        let (dir, paths) = batch_dir();
        let existing = dir.path().join("b_Denoised.png");
        fs::write(&existing, b"user file").unwrap();

        let jobs = Arc::new(DenoiseJobs::default());
        let (job, events) = job_with_events(&jobs, |event, p| {
            event == "denoise-batch-progress" && p["current"] == 2
        });
        let mut calls = 0;
        let saved = run_batch(&job, &paths, |_| {
            calls += 1;
            job.check()?;
            Ok(DenoisedOutput::Image(DynamicImage::new_rgb8(4, 4)))
        });

        let first = dir.path().join("a_Denoised.png");
        assert_eq!(saved, vec![first.to_string_lossy().to_string()]);
        assert!(image::open(&first).is_ok());
        assert_eq!(calls, 2);
        assert_eq!(fs::read(&existing).unwrap(), b"user file");
        assert!(!dir.path().join("c_Denoised.png").exists());
        assert!(partial_files(dir.path()).is_empty());
        assert!(
            events
                .lock()
                .unwrap()
                .iter()
                .all(|(e, _)| e != "denoise-error")
        );
    }

    #[test]
    fn raw_batch_keeps_sensor_bytes_and_cancel_preserves_existing_dng() {
        let (dir, paths) = batch_dir();
        let existing = dir.path().join("b_Denoised.dng");
        fs::write(&existing, b"existing sensor").unwrap();
        let jobs = Arc::new(DenoiseJobs::default());
        let (job, _) = job_with_events(&jobs, |event, p| {
            event == "denoise-batch-progress" && p["current"] == 2
        });
        let bytes = b"cached sensor bytes";
        let saved = run_batch(&job, &paths, |_| {
            job.check()?;
            Ok(DenoisedOutput::Raw(bytes.to_vec()))
        });
        let first = dir.path().join("a_Denoised.dng");
        assert_eq!(saved, vec![first.to_string_lossy().to_string()]);
        assert_eq!(fs::read(first).unwrap(), bytes);
        assert_eq!(fs::read(existing).unwrap(), b"existing sensor");
        assert!(!dir.path().join("c_Denoised.dng").exists());
        assert!(partial_files(dir.path()).is_empty());
    }

    #[test]
    fn batch_cancelled_while_writing_removes_the_partial_file_only() {
        let (dir, paths) = batch_dir();
        let existing = dir.path().join("a_Denoised.png");
        fs::write(&existing, b"user file").unwrap();

        let jobs = Arc::new(DenoiseJobs::default());
        let (job, _) = job_with_events(&jobs, |_, _| false);
        let saved = run_batch(&job, &paths, |_| {
            jobs.cancel(job.id);
            Ok(DenoisedOutput::Image(DynamicImage::new_rgb8(4, 4)))
        });

        assert!(saved.is_empty());
        assert_eq!(fs::read(&existing).unwrap(), b"user file");
        assert!(!dir.path().join("b_Denoised.png").exists());
        assert!(partial_files(dir.path()).is_empty());
    }

    #[test]
    fn rerunning_denoise_keeps_the_first_output_and_the_edits_saved_for_it() {
        let (dir, paths) = batch_dir();
        let first = dir.path().join("a_Denoised.png");
        let jobs = Arc::new(DenoiseJobs::default());
        let (job, _) = job_with_events(&jobs, |_, _| false);
        let single = std::slice::from_ref(&paths[0]);
        assert_eq!(
            run_batch(&job, single, |_| Ok(DenoisedOutput::Image(
                DynamicImage::new_rgb8(4, 4)
            ))),
            vec![first.to_string_lossy().to_string()]
        );

        // The user edits the denoised photo.
        let first_pixels = fs::read(&first).unwrap();
        let (_, first_sidecar) = parse_virtual_path(&first.to_string_lossy());
        fs::write(&first_sidecar, br#"{"adjustments":{"exposure":2.0}}"#).unwrap();
        let (_, source_sidecar) = parse_virtual_path(&paths[0]);
        fs::write(&source_sidecar, br#"{"adjustments":{"exposure":-1.0}}"#).unwrap();

        let second = run_batch(&job, single, |_| {
            Ok(DenoisedOutput::Image(DynamicImage::new_rgb8(6, 6)))
        });
        let second_path = dir.path().join("a_Denoised_1.png");
        assert_eq!(second, vec![second_path.to_string_lossy().to_string()]);
        assert_eq!(fs::read(&first).unwrap(), first_pixels);
        assert_eq!(
            fs::read(&first_sidecar).unwrap(),
            br#"{"adjustments":{"exposure":2.0}}"#
        );
        assert_eq!(image::open(&second_path).unwrap().width(), 6);
        let (_, second_sidecar) = parse_virtual_path(&second_path.to_string_lossy());
        assert!(fs::read_to_string(second_sidecar).unwrap().contains("-1.0"));
        assert!(partial_files(dir.path()).is_empty());
    }

    #[test]
    fn same_stem_sources_in_one_batch_get_distinct_outputs() {
        let dir = tempfile::tempdir().unwrap();
        let png = dir.path().join("a.png");
        let jpg = dir.path().join("a.jpg");
        DynamicImage::new_rgb8(4, 4).save(&png).unwrap();
        DynamicImage::new_rgb8(4, 4).save(&jpg).unwrap();
        let paths = vec![
            png.to_string_lossy().to_string(),
            format!("{}?vc=look", png.to_string_lossy()),
            jpg.to_string_lossy().to_string(),
        ];
        let jobs = Arc::new(DenoiseJobs::default());
        let (job, _) = job_with_events(&jobs, |_, _| false);
        let mut width = 0;
        let saved = run_batch(&job, &paths, |_| {
            width += 1;
            Ok(DenoisedOutput::Image(DynamicImage::new_rgb8(width, 4)))
        });
        assert_eq!(saved.len(), 3);
        let unique: std::collections::HashSet<_> = saved.iter().collect();
        assert_eq!(unique.len(), 3);
        for (i, path) in saved.iter().enumerate() {
            assert_eq!(image::open(path).unwrap().width(), i as u32 + 1);
        }
    }

    #[test]
    fn a_leftover_sidecar_without_its_image_is_not_adopted_by_a_new_output() {
        let (dir, paths) = batch_dir();
        let orphan = dir.path().join("a_Denoised.png.rrdata");
        fs::write(&orphan, br#"{"adjustments":{"exposure":3.0}}"#).unwrap();
        let jobs = Arc::new(DenoiseJobs::default());
        let (job, _) = job_with_events(&jobs, |_, _| false);
        let saved = run_batch(&job, std::slice::from_ref(&paths[0]), |_| {
            Ok(DenoisedOutput::Image(DynamicImage::new_rgb8(4, 4)))
        });
        assert_eq!(
            saved,
            vec![
                dir.path()
                    .join("a_Denoised_1.png")
                    .to_string_lossy()
                    .to_string()
            ]
        );
        assert_eq!(
            fs::read(&orphan).unwrap(),
            br#"{"adjustments":{"exposure":3.0}}"#
        );
    }

    #[test]
    fn two_saves_at_once_never_share_a_name() {
        let (dir, paths) = batch_dir();
        let source = paths[0].clone();
        let barrier = Arc::new(std::sync::Barrier::new(8));
        let handles: Vec<_> = (0..8)
            .map(|i| {
                let (source, barrier) = (source.clone(), barrier.clone());
                std::thread::spawn(move || {
                    let image = DenoisedOutput::Image(DynamicImage::new_rgb8(i + 1, 4));
                    barrier.wait();
                    (i + 1, save_denoised_next_to(&source, &image).unwrap())
                })
            })
            .collect();
        let mut names = std::collections::HashSet::new();
        for handle in handles {
            let (width, path) = handle.join().unwrap();
            assert_eq!(image::open(&path).unwrap().width(), width);
            names.insert(path);
        }
        assert_eq!(names.len(), 8);
        assert!(partial_files(dir.path()).is_empty());
    }

    #[test]
    fn a_failed_save_leaves_no_partial_and_touches_nothing() {
        let (dir, paths) = batch_dir();
        let existing = dir.path().join("a_Denoised.png");
        fs::write(&existing, b"user file").unwrap();
        let gone = dir.path().join("missing").join("a.png");
        let image = DenoisedOutput::Image(DynamicImage::new_rgb8(4, 4));
        assert!(save_denoised_next_to(&gone.to_string_lossy(), &image).is_err());
        assert_eq!(fs::read(&existing).unwrap(), b"user file");
        assert!(partial_files(dir.path()).is_empty());
        let saved = save_denoised_next_to(&paths[0], &image).unwrap();
        assert!(saved.ends_with("a_Denoised_1.png"));
        assert_eq!(fs::read(&existing).unwrap(), b"user file");
    }

    #[test]
    fn a_denoised_copy_keeps_values_that_only_the_xmp_has() {
        for developed in [false, true] {
            let p = crate::metadata::xmp::rapidroom_tests::seed::Listed::new("IMG.ARW");
            let output = p.dir.path().join("IMG_Denoised.tiff");
            copy_edits_to_output(&p.sidecar, &output, developed).unwrap();
            let saved = parse_virtual_path(&output.to_string_lossy()).1;
            assert_eq!(crate::metadata::sidecar::load_sidecar(&saved).rating, 4);
            assert!(!p.sidecar.exists());
        }
    }

    #[test]
    fn a_snapshot_of_a_developed_copy_has_no_second_tone_mapper() {
        use crate::metadata::history::{snapshot_adjustments, stash};
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("a.ARW.rrdata");
        let mut blobs = crate::metadata::history::Blobs::new();
        let mut snapshots = Vec::new();
        for (id, tone_mapper, note) in [
            ("small", "agx", "x".to_string()),
            ("large", "agx", "x".repeat(10_000)),
            ("basic", "basic", "x".to_string()),
        ] {
            let mut adjustments =
                serde_json::json!({"toneMapper": tone_mapper, "exposure": 1.0, "note": note});
            stash(&mut adjustments, &mut blobs);
            snapshots.push(serde_json::json!({
                "id": id, "version": 2, "name": id, "at": 1, "adjustments": adjustments
            }));
        }
        let metadata = serde_json::json!({
            "adjustments": {"toneMapper": "basic", "exposure": 0.5},
            "snapshots": snapshots,
            "blobs": blobs,
        });
        fs::write(&source, metadata.to_string()).unwrap();
        for (developed, expected) in [(true, "basic"), (false, "agx")] {
            let output = dir.path().join(format!("a_{developed}.tiff"));
            copy_edits_to_output(&source, &output, developed).unwrap();
            let copy = crate::metadata::sidecar::load_sidecar(
                &parse_virtual_path(&output.to_string_lossy()).1,
            );
            assert_eq!(copy.adjustments["exposure"], 0.5);
            for (id, tone_mapper) in [("small", expected), ("large", expected), ("basic", "basic")]
            {
                let snapshot = snapshot_adjustments(&copy, id).unwrap();
                assert_eq!(snapshot["toneMapper"], tone_mapper, "{id}, {developed}");
                assert_eq!(snapshot["exposure"], 1.0);
                let note = if id == "large" { 10_000 } else { 1 };
                assert_eq!(snapshot["note"].as_str().unwrap().len(), note);
            }
        }
    }

    #[test]
    fn a_new_output_never_replaces_a_sidecar_that_already_exists() {
        let (dir, paths) = batch_dir();
        let (_, source_sidecar) = parse_virtual_path(&paths[0]);
        fs::write(&source_sidecar, br#"{"adjustments":{"exposure":1.0}}"#).unwrap();
        let existing = dir.path().join("x.png.rrdata");
        fs::write(&existing, br#"{"adjustments":{"exposure":9.0}}"#).unwrap();
        let error = copy_sidecar_to_new_output(&source_sidecar, &existing).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::AlreadyExists);
        assert_eq!(
            fs::read(&existing).unwrap(),
            br#"{"adjustments":{"exposure":9.0}}"#
        );
    }
}
