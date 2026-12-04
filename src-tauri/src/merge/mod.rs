pub mod align;
pub mod blending;
pub mod burst;
pub mod dng;
pub mod features;
pub mod flow;
pub mod focus;
pub mod hdr;
pub mod homography;
pub mod matching;
pub mod noise;
pub mod output;
pub mod panorama;
pub mod raster;
pub mod source;

use crate::app::memory_budget::MemoryBudget;
use crate::app::settings::{AppSettings, load_settings};
use crate::app::state::AppState;
use crate::library::sidecars::parse_virtual_path;
use base64::{Engine as _, engine::general_purpose};
use output::{
    MergeOutput, MergePreview, PreparedOutput, SidecarUpdate, complete_sidecar, prepare_output,
    publish_output, write_output,
};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use source::{SourceLoader, source_paths};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Emitter};

pub trait MergeSession: Send {
    fn preview(&mut self, settings: &Value) -> Result<MergePreview, String>;
    fn render(&mut self, settings: &Value, context: &MergeContext) -> Result<MergeOutput, String>;
}

/// Largest finished output kept in memory so a failed save can be retried
/// without rendering again. Larger outputs fall back to rendering on retry.
const PENDING_OUTPUT_LIMIT: usize = 1 << 30;

/// Prefix of the error returned when the merged image is on disk but its
/// sidecar could not be written. Saving again completes the sidecar only.
pub const SIDECAR_INCOMPLETE: &str = "MERGE_SIDECAR_INCOMPLETE:";

/// Prefix of the error returned when the chosen or default folder cannot be
/// written to (Card mode, read-only, probe failed), before anything is rendered.
/// The app then asks for another folder.
pub const DESTINATION_UNWRITABLE: &str = "MERGE_DESTINATION_UNWRITABLE:";

enum SaveStage {
    /// Rendered and encoded, not yet published.
    Rendered(PreparedOutput),
    /// The image exists at `path`; only its sidecar is missing.
    Published {
        path: PathBuf,
        sidecar: SidecarUpdate,
    },
}

/// Finished save work owned by the current merge generation.
struct PendingSave {
    settings: Value,
    stage: SaveStage,
}

/// The live merge: its session and any finished output awaiting publication.
/// Replacing or discarding the merge drops both.
#[derive(Default)]
pub struct MergeSlot {
    session: Option<Box<dyn MergeSession>>,
    pending: Option<PendingSave>,
}

impl MergeSlot {
    pub fn clear(&mut self) {
        self.session = None;
        self.pending = None;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MergeKind {
    Panorama,
    Hdr,
    FocusStack,
    BurstDenoise,
    LongExposure,
}

pub const CANCELLED: &str = "The merge was cancelled.";

pub struct MergeContext<'a> {
    pub settings: &'a AppSettings,
    pub memory_budget: &'a Arc<MemoryBudget>,
    pub progress: &'a (dyn Fn(String) + Sync),
    pub cancelled: &'a (dyn Fn() -> bool + Sync),
}

impl MergeContext<'_> {
    pub fn loader(&self, linear_raw: bool) -> SourceLoader<'_> {
        SourceLoader::new(
            self.settings,
            self.memory_budget,
            linear_raw,
            self.cancelled,
        )
    }

    pub fn report(&self, message: impl Into<String>) {
        let message = message.into();
        log::info!("merge: {}", message);
        (self.progress)(message);
    }
}

pub fn parse_settings<T: DeserializeOwned>(settings: &Value) -> Result<T, String> {
    serde_json::from_value(settings.clone()).map_err(|e| format!("Invalid merge settings: {}", e))
}

fn build_session(
    kind: MergeKind,
    paths: &[String],
    context: &MergeContext,
) -> Result<Box<dyn MergeSession>, String> {
    Ok(match kind {
        MergeKind::Panorama => Box::new(panorama::build_session(paths, context)?),
        MergeKind::Hdr => Box::new(hdr::build_session(paths, context)?),
        MergeKind::FocusStack => Box::new(focus::build_session(paths, context)?),
        MergeKind::BurstDenoise => {
            Box::new(burst::build_session(burst::Mode::Denoise, paths, context)?)
        }
        MergeKind::LongExposure => Box::new(burst::build_session(
            burst::Mode::LongExposure,
            paths,
            context,
        )?),
    })
}

