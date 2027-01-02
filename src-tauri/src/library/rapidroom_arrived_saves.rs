//! Saves of the Editor that have arrived and still wait, for example for a slow drive. Auto can
//! write the same photo before their turn. They then take in what it wrote: with the values that
//! they were sent with, they would put the ones from before Auto back (#1376).
//!
//! And the other way round: Auto on many photos takes a while. What the user asks for meanwhile is
//! saved first for a photo that Auto has not reached yet. It is newer, so Auto leaves it (#1407).

use crate::metadata::history::{Blobs, adjustment_same, stash};
use serde_json::{Map, Value};
use std::cell::Cell;
use std::collections::HashMap;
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
/// Dust spots are added to those that are there, also to newer ones.
const SPOTS: &str = "aiPatches";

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
        let (written, reset) = match entries().iter_mut().find(|entry| entry.id == self.0) {
            Some(entry) => (
                std::mem::take(&mut entry.written),
                entry.is_whole.then(|| entry.sidecar.clone()),
            ),
            None => return,
        };
        if let Some(sidecar) = reset {
            note_given(&sidecar, None, adjustments);
        }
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

/// What a command that is newer than Auto set in a photo.
#[derive(Clone)]
struct Given {
    /// All values for a Reset or a snapshot.
    keys: Option<Vec<String>>,
    /// The recipe with them.
    recipe: Value,
}

/// What was asked for a photo since Auto was.
#[derive(Clone, Default)]
struct Newer {
    /// The recipe before the first write since then.
    before: Option<Value>,
    given: Vec<Given>,
}

struct Running {
    id: u64,
    photos: HashMap<PathBuf, Newer>,
}

static RUNNING: Mutex<Vec<Running>> = Mutex::new(Vec::new());

fn running() -> MutexGuard<'static, Vec<Running>> {
    RUNNING.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The order in which Auto and the imports arrived.
fn next_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

thread_local! {
    static IMPORT: Cell<Option<u64>> = const { Cell::new(None) };
}

/// An import, from its arrival until it has ended. It works on this thread, photo by photo, and the
/// window does not wait for it: an Auto that came after it is newer.
pub(crate) struct ImportCommand(());

impl ImportCommand {
    pub(crate) fn new() -> Self {
        IMPORT.set(Some(next_id()));
        Self(())
    }
}

impl Drop for ImportCommand {
    fn drop(&mut self) {
        IMPORT.set(None);
    }
}

/// Auto or a command like it, from its arrival until it has ended. The window sends it after the
/// earlier writes of its photos have ended: what is written meanwhile was asked for later.
pub(crate) struct AutoCommand(u64);

impl AutoCommand {
    pub(crate) fn new(paths: &[String]) -> Self {
        let id = next_id();
        let sidecar = |path: &String| crate::library::sidecars::parse_virtual_path(path).1;
        let photos = paths
            .iter()
            .map(|path| (sidecar(path), Newer::default()))
            .collect();
        running().push(Running { id, photos });
        Self(id)
    }

    /// Under the lock of the sidecar, for the photo that it writes now: `next` keeps what `latest`,
    /// the recipe in the file, has from newer commands. False after a Reset: nothing is to be written.
    /// `shown` gives a recipe its start values.
    pub(crate) fn leave_newer(
        &self,
        sidecar: &Path,
        latest: &Value,
        next: &mut Value,
        shown: impl Fn(&Value) -> Value,
    ) -> bool {
        let newer = running()
            .iter_mut()
            .find(|command| command.id == self.0)
            .and_then(|command| command.photos.remove(sidecar));
        let Some(Newer {
            before: Some(before),
            given,
        }) = newer
        else {
            return true;
        };
        let (mut before, latest) = (small(shown(&before)), shown(latest));
        let is_back = same_recipe(&before, &small(latest.clone()));
        let mut keys = Vec::new();
        for given in given {
            // It was undone.
            if is_back && !same_recipe(&before, &small(shown(&given.recipe))) {
                continue;
            }
            match given.keys {
                Some(given) => keys.extend(given),
                None => return false,
            }
        }
        // Also a value that the newer command left as it was.
        if let Some(before) = before.as_object_mut() {
            before.extend(keys.into_iter().map(|key| (key, "given".into())));
        }
        let (Some(own), Some(after)) = (latest.as_object(), next.as_object()) else {
            return true;
        };
        let mut own = own.clone();
        take(&mut own, &before, after);
        if let Some(spots) = after.get(SPOTS) {
            own.insert(SPOTS.into(), spots.clone());
        }
        *next = Value::Object(own);
        true
    }
}

impl Drop for AutoCommand {
    fn drop(&mut self) {
        running().retain(|command| command.id != self.0);
    }
}

/// Masks can take megabytes per photo, and Auto can wait for thousands: of large parts only the hash.
fn small(mut recipe: Value) -> Value {
    for value in recipe.as_object_mut().into_iter().flat_map(Map::values_mut) {
        stash(value, &mut Blobs::new());
    }
    recipe
}

fn same_recipe(a: &Value, b: &Value) -> bool {
    let keys = |recipe: &Value| recipe.as_object().map(|map| map.keys().cloned().collect());
    let all: [Vec<String>; 2] = [keys(a), keys(b)].map(Option::unwrap_or_default);
    (all.iter().flatten()).all(|key| adjustment_same(key, a.get(key), b.get(key)))
}

/// Called by each writer under the lock of the sidecar, before it writes. `by`: when it is Auto
/// itself, it is newer only than those that came before it.
pub(crate) fn note_newer(sidecar: &Path, by: Option<&AutoCommand>) -> std::io::Result<()> {
    let by = by.map(|auto| auto.0).or(IMPORT.get());
    let is_older = |id: u64| by.is_none_or(|by| id < by);
    let is_first = running().iter().any(|command| {
        let photo = command.photos.get(sidecar);
        is_older(command.id) && photo.is_some_and(|photo| photo.before.is_none())
    });
    if !is_first {
        return Ok(());
    }
    let recipe = small(crate::metadata::sidecar::sidecar_document(sidecar)?["adjustments"].take());
    for command in running().iter_mut().filter(|command| is_older(command.id)) {
        if let Some(photo) = command.photos.get_mut(sidecar) {
            photo.before.get_or_insert_with(|| recipe.clone());
        }
    }
    Ok(())
}

/// For a command that sets these values, also where they were the same before; `None` for a Reset.
/// Under the lock of the sidecar.
pub(crate) fn note_given(sidecar: &Path, keys: Option<Vec<String>>, recipe: &Value) {
    let is_waiting = |command: &Running| command.photos.contains_key(sidecar);
    if !running().iter().any(is_waiting) {
        return;
    }
    let recipe = small(recipe.clone());
    let given = Given { keys, recipe };
    for command in running().iter_mut() {
        if let Some(photo) = command.photos.get_mut(sidecar) {
            photo.given.push(given.clone());
        }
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
