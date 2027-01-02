//! Several export presets in one export (#1229): each photo is written once per version.
//!
//! Every (photo, version) pair goes through the export loop like a photo of its own, so its file
//! is the one a single export writes. The versions of one photo take turns and share what is the
//! same for all of them: the decoded photo, the prepared base and, for equal render options, the
//! picture from the GPU.

use std::cell::Cell;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use image::DynamicImage;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tauri::Manager;

use crate::app::memory_budget::{MemoryBudget, MemoryReservation};
use crate::app::state::AppState;
use crate::export::settings::{ExportAdjustmentsMode, ExportSettings};
use crate::library::file_naming;
use crate::library::sidecars::UnsavedPhoto;
use crate::render::gpu::processor::RenderOutputPrecision;
use crate::render::options::RenderOptions;

/// One output of every photo of an export.
#[derive(Deserialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct ExportVersion {
    /// The name of its preset.
    #[serde(default)]
    pub name: String,
    pub output_folder_or_file: String,
    pub export_settings: ExportSettings,
    pub output_format: String,
    /// Added to the file name, because another version wants the same one.
    #[serde(skip)]
    pub name_suffix: Option<String>,
    /// Why none of its files can be written.
    #[serde(default)]
    pub blocked: Option<String>,
}

impl ExportVersion {
    pub fn single(
        output_folder_or_file: String,
        export_settings: ExportSettings,
        output_format: String,
    ) -> Self {
        Self {
            name: String::new(),
            output_folder_or_file,
            export_settings,
            output_format,
            name_suffix: None,
            blocked: None,
        }
    }

    fn shares_names_with(&self, other: &Self) -> bool {
        let is_next_to_original = |version: &Self| {
            version.export_settings.destination_type.as_deref() == Some("originalFolder")
        };
        let has_same_folder = match (is_next_to_original(self), is_next_to_original(other)) {
            (true, true) => {
                let subfolder = |version: &Self| {
                    file_naming::portable_relative_dir(
                        version.export_settings.subfolder.as_deref().unwrap_or(""),
                    )
                };
                subfolder(self) == subfolder(other)
            }
            (false, false) => {
                Path::new(&self.output_folder_or_file) == Path::new(&other.output_folder_or_file)
            }
            _ => false,
        };
        has_same_folder
            && self
                .output_format
                .eq_ignore_ascii_case(&other.output_format)
            && self.export_settings.filename_template == other.export_settings.filename_template
    }

    pub fn with_suffix(&self, stem: String) -> String {
        match &self.name_suffix {
            Some(suffix) => {
                let room = file_naming::MAX_STEM_BYTES.saturating_sub(suffix.len() + 1);
                let stem = file_naming::portable_component(&stem, '_', room);
                format!("{stem}_{suffix}")
            }
            None => stem,
        }
    }
}

/// Versions that would write the same names all get the name of their preset, so that a name does
/// not depend on which other preset comes first in the list.
fn keep_names_apart(versions: &mut [ExportVersion]) {
    let suffixes: Vec<_> = versions
        .iter()
        .enumerate()
        .map(|(index, version)| {
            versions
                .iter()
                .enumerate()
                .any(|(other, candidate)| other != index && version.shares_names_with(candidate))
                .then(|| file_naming::portable_component(&version.name, '_', 80))
                .filter(|suffix| !suffix.is_empty())
        })
        .collect();
    for (version, suffix) in versions.iter_mut().zip(suffixes) {
        version.name_suffix = suffix;
    }
}

/// Checks the versions before an export. With a single one a fault refuses the export; otherwise
/// it only blocks its own version.
pub(super) fn prepare(
    mut versions: Vec<ExportVersion>,
    paths: &[String],
) -> Result<Arc<Vec<ExportVersion>>, String> {
    if versions.is_empty() {
        return Err("No export preset was chosen.".to_string());
    }
    let is_single = versions.len() == 1;
    for version in &mut versions {
        let checked = match version.blocked.take() {
            Some(reason) => Err(reason),
            None => crate::rapidroom::print_proof::validate_export(
                &version.export_settings,
                &version.output_format,
            ),
        }
        .and_then(|()| {
            super::rapidroom_export::ensure_export_destination_writable(
                paths,
                &version.output_folder_or_file,
                version.export_settings.destination_type.as_deref(),
            )
        });
        match checked {
            Err(reason) if is_single => return Err(reason),
            checked => version.blocked = checked.err(),
        }
    }
    keep_names_apart(&mut versions);
    Ok(Arc::new(versions))
}