#[tauri::command]
pub async fn start_merge(
    kind: MergeKind,
    paths: Vec<String>,
    settings: Value,
    app_handle: AppHandle,
    state: tauri::State<'_, AppState>,
) -> Result<MergePreview, String> {
    if paths.len() < 2 {
        return Err("Please select at least two images.".to_string());
    }
    let generation = state.merge_generation.fetch_add(1, Ordering::SeqCst) + 1;
    state.merge_session.lock().unwrap().clear();
    let slot = state.merge_session.clone();
    let current_generation = state.merge_generation.clone();
    let memory_budget = state.memory_budget.clone();
    let paths = source_paths(&paths);

    tokio::task::spawn_blocking(move || {
        let app_settings = load_settings(app_handle.clone()).unwrap_or_default();
        let progress = |message: String| {
            let _ = app_handle.emit("merge-progress", message);
        };
        let cancelled = || current_generation.load(Ordering::SeqCst) != generation;
        let context = MergeContext {
            settings: &app_settings,
            memory_budget: &memory_budget,
            progress: &progress,
            cancelled: &cancelled,
        };
        let start = std::time::Instant::now();
        let mut session = build_session(kind, &paths, &context)?;
        context.report("Creating preview...");
        let preview = session.preview(&settings)?;
        log::info!(
            "{:?} merge of {} images took {:.2?}",
            kind,
            paths.len(),
            start.elapsed()
        );
        let mut guard = slot.lock().unwrap();
        if cancelled() {
            return Err(CANCELLED.to_string());
        }
        *guard = MergeSlot {
            session: Some(session),
            pending: None,
        };
        Ok(preview)
    })
    .await
    .map_err(|e| format!("Merge task failed: {}", e))?
}

#[tauri::command]
pub async fn update_merge_preview(
    settings: Value,
    state: tauri::State<'_, AppState>,
) -> Result<MergePreview, String> {
    let slot = state.merge_session.clone();
    tokio::task::spawn_blocking(move || {
        let mut guard = slot.lock().unwrap();
        let session = guard
            .session
            .as_mut()
            .ok_or("The merge is no longer available. Please run it again.")?;
        session.preview(&settings)
    })
    .await
    .map_err(|e| format!("Merge preview task failed: {}", e))?
}

fn probe_destination(directory: &Path) -> Result<(), String> {
    crate::library::file_ops::ensure_card_writable(directory)?;
    tempfile::NamedTempFile::new_in(directory)
        .map(drop)
        .map_err(|error| format!("Could not write to the merge destination: {error}"))
}

fn sidecar_incomplete(path: &Path, error: &std::io::Error) -> String {
    format!(
        "{SIDECAR_INCOMPLETE}The merged image was saved as {}, but its settings could not be written: {error}. Save again to finish them; no second image will be written.",
        path.display()
    )
}

/// Saves the merge. A failed save keeps the session and the finished output, so
/// a retry publishes the same bytes without reading the sources again. If the
/// image is published but its sidecar is not, the retry writes only the sidecar.
fn render_and_save_merge(
    slot: &Mutex<MergeSlot>,
    settings: &Value,
    context: &MergeContext,
    destination: Option<&Path>,
) -> Result<String, String> {
    render_and_save_merge_with_limit(slot, settings, context, destination, PENDING_OUTPUT_LIMIT)
}

fn render_and_save_merge_with_limit(
    slot: &Mutex<MergeSlot>,
    settings: &Value,
    context: &MergeContext,
    destination: Option<&Path>,
    pending_limit: usize,
) -> Result<String, String> {
    let MergeSlot {
        mut session,
        mut pending,
    } = {
        let mut guard = slot.lock().unwrap();
        if (context.cancelled)() {
            return Err(CANCELLED.into());
        }
        if guard.session.is_none() && guard.pending.is_none() {
            return Err("The merge is no longer available to save.".into());
        }
        std::mem::take(&mut *guard)
    };

    let result = save_merge_step(
        &mut session,
        &mut pending,
        settings,
        context,
        destination,
        pending_limit,
    );
    if result.is_err() {
        let mut guard = slot.lock().unwrap();
        if !(context.cancelled)() {
            *guard = MergeSlot { session, pending };
        }
    }
    result
}

