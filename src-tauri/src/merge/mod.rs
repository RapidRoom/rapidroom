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
use output::{MergeOutput, MergePreview, save_output, write_output};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use source::{SourceLoader, source_paths};
use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Emitter};

pub trait MergeSession: Send {
    fn preview(&mut self, settings: &Value) -> Result<MergePreview, String>;
    fn render(&mut self, settings: &Value, context: &MergeContext) -> Result<MergeOutput, String>;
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
    *state.merge_session.lock().unwrap() = None;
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
        *guard = Some(session);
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
            .as_mut()
            .ok_or("The merge is no longer available. Please run it again.")?;
        session.preview(&settings)
    })
    .await
    .map_err(|e| format!("Merge preview task failed: {}", e))?
}

fn render_and_save_merge(
    slot: &Mutex<Option<Box<dyn MergeSession>>>,
    settings: &Value,
    context: &MergeContext,
    destination: Option<&Path>,
) -> Result<String, String> {
    if let Some(directory) = destination {
        crate::library::file_ops::ensure_card_writable(directory)?;
        drop(
            tempfile::NamedTempFile::new_in(directory)
                .map_err(|error| format!("Could not write to the merge destination: {error}"))?,
        );
    }

    let mut session = {
        let mut guard = slot.lock().unwrap();
        if (context.cancelled)() {
            return Err(CANCELLED.into());
        }
        guard
            .take()
            .ok_or("The merge is no longer available to save.")?
    };

    let result = session.render(settings, context).and_then(|output| {
        if (context.cancelled)() {
            return Err(CANCELLED.into());
        }
        context.report("Saving...");
        save_output(output, destination)
    });
    if result.is_err() {
        let mut guard = slot.lock().unwrap();
        if !(context.cancelled)() {
            *guard = Some(session);
        }
    }
    result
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
    let session = state.merge_session.lock().unwrap().take();
    drop(session);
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
    use std::path::PathBuf;

    struct TestMerge {
        source: String,
        remove_on_render: Option<PathBuf>,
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
            if let Some(directory) = self.remove_on_render.take() {
                std::fs::remove_dir(directory).unwrap();
            }
            Ok(MergeOutput {
                image: Raster::new(2, 2, 3),
                rendition: output::Rendition::Display,
                suffix: "Merge",
                name_source: self.source.clone(),
                metadata_source: self.source.clone(),
                keeps_lens_geometry: false,
                tone_mapper: None,
            })
        }
    }

    #[test]
    fn destination_lost_after_render_keeps_session_for_another_location() {
        let dir = tempfile::tempdir().unwrap();
        let unavailable = dir.path().join("unavailable");
        std::fs::create_dir(&unavailable).unwrap();
        let slot: Mutex<Option<Box<dyn MergeSession>>> = Mutex::new(Some(Box::new(TestMerge {
            source: dir.path().join("source.jpg").to_string_lossy().into_owned(),
            remove_on_render: Some(unavailable.clone()),
        })));
        let context = MergeContext {
            settings: &AppSettings::default(),
            memory_budget: &MemoryBudget::new(1024),
            progress: &|_| {},
            cancelled: &|| false,
        };

        assert!(render_and_save_merge(&slot, &Value::Null, &context, Some(&unavailable)).is_err());
        assert!(slot.lock().unwrap().is_some());
        let saved = render_and_save_merge(&slot, &Value::Null, &context, Some(dir.path())).unwrap();
        assert_eq!(Path::new(&saved), dir.path().join("source_Merge.tiff"));
        assert!(Path::new(&saved).is_file());
        assert!(slot.lock().unwrap().is_none());
    }

    #[test]
    fn card_destination_is_rejected_before_render_and_external_destination_is_allowed() {
        let dir = tempfile::tempdir().unwrap();
        let card = dir.path().join("card");
        std::fs::create_dir(&card).unwrap();
        let _card = CardMode::on(&card);
        let slot: Mutex<Option<Box<dyn MergeSession>>> = Mutex::new(Some(Box::new(TestMerge {
            source: card.join("source.jpg").to_string_lossy().into_owned(),
            // If render runs on the first call, it removes this directory.
            remove_on_render: Some(card.clone()),
        })));
        let context = MergeContext {
            settings: &AppSettings::default(),
            memory_budget: &MemoryBudget::new(1024),
            progress: &|_| {},
            cancelled: &|| false,
        };

        assert_eq!(
            render_and_save_merge(&slot, &Value::Null, &context, Some(&card)).unwrap_err(),
            crate::library::file_ops::CARD_READ_ONLY_ERROR
        );
        assert!(card.is_dir());
        assert!(slot.lock().unwrap().is_some());
        let saved = render_and_save_merge(&slot, &Value::Null, &context, Some(dir.path())).unwrap();
        assert!(Path::new(&saved).is_file());
    }
}
