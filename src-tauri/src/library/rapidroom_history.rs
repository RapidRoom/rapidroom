//! RapidRoom's portable edit History (#306): `<photo>.rrhistory` companions next to each
//! `.rrdata` sidecar, with named snapshots. The sidecar's root `adjustments` always stay
//! authoritative; a history whose current step disagrees with them is ignored, and a failed
//! history write never rolls back or fails the saved edit.
use std::collections::HashSet;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tauri::{AppHandle, Emitter};
use uuid::Uuid;

use crate::library::sidecars::parse_virtual_path;
use crate::metadata::sidecar::{ImageMetadata, load_sidecar_unlocked, lock_sidecar};

const TARGET_BYTES: usize = 2 * 1024 * 1024;
const MAX_BYTES: usize = 16 * 1024 * 1024;
const MAX_STEPS: usize = 50;
const MAX_SNAPSHOTS: usize = 20;
const MAX_LABEL_BYTES: usize = 240;
const MAX_CHANGED_KEYS: usize = 64;
const WARNING_EVENT: &str = "edit-history-warning";

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Actor {
    User,
    Assistant,
    System,
    Imported,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct HistoryDisplay {
    pub name: String,
    pub delta: String,
    pub value: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct HistoryStep {
    pub id: Uuid,
    pub label: String,
    pub actor: Actor,
    pub timestamp: Option<u64>,
    pub changed_keys: Vec<String>,
    pub adjustments: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display: Option<HistoryDisplay>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct HistorySnapshot {
    pub id: Uuid,
    pub name: String,
    pub created_at: u64,
    pub adjustments: Value,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct HistoryDocument {
    pub version: u32,
    pub current_step_id: Uuid,
    pub compacted_steps: u64,
    pub steps: Vec<HistoryStep>,
    pub snapshots: Vec<HistorySnapshot>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct HistoryRead {
    pub history: Option<HistoryDocument>,
    pub warning: Option<String>,
    pub writable: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct HistorySaveReport {
    history: Option<HistoryDocument>,
    adjustments: Value,
    history_warning: Option<String>,
}

/// `photo.ARW.rrdata` → `photo.ARW.rrhistory`; `photo.ARW.a1b2c3.rrdata` → `photo.ARW.a1b2c3.rrhistory`.
pub(crate) fn history_path(sidecar: &Path) -> PathBuf {
    sidecar.with_extension("rrhistory")
}

/// `<image>.rrhistory` or `<image>.<virtual copy id>.rrhistory` → `<image>`.
pub(crate) fn history_image_name(file_name: &str) -> Option<&str> {
    let base = file_name.strip_suffix(".rrhistory")?;
    Some(match base.rsplit_once('.') {
        Some((image, id)) if crate::library::sidecars::is_virtual_copy_id(id) => image,
        _ => base,
    })
}

/// A virtual copy id whose sidecar and history are both unused, so a new copy starts without history.
pub(crate) fn fresh_virtual_copy_id(source: &Path) -> String {
    loop {
        let id = Uuid::new_v4().to_string()[..6].to_string();
        let (_, sidecar) = parse_virtual_path(&format!("{}?vc={id}", source.to_string_lossy()));
        if !sidecar.exists() && !history_path(&sidecar).exists() {
            return id;
        }
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis() as u64)
}

fn bounded_label(label: &str) -> String {
    let mut label = label.to_string();
    while label.len() > MAX_LABEL_BYTES {
        label.pop();
    }
    label
}

fn validate_nesting(value: &Value, depth: usize) -> Result<(), String> {
    if depth > 64 {
        return Err("History adjustment nesting exceeds 64 levels".into());
    }
    match value {
        Value::Array(values) => values
            .iter()
            .try_for_each(|value| validate_nesting(value, depth + 1)),
        Value::Object(values) => values
            .values()
            .try_for_each(|value| validate_nesting(value, depth + 1)),
        _ => Ok(()),
    }
}

impl HistoryDocument {
    fn validate(&self, compacted: bool) -> Result<(), String> {
        if self.version != 1 {
            return Err("History version is not supported".into());
        }
        if self.steps.is_empty()
            || self.steps.len() > if compacted { MAX_STEPS } else { 4096 }
            || self.snapshots.len() > MAX_SNAPSHOTS
        {
            return Err("History step or snapshot count is invalid".into());
        }
        let mut ids = HashSet::new();
        let mut current = None;
        for step in &self.steps {
            if !ids.insert(step.id)
                || step.label.len() > MAX_LABEL_BYTES
                || step.changed_keys.len() > MAX_CHANGED_KEYS
            {
                return Err("History has duplicate IDs or oversized step details".into());
            }
            let mut keys = HashSet::new();
            if step
                .changed_keys
                .iter()
                .any(|key| key.is_empty() || key.len() > 128 || !keys.insert(key))
            {
                return Err("History contains invalid or duplicate adjustment keys".into());
            }
            if step.timestamp.is_none() && step.actor != Actor::Imported {
                return Err("Editable history steps require a timestamp".into());
            }
            if !step.adjustments.is_object() {
                return Err("History adjustments must be objects".into());
            }
            validate_nesting(&step.adjustments, 0)?;
            if let Some(display) = &step.display
                && [&display.name, &display.delta, &display.value]
                    .iter()
                    .any(|value| value.len() > MAX_LABEL_BYTES)
            {
                return Err("History display details are oversized".into());
            }
            if let Some(source) = &step.source
                && (step.actor != Actor::Imported
                    || !matches!(source.as_str(), "lightroom-catalog" | "xmp"))
            {
                return Err("History provenance source is invalid".into());
            }
            if step.id == self.current_step_id {
                current = Some(step);
            }
        }
        if current.is_none_or(|step| step.actor == Actor::Imported) {
            return Err("History current step is missing or read-only".into());
        }
        for snapshot in &self.snapshots {
            if !ids.insert(snapshot.id)
                || snapshot.name.trim().is_empty()
                || snapshot.name != snapshot.name.trim()
                || snapshot.name.chars().count() > 120
                || !snapshot.adjustments.is_object()
            {
                return Err("History snapshot ID, name or adjustments are invalid".into());
            }
            validate_nesting(&snapshot.adjustments, 0)?;
        }
        Ok(())
    }

    fn current_index(&self) -> usize {
        self.steps
            .iter()
            .position(|step| step.id == self.current_step_id)
            .expect("validated current history step")
    }

    pub(crate) fn current(&self) -> &HistoryStep {
        &self.steps[self.current_index()]
    }

    /// Drop imported rows first, then the oldest editable rows (keeping the initial row while
    /// possible), never the current step or a named snapshot. Above 16 MiB nothing is written.
    fn compact(&mut self) -> Result<Vec<u8>, String> {
        self.validate(false)?;
        loop {
            let bytes = serde_json::to_vec_pretty(self).map_err(|error| error.to_string())?;
            if self.steps.len() <= MAX_STEPS && bytes.len() <= TARGET_BYTES {
                return Ok(bytes);
            }
            let current = self.current_step_id;
            let removable = self
                .steps
                .iter()
                .position(|step| step.actor == Actor::Imported && step.id != current)
                .or_else(|| (1..self.steps.len()).find(|&index| self.steps[index].id != current))
                .or_else(|| self.steps.iter().position(|step| step.id != current));
            let Some(index) = removable else {
                if bytes.len() > MAX_BYTES {
                    return Err(
                        "History exceeds 16 MiB; edits saved, previous history retained".into(),
                    );
                }
                return Ok(bytes);
            };
            self.steps.remove(index);
            self.compacted_steps = self.compacted_steps.saturating_add(1);
        }
    }
}

fn read_document(path: &Path) -> Result<Option<HistoryDocument>, String> {
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK);
    }
    let file = match options.open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("History cannot be read: {error}")),
    };
    let metadata = file.metadata().map_err(|error| error.to_string())?;
    if !metadata.is_file() || metadata.len() > MAX_BYTES as u64 {
        return Err("History must be a regular file of at most 16 MiB".into());
    }
    let mut bytes = Vec::new();
    file.take(MAX_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| error.to_string())?;
    if bytes.len() > MAX_BYTES {
        return Err("History exceeds the 16 MiB read ceiling".into());
    }
    let history: HistoryDocument = serde_json::from_slice(&bytes).map_err(|error| {
        format!("History is unreadable or newer than this application: {error}")
    })?;
    history.validate(true)?;
    // Lightroom import is later scope: undo could make an imported step current, and the
    // next save would then be refused, so such a file is kept read-only for now.
    if history
        .steps
        .iter()
        .any(|step| step.actor == Actor::Imported)
    {
        return Err("History has imported steps this version cannot edit yet".into());
    }
    Ok(Some(history))
}

fn write_document(sidecar: &Path, history: &mut HistoryDocument) -> Result<(), String> {
    let bytes = history.compact()?;
    crate::library::file_ops::write_file_atomic(&history_path(sidecar), &bytes)
        .map_err(|error| format!("Edit saved but history could not be updated: {error}"))
}

/// The saved history, also when its current step no longer equals the sidecar's root
/// adjustments: the Editor then restores only its named snapshots, not its steps.
pub(crate) fn read_history(sidecar: &Path) -> HistoryRead {
    match read_document(&history_path(sidecar)) {
        Ok(history) => HistoryRead {
            history,
            warning: None,
            writable: true,
        },
        Err(warning) => HistoryRead {
            history: None,
            warning: Some(warning),
            writable: false,
        },
    }
}

/// Caller holds the sidecar lock and has atomically saved the authoritative edit first.
/// `requested` is the edit the Editor sent; `root` is what was saved after lens/AI reconciliation.
pub(crate) fn write_history_locked(
    sidecar: &Path,
    root: &Value,
    requested: &Value,
    value: Value,
) -> Result<(), String> {
    // Unreadable or unsupported existing files belong to the user or a newer application.
    read_document(&history_path(sidecar))?;
    let mut history: HistoryDocument =
        serde_json::from_value(value).map_err(|error| format!("History not saved: {error}"))?;
    history.validate(false)?;
    if history.current().adjustments != *requested {
        return Err(
            "History current step does not match the requested edit; history retained".into(),
        );
    }
    let index = history.current_index();
    history.steps[index].adjustments = root.clone();
    write_document(sidecar, &mut history)
}

/// Caller holds the sidecar lock and has already written `after` as the root adjustments.
pub(crate) fn append_history_locked(
    sidecar: &Path,
    before: &Value,
    after: &Value,
    label: &str,
    actor: Actor,
) -> Result<(), String> {
    if before == after || !after.is_object() {
        return Ok(());
    }
    let timestamp = now_ms();
    let before = if before.is_object() {
        before.clone()
    } else {
        json!({})
    };
    let step = |label: &str, actor: Actor, from: &Value, to: &Value| HistoryStep {
        id: Uuid::new_v4(),
        label: bounded_label(label),
        actor,
        timestamp: Some(timestamp),
        changed_keys: changed_keys(from, to),
        adjustments: to.clone(),
        display: None,
        source: None,
    };
    let mut history = match read_document(&history_path(sidecar))? {
        Some(mut history) => {
            // An existing history is never replaced: its steps and named snapshots stay. The
            // sidecar may have changed without it (an older or another application, a crash
            // between the two writes, or a library action racing an Editor autosave), so that
            // state becomes its own step and every state stays reachable.
            history.steps.truncate(history.current_index() + 1);
            if history.current().adjustments != before {
                let current = history.current().adjustments.clone();
                history.steps.push(step(
                    "Edited outside History",
                    Actor::System,
                    &current,
                    &before,
                ));
            }
            history
        }
        None => {
            let initial = step("Initial state", Actor::System, &before, &before);
            HistoryDocument {
                version: 1,
                current_step_id: initial.id,
                compacted_steps: 0,
                steps: vec![initial],
                snapshots: vec![],
            }
        }
    };
    let new_step = step(label, actor, &before, after);
    history.current_step_id = new_step.id;
    history.steps.push(new_step);
    write_document(sidecar, &mut history)
}

fn changed_keys(from: &Value, to: &Value) -> Vec<String> {
    let (Some(from), Some(to)) = (from.as_object(), to.as_object()) else {
        return vec![];
    };
    let mut keys: Vec<String> = to
        .iter()
        .filter(|(key, value)| from.get(*key) != Some(*value))
        .map(|(key, _)| key.clone())
        .collect();
    keys.extend(from.keys().filter(|key| !to.contains_key(*key)).cloned());
    keys.truncate(MAX_CHANGED_KEYS);
    keys
}

fn emit_warning(app: &AppHandle, path: &str, warning: Option<String>) {
    if let Some(warning) = warning {
        let _ = app.emit(WARNING_EVENT, json!({ "path": path, "warning": warning }));
    }
}

/// One History step for a write that already happened outside the Editor (library batch
/// actions, background AI completion). Recorded only if the sidecar still holds `after`.
pub(crate) fn record_saved_step(
    app: &AppHandle,
    path: &str,
    before: &Value,
    after: &Value,
    label: &str,
    actor: Actor,
) {
    let (_, sidecar) = parse_virtual_path(path);
    let warning = (|| {
        let _guard = lock_sidecar(&sidecar).map_err(|error| error.to_string())?;
        if load_sidecar_unlocked(&sidecar).adjustments != *after {
            return Ok(());
        }
        append_history_locked(&sidecar, before, after, label, actor)
    })()
    .err();
    emit_warning(app, path, warning);
}

/// A library batch action (paste/sync, Reset, auto lens) on one photo, recorded as a user step.
pub(crate) fn record_library_step(
    app: &AppHandle,
    path: &str,
    before: &Value,
    after: &ImageMetadata,
    label: &str,
) {
    record_saved_step(app, path, before, &after.adjustments, label, Actor::User);
}

/// A committed background AI result, recorded as one assistant step.
pub(crate) fn record_ai_completion(app: &AppHandle, path: &str, before: &Value, after: &Value) {
    record_saved_step(
        app,
        path,
        before,
        after,
        "AI: Background completion",
        Actor::Assistant,
    );
}

#[tauri::command]
pub(crate) fn read_edit_history(path: String) -> Result<HistoryRead, String> {
    let (_, sidecar) = parse_virtual_path(&path);
    let _guard = lock_sidecar(&sidecar).map_err(|error| error.to_string())?;
    crate::library::sidecars::read_sidecar_report_snapshot(&sidecar)?;
    Ok(read_history(&sidecar))
}

/// The Editor autosave with its History: the sidecar is written first, then the history,
/// both under the sidecar lock.
#[tauri::command]
pub(crate) async fn save_metadata_and_edit_history(
    path: String,
    adjustments: Value,
    history: Value,
    app_handle: AppHandle,
) -> Result<HistorySaveReport, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let (_, sidecar) = parse_virtual_path(&path);
        let requested = adjustments.clone();
        let (metadata, history_warning) =
            crate::library::sidecars::save_metadata_and_update_thumbnail_blocking(
                path,
                adjustments,
                Some((requested, history)),
                app_handle,
            )?;
        Ok(HistorySaveReport {
            history: read_history(&sidecar).history,
            adjustments: metadata.adjustments,
            history_warning,
        })
    })
    .await
    .map_err(|error| error.to_string())?
}

