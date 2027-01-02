use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Condvar, Mutex};

use image::{DynamicImage, GenericImageView, GrayImage};
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex as TokioMutex;
use tokio::sync::Notify;
#[cfg(feature = "mcp")]
use tokio::sync::oneshot;
use wgpu::{Texture, TextureView};

use crate::adjustments::lut_processing::LutCache;
use crate::ai::models::AiState;
use crate::app::launch_request::ExternalEditSession;
use crate::decode::as_shot::AsShot;
use crate::integrations::tethering::CameraSession;
use crate::merge::MergeSlot;
use crate::render::analytics::AnalyticsFrame;
use crate::render::cache_utils::{DecodeFlights, DecodedImageCache};
use crate::render::color_space::OutputColorSpace;
use crate::render::gpu::context::GpuContext;
use crate::render::gpu::display::DisplayLayer;
use crate::render::gpu::processor::GpuProcessor;
use crate::render::options::RenderOptions;

pub struct AiTaskToken {
    cancelled: AtomicBool,
    notify: Notify,
}

impl AiTaskToken {
    pub fn new() -> Self {
        Self {
            cancelled: AtomicBool::new(false),
            notify: Notify::new(),
        }
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        self.notify.notify_waiters();
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    pub async fn wait_for_cancel(&self) {
        let notified = self.notify.notified();
        if self.is_cancelled() {
            return;
        }
        notified.await;
    }
}

impl Default for AiTaskToken {
    fn default() -> Self {
        Self::new()
    }
}

pub struct AiTaskGuard<'a> {
    active_ai_tasks: &'a Mutex<HashMap<String, Arc<AiTaskToken>>>,
    task_id: String,
    pub token: Arc<AiTaskToken>,
}

impl<'a> AiTaskGuard<'a> {
    pub fn new(
        active_ai_tasks: &'a Mutex<HashMap<String, Arc<AiTaskToken>>>,
        task_id: String,
    ) -> Self {
        let token = Arc::new(AiTaskToken::new());
        active_ai_tasks
            .lock()
            .unwrap()
            .insert(task_id.clone(), Arc::clone(&token));
        Self {
            active_ai_tasks,
            task_id,
            token,
        }
    }
}

impl<'a> Drop for AiTaskGuard<'a> {
    fn drop(&mut self) {
        let mut tasks = self.active_ai_tasks.lock().unwrap();
        if let Some(existing) = tasks.get(&self.task_id)
            && Arc::ptr_eq(existing, &self.token)
        {
            tasks.remove(&self.task_id);
        }
    }
}

#[derive(Serialize, Deserialize)]
pub struct WindowState {
    pub width: u32,
    pub height: u32,
    pub x: i32,
    pub y: i32,
    pub maximized: bool,
    pub fullscreen: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum PreviewTarget {
    Editor,
    Viewer,
}

impl PreviewTarget {
    pub const ALL: [PreviewTarget; 2] = [PreviewTarget::Editor, PreviewTarget::Viewer];
}

#[derive(Clone, Copy, PartialEq)]
pub struct FrameContent {
    pub job_hash: u64,
    pub patch_hash: u64,
    pub render: RenderOptions,
}

#[derive(Clone, Copy)]
pub struct ShownFrame {
    pub content: FrameContent,
    pub resolution: u32,
}

#[derive(Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ViewerImage {
    pub path: String,
    pub width: u32,
    pub height: u32,
}

pub struct ViewerSource {
    pub path: String,
    pub adjustments: serde_json::Value,
    pub content: FrameContent,
    pub interactive: bool,
}

#[derive(Default)]
pub struct ViewerSession {
    pub frame: Option<Vec<u8>>,
    pub shown: Option<ShownFrame>,
    pub source: Option<ViewerSource>,
    pub image: Option<ViewerImage>,
    pub target_resolution: Option<u32>,
}

pub struct ViewerState {
    pub background: [f32; 4],
    pub session: ViewerSession,
}

#[derive(Clone)]
pub struct LoadedImage {
    pub generation: usize,
    pub path: String,
    pub image: Arc<DynamicImage>,
    /// False while `image` comes from the half-precision cache: good for the screen, not for a
    /// file (#1220).
    pub is_exact: bool,
    pub is_raw: bool,
    pub as_shot: AsShot,
    /// Bumps when a provisional f16 buffer is replaced by a full decode of the
    /// same path. Preview caches key on this so the replacement cannot reuse
    /// pixels rendered from the half buffer.
    pub source_epoch: u64,
    pub has_gain_map: bool,
    pub source_time: Option<f64>,
    pub footage: bool,
    pub lens_source: Option<String>,
    /// Red/blue alignment the raw decode of `image` applied (#672).
    pub lateral_ca: Option<crate::adjustments::rapidroom_lateral_ca::LateralCa>,
    /// The file that `image` is from. `None` for a picture of a video.
    pub(crate) file: Option<crate::render::cache_utils::ThumbnailSourceFingerprint>,
}