fn save_merge_step(
    session: &mut Option<Box<dyn MergeSession>>,
    pending: &mut Option<PendingSave>,
    settings: &Value,
    context: &MergeContext,
    destination: Option<&Path>,
    pending_limit: usize,
) -> Result<String, String> {
    if let Some(PendingSave {
        settings: saved_settings,
        stage: SaveStage::Published { path, sidecar },
    }) = pending.as_ref()
    {
        if !path.is_file() {
            let message = format!(
                "The merged image {} was removed before its settings were written. Save again to write a new image.",
                path.display()
            );
            *pending = None;
            return Err(message);
        }
        if saved_settings == settings {
            complete_sidecar(path, sidecar).map_err(|error| sidecar_incomplete(path, &error))?;
            return Ok(path.to_string_lossy().into_owned());
        }
        // The settings changed after the partial save: that image stays on disk,
        // and the new settings become a new image.
        if let Err(error) = complete_sidecar(path, sidecar) {
            log::warn!(
                "Could not finish the sidecar of the earlier merge {}: {error}",
                path.display()
            );
        }
        *pending = None;
    }

    if let Some(directory) = destination {
        probe_destination(directory).map_err(|error| format!("{DESTINATION_UNWRITABLE}{error}"))?;
    }

    // Settings that changed since the output was rendered make it stale.
    if pending
        .as_ref()
        .is_some_and(|saved| saved.settings != *settings)
    {
        *pending = None;
    }
    if pending.is_none() {
        let session = session
            .as_mut()
            .ok_or("The merge is no longer available to save.")?;
        let output = session.render(settings, context)?;
        if (context.cancelled)() {
            return Err(CANCELLED.into());
        }
        context.report("Saving...");
        *pending = Some(PendingSave {
            settings: settings.clone(),
            stage: SaveStage::Rendered(prepare_output(output)?),
        });
    }

    let Some(PendingSave {
        stage: SaveStage::Rendered(prepared),
        ..
    }) = pending.as_ref()
    else {
        unreachable!("a pending save is either published or rendered here")
    };
    let path = match publish_output(prepared, destination) {
        Ok(path) => path,
        Err(error) => {
            // Too large to hold for a retry: render again next time.
            if prepared.size_bytes() > pending_limit {
                *pending = None;
                return Err(format!(
                    "{error} This merge is too large to keep. Saving again renders it again from the source files, which must stay connected."
                ));
            }
            return Err(error);
        }
    };
    let sidecar = prepared.sidecar();
    let published = finish_published(path, sidecar, pending, settings);
    if published.is_ok() {
        *pending = None;
    }
    published
}

fn finish_published(
    path: PathBuf,
    sidecar: SidecarUpdate,
    pending: &mut Option<PendingSave>,
    settings: &Value,
) -> Result<String, String> {
    match complete_sidecar(&path, &sidecar) {
        Ok(()) => Ok(path.to_string_lossy().into_owned()),
        Err(error) if sidecar.is_required() => {
            let message = sidecar_incomplete(&path, &error);
            *pending = Some(PendingSave {
                settings: settings.clone(),
                stage: SaveStage::Published { path, sidecar },
            });
            Err(message)
        }
        Err(error) => {
            log::warn!(
                "Could not write the merge sidecar for {}: {error}",
                path.display()
            );
            Ok(path.to_string_lossy().into_owned())
        }
    }
}

#[tauri::command]
pub async fn save_merge(
    settings: Value,
    destination_dir: Option<String>,
    app_handle: AppHandle,
    state: tauri::State<'_, AppState>,
) -> Result<String, String> {
    let slot = state.merge_session.clone();
    let current_generation = state.merge_generation.clone();
    let generation = current_generation.load(Ordering::SeqCst);
    let memory_budget = state.memory_budget.clone();
    tokio::task::spawn_blocking(move || {
        let app_settings = load_settings(app_handle.clone()).unwrap_or_default();
        let progress = |message: String| {
            let _ = app_handle.emit("merge-progress", message);
        };
        let cancelled = || current_generation.load(Ordering::SeqCst) != generation;
        let context = MergeContext {
            settings: &app_settings,
            memory_budget: &memory_budget,
            progress: &progress,
            cancelled: &cancelled,
        };
        let start = std::time::Instant::now();
        let result = render_and_save_merge(
            &slot,
            &settings,
            &context,
            destination_dir.as_deref().map(Path::new),
        );
        if result.is_ok() {
            log::info!("Full resolution merge saved in {:.2?}", start.elapsed());
        }
        result
    })
    .await
    .map_err(|e| format!("Merge save task failed: {}", e))?
}

