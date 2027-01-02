//! RapidRoom's portable edit History (#306): `<photo>.rrhistory` companions next to each
//! `.rrdata` sidecar, with named snapshots. The sidecar's root `adjustments` always stay
//! authoritative; a history whose current step disagrees with them is ignored, and a failed
//! history write never rolls back or fails the saved edit.
use std::collections::HashSet;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tauri::{AppHandle, Emitter};
use uuid::Uuid;

use crate::adjustments::lens_correction::{LENS_NO_ZOOM_OUT_KEY, corrects_distortion};
use crate::library::rapidroom_batch_undo::{BatchMark, in_batch};
use crate::library::sidecars::parse_virtual_path;
use crate::metadata::sidecar::{ImageMetadata, load_to_write, lock_sidecar, try_load};

const TARGET_BYTES: usize = 4 * 1024 * 1024;
/// A larger step holds a mask picture. Dropping smaller ones would not shorten the file much.
const SMALL_STEP_BYTES: usize = 64 * 1024;
const MAX_BYTES: usize = 16 * 1024 * 1024;
/// 2.12 and older refuse a file with more.
const MAX_STEPS: usize = 50;
/// Read from files of newer versions, and taken from the Editor, which keeps more while it runs.
const MAX_READ_STEPS: usize = 4096;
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
    #[serde(skip_serializing_if = "Vec::is_empty")]
    batches: Vec<BatchMark>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct HistorySaveReport {
    history: Option<HistoryDocument>,
    adjustments: Value,
    history_warning: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct HistoryDocumentShell<'a> {
    version: u32,
    current_step_id: Uuid,
    compacted_steps: u64,
    steps: &'a [HistoryStep],
    snapshots: &'a [HistorySnapshot],
}

struct PrettyMeasure {
    bytes: usize,
    newlines: usize,
}