impl LoadedImage {
    /// Whether the file is another one now (#1431). Not when it is out of reach.
    pub fn is_outdated(&self) -> bool {
        let source = crate::library::sidecars::parse_virtual_path(&self.path).0;
        let now = crate::render::cache_utils::ThumbnailSourceFingerprint::read(&source);
        self.file.is_some() && now.is_some() && self.file != now
    }

    pub fn lens_path(&self) -> &str {
        self.lens_source.as_deref().unwrap_or(&self.path)
    }
}

#[derive(Clone)]
pub struct PreviewSource {
    pub image: Arc<DynamicImage>,
    pub id: u64,
    pub transform: crate::render::source::SourceTransform,
    pub scale: f32,
    pub unscaled_crop_offset: (f32, f32),
}

impl PreviewSource {
    pub fn size(&self) -> (u32, u32) {
        self.transform.output_size(self.image.dimensions())
    }

    pub fn render_source<'a>(
        &'a self,
        adjustments: &'a serde_json::Value,
    ) -> crate::render::source::RenderSource<'a> {
        crate::render::source::RenderSource::new(
            &self.image,
            self.id,
            adjustments,
            self.transform.clone(),
        )
    }
}

#[derive(Clone)]
pub struct CachedPreview {
    pub preview: PreviewSource,
    pub transform_hash: u64,
    pub preview_dim: u32,
    pub source: usize,
    pub gain_weight: u32,
}

#[derive(Default)]
pub struct GpuImageCache {
    pub entries: Vec<GpuImageEntry>,
    pub sources: Vec<UploadedSource>,
}

pub struct UploadedSource {
    pub identity: u64,
    pub slot: crate::render::gpu::compute::Slot,
}

pub struct GpuImageEntry {
    pub id: u64,
    #[allow(dead_code)]
    pub texture: Texture,
    pub texture_view: TextureView,
    pub gf_coeffs_view: TextureView,
    pub tone_base_view: TextureView,
    pub haze_view: TextureView,
    pub airlight_view: TextureView,
    pub is_raw: u32,
    pub footage: bool,
    pub needs: crate::render::gpu::processor::GuidedNeeds,
    pub width: u32,
    pub height: u32,
    pub scale: f32,
    pub transform_key: u64,
    pub source_identity: u64,
    pub noise_key: u64,
}

pub struct GpuProcessorState {
    pub processor: GpuProcessor,
    pub width: u32,
    pub height: u32,
}

pub struct PreviewJob {
    pub source: PreviewSelection,
    pub adjustments: serde_json::Value,
    /// Not a step or preset that only takes the edit's place on the canvas.
    pub is_edit: bool,
    pub layer: DisplayLayer,
    pub is_interactive: bool,
    pub target_resolution: Option<u32>,
    pub roi: Option<(f32, f32, f32, f32)>,
    pub request_analytics: bool,
    pub compute_waveform: bool,
    pub active_waveform_channel: Option<String>,
    pub influence: Option<crate::rapidroom::influence::Influence>,
    pub soft_proof: Option<crate::rapidroom::print_proof::PrintProfileOptions>,
    pub scope_mask: Option<String>,
    pub responder: tokio::sync::oneshot::Sender<Result<Vec<u8>, String>>,
}

#[derive(Clone)]
pub struct PreviewSelection {
    pub path: String,
    pub generation: usize,
}

impl PreviewSelection {
    pub fn matches(&self, generation: usize, image: Option<&LoadedImage>) -> bool {
        self.generation == generation
            && image.is_some_and(|image| image.path == self.path && image.generation == generation)
    }

    pub fn is_current(&self, state: &AppState) -> bool {
        let image = state
            .original_image
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        self.matches(
            state.load_image_generation.load(Ordering::SeqCst),
            image.as_ref(),
        )
    }
}

pub enum PreviewTask {
    Editor(PreviewJob),
    Viewer,
    InstallFrame(
        Box<LoadedImage>,
        usize,
        tokio::sync::oneshot::Sender<Option<usize>>,
    ),
}

pub struct AnalyticsJob {
    pub generation: usize,
    pub path: String,
    pub frame: AnalyticsFrame,
    pub compute_waveform: bool,
    pub active_waveform_channel: Option<String>,
    pub scope_weights: Option<crate::render::analytics::ScopeWeights>,
}

pub struct AnalyticsConfig {
    pub generation: usize,
    pub path: String,
    pub compute_waveform: bool,
    pub active_waveform_channel: Option<String>,
    pub scope_weights: Option<crate::render::analytics::ScopeWeights>,
    pub sender: Sender<AnalyticsJob>,
    pub space: OutputColorSpace,
}