#[tauri::command]
pub async fn discard_merge(state: tauri::State<'_, AppState>) -> Result<(), String> {
    state.merge_generation.fetch_add(1, Ordering::SeqCst);
    state.merge_session.lock().unwrap().clear();
    Ok(())
}

#[tauri::command]
pub async fn save_collage(base64_data: String, first_path_str: String) -> Result<String, String> {
    crate::library::file_ops::ensure_card_writable_for_paths(&[&first_path_str])?;
    let data_url_prefix = "data:image/png;base64,";
    if !base64_data.starts_with(data_url_prefix) {
        return Err("Invalid base64 data format".to_string());
    }
    let encoded_data = &base64_data[data_url_prefix.len()..];

    let decoded_bytes = general_purpose::STANDARD
        .decode(encoded_data)
        .map_err(|e| format!("Failed to decode base64: {}", e))?;

    let (first_path, _) = parse_virtual_path(&first_path_str);
    let output_path = write_output(
        &first_path.to_string_lossy(),
        "Collage",
        "png",
        &decoded_bytes,
        None,
    )?;
    Ok(output_path.to_string_lossy().to_string())
}

#[cfg(test)]
mod save_merge_tests {
    use super::*;
    use crate::library::rapidroom_file_ops::card_mode_test_support::CardMode;
    use crate::merge::raster::Raster;
    use std::sync::atomic::AtomicUsize;

    /// Renders once by default; later renders fail the way an ejected card or
    /// replaced source would.
    struct TestMerge {
        source: String,
        remove_on_render: Option<PathBuf>,
        renders: Arc<AtomicUsize>,
        allowed_renders: usize,
        hdr: bool,
    }

    impl MergeSession for TestMerge {
        fn preview(&mut self, _settings: &Value) -> Result<MergePreview, String> {
            unreachable!("the save tests start with a prepared session")
        }

        fn render(
            &mut self,
            _settings: &Value,
            _context: &MergeContext,
        ) -> Result<MergeOutput, String> {
            if self.renders.fetch_add(1, Ordering::SeqCst) >= self.allowed_renders {
                return Err("The source images are no longer available.".into());
            }
            if let Some(directory) = self.remove_on_render.take() {
                std::fs::remove_dir(directory).unwrap();
            }
            Ok(MergeOutput {
                image: Raster::new(2, 2, 3),
                rendition: if self.hdr {
                    output::Rendition::Scene {
                        exposure: 0.0,
                        agx: true,
                    }
                } else {
                    output::Rendition::Display
                },
                suffix: if self.hdr { "HDR" } else { "Merge" },
                name_source: self.source.clone(),
                metadata_source: self.source.clone(),
                keeps_lens_geometry: false,
                tone_mapper: self.hdr.then_some("agx"),
            })
        }
    }

    fn slot_with(merge: TestMerge) -> Mutex<MergeSlot> {
        Mutex::new(MergeSlot {
            session: Some(Box::new(merge)),
            pending: None,
        })
    }

    fn merge(
        source: &Path,
        remove_on_render: Option<PathBuf>,
        hdr: bool,
    ) -> (TestMerge, Arc<AtomicUsize>) {
        let renders = Arc::new(AtomicUsize::new(0));
        (
            TestMerge {
                source: source.to_string_lossy().into_owned(),
                remove_on_render,
                renders: renders.clone(),
                allowed_renders: 1,
                hdr,
            },
            renders,
        )
    }

    fn save(
        slot: &Mutex<MergeSlot>,
        settings: &Value,
        destination: Option<&Path>,
    ) -> Result<String, String> {
        let app_settings = AppSettings::default();
        let budget = MemoryBudget::new(1024);
        let context = MergeContext {
            settings: &app_settings,
            memory_budget: &budget,
            progress: &|_| {},
            cancelled: &|| false,
        };
        render_and_save_merge(slot, settings, &context, destination)
    }