/// What one photo's versions have in common. It holds the photo's place among the workers.
pub(super) struct SharedPhoto {
    versions: usize,
    written: AtomicUsize,
    kept: Mutex<Kept>,
    _permit: tokio::sync::OwnedSemaphorePermit,
}

impl SharedPhoto {
    pub fn new(
        versions: &Arc<Vec<ExportVersion>>,
        permit: tokio::sync::OwnedSemaphorePermit,
    ) -> Arc<Self> {
        // A blocked version is never made: neither the photo nor its pictures wait for it.
        let to_come: Vec<_> = versions.iter().map(|v| v.blocked.is_none()).collect();
        Arc::new(Self {
            versions: to_come.iter().filter(|is_to_come| **is_to_come).count(),
            written: AtomicUsize::new(0),
            kept: Mutex::new(Kept::new(to_come)),
            _permit: permit,
        })
    }

    /// Waits until no other version of the photo is being made.
    pub fn take_turn(&self, version: usize) -> MutexGuard<'_, Kept> {
        let mut kept = self.kept.lock().unwrap_or_else(|poisoned| {
            // Another version crashed: nothing it left is used.
            self.kept.clear_poison();
            let mut kept = poisoned.into_inner();
            kept.forget();
            kept
        });
        kept.to_come[version] = false;
        kept
    }

    /// True for the version that completes the photo.
    fn is_complete(&self) -> bool {
        self.written.fetch_add(1, Ordering::SeqCst) + 1 == self.versions
    }
}

/// Counts a photo as done with its last version, also when that one ends early with an error.
pub(super) struct VersionEnd<'a> {
    photo: &'a SharedPhoto,
    photos_done: &'a AtomicUsize,
    is_counted: Cell<bool>,
}

impl<'a> VersionEnd<'a> {
    pub fn new(photo: &'a SharedPhoto, photos_done: &'a AtomicUsize) -> Self {
        Self {
            photo,
            photos_done,
            is_counted: Cell::new(false),
        }
    }

    pub fn count(&self) {
        if !self.is_counted.replace(true) && self.photo.is_complete() {
            self.photos_done.fetch_add(1, Ordering::SeqCst);
        }
    }
}

impl Drop for VersionEnd<'_> {
    fn drop(&mut self) {
        self.count();
    }
}

#[derive(PartialEq, Clone)]
pub(crate) struct RenderKey {
    pub adjustments: Value,
    pub renders: Vec<(RenderOptions, RenderOutputPrecision)>,
}

/// Kept from one version of a photo for the next ones. Nothing is kept after the last.
pub(crate) struct Kept {
    to_come: Vec<bool>,
    source: Option<(Value, Arc<DynamicImage>)>,
    base: Option<(Value, Arc<DynamicImage>)>,
    rendered: Option<(RenderKey, Vec<DynamicImage>)>,
    memory: Option<(u64, MemoryReservation, MemoryReservation)>,
}

impl Kept {
    fn new(to_come: Vec<bool>) -> Self {
        Self {
            to_come,
            source: None,
            base: None,
            rendered: None,
            memory: None,
        }
    }

    fn forget(&mut self) {
        self.source = None;
        self.base = None;
        self.rendered = None;
    }

    fn is_last(&self) -> bool {
        !self.to_come.contains(&true)
    }

    /// The reservation stays until the photo's last version is done, as the kept pictures do.
    pub fn reserve(
        &mut self,
        bytes: u64,
        batch: &Arc<MemoryBudget>,
        app: &Arc<MemoryBudget>,
        cancellation_token: &AtomicBool,
    ) -> Option<()> {
        // The source and a rendered picture stay beside the one being made.
        let bytes = if self.to_come.len() > 1 {
            bytes + bytes / 3
        } else {
            bytes
        };
        if self
            .memory
            .as_ref()
            .is_some_and(|(held, ..)| *held >= bytes)
        {
            return Some(());
        }
        // Given back first: waiting for more while holding some could block two photos for good.
        self.memory = None;
        let batch = batch.reserve(bytes, Some(cancellation_token))?;
        let app = app.reserve(bytes, Some(cancellation_token))?;
        self.memory = Some((bytes, batch, app));
        Some(())
    }