pub struct ThumbnailProgressTracker {
    pub total: usize,
    pub completed: usize,
}

pub struct ThumbnailManager {
    pub queue: Mutex<VecDeque<String>>,
    pub cvar: Condvar,
    pub processing_now: Mutex<HashSet<String>>,
    /// Paths asked for again while a worker was already on them: run once more when it finishes.
    pub rerun: Mutex<HashSet<String>>,
    /// Paths whose result was thrown away as stale once already: the next result is kept.
    pub retried: Mutex<HashSet<String>>,
    pub rotational_disk: AtomicBool,
    pub io_gate: Mutex<()>,
    pub cleared: AtomicU64,
    pub requests: AtomicU64,
    pub newest_queued: AtomicU64,
    /// Lookups that run now: their photos are not in the queue yet.
    pub lookups: AtomicUsize,
}

impl ThumbnailManager {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            queue: Mutex::new(VecDeque::new()),
            cvar: Condvar::new(),
            processing_now: Mutex::new(HashSet::new()),
            rerun: Mutex::new(HashSet::new()),
            retried: Mutex::new(HashSet::new()),
            rotational_disk: AtomicBool::new(false),
            io_gate: Mutex::new(()),
            cleared: AtomicU64::new(0),
            requests: AtomicU64::new(0),
            newest_queued: AtomicU64::new(0),
            lookups: AtomicUsize::new(0),
        })
    }
}

pub struct PendingMetadata {
    pub virtual_path: String,
    pub image_path: PathBuf,
    pub sidecar_path: PathBuf,
    pub attempts: u32,
    pub due: Option<std::time::Instant>,
}

pub struct MetadataManager {
    pub queue: Mutex<VecDeque<PendingMetadata>>,
    pub cvar: Condvar,
    pub pending: Mutex<HashSet<PathBuf>>,
}

impl MetadataManager {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            queue: Mutex::new(VecDeque::new()),
            cvar: Condvar::new(),
            pending: Mutex::new(HashSet::new()),
        })
    }
}

pub struct ThumbnailSource {
    pub hash: u64,
    pub image: Arc<DynamicImage>,
    pub original_dims: (u32, u32),
    pub full_max_dim: u32,
    pub processing_dim: u32,
    pub raw_scale_factor: f32,
}

#[cfg(feature = "mcp")]
#[derive(Clone)]
pub struct McpEditorState {
    pub path: String,
    pub adjustments: serde_json::Value,
    pub revision: String,
    pub validation_error: Option<String>,
}

#[cfg(feature = "mcp")]
#[derive(Default)]
pub struct McpMirror {
    pub port: u16,
    pub generation: u64,
    pub editor: Option<McpEditorState>,
}

#[cfg(feature = "mcp")]
impl McpMirror {
    pub fn stop(&mut self) {
        self.port = 0;
        self.generation += 1;
        self.editor = None;
    }

    pub fn publish(
        &mut self,
        generation: u64,
        editor: Option<McpEditorState>,
    ) -> Result<(), String> {
        if self.port == 0 || generation != self.generation {
            return Err("AI control session changed".into());
        }
        self.editor = editor;
        Ok(())
    }
}

#[cfg(feature = "mcp")]
pub struct McpRuntime {
    pub server: TokioMutex<Option<tokio::task::JoinHandle<()>>>,
    pub mirror: Mutex<McpMirror>,
    pub ui_waiters: Mutex<HashMap<String, oneshot::Sender<Result<serde_json::Value, String>>>>,
    pub(crate) name_echoes: Mutex<crate::app::assistant_text::NameEchoes>,
}

#[cfg(feature = "mcp")]
impl McpRuntime {
    pub fn new() -> Self {
        Self {
            server: TokioMutex::new(None),
            mirror: Mutex::default(),
            ui_waiters: Mutex::new(HashMap::new()),
            name_echoes: Mutex::new(crate::app::assistant_text::NameEchoes::default()),
        }
    }
}

#[cfg(feature = "mcp")]
impl Default for McpRuntime {
    fn default() -> Self {
        Self::new()
    }
}

