//! Saves of the Editor that have arrived and still wait, for example for a slow drive. Auto can
//! write the same photo before their turn. They then take in what it wrote: with the values that
//! they were sent with, they would put the ones from before Auto back (#1376).

use crate::metadata::history::adjustment_same;
use serde_json::{Map, Value};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

/// Changed together, they stay together: the crop fits the rotation. As in `frame.ts`.
const FRAME: [&str; 15] = [
    "crop",
    "aspectRatio",
    "rotation",
    "orientationSteps",
    "flipHorizontal",
    "flipVertical",
    "guidedPerspective",
    "transformDistortion",
    "transformVertical",
    "transformHorizontal",
    "transformRotate",
    "transformAspect",
    "transformScale",
    "transformXOffset",
    "transformYOffset",
];
const TOOLS: &str = "activeTools";

struct Entry {
    id: u64,
    sidecar: PathBuf,
    /// With a Reset or a snapshot in it, it also sets the values that it leaves as they were.
    is_whole: bool,
    /// The recipe before and after each write of Auto.
    written: Vec<(Value, Value)>,
}

static ENTRIES: Mutex<Vec<Entry>> = Mutex::new(Vec::new());

fn entries() -> MutexGuard<'static, Vec<Entry>> {
    ENTRIES.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A save from its arrival until it has ended. The window sends Auto after the earlier saves of the
/// photo have ended, so a save that waits while Auto writes is always the newer action.
pub(crate) struct ArrivedSave(u64);

impl ArrivedSave {
    pub(crate) fn new(path: &str, is_reset: Option<bool>) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        entries().push(Entry {
            id,
            sidecar: crate::library::sidecars::parse_virtual_path(path).1,
            is_whole: is_reset.unwrap_or(false),
            written: Vec::new(),
        });
        Self(id)
    }

    /// At its turn, under the lock of the sidecar: what the save does not change itself gets the
    /// written value.
    pub(crate) fn take_written(&self, adjustments: &mut Value) {
        let written = match entries().iter_mut().find(|entry| entry.id == self.0) {
            Some(entry) => std::mem::take(&mut entry.written),
            None => return,
        };
        let Some(own) = adjustments.as_object_mut() else {
            return;
        };
        for (before, after) in &written {
            if let Some(after) = after.as_object() {
                take(own, before, after);
            }
        }
    }
}

impl Drop for ArrivedSave {
    fn drop(&mut self) {
        entries().retain(|entry| entry.id != self.0);
    }
}

/// Called under the lock of the sidecar that was written.
pub(crate) fn note_written(sidecar: &Path, before: &Value, after: &Value) {
    for entry in entries()
        .iter_mut()
        .filter(|entry| entry.sidecar == sidecar && !entry.is_whole)
    {
        entry.written.push((before.clone(), after.clone()));
    }
}

fn take(own: &mut Map<String, Value>, before: &Value, after: &Map<String, Value>) {
    let is_untouched =
        |own: &Map<String, Value>, key: &str| adjustment_same(key, own.get(key), before.get(key));
    let is_frame_free = FRAME.iter().all(|key| is_untouched(own, key));
    for (key, value) in after {
        if adjustment_same(key, before.get(key), Some(value)) {
            continue;
        }
        let is_free = match FRAME.contains(&key.as_str()) {
            true => is_frame_free,
            false => is_untouched(own, key),
        };
        if key == TOOLS {
            take_tools(own, &before[TOOLS], value);
        } else if is_free {
            own.insert(key.clone(), value.clone());
        }
    }
}

/// Each tool's switch is a value of its own.
fn take_tools(own: &mut Map<String, Value>, before: &Value, after: &Value) {
    let (Some(Value::Object(own)), Some(after)) = (own.get_mut(TOOLS), after.as_object()) else {
        return;
    };
    for (tool, is_on) in after {
        if before.get(tool) != Some(is_on) && own.get(tool) == before.get(tool) {
            own.insert(tool.clone(), is_on.clone());
        }
    }
}

#[cfg(test)]
#[path = "rapidroom_arrived_saves_tests.rs"]
mod tests;
