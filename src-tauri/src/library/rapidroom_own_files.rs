//! The one way to read the JSON files RapidRoom keeps work in (#1433). A file that is not there is
//! empty. One that can't be read at the moment is an error: the caller goes on without it and does not
//! write it. A damaged one is set aside under another name, once, and a message says so.

use crate::library::file_ops::write_file_atomic;
use crate::metadata::sidecar::is_absent;
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Map, Value};
use std::collections::HashSet;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex, PoisonError};
use tauri::Emitter;

const MARK: &str = ".damaged-";
/// Set aside files of one name. Older ones are deleted.
const KEPT: usize = 3;

static SETTING_ASIDE: Mutex<()> = Mutex::new(());
static NOTICES: Mutex<Vec<Notice>> = Mutex::new(Vec::new());

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Reason {
    Damaged,
    /// What the last import of a catalog left: the next one takes the catalog for a new one.
    ImportRecord,
    /// An empty `.rrdata`. There is nothing to set aside.
    EmptyEdits,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Notice {
    pub reason: Reason,
    pub file: PathBuf,
    pub copy: Option<PathBuf>,
}

fn tell(notice: Notice) {
    NOTICES
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push(notice);
    if let Some(app) = crate::catalog::app() {
        let _ = app.emit("own-files-damaged", ());
    }
}

/// Each notice is handed out once. Some are older than the window.
#[tauri::command]
pub fn take_damaged_files() -> Vec<Notice> {
    std::mem::take(&mut *NOTICES.lock().unwrap_or_else(PoisonError::into_inner))
}

fn stored(path: &Path) -> io::Result<Option<Vec<u8>>> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if is_absent(&error) => Ok(None),
        Err(error) => Err(error),
    }
}

/// The file, or what can still be read of it. Of a list or a map that is every entry that can be read
/// by itself, never a part of an entry.
pub(crate) fn read<T: DeserializeOwned + Serialize + Default>(path: &Path) -> io::Result<T> {
    let keep = |bytes: &[u8]| {
        let kept = readable_entries::<T>(bytes)?;
        Some((serde_json::to_vec(&kept).ok()?, kept))
    };
    read_with(path, Reason::Damaged, keep).map(|(value, _)| value)
}

/// For a file where a part would be worse than nothing. Also whether it was damaged just now.
pub(crate) fn read_whole<T: DeserializeOwned + Default>(
    path: &Path,
    reason: Reason,
) -> io::Result<(T, bool)> {
    read_with(path, reason, |_| None)
}

/// For a file that is made again without a loss: a damaged one is simply replaced.
pub(crate) fn read_replaceable<T: DeserializeOwned + Default>(path: &Path) -> io::Result<T> {
    let bytes = stored(path)?;
    Ok(bytes
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default())
}

fn read_with<T: DeserializeOwned + Default>(
    path: &Path,
    reason: Reason,
    keep: impl FnOnce(&[u8]) -> Option<(Vec<u8>, T)>,
) -> io::Result<(T, bool)> {
    let Some(bytes) = stored(path)? else {
        return Ok((T::default(), false));
    };
    if let Ok(value) = serde_json::from_slice(&bytes) {
        return Ok((value, false));
    }
    let _guard = SETTING_ASIDE.lock().unwrap_or_else(PoisonError::into_inner);
    // Another thread can have set it aside in between, and written a good one.
    let Some(bytes) = stored(path)? else {
        return Ok((T::default(), false));
    };
    let error = match serde_json::from_slice(&bytes) {
        Ok(value) => return Ok((value, false)),
        Err(error) => error,
    };
    let kept = keep(&bytes);
    let copy = set_aside(path)?;
    if let Some((bytes, _)) = &kept
        && let Err(error) = write_file_atomic(path, bytes)
    {
        std::fs::rename(&copy, path)?;
        return Err(error);
    }
    log::warn!(
        "{} is damaged ({error}). It was set aside as {}",
        path.display(),
        copy.display()
    );
    forget_old_copies(path);
    tell(Notice {
        reason,
        file: path.to_path_buf(),
        copy: Some(copy),
    });
    Ok((kept.map(|(_, value)| value).unwrap_or_default(), true))
}

fn readable_entries<T: DeserializeOwned>(bytes: &[u8]) -> Option<T> {
    let reads = |value: Value| T::deserialize(value).is_ok();
    let kept = match serde_json::from_slice(bytes).ok()? {
        Value::Array(mut list) => {
            list.retain(|entry| reads(Value::Array(vec![entry.clone()])));
            (!list.is_empty()).then_some(Value::Array(list))
        }
        Value::Object(mut map) => {
            map.retain(|key, value| {
                reads(Value::Object(Map::from_iter([(
                    key.clone(),
                    value.clone(),
                )])))
            });
            (!map.is_empty()).then_some(Value::Object(map))
        }
        _ => None,
    };
    T::deserialize(kept?).ok()
}

fn prefix_of(path: &Path) -> String {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    format!("{name}{MARK}")
}

/// Moved, not copied: that needs no space on a full disk, and the next start finds nothing to read.
fn set_aside(path: &Path) -> io::Result<PathBuf> {
    let now = chrono::Local::now().format("%Y-%m-%d-%H%M%S");
    let name = format!("{}{now}", prefix_of(path));
    let mut copy = path.with_file_name(&name);
    let mut count = 1;
    while copy.symlink_metadata().is_ok() {
        count += 1;
        copy = path.with_file_name(format!("{name}-{count}"));
    }
    std::fs::rename(path, &copy)?;
    Ok(copy)
}

/// What was set aside of this file, the oldest first.
fn copies_of(path: &Path) -> Vec<PathBuf> {
    let prefix = prefix_of(path);
    let folder = path.parent().and_then(|folder| folder.read_dir().ok());
    let mut copies: Vec<PathBuf> = folder
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().starts_with(&prefix))
        .map(|entry| entry.path())
        .collect();
    copies.sort();
    copies
}

fn forget_old_copies(path: &Path) {
    let copies = copies_of(path);
    for old in &copies[..copies.len().saturating_sub(KEPT)] {
        if let Err(error) = std::fs::remove_file(old) {
            log::warn!("Could not delete {}: {error}", old.display());
        }
    }
}

/// It was damaged, and nothing was written since.
pub(crate) fn is_lost(path: &Path) -> bool {
    !path.exists() && !copies_of(path).is_empty()
}

/// Said once per run: it is read again with each change until something is saved.
pub(crate) fn note_empty_edits(path: &Path) {
    static TOLD: LazyLock<Mutex<HashSet<PathBuf>>> = LazyLock::new(Mutex::default);
    let mut told = TOLD.lock().unwrap_or_else(PoisonError::into_inner);
    if told.insert(path.to_path_buf()) {
        log::warn!("{} is empty: the edits in it are gone", path.display());
        tell(Notice {
            reason: Reason::EmptyEdits,
            file: path.to_path_buf(),
            copy: None,
        });
    }
}

/// The notices about files in `folder`. Other tests run at the same time.
#[cfg(test)]
pub(crate) fn take_notices_in(folder: &Path) -> Vec<Notice> {
    let mut notices = NOTICES.lock().unwrap_or_else(PoisonError::into_inner);
    notices
        .extract_if(.., |notice| notice.file.starts_with(folder))
        .collect()
}

#[cfg(test)]
#[path = "rapidroom_own_files_tests.rs"]
mod tests;