    fn files_with_extension(dir: &Path, extension: &str) -> Vec<PathBuf> {
        let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.extension().is_some_and(|ext| ext == extension))
            .collect();
        files.sort();
        files
    }

    #[test]
    fn failed_publish_retries_from_the_finished_output_without_sources() {
        let dir = tempfile::tempdir().unwrap();
        let unavailable = dir.path().join("unavailable");
        std::fs::create_dir(&unavailable).unwrap();
        let (test, renders) = merge(
            &dir.path().join("source.jpg"),
            Some(unavailable.clone()),
            false,
        );
        let slot = slot_with(test);

        assert!(save(&slot, &Value::Null, Some(&unavailable)).is_err());
        {
            let guard = slot.lock().unwrap();
            assert!(guard.session.is_some());
            assert!(guard.pending.is_some());
        }
        // The retry may not render again: only the first render succeeds.
        let saved = save(&slot, &Value::Null, Some(dir.path())).unwrap();
        assert_eq!(Path::new(&saved), dir.path().join("source_Merge.tiff"));
        assert!(Path::new(&saved).is_file());
        assert_eq!(renders.load(Ordering::SeqCst), 1);
        let guard = slot.lock().unwrap();
        assert!(guard.session.is_none() && guard.pending.is_none());
    }

    #[test]
    fn changed_settings_discard_the_stale_finished_output() {
        let dir = tempfile::tempdir().unwrap();
        let unavailable = dir.path().join("unavailable");
        std::fs::create_dir(&unavailable).unwrap();
        let (test, renders) = merge(
            &dir.path().join("source.jpg"),
            Some(unavailable.clone()),
            false,
        );
        let slot = slot_with(test);

        assert!(save(&slot, &Value::from(1), Some(&unavailable)).is_err());
        let error = save(&slot, &Value::from(2), Some(dir.path())).unwrap_err();
        assert!(error.contains("no longer available"), "{error}");
        assert_eq!(renders.load(Ordering::SeqCst), 2);
        assert!(files_with_extension(dir.path(), "tiff").is_empty());
    }

    #[test]
    fn newer_generation_drops_the_pending_output() {
        let dir = tempfile::tempdir().unwrap();
        let unavailable = dir.path().join("unavailable");
        std::fs::create_dir(&unavailable).unwrap();
        let (test, _) = merge(
            &dir.path().join("source.jpg"),
            Some(unavailable.clone()),
            false,
        );
        let slot = slot_with(test);

        assert!(save(&slot, &Value::Null, Some(&unavailable)).is_err());
        slot.lock().unwrap().clear();
        assert_eq!(
            save(&slot, &Value::Null, Some(dir.path())).unwrap_err(),
            "The merge is no longer available to save."
        );
    }

    #[test]
    fn hdr_sidecar_failure_is_not_success_and_completes_without_a_second_image() {
        let dir = tempfile::tempdir().unwrap();
        let (test, renders) = merge(&dir.path().join("source.jpg"), None, true);
        let slot = slot_with(test);
        let sidecar = dir.path().join("source_HDR.dng.rrdata");
        // The image publishes, then its metadata write fails twice.
        output::fault::fail_sidecar_writes(2);

        let error = save(&slot, &Value::Null, Some(dir.path())).unwrap_err();
        assert!(error.starts_with(SIDECAR_INCOMPLETE), "{error}");
        let image = dir.path().join("source_HDR.dng");
        assert!(error.contains(&image.display().to_string()), "{error}");
        assert_eq!(files_with_extension(dir.path(), "dng"), vec![image.clone()]);
        {
            let guard = slot.lock().unwrap();
            assert!(guard.session.is_some(), "the session must not be consumed");
            assert!(matches!(
                guard.pending,
                Some(PendingSave {
                    stage: SaveStage::Published { .. },
                    ..
                })
            ));
        }

        // Still failing: still not success.
        assert!(save(&slot, &Value::Null, None).is_err());

        let saved = save(&slot, &Value::Null, None).unwrap();
        assert_eq!(Path::new(&saved), image);
        assert_eq!(files_with_extension(dir.path(), "dng"), vec![image.clone()]);
        assert_eq!(renders.load(Ordering::SeqCst), 1);
        let metadata = crate::metadata::sidecar::load_sidecar_unlocked(&sidecar);
        assert_eq!(metadata.adjustments["toneMapper"], "agx");
        let guard = slot.lock().unwrap();
        assert!(guard.session.is_none() && guard.pending.is_none());
    }

    #[test]
    fn changed_settings_after_a_partial_save_write_a_new_image() {
        let dir = tempfile::tempdir().unwrap();
        let (mut test, renders) = merge(&dir.path().join("source.jpg"), None, true);
        test.allowed_renders = 2;
        let slot = slot_with(test);
        // The first save's sidecar fails, and so does the best-effort retry
        // made when the settings change.
        output::fault::fail_sidecar_writes(2);

        let error = save(&slot, &Value::from(1), Some(dir.path())).unwrap_err();
        assert!(error.starts_with(SIDECAR_INCOMPLETE), "{error}");
        let first = dir.path().join("source_HDR.dng");

        let second = save(&slot, &Value::from(2), Some(dir.path())).unwrap();
        let second = PathBuf::from(second);
        assert_ne!(second, first);
        assert_eq!(renders.load(Ordering::SeqCst), 2);
        assert_eq!(
            files_with_extension(dir.path(), "dng"),
            vec![first.clone(), second.clone()]
        );
        let sidecar = |image: &Path| {
            crate::metadata::sidecar::load_sidecar_unlocked(&PathBuf::from(format!(
                "{}.rrdata",
                image.display()
            )))
        };
        assert_eq!(sidecar(&second).adjustments["toneMapper"], "agx");
        let guard = slot.lock().unwrap();
        assert!(guard.session.is_none() && guard.pending.is_none());
    }

    #[test]
    fn changed_settings_finish_the_earlier_sidecar_when_they_can() {
        let dir = tempfile::tempdir().unwrap();
        let (mut test, _) = merge(&dir.path().join("source.jpg"), None, true);
        test.allowed_renders = 2;
        let slot = slot_with(test);
        output::fault::fail_sidecar_writes(1);

        assert!(save(&slot, &Value::from(1), Some(dir.path())).is_err());
        save(&slot, &Value::from(2), Some(dir.path())).unwrap();
        let first = crate::metadata::sidecar::load_sidecar_unlocked(
            &dir.path().join("source_HDR.dng.rrdata"),
        );
        assert_eq!(first.adjustments["toneMapper"], "agx");
    }

    #[test]
    fn a_saved_image_deleted_before_the_retry_gets_no_orphan_sidecar() {
        let dir = tempfile::tempdir().unwrap();
        let (test, _) = merge(&dir.path().join("source.jpg"), None, true);
        let slot = slot_with(test);
        output::fault::fail_sidecar_writes(1);

        assert!(save(&slot, &Value::Null, Some(dir.path())).is_err());
        std::fs::remove_file(dir.path().join("source_HDR.dng")).unwrap();

        let error = save(&slot, &Value::Null, None).unwrap_err();
        assert!(error.contains("was removed"), "{error}");
        assert!(!error.starts_with(SIDECAR_INCOMPLETE), "{error}");
        assert!(!dir.path().join("source_HDR.dng.rrdata").exists());
        let guard = slot.lock().unwrap();
        assert!(guard.session.is_some() && guard.pending.is_none());
    }

    #[test]
    fn an_output_over_the_cap_says_it_must_be_rendered_again() {
        let dir = tempfile::tempdir().unwrap();
        let unavailable = dir.path().join("unavailable");
        std::fs::create_dir(&unavailable).unwrap();
        let (test, renders) = merge(
            &dir.path().join("source.jpg"),
            Some(unavailable.clone()),
            false,
        );
        let slot = slot_with(test);
        let app_settings = AppSettings::default();
        let budget = MemoryBudget::new(1024);
        let context = MergeContext {
            settings: &app_settings,
            memory_budget: &budget,
            progress: &|_| {},
            cancelled: &|| false,
        };

        let error =
            render_and_save_merge_with_limit(&slot, &Value::Null, &context, Some(&unavailable), 0)
                .unwrap_err();
        assert!(error.contains("too large to keep"), "{error}");
        let guard = slot.lock().unwrap();
        assert!(guard.session.is_some() && guard.pending.is_none());
        assert_eq!(renders.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn card_destination_is_rejected_before_render_and_external_destination_is_allowed() {
        let dir = tempfile::tempdir().unwrap();
        let card = dir.path().join("card");
        std::fs::create_dir(&card).unwrap();
        let _card = CardMode::on(&card);
        // If render runs on the first call, it removes the card directory.
        let (test, _) = merge(&card.join("source.jpg"), Some(card.clone()), false);
        let slot = slot_with(test);

        assert_eq!(
            save(&slot, &Value::Null, Some(&card)).unwrap_err(),
            format!(
                "{DESTINATION_UNWRITABLE}{}",
                crate::library::file_ops::CARD_READ_ONLY_ERROR
            )
        );
        assert!(card.is_dir());
        assert!(slot.lock().unwrap().session.is_some());
        let saved = save(&slot, &Value::Null, Some(dir.path())).unwrap();
        assert!(Path::new(&saved).is_file());
    }
}