    fn shared(
        slot: &mut Option<(Value, Arc<DynamicImage>)>,
        is_last: bool,
        adjustments: &Value,
        make: impl FnOnce() -> Result<Arc<DynamicImage>, String>,
    ) -> Result<Arc<DynamicImage>, String> {
        // The edit can have changed since the version before.
        let image = match slot.take().filter(|(kept, _)| kept == adjustments) {
            Some((_, image)) => image,
            None => make()?,
        };
        if !is_last {
            *slot = Some((adjustments.clone(), Arc::clone(&image)));
        }
        Ok(image)
    }

    pub fn source(
        &mut self,
        adjustments: &Value,
        load: impl FnOnce() -> Result<Arc<DynamicImage>, String>,
    ) -> Result<Arc<DynamicImage>, String> {
        let is_last = self.is_last();
        Self::shared(&mut self.source, is_last, adjustments, load)
    }

    pub fn base(
        &mut self,
        adjustments: &Value,
        prepare: impl FnOnce() -> Arc<DynamicImage>,
    ) -> Result<Arc<DynamicImage>, String> {
        let is_last = self.is_last();
        Self::shared(&mut self.base, is_last, adjustments, || Ok(prepare()))
    }

    pub fn rendered(
        &mut self,
        key: RenderKey,
        is_wanted: impl Fn(usize) -> bool,
        render: impl FnOnce() -> Result<Vec<DynamicImage>, String>,
    ) -> Result<Vec<DynamicImage>, String> {
        let images = match self.rendered.take_if(|(kept, _)| *kept == key) {
            Some((_, images)) => images,
            None => {
                self.rendered = None;
                render()?
            }
        };
        let is_wanted_again = self
            .to_come
            .iter()
            .enumerate()
            .any(|(version, is_to_come)| *is_to_come && is_wanted(version));
        if is_wanted_again {
            self.rendered = Some((key, images.clone()));
        }
        Ok(images)
    }
}

/// A version of a photo that was not exported.
#[derive(Serialize, Debug)]
pub(super) struct FailedVersion {
    pub path: String,
    pub preset: String,
    pub reason: String,
}

impl FailedVersion {
    pub fn text(&self) -> String {
        let name = Path::new(&self.path)
            .file_name()
            .map_or_else(|| self.path.clone(), |name| name.to_string_lossy().into());
        format!("{name}, {}: {}", self.preset, self.reason)
    }
}

/// Nothing for a single version: then the photo alone says it.
pub(super) fn failed(
    versions: &[ExportVersion],
    failed: &[(usize, UnsavedPhoto)],
) -> Option<Vec<FailedVersion>> {
    (versions.len() > 1 && !failed.is_empty()).then(|| {
        failed
            .iter()
            .map(|(version, UnsavedPhoto { path, reason })| FailedVersion {
                path: path.clone(),
                preset: versions[*version].name.clone(),
                reason: reason.clone(),
            })
            .collect()
    })
}

/// Writes each photo once per version, as one export.
#[tauri::command]
pub async fn export_image_versions(
    paths: Vec<String>,
    versions: Vec<ExportVersion>,
    base_origin_folders: Vec<String>,
    current_edit_path: Option<String>,
    current_edit_adjustments: Option<Value>,
    app_handle: tauri::AppHandle,
) -> Result<(), String> {
    super::export_versions_impl(
        paths,
        versions,
        false,
        base_origin_folders,
        ExportAdjustmentsMode::UseSidecars {
            active_path: current_edit_path,
            active_adjustments: current_edit_adjustments,
        },
        app_handle.state::<AppState>(),
        app_handle.clone(),
        None,
    )
    .await
}

#[cfg(test)]
#[path = "rapidroom_versions_tests.rs"]
mod tests;
