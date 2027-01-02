use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock, PoisonError};

use serde_json::Value;
use tauri::Manager;

use crate::adjustments::dcp::library::{ProfileChoice, installed_key};
use crate::app::settings::AppSettings;
use crate::export::derivatives::{DerivativeIndex, DerivativeKind, record_into};
use crate::export::export_framing::InstagramFraming;
use crate::export::settings::{ConflictAction, ExportSettings, WatermarkSource};
use crate::metadata::export_metadata::ExportXmp;
use crate::render::cache_utils::DecodeFingerprint;
use crate::render::options::resolve_render_options;

const RECORDS_FILE: &str = "export_records.json";
/// Files with a number that RapidRoom added although the preset does not keep both, because another
/// file of the same export had the name. In the format of the derivative records.
const NUMBERED_FILE: &str = "export_numbers.json";

#[derive(Default)]
pub struct ExportRecords {
    file: Option<PathBuf>,
    app_version: String,
    previous: HashMap<String, String>,
    updated: Mutex<HashMap<String, Option<String>>>,
    written: Mutex<Vec<(PathBuf, PathBuf)>>,
    numbered: Mutex<Vec<(PathBuf, PathBuf)>>,
    /// The numbered files of earlier exports, and all exports. Read when a name is taken.
    earlier: OnceLock<(DerivativeIndex, DerivativeIndex)>,
}

impl ExportRecords {
    pub fn load(app_handle: &tauri::AppHandle) -> Self {
        let file = app_handle
            .path()
            .app_data_dir()
            .ok()
            .map(|dir| dir.join(RECORDS_FILE));
        Self {
            previous: file
                .as_deref()
                .and_then(|file| read_records(file).ok())
                .unwrap_or_default(),
            file,
            app_version: app_handle.package_info().version.to_string(),
            ..Self::default()
        }
    }

    /// The file with this number comes from the same export done before, so the rule of the preset
    /// holds for it. Every other file keeps its name to itself.
    pub fn is_own_number(
        &self,
        path: &Path,
        action: ConflictAction,
        source_path: &Path,
        source_paths: &[PathBuf],
    ) -> bool {
        if action == ConflictAction::CreateUnique {
            return false;
        }
        let (numbered, exports) = self.earlier.get_or_init(|| {
            let numbered = self
                .numbered_file()
                .map(|file| DerivativeIndex::from_file(&file));
            (numbered.unwrap_or_default(), DerivativeIndex::load())
        });
        // Exports of earlier versions have no such record. Nothing is lost when Skip leaves one
        // alone, and only "Overwrite if changed" leaves a fingerprint.
        let is_known =
            || action == ConflictAction::Skip || self.previous.contains_key(&record_key(path));
        numbered.is_output_of(path, source_paths)
            || (is_known() && exports.is_output_of(path, &[source_path.to_path_buf()]))
    }

    /// Remembers a number that was added against the rule of the preset, for the next export.
    pub fn record_number(&self, output_path: &Path, source_path: &Path) {
        self.numbered
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((output_path.to_path_buf(), source_path.to_path_buf()));
    }

    fn numbered_file(&self) -> Option<PathBuf> {
        Some(self.file.as_ref()?.with_file_name(NUMBERED_FILE))
    }

    #[allow(clippy::too_many_arguments)]
    pub fn fingerprint(
        &self,
        source_path: &Path,
        adjustments: &Value,
        output_format: &str,
        export_settings: &ExportSettings,
        app_settings: &AppSettings,
        is_raw: bool,
        framing: Option<&InstagramFraming>,
        export_xmp: &ExportXmp,
    ) -> String {
        let settings = ExportSettings {
            print_profile: None,
            on_conflict: None,
            ..export_settings.clone()
        };
        let watermark =
            export_settings
                .watermark
                .as_ref()
                .and_then(|watermark| match &watermark.source {
                    WatermarkSource::Image { path } => Some(file_stamp(Path::new(path))),
                    WatermarkSource::Text(_) => None,
                });
        let mut context = serde_json::json!({
            "version": self.app_version,
            "source": record_key(source_path),
            "decode": format!("{:?}", DecodeFingerprint::for_file(source_path, app_settings)),
            "render": format!("{:?}", resolve_render_options(app_settings, is_raw)),
            "format": output_format,
            "settings": settings,
            "watermark": watermark,
            "framing": framing,
            "profile": ProfileChoice::of(adjustments).map(|choice| installed_key(&choice)),
            "xmp": export_settings.keep_metadata.then_some(export_xmp),
            // The source file can hold keywords that `export_xmp` doesn't have.
            "private": export_settings
                .keep_metadata
                .then(crate::catalog::export_keywords::private_keywords),
        });
        // Only with a profile, so that records of exports without one stay valid.
        if let Some(profile) = &export_settings.print_profile {
            context["printProfile"] = serde_json::json!({
                "path": profile.profile_path,
                "file": file_stamp(Path::new(&profile.profile_path)),
                "intent": profile.intent,
                "blackPointCompensation": profile.black_point_compensation,
            });
        }
        let mut hasher = blake3::Hasher::new();
        hash_canonical(&mut hasher, &context);
        hash_canonical(&mut hasher, adjustments);
        hasher.finalize().to_hex().to_string()
    }