impl Write for PrettyMeasure {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.bytes += buf.len();
        self.newlines += buf.iter().filter(|&&b| b == b'\n').count();
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn measure_pretty<T: Serialize>(value: &T) -> Result<(usize, usize), String> {
    let mut measure = PrettyMeasure {
        bytes: 0,
        newlines: 0,
    };
    serde_json::to_writer_pretty(&mut measure, value).map_err(|error| error.to_string())?;
    Ok((measure.bytes, measure.newlines))
}

fn decimal_digits(value: u64) -> usize {
    if value == 0 {
        return 1;
    }
    let mut digits = 0;
    let mut n = value;
    while n > 0 {
        digits += 1;
        n /= 10;
    }
    digits
}

fn next_removable_step(steps: &[HistoryStep], current: Uuid) -> Option<usize> {
    steps
        .iter()
        .position(|step| step.actor == Actor::Imported && step.id != current)
        .or_else(|| (1..steps.len()).find(|&index| steps[index].id != current))
        .or_else(|| steps.iter().position(|step| step.id != current))
}

/// The step to drop from a file of `total` bytes, `None` once it is short enough. Only steps with
/// a mask picture make a file long, so slider steps stay unless the file could not be read again.
fn next_step_over_size(
    steps: &[HistoryStep],
    sizes: &[usize],
    current: Uuid,
    total: usize,
) -> Option<usize> {
    if total <= TARGET_BYTES {
        return None;
    }
    (1..steps.len())
        .chain(0..1)
        .find(|&index| steps[index].id != current && sizes[index] > SMALL_STEP_BYTES)
        .or_else(|| {
            (total > MAX_BYTES)
                .then(|| next_removable_step(steps, current))
                .flatten()
        })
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
    fn adjustments_mut(&mut self) -> impl Iterator<Item = &mut Value> {
        let steps = self.steps.iter_mut().map(|step| &mut step.adjustments);
        steps.chain(self.snapshots.iter_mut().map(|item| &mut item.adjustments))
    }

    fn validate(&self) -> Result<(), String> {
        if self.version != 1 {
            return Err("History version is not supported".into());
        }
        if self.steps.is_empty()
            || self.steps.len() > MAX_READ_STEPS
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

    /// Above 50 steps, drop imported rows first, then the oldest editable rows (keeping the initial
    /// row while possible). Above the size target, drop the oldest rows with a mask picture. The
    /// current step and named snapshots always stay. Above 16 MiB nothing is written.
    fn compact(&mut self) -> Result<Vec<u8>, String> {
        self.validate()?;
        let current = self.current_step_id;

        // First enforce the step-count cap without serialising dropped steps.
        while self.steps.len() > MAX_STEPS {
            let Some(index) = next_removable_step(&self.steps, current) else {
                break;
            };
            self.steps.remove(index);
            self.compacted_steps = self.compacted_steps.saturating_add(1);
        }

        // Measure the document shell (including snapshots) and each remaining step once with
        // zero heap allocation, then drop steps in O(1) by subtracting their exact indented sizes.
        let initial_compacted_digits = decimal_digits(self.compacted_steps);
        let shell = HistoryDocumentShell {
            version: self.version,
            current_step_id: self.current_step_id,
            compacted_steps: self.compacted_steps,
            steps: &[],
            snapshots: &self.snapshots,
        };
        let (shell_bytes, _) = measure_pretty(&shell)?;
        let mut step_sizes = Vec::with_capacity(self.steps.len());
        let mut total_steps_bytes = 0usize;
        for step in &self.steps {
            let (bytes, newlines) = measure_pretty(step)?;
            // Inside `"steps": [\n ... \n  ]`, each line of a step is indented by 4 spaces.
            let indented = bytes + 4 * (newlines + 1);
            total_steps_bytes += indented;
            step_sizes.push(indented);
        }

        while self.steps.len() > 1 {
            let digit_delta = decimal_digits(self.compacted_steps) - initial_compacted_digits;
            // Non-empty `"steps": [\n...\n  ]` adds 4 bytes over `"steps": []`, plus `,\n` between steps.
            let total =
                shell_bytes + digit_delta + 4 + total_steps_bytes + 2 * (self.steps.len() - 1);
            let Some(index) = next_step_over_size(&self.steps, &step_sizes, current, total) else {
                break;
            };
            self.steps.remove(index);
            total_steps_bytes -= step_sizes.remove(index);
            self.compacted_steps = self.compacted_steps.saturating_add(1);
        }

        let bytes = serde_json::to_vec_pretty(self).map_err(|error| error.to_string())?;
        if bytes.len() > MAX_BYTES {
            return Err("History exceeds 16 MiB; edits saved, previous history retained".into());
        }
        Ok(bytes)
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
    let mut history: HistoryDocument = serde_json::from_slice(&bytes).map_err(|error| {
        format!("History is unreadable or newer than this application: {error}")
    })?;
    history.validate()?;
    // Lightroom import is later scope: undo could make an imported step current, and the
    // next save would then be refused, so such a file is kept read-only for now.
    if history
        .steps
        .iter()
        .any(|step| step.actor == Actor::Imported)
    {
        return Err("History has imported steps this version cannot edit yet".into());
    }
    // Files from before this key: those steps and snapshots keep the lens framing they were made with.
    set_missing_lens_scale(history.adjustments_mut(), true);
    Ok(Some(history))
}

/// Writes `lensNoZoomOut` out where lens distortion is corrected and the key is missing, so that a
/// missing key in a file always means an edit from before it. A new version number for the file
/// would not do: older apps refuse such a file.
fn set_missing_lens_scale<'a>(edits: impl IntoIterator<Item = &'a mut Value>, no_zoom_out: bool) {
    for adjustments in edits {
        if corrects_distortion(adjustments) && adjustments.get(LENS_NO_ZOOM_OUT_KEY).is_none() {
            adjustments[LENS_NO_ZOOM_OUT_KEY] = json!(no_zoom_out);
        }
    }
}

fn write_document(sidecar: &Path, history: &mut HistoryDocument) -> Result<(), String> {
    set_missing_lens_scale(history.adjustments_mut(), false);
    let bytes = history.compact()?;
    crate::library::file_ops::write_file_atomic(&history_path(sidecar), &bytes)
        .map_err(|error| format!("Edit saved but history could not be updated: {error}"))
}

/// The current step is the photo's saved edit, so it is framed like that one. An older app can drop the
/// key from both (Reset), and a version 2 sidecar without it has the wider crop.
fn follow_sidecar_lens_scale(
    mut history: HistoryDocument,
    sidecar: &Path,
) -> Result<HistoryDocument, String> {
    let root = try_load(sidecar).map_err(|e| e.to_string())?.adjustments;
    if corrects_distortion(&root) && root.get(LENS_NO_ZOOM_OUT_KEY).is_none() {
        let index = history.current_index();
        history.steps[index].adjustments[LENS_NO_ZOOM_OUT_KEY] = json!(false);
    }
    Ok(history)
}

/// The saved history, also when its current step no longer equals the sidecar's root
/// adjustments: the Editor then restores only its named snapshots, not its steps.
pub(crate) fn read_history(sidecar: &Path) -> HistoryRead {
    let read = read_document(&history_path(sidecar)).and_then(|history| {
        history
            .map(|history| follow_sidecar_lens_scale(history, sidecar))
            .transpose()
    });
    match read {
        Ok(history) => HistoryRead {
            history,
            warning: None,
            writable: true,
            batches: Vec::new(),
        },
        Err(warning) => HistoryRead {
            history: None,
            warning: Some(warning),
            writable: false,
            batches: Vec::new(),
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
    history.validate()?;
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
    if before == after {
        return Ok(());
    }
    append_step_locked(sidecar, before, after, label, actor)
}

/// A Library undo or redo of the step from `before` to `after`. It moves to the step that already
/// holds `after`: with a new step, the Editor's next undo would bring the undone edits back.
pub(crate) fn step_history_locked(
    sidecar: &Path,
    source: &Path,
    before: &Value,
    after: &Value,
    undo: bool,
) -> Result<(), String> {
    if let Some(mut history) = read_document(&history_path(sidecar))? {
        let holds = |step: &HistoryStep, adjustments: &Value| {
            !crate::metadata::history::has_changes(source, &step.adjustments, adjustments)
        };
        let index = history.current_index();
        let target = if undo {
            history.steps[..index]
                .iter()
                .rev()
                .find(|step| holds(step, after))
        } else {
            history.steps[index + 1..]
                .iter()
                .find(|step| holds(step, after))
        };
        if let Some(target) = target.filter(|_| holds(history.current(), before)) {
            history.current_step_id = target.id;
            return write_document(sidecar, &mut history);
        }
    }
    let label = if undo {
        "Undo (Library)"
    } else {
        "Redo (Library)"
    };
    append_history_locked(sidecar, before, after, label, Actor::User)
}

pub(crate) const AI_COMPLETION_LABEL: &str = "AI: Background completion";

/// An AI mask that the Editor asked for and that is saved after its photo was closed. A save
/// carries a finished AI result over to an empty mask of the same name, so Undo can't step from
/// the finished mask back to the empty one. The step that added the empty mask therefore becomes
/// this one, and Undo takes the mask away. The caller holds the sidecar lock.
pub(crate) fn append_completion_locked(
    sidecar: &Path,
    before: &Value,
    after: &Value,
) -> Result<(), String> {
    let mut from = before.clone();
    if let Some(mut history) = read_document(&history_path(sidecar))? {
        let at = history.current_index();
        if at > 0 && history.steps[at - 1].actor != Actor::Imported {
            let mut current = before.clone();
            set_missing_lens_scale([&mut current, &mut after.clone()], false);
            let earlier = &history.steps[at - 1];
            // A step that also holds other edits keeps its name.
            if history.current().adjustments == current
                && changed_keys(&earlier.adjustments, &current) == ["masks"]
                && finishes_an_added_mask(&earlier.adjustments, before, after)
            {
                from = earlier.adjustments.clone();
                history.current_step_id = earlier.id;
                history.steps.truncate(at);
                write_document(sidecar, &mut history)?;
            }
        }
    }
    append_history_locked(sidecar, &from, after, AI_COMPLETION_LABEL, Actor::Assistant)
}

/// Whether the masks that got their AI result were all added after `earlier`.
fn finishes_an_added_mask(earlier: &Value, before: &Value, after: &Value) -> bool {
    fn sub_masks(adjustments: &Value) -> impl Iterator<Item = (&str, bool)> {
        adjustments["masks"]
            .as_array()
            .into_iter()
            .flatten()
            .flat_map(|mask| mask["subMasks"].as_array().into_iter().flatten())
            .filter_map(|sub| {
                let has_result = crate::ai::jobs::mask_data(&sub["parameters"]).is_some();
                Some((sub["id"].as_str()?, has_result))
            })
    }
    let finished: Vec<&str> = sub_masks(after)
        .filter(|(id, has_result)| *has_result && sub_masks(before).any(|sub| sub == (*id, false)))
        .map(|(id, _)| id)
        .collect();
    !finished.is_empty() && sub_masks(earlier).all(|(id, _)| !finished.contains(&id))
}

// A Style can change the stack without changing the rendered controls.
pub(crate) fn append_style_history_locked(
    sidecar: &Path,
    before: &Value,
    after: &Value,
    label: &str,
) -> Result<(), String> {
    append_step_locked(sidecar, before, after, label, Actor::User)
}

fn append_step_locked(
    sidecar: &Path,
    before: &Value,
    after: &Value,
    label: &str,
    actor: Actor,
) -> Result<(), String> {
    if !after.is_object() {
        return Ok(());
    }
    let timestamp = now_ms();
    let mut before = if before.is_object() {
        before.clone()
    } else {
        json!({})
    };
    let mut after = after.clone();
    set_missing_lens_scale([&mut before, &mut after], false);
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
    let new_step = step(label, actor, &before, &after);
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

pub(crate) fn emit_warning(app: &AppHandle, path: &str, warning: Option<String>) {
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
    let warning = append_saved_step(path, before, after, label, actor).err();
    emit_warning(app, path, warning);
}

pub(crate) fn append_saved_step(
    path: &str,
    before: &Value,
    after: &Value,
    label: &str,
    actor: Actor,
) -> Result<(), String> {
    let (_, sidecar) = parse_virtual_path(path);
    let _guard = lock_sidecar(&sidecar).map_err(|error| error.to_string())?;
    let saved = load_to_write(&sidecar).map_err(|error| error.to_string())?;
    if saved.adjustments != *after {
        return Ok(());
    }
    append_history_locked(&sidecar, before, after, label, actor)
}

/// A committed background AI result, recorded as one assistant step.
pub(crate) fn record_ai_completion(app: &AppHandle, path: &str, before: &Value, after: &Value) {
    crate::library::rapidroom_batch_undo::follow_ai_result(path, before, after);
    record_saved_step(
        app,
        path,
        before,
        after,
        AI_COMPLETION_LABEL,
        Actor::Assistant,
    );
}

#[tauri::command]
pub(crate) async fn read_edit_history(path: String) -> Result<HistoryRead, String> {
    tauri::async_runtime::spawn_blocking(move || read_edit_history_unlocked(&path))
        .await
        .map_err(|error| error.to_string())?
}

fn read_edit_history_unlocked(path: &str) -> Result<HistoryRead, String> {
    let (_, sidecar) = parse_virtual_path(path);
    crate::library::sidecars::read_sidecar_report_snapshot(&sidecar)?;
    Ok(HistoryRead {
        batches: crate::library::rapidroom_batch_undo::marks_of(path),
        ..read_history(&sidecar)
    })
}

/// The Editor autosave with its History: the sidecar is written first, then the history,
/// both under the sidecar lock.
#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub(crate) async fn save_metadata_and_edit_history(
    path: String,
    adjustments: Value,
    history: Value,
    history_kind: Option<crate::metadata::history::Kind>,
    history_label: Option<String>,
    batches: Option<Vec<BatchMark>>,
    is_reset: Option<bool>,
    app_handle: AppHandle,
) -> Result<HistorySaveReport, String> {
    let arrived = crate::library::rapidroom_arrived_saves::ArrivedSave::new(&path, is_reset);
    tauri::async_runtime::spawn_blocking(move || {
        let (_, sidecar) = parse_virtual_path(&path);
        let requested = adjustments.clone();
        let (metadata, history_warning) =
            in_batch(&batches.unwrap_or_default(), &path.clone(), || {
                crate::library::sidecars::save_metadata_and_update_thumbnail_blocking(
                    path,
                    adjustments,
                    Some((requested, history)),
                    crate::metadata::history::Record {
                        kind: history_kind.unwrap_or(crate::metadata::history::Kind::Edit),
                        label: history_label,
                    },
                    &arrived,
                    app_handle,
                )
            })?;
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
    fn history_read_does_not_need_to_create_a_lock_file() {
        let (_dir, sidecar) = fixture();
        let image = sidecar.with_file_name("photo.ARW");
        fs::write(&image, b"raw").unwrap();
        update_recorded(&sidecar, "Exposure", Actor::User, |metadata| {
            metadata.adjustments["exposure"] = json!(0.8);
        });
        fs::create_dir(sidecar.with_file_name(".photo.ARW.rrdata.rapidroom-lock")).unwrap();

        let read = read_edit_history_unlocked(&image.to_string_lossy()).unwrap();
        assert!(read.history.is_some());
    }

    #[test]
    fn a_history_from_before_the_wider_lens_crop_keeps_its_steps_and_framing() {
        let (_dir, path) = fixture();
        let old = |exposure: f64| json!({"lensCorrectionMode":"auto","lensDistortionEnabled":true,"exposure":exposure});
        let ids: Vec<_> = (0..3).map(|_| Uuid::new_v4()).collect();
        let steps: Vec<_> = (0..3)
            .map(|i| {
                json!({"id":ids[i],"label":"Exposure","actor":"user","timestamp":1,"changedKeys":[],
                    "adjustments":old(i as f64)})
            })
            .chain([
                json!({"id":Uuid::new_v4(),"label":"Lens off","actor":"user","timestamp":1,
                "changedKeys":[],"adjustments":{"lensDistortionEnabled":false}}),
            ])
            .collect();
        let file = json!({"version":1,"currentStepId":ids[2],"compactedSteps":0,"steps":steps,
            "snapshots":[{"id":Uuid::new_v4(),"name":"Print","createdAt":1,"adjustments":old(9.0)}]});
        fs::write(
            &path,
            json!({"version":1,"rating":0,"adjustments":old(2.0)}).to_string(),
        )
        .unwrap();
        fs::write(history_path(&path), file.to_string()).unwrap();

        let read = read_history(&path).history.unwrap();
        // Equal, so the Editor takes the steps over.
        assert_eq!(
            read.current().adjustments,
            try_load(&path).unwrap().adjustments
        );
        assert!(
            read.steps[3]
                .adjustments
                .get(LENS_NO_ZOOM_OUT_KEY)
                .is_none()
        );

        // The next save keeps them, and everything now says how it is framed.
        let (_, warning) = update_recorded(&path, "Contrast", Actor::User, |metadata| {
            metadata.adjustments["contrast"] = json!(5)
        });
        assert!(warning.is_none());
        let saved: Value = serde_json::from_slice(&fs::read(history_path(&path)).unwrap()).unwrap();
        let steps = saved["steps"].as_array().unwrap();
        assert_eq!(steps.len(), 4);
        for (step, id) in steps.iter().zip(&ids) {
            assert_eq!(step["id"], json!(id));
        }
        for edit in steps.iter().chain(saved["snapshots"].as_array().unwrap()) {
            assert_eq!(edit["adjustments"][LENS_NO_ZOOM_OUT_KEY], true);
        }
    }

    /// An older app reset a photo of this version: neither file has the key then.
    #[test]
    fn a_reset_in_an_older_app_keeps_the_history() {
        let (_dir, path) = fixture();
        let edit = json!({"lensCorrectionMode":"auto","exposure":0});
        let framed = json!({"lensCorrectionMode":"auto","exposure":1,"lensNoZoomOut":false});
        let ids = [Uuid::new_v4(), Uuid::new_v4()];
        let step = |id: Uuid, adjustments: &Value| {
            json!({"id":id,"label":"Step","actor":"user","timestamp":1,"changedKeys":[],
                "adjustments":adjustments})
        };
        let file = json!({"version":1,"currentStepId":ids[1],"compactedSteps":0,"snapshots":[],
            "steps":[step(ids[0], &framed), step(ids[1], &edit)]});
        let sidecar = json!({"version":2,"rating":0,"adjustments":edit});
        fs::write(&path, sidecar.to_string()).unwrap();
        fs::write(history_path(&path), file.to_string()).unwrap();

        let read = read_history(&path).history.unwrap();
        // What the Editor compares: a missing key in the sidecar reads as false there.
        assert_eq!(read.current().adjustments[LENS_NO_ZOOM_OUT_KEY], false);
        assert_eq!(read.steps[0].adjustments, framed);
    }

    /// A photo that is new to this version can have a sidecar without the key.
    #[test]
    fn a_new_photo_edited_in_the_library_keeps_the_wider_lens_crop_in_its_history() {
        let (_dir, path) = fixture();
        fs::write(
            &path,
            json!({"version":2,"rating":0,"adjustments":{"lensCorrectionMode":"auto"}}).to_string(),
        )
        .unwrap();
        for contrast in [5, 6] {
            let (_, warning) = update_recorded(&path, "Contrast", Actor::User, |metadata| {
                metadata.adjustments["contrast"] = json!(contrast)
            });
            assert!(warning.is_none());
        }
        let history = read_history(&path).history.unwrap();
        assert_eq!(history.steps.len(), 3);
        for step in history.steps {
            assert_eq!(step.adjustments[LENS_NO_ZOOM_OUT_KEY], false);
        }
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
    fn a_late_ai_mask_replaces_the_step_that_added_it_empty() {
        let (_dir, path) = fixture();
        let masks = |data: Value| {
            json!([{ "id": "m", "subMasks": [
                { "id": "s", "type": "ai-sky", "parameters": { "maskDataBase64": data } }
            ] }])
        };
        let save = |label: &str, key: &str, value: Value| {
            update_recorded(&path, label, Actor::User, |metadata| {
                metadata.adjustments[key] = value;
            })
            .0
            .adjustments
        };
        let complete = |before: &Value| {
            let mut after = before.clone();
            after["masks"] = masks(json!("sky"));
            update_sidecar_file_with(
                &path,
                |metadata| metadata.adjustments = after.clone(),
                |_| append_completion_locked(&path, before, &after).unwrap(),
            )
            .unwrap();
            let history = read_history(&path).history.unwrap();
            assert_eq!(history.current().adjustments["masks"], after["masks"]);
            history
                .steps
                .iter()
                .map(|step| step.label.clone())
                .collect::<Vec<_>>()
        };
        save("Exposure", "exposure", json!(0.5));
        let added = save("Add mask: Mask 1", "masks", masks(Value::Null));
        assert_eq!(
            complete(&added),
            ["Initial state", "Exposure", AI_COMPLETION_LABEL]
        );

        // With a step of the user's own in between, that step stays.
        save("Add mask: Mask 1", "masks", masks(Value::Null));
        let edited = save("Contrast", "contrast", json!(10));
        assert_eq!(complete(&edited).len(), 6);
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
        // A newer version can store more steps than this one writes.
        let mut longer = history.clone();
        longer.steps = (0..200)
            .map(|_| HistoryStep {
                id: Uuid::new_v4(),
                ..history.steps[0].clone()
            })
            .collect();
        longer.current_step_id = longer.steps[199].id;
        fs::write(history_path(&path), serde_json::to_vec(&longer).unwrap()).unwrap();
        let read = read_document(&history_path(&path)).unwrap().unwrap();
        assert_eq!(read.steps.len(), 200);
        fs::write(history_path(&path), serde_json::to_vec(&history).unwrap()).unwrap();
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
        assert_eq!(history.steps.len(), 50);
        assert_eq!(history.current().adjustments, required);
        assert_eq!(history.snapshots[0].adjustments, snapshot);
        let previous = fs::read(history_path(&path)).unwrap();
        history.steps.last_mut().unwrap().adjustments["fogDepthMap"] = json!("a".repeat(MAX_BYTES));
        let requested = history.current().adjustments.clone();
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

    #[test]
    fn steps_with_a_mask_picture_make_room_and_slider_steps_stay() {
        let step = |index: usize, mask: usize| {
            let mut adjustments = json!({ "exposure": index });
            if mask > 0 {
                adjustments["masks"] = json!([{ "maskDataBase64": "a".repeat(mask) }]);
            }
            HistoryStep {
                id: Uuid::new_v4(),
                label: format!("Step {index}"),
                actor: Actor::User,
                timestamp: Some(1),
                changed_keys: vec![],
                adjustments,
                display: None,
                source: None,
            }
        };
        // Sliders, an object mask, then strokes on it: every one of those holds the whole mask.
        let mut steps: Vec<_> = (0..6).map(|index| step(index, 0)).collect();
        steps.extend((6..20).map(|index| step(index, 800_000)));
        let last = steps.len() - 1;
        let mut history = HistoryDocument {
            version: 1,
            current_step_id: steps[last].id,
            compacted_steps: 0,
            steps,
            snapshots: vec![],
        };
        assert!(history.compact().unwrap().len() <= TARGET_BYTES);
        let kept: Vec<_> = history
            .steps
            .iter()
            .map(|step| step.adjustments["exposure"].as_u64().unwrap())
            .collect();
        assert_eq!(kept, [0, 1, 2, 3, 4, 5, 15, 16, 17, 18, 19]);
        assert_eq!(history.compacted_steps, 9);
    }

    /// Reference check + before/after benchmark for linear compaction (#574):
    /// proves byte-for-byte identity with the old quadratic compactor across several document
    /// shapes (masked steps, named snapshots, MAX_STEPS overflow across digit boundaries,
    /// imported steps, mid-history current step, and oversized single current step).
    #[test]
    fn linear_compaction_is_byte_identical_to_quadratic_across_documents() {
        fn quadratic_compact_baseline(doc: &mut HistoryDocument) -> (Vec<u8>, usize, usize) {
            let mut passes = 0usize;
            let mut total_bytes_serialized = 0usize;
            loop {
                passes += 1;
                let bytes = serde_json::to_vec_pretty(doc).unwrap();
                total_bytes_serialized += bytes.len();
                let index = if doc.steps.len() > MAX_STEPS {
                    next_removable_step(&doc.steps, doc.current_step_id)
                } else {
                    let sizes: Vec<_> = doc
                        .steps
                        .iter()
                        .map(|step| measure_pretty(step).unwrap().0)
                        .collect();
                    next_step_over_size(&doc.steps, &sizes, doc.current_step_id, bytes.len())
                };
                let Some(index) = index else {
                    return (bytes, passes, total_bytes_serialized);
                };
                doc.steps.remove(index);
                doc.compacted_steps = doc.compacted_steps.saturating_add(1);
            }
        }

        fn make_step(i: usize, actor: Actor, blob: Option<&str>) -> HistoryStep {
            let mut adjustments = json!({ "exposure": i as f64 / 10.0 });
            if let Some(mask) = blob {
                adjustments["masks"] = json!([{ "id": format!("m-{i}"), "maskDataBase64": mask }]);
            }
            HistoryStep {
                id: Uuid::new_v4(),
                label: if i == 0 {
                    "Initial state".into()
                } else {
                    format!("Step {i}")
                },
                actor,
                timestamp: (actor != Actor::Imported).then_some(1000 + i as u64),
                changed_keys: if i == 0 {
                    vec![]
                } else {
                    vec!["exposure".into()]
                },
                adjustments,
                display: None,
                source: (actor == Actor::Imported).then_some("xmp".into()),
            }
        }

        let assert_byte_identical =
            |label: &str,
             original: HistoryDocument|
             -> (usize, usize, std::time::Duration, std::time::Duration) {
                let mut before_doc = original.clone();
                let before_start = std::time::Instant::now();
                let (before_bytes, before_passes, before_serialized_bytes) =
                    quadratic_compact_baseline(&mut before_doc);
                let before_elapsed = before_start.elapsed();

                let mut after_doc = original;
                let after_start = std::time::Instant::now();
                let after_bytes = after_doc.compact().unwrap();
                let after_elapsed = after_start.elapsed();

                assert_eq!(after_bytes, before_bytes, "{label}: output bytes diverged");
                assert_eq!(
                    after_doc.compacted_steps, before_doc.compacted_steps,
                    "{label}: compacted_steps diverged"
                );
                assert_eq!(
                    after_doc.steps.iter().map(|s| s.id).collect::<Vec<_>>(),
                    before_doc.steps.iter().map(|s| s.id).collect::<Vec<_>>(),
                    "{label}: surviving step IDs diverged"
                );

                // Output remains a strict version-1 HistoryDocument readable by older versions.
                let decoded: HistoryDocument = serde_json::from_slice(&after_bytes).unwrap();
                assert_eq!(decoded.version, 1, "{label}");
                assert_eq!(decoded.steps.len(), after_doc.steps.len(), "{label}");
                assert_eq!(decoded.snapshots, after_doc.snapshots, "{label}");
                (
                    before_passes,
                    before_serialized_bytes,
                    before_elapsed,
                    after_elapsed,
                )
            };

        // 1. 50 masked steps (300 KiB each, ~15 MiB total) — main benchmark case.
        let mask_300k = "A".repeat(300 * 1024);
        let masked_steps: Vec<HistoryStep> = (0..50)
            .map(|i| {
                make_step(
                    i,
                    if i == 0 { Actor::System } else { Actor::User },
                    Some(&mask_300k),
                )
            })
            .collect();
        let masked_doc = HistoryDocument {
            version: 1,
            current_step_id: masked_steps.last().unwrap().id,
            compacted_steps: 0,
            steps: masked_steps,
            snapshots: vec![],
        };
        let (before_passes, before_serialized, before_elapsed, after_elapsed) =
            assert_byte_identical("50x300KiB masked steps", masked_doc);
        assert!(
            before_passes >= 35,
            "expected >=35 quadratic passes, got {before_passes}"
        );
        assert!(before_serialized > TARGET_BYTES * 50);
        eprintln!(
            "compact benchmark (50 x 300 KiB steps): before={} passes ({:.1} MiB serialized, {:?}), after={:?}",
            before_passes,
            before_serialized as f64 / (1024.0 * 1024.0),
            before_elapsed,
            after_elapsed,
        );

        // 2. Masked steps + large named snapshots (snapshots must stay intact and count in shell size).
        let mask_200k = "B".repeat(200 * 1024);
        let mask_400k = "C".repeat(400 * 1024);
        let snap_steps: Vec<HistoryStep> = (0..25)
            .map(|i| {
                make_step(
                    i,
                    if i == 0 { Actor::System } else { Actor::User },
                    Some(&mask_200k),
                )
            })
            .collect();
        let snap_doc = HistoryDocument {
            version: 1,
            current_step_id: snap_steps[12].id, // current in the middle (undo state)
            compacted_steps: 7,                 // crosses 9 -> 10 digit boundary during compaction
            steps: snap_steps,
            snapshots: vec![
                HistorySnapshot {
                    id: Uuid::new_v4(),
                    name: "Portrait mask".into(),
                    created_at: 100,
                    adjustments: json!({ "exposure": 0.4, "masks": [{ "maskDataBase64": mask_400k }] }),
                },
                HistorySnapshot {
                    id: Uuid::new_v4(),
                    name: "Clean base".into(),
                    created_at: 200,
                    adjustments: json!({ "exposure": 0.0 }),
                },
            ],
        };
        assert_byte_identical("25 masked steps + large snapshots + undo current", snap_doc);

        // 3. MAX_STEPS overflow (65 small steps) crossing 99 -> 100 digit boundary.
        let many_steps: Vec<HistoryStep> = (0..65)
            .map(|i| make_step(i, if i == 0 { Actor::System } else { Actor::User }, None))
            .collect();
        let overflow_doc = HistoryDocument {
            version: 1,
            current_step_id: many_steps.last().unwrap().id,
            compacted_steps: 90,
            steps: many_steps,
            snapshots: vec![],
        };
        assert_byte_identical("65 small steps crossing 99->100 digits", overflow_doc);

        // 4. Mixed Imported + User steps with masks (imported steps must be dropped first).
        let mut mixed_steps = vec![
            make_step(0, Actor::Imported, Some(&mask_200k)),
            make_step(1, Actor::Imported, Some(&mask_200k)),
        ];
        for i in 2..18 {
            mixed_steps.push(make_step(i, Actor::User, Some(&mask_200k)));
        }
        let mixed_doc = HistoryDocument {
            version: 1,
            current_step_id: mixed_steps.last().unwrap().id,
            compacted_steps: 0,
            steps: mixed_steps,
            snapshots: vec![],
        };
        assert_byte_identical("mixed imported + masked user steps", mixed_doc);

        // 5. Current step at index 0 exceeding TARGET_BYTES (falls back to keeping only current).
        let huge = "D".repeat(TARGET_BYTES + 1024);
        let current_at_zero = vec![
            make_step(0, Actor::User, Some(&huge)),
            make_step(1, Actor::User, Some(&mask_200k)),
            make_step(2, Actor::User, Some(&mask_200k)),
        ];
        let huge_doc = HistoryDocument {
            version: 1,
            current_step_id: current_at_zero[0].id,
            compacted_steps: 0,
            steps: current_at_zero,
            snapshots: vec![],
        };
        assert_byte_identical("oversized current step at index 0", huge_doc);
    }
}