pub struct AppState {
    pub window_setup_complete: AtomicBool,
    pub original_image: Mutex<Option<LoadedImage>>,
    pub cached_preview: Mutex<Option<CachedPreview>>,
    pub viewer_cached_preview: Mutex<Option<CachedPreview>>,
    pub gpu_context: Mutex<Option<GpuContext>>,
    pub gpu_image_cache: Mutex<Option<GpuImageCache>>,
    pub viewer_gpu_image_cache: Mutex<Option<GpuImageCache>>,
    pub gpu_processor: Mutex<Option<GpuProcessorState>>,
    pub ai_state: Mutex<Option<AiState>>,
    pub ai_init_lock: TokioMutex<()>,
    pub active_ai_tasks: Mutex<HashMap<String, Arc<AiTaskToken>>>,
    pub export_task_token: Arc<Mutex<Option<Arc<AtomicBool>>>>,
    pub denoise_result: crate::ai::denoising::DenoiseResult,
    pub denoise_jobs: crate::ai::denoising::DenoiseJobs,
    pub merge_session: Arc<Mutex<MergeSlot>>,
    pub merge_generation: Arc<AtomicU64>,
    pub indexing_task_handle: Mutex<Option<tokio::task::JoinHandle<()>>>,
    pub lut_cache: Mutex<LutCache>,
    pub swatch_lut_cache: Mutex<LutCache>,
    pub pending_open_paths: Mutex<Vec<String>>,
    pub open_generation: AtomicUsize,
    pub pending_edit_session: Mutex<Option<ExternalEditSession>>,
    pub thumbnail_progress: Mutex<ThumbnailProgressTracker>,
    pub preview_worker_tx: Mutex<Option<Sender<PreviewTask>>>,
    pub analytics_worker_tx: Mutex<Option<Sender<AnalyticsJob>>>,
    pub analytics_channel: Mutex<Option<tauri::ipc::Channel>>,
    pub mask_cache: Mutex<HashMap<u64, GrayImage>>,
    pub ai_bitmap_cache: Mutex<crate::masks::ai::AiBitmapCache>,
    pub patch_cache: Mutex<HashMap<String, serde_json::Value>>,
    pub uncropped_source_cache: Mutex<HashMap<u64, Arc<DynamicImage>>>,
    pub thumbnail_source_cache: Mutex<HashMap<String, Arc<ThumbnailSource>>>,
    pub load_image_generation: Arc<AtomicUsize>,
    /// Paired with `LoadedImage::source_epoch`. Incremented only when the
    /// loaded buffer is replaced in place by an exact re-decode.
    pub decoded_source_epoch: AtomicU64,
    pub image_load_epoch: AtomicUsize,
    pub wgpu_presented_generation: AtomicUsize,
    pub full_warped_cache: Mutex<Option<(u64, Arc<DynamicImage>)>>,
    pub full_warped_build_lock: Mutex<()>,
    pub lazy_mask_source_cache: Mutex<Option<(u64, Arc<crate::masks::source::LazyMaskSource>)>>,
    pub lazy_mask_source_lock: Mutex<()>,
    /// The photo as decoded, without lens correction and geometry, see `masks::rapidroom_unwarped`.
    pub plain_source_cache: Mutex<Option<(u64, Arc<crate::masks::source::LazyMaskSource>)>>,
    pub plain_source_lock: Mutex<()>,
    /// The photo with its lens's colours, but before its geometry.
    pub unwarped_source_cache: Mutex<Option<(u64, Arc<crate::masks::source::LazyMaskSource>)>>,
    pub unwarped_source_lock: Mutex<()>,
    pub base_cache: Mutex<Option<(u64, Arc<DynamicImage>)>>,
    pub base_build_lock: Mutex<()>,
    pub working_cache: Mutex<Option<(u64, Arc<DynamicImage>)>>,
    pub decoded_image_cache: Mutex<DecodedImageCache>,
    /// Only one full-resolution decode at a time. Arrowing through a folder
    /// fires a load per keypress, and key auto-repeat outruns a RAW decode —
    /// without this every in-flight decode holds its own hundreds of MB and
    /// the machine runs out of memory. Stale waiters bail on the generation
    /// check as soon as they get the permit.
    pub decode_permit: Arc<tokio::sync::Semaphore>,
    pub decode_flights: DecodeFlights,
    pub image_preloader: crate::decode::image_preload::ImagePreloader,
    pub thumbnail_manager: Arc<ThumbnailManager>,
    pub memory_budget: Arc<crate::app::memory_budget::MemoryBudget>,
    pub metadata_manager: Arc<MetadataManager>,
    #[cfg_attr(not(feature = "tethering"), allow(dead_code))]
    pub camera_session: Mutex<CameraSession>,
    #[cfg(feature = "mcp")]
    pub mcp: McpRuntime,
    pub viewer: Mutex<ViewerState>,
}

impl AppState {
    pub fn cached_preview_for(&self, target: PreviewTarget) -> &Mutex<Option<CachedPreview>> {
        match target {
            PreviewTarget::Editor => &self.cached_preview,
            PreviewTarget::Viewer => &self.viewer_cached_preview,
        }
    }

    pub fn gpu_image_cache_for(&self, target: PreviewTarget) -> &Mutex<Option<GpuImageCache>> {
        match target {
            PreviewTarget::Editor => &self.gpu_image_cache,
            PreviewTarget::Viewer => &self.viewer_gpu_image_cache,
        }
    }
}