    pub fn is_current(&self, output_path: &Path, fingerprint: &str) -> bool {
        self.previous
            .get(&record_key(output_path))
            .is_some_and(|previous| previous == fingerprint)
    }

    pub fn record(&self, output_path: &Path, fingerprint: String) {
        self.updated
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(record_key(output_path), Some(fingerprint));
    }

    pub fn forget(&self, output_path: &Path) {
        let key = record_key(output_path);
        if self.previous.contains_key(&key) {
            self.updated
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(key, None);
        }
    }

    /// Remembers that `output_path` was written from `source_path`, for the delete choices.
    pub fn record_output(&self, output_path: &Path, source_path: &Path) {
        self.written
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((output_path.to_path_buf(), source_path.to_path_buf()));
    }

    pub fn save(&self) {
        let written =
            std::mem::take(&mut *self.written.lock().unwrap_or_else(PoisonError::into_inner));
        let written: Vec<_> = written
            .into_iter()
            .map(|(output, source)| (output, source, DerivativeKind::Export))
            .collect();
        crate::export::derivatives::record_all(&written);
        let numbered: Vec<_> =
            std::mem::take(&mut *self.numbered.lock().unwrap_or_else(PoisonError::into_inner))
                .into_iter()
                .map(|(output, source)| (output, source, DerivativeKind::Export))
                .collect();
        if let Some(file) = self.numbered_file()
            && let Err(e) = record_into(&file, &numbered)
        {
            log::warn!("Failed to save export numbers to {}: {}", file.display(), e);
        }
        let updated =
            std::mem::take(&mut *self.updated.lock().unwrap_or_else(PoisonError::into_inner));
        let Some(file) = self.file.as_deref().filter(|_| !updated.is_empty()) else {
            return;
        };
        let mut records = match read_records(file) {
            Ok(records) => records,
            Err(e) => {
                log::warn!("Failed to read export records in {}: {}", file.display(), e);
                return;
            }
        };
        for (path, fingerprint) in updated {
            match fingerprint {
                Some(fingerprint) => records.insert(path, fingerprint),
                None => records.remove(&path),
            };
        }
        let mut reachable_roots: HashMap<PathBuf, bool> = HashMap::new();
        records.retain(|path, _| {
            let path = Path::new(path);
            let root = path.ancestors().last().unwrap_or(path);
            let root_reachable = *reachable_roots
                .entry(root.to_path_buf())
                .or_insert_with(|| root.exists());
            !root_reachable || path.exists()
        });
        let result = serde_json::to_vec(&records)
            .map_err(std::io::Error::other)
            .and_then(|json| {
                if let Some(dir) = file.parent() {
                    std::fs::create_dir_all(dir)?;
                }
                crate::library::file_ops::write_file_atomic(file, &json)
            });
        if let Err(e) = result {
            log::warn!("Failed to save export records to {}: {}", file.display(), e);
        }
    }
}

fn hash_canonical(hasher: &mut blake3::Hasher, value: &Value) {
    match value {
        Value::Object(map) => {
            let mut entries: Vec<_> = map.iter().collect();
            entries.sort_unstable_by(|a, b| a.0.cmp(b.0));
            hasher.update(b"{");
            for (key, value) in entries {
                let _ = serde_json::to_writer(&mut *hasher, key);
                hasher.update(b":");
                hash_canonical(hasher, value);
                hasher.update(b",");
            }
            hasher.update(b"}");
        }
        Value::Array(items) => {
            hasher.update(b"[");
            for item in items {
                hash_canonical(hasher, item);
                hasher.update(b",");
            }
            hasher.update(b"]");
        }
        scalar => {
            let _ = serde_json::to_writer(&mut *hasher, scalar);
        }
    }
}

fn read_records(file: &Path) -> std::io::Result<HashMap<String, String>> {
    crate::library::rapidroom_own_files::read(file)
}

fn record_key(path: &Path) -> String {
    std::path::absolute(path)
        .unwrap_or_else(|_| path.to_path_buf())
        .to_string_lossy()
        .into_owned()
}

fn file_stamp(path: &Path) -> Option<(u64, u128)> {
    let metadata = std::fs::metadata(path).ok()?;
    let modified = metadata
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_millis();
    Some((metadata.len(), modified))
}

#[cfg(test)]
#[path = "rapidroom_records_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "rapidroom_xmp_only_tests.rs"]
mod xmp_only_tests;