/// The History half of `save_develop_metadata`, run inside the sidecar transaction.
pub(crate) fn write_requested_history(
    sidecar: &Path,
    metadata: &ImageMetadata,
    history: Option<(Value, Value)>,
) -> Option<String> {
    history.and_then(|(requested, history)| {
        write_history_locked(sidecar, &metadata.adjustments, &requested, history).err()
    })
}

/// A locked sidecar update that records one History step, for reference checks.
#[cfg(test)]
pub(crate) fn update_recorded(
    sidecar: &Path,
    label: &str,
    actor: Actor,
    update: impl FnOnce(&mut ImageMetadata),
) -> (ImageMetadata, Option<String>) {
    let before = std::cell::RefCell::new(Value::Null);
    crate::metadata::sidecar::update_sidecar_file_with(
        sidecar,
        |metadata| {
            *before.borrow_mut() = metadata.adjustments.clone();
            update(metadata);
        },
        |metadata| {
            append_history_locked(
                sidecar,
                &before.borrow(),
                &metadata.adjustments,
                label,
                actor,
            )
            .err()
        },
    )
    .unwrap()
}

#[cfg(test)]
mod reference_checks {
    use super::*;
    use crate::metadata::sidecar::update_sidecar_file_with;

    fn fixture() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("photo.ARW.rrdata");
        fs::write(
            &path,
            include_bytes!("../../tests/fixtures/history/develop.rrdata"),
        )
        .unwrap();
        (dir, path)
    }

    fn save_with_history(
        sidecar: &Path,
        adjustments: Value,
        history: &HistoryDocument,
    ) -> Option<String> {
        let history = Some((adjustments.clone(), serde_json::to_value(history).unwrap()));
        update_sidecar_file_with(
            sidecar,
            |metadata| metadata.adjustments = adjustments,
            |metadata| write_requested_history(sidecar, metadata, history),
        )
        .unwrap()
        .1
    }

    #[test]
    fn real_develop_sidecar_roundtrip_branch_snapshot_and_crash_recovery() {
        let (_dir, path) = fixture();
        let root: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        let (saved, warning) = update_recorded(&path, "Exposure", Actor::User, |metadata| {
            metadata.adjustments["exposure"] = json!(0.8)
        });
        assert!(warning.is_none());
        let mut history = read_history(&path).history.unwrap();
        assert_eq!(history.steps[0].adjustments, root["adjustments"]);
        history.snapshots.push(HistorySnapshot {
            id: Uuid::new_v4(),
            name: "Before branch".into(),
            created_at: 1,
            adjustments: saved.adjustments.clone(),
        });
        history.current_step_id = history.steps[0].id;
        let initial = history.steps[0].adjustments.clone();
        assert!(save_with_history(&path, initial, &history).is_none());
        let (branched, warning) =
            update_recorded(&path, "Contrast", Actor::Assistant, |metadata| {
                metadata.adjustments["contrast"] = json!(12)
            });
        assert!(warning.is_none());
        let history = read_history(&path).history.unwrap();
        assert_eq!(history.current().adjustments, branched.adjustments);
        assert_eq!(history.steps.len(), 2);
        assert_eq!(history.steps[1].actor, Actor::Assistant);
        assert_eq!(history.snapshots[0].adjustments, saved.adjustments);
        let disk: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert!(disk.get("history").is_none());
        assert_eq!(disk["rating"], root["rating"]);
        // Power loss after the authoritative root write, before the history write.
        let mut crash = disk;
        crash["adjustments"]["exposure"] = json!(-1);
        fs::write(&path, serde_json::to_vec(&crash).unwrap()).unwrap();
        let stale = read_history(&path).history.unwrap();
        assert_ne!(stale.current().adjustments, crash["adjustments"]);
        let (recovered, warning) = update_recorded(&path, "After crash", Actor::User, |metadata| {
            metadata.adjustments["contrast"] = json!(13)
        });
        assert!(warning.is_none());
        let history = read_history(&path).history.unwrap();
        // The crashed edit becomes its own step; earlier steps and the snapshot are kept.
        assert_eq!(history.steps.len(), 4);
        assert_eq!(history.steps[1].id, stale.steps[1].id);
        assert_eq!(history.steps[2].label, "Edited outside History");
        assert_eq!(history.steps[2].adjustments, crash["adjustments"]);
        assert_eq!(history.current().adjustments, recovered.adjustments);
        assert_eq!(history.snapshots, stale.snapshots);
    }

    /// A library action reads the sidecar without the lock, an Editor autosave lands, and the
    /// action then writes a root computed from its stale read. Recording that step must keep
    /// the History and its named snapshots, and the autosaved state must stay reachable.
    #[test]
    fn library_step_racing_an_editor_autosave_keeps_steps_and_snapshots() {
        let (_dir, path) = fixture();
        let (autosaved, warning) = update_recorded(&path, "Exposure", Actor::User, |metadata| {
            metadata.adjustments["exposure"] = json!(0.5)
        });
        assert!(warning.is_none());
        let mut history = read_history(&path).history.unwrap();
        history.snapshots.push(HistorySnapshot {
            id: Uuid::new_v4(),
            name: "Keep me".into(),
            created_at: 1,
            adjustments: autosaved.adjustments.clone(),
        });
        assert!(save_with_history(&path, autosaved.adjustments.clone(), &history).is_none());

        // The batch read the root before the autosave and writes its paste from that read.
        let stale_before = history.steps[0].adjustments.clone();
        let mut pasted = stale_before.clone();
        pasted["contrast"] = json!(25);
        pasted["saturation"] = json!(-10);
        assert_ne!(pasted, stale_before);
        assert_ne!(pasted, autosaved.adjustments);
        update_sidecar_file_with(
            &path,
            |metadata| metadata.adjustments = pasted.clone(),
            |_| (),
        )
        .unwrap();
        let _guard = lock_sidecar(&path).unwrap();
        append_history_locked(
            &path,
            &stale_before,
            &pasted,
            "Paste / Sync (Library)",
            Actor::User,
        )
        .unwrap();

        let recorded = read_history(&path).history.unwrap();
        assert_eq!(recorded.snapshots, history.snapshots);
        assert_eq!(recorded.steps[..2], history.steps[..]);
        assert_eq!(recorded.steps[2].label, "Edited outside History");
        assert_eq!(recorded.steps[2].adjustments, stale_before);
        assert_eq!(recorded.current().label, "Paste / Sync (Library)");
        assert_eq!(recorded.current().adjustments, pasted);
        assert!(
            recorded
                .steps
                .iter()
                .any(|step| step.adjustments == autosaved.adjustments)
        );
    }

    #[test]
    fn reset_on_a_photo_without_a_history_starts_from_its_saved_state() {
        let (_dir, path) = fixture();
        let root: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        let _guard = lock_sidecar(&path).unwrap();
        append_history_locked(
            &path,
            &Value::Null,
            &root["adjustments"],
            "Reset",
            Actor::User,
        )
        .unwrap();
        let history = read_history(&path).history.unwrap();
        assert_eq!(history.steps[0].label, "Initial state");
        assert_eq!(history.steps[0].adjustments, json!({}));
        assert_eq!(history.current().adjustments, root["adjustments"]);
    }

    /// Undo could make an imported step current, which no save accepts, so until the
    /// Lightroom importer exists such a history is kept read-only and untouched.
    #[test]
    fn history_with_imported_steps_is_kept_read_only() {
        let (_dir, path) = fixture();
        let (saved, _) = update_recorded(&path, "Exposure", Actor::User, |metadata| {
            metadata.adjustments["exposure"] = json!(1)
        });
        let mut history = read_history(&path).history.unwrap();
        history.steps.insert(
            0,
            HistoryStep {
                id: Uuid::new_v4(),
                label: "Lightroom: Develop".into(),
                actor: Actor::Imported,
                timestamp: None,
                changed_keys: vec![],
                adjustments: json!({}),
                display: None,
                source: Some("lightroom-catalog".into()),
            },
        );
        let bytes = serde_json::to_vec(&history).unwrap();
        fs::write(history_path(&path), &bytes).unwrap();
        let read = read_history(&path);
        assert!(read.history.is_none() && !read.writable && read.warning.is_some());
        let (_, warning) = update_recorded(&path, "Contrast", Actor::User, |metadata| {
            metadata.adjustments["contrast"] = json!(5)
        });
        assert!(warning.is_some());
        assert_eq!(fs::read(history_path(&path)).unwrap(), bytes);
        let disk: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(disk["adjustments"]["contrast"], 5);
        assert_eq!(
            disk["adjustments"]["exposure"],
            saved.adjustments["exposure"]
        );
    }

    #[test]
    fn unreadable_newer_and_invalid_history_never_replace_the_saved_root_or_existing_file() {
        for bytes in [b"{broken".as_slice(), b"{\"version\":2}".as_slice()] {
            let (_dir, path) = fixture();
            fs::write(history_path(&path), bytes).unwrap();
            let (_, warning) = update_recorded(&path, "Exposure", Actor::User, |metadata| {
                metadata.adjustments["exposure"] = json!(2)
            });
            assert!(warning.is_some());
            let read = read_history(&path);
            assert!(!read.writable);
            assert!(read.warning.is_some());
            assert_eq!(fs::read(history_path(&path)).unwrap(), bytes);
            let disk: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
            assert_eq!(disk["adjustments"]["exposure"], 2);
        }
    }

    #[test]
    fn real_state_compaction_retains_current_and_immutable_snapshots_and_refuses_oversized_masks() {
        let (_dir, path) = fixture();
        for index in 0..65 {
            let (_, warning) = update_recorded(&path, "Exposure", Actor::User, |metadata| {
                metadata.adjustments["exposure"] = json!(index as f64 / 10.0)
            });
            assert!(warning.is_none());
        }
        let root: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        let mut history = read_history(&path).history.unwrap();
        assert_eq!(history.steps.len(), 50);
        assert!(history.compacted_steps >= 15);
        let snapshot = root["adjustments"].clone();
        history.snapshots.push(HistorySnapshot {
            id: Uuid::new_v4(),
            name: "Saved".into(),
            created_at: 1,
            adjustments: snapshot.clone(),
        });
        history.steps.last_mut().unwrap().adjustments["fogDepthMap"] =
            json!("a".repeat(TARGET_BYTES + 1));
        let required = history.steps.last().unwrap().adjustments.clone();
        let bytes = history.compact().unwrap();
        assert!(bytes.len() > TARGET_BYTES && bytes.len() < MAX_BYTES);
        assert_eq!(history.steps.len(), 1);
        assert_eq!(history.current().adjustments, required);
        assert_eq!(history.snapshots[0].adjustments, snapshot);
        let previous = fs::read(history_path(&path)).unwrap();
        history.steps[0].adjustments["fogDepthMap"] = json!("a".repeat(MAX_BYTES));
        let requested = history.steps[0].adjustments.clone();
        assert!(
            write_history_locked(
                &path,
                &requested,
                &requested,
                serde_json::to_value(history).unwrap()
            )
            .is_err()
        );
        assert_eq!(fs::read(history_path(&path)).unwrap(), previous);
    }
}
