//! Which files RapidRoom wrote from which photo (exports, AI denoise, edit-in), so a delete can
//! offer "derivatives only" from a record instead of guessing from file names.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock, PoisonError};

use serde::{Deserialize, Serialize};
use tauri::Manager;

const STORE_FILE: &str = "derivative_sources.json";

static STORE: OnceLock<PathBuf> = OnceLock::new();
static WRITE_LOCK: Mutex<()> = Mutex::new(());

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DerivativeKind {
    Export,
    Denoise,
    EditIn,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DerivativeRecord {
    pub source: String,
    pub kind: DerivativeKind,
}

pub fn init(app_handle: &tauri::AppHandle) {
    if let Ok(dir) = app_handle.path().app_data_dir() {
        let _ = STORE.set(dir.join(STORE_FILE));
    }
}

/// Records that RapidRoom wrote `output` from `source`.
pub fn record(output: &Path, source: &Path, kind: DerivativeKind) {
    record_all(&[(output.to_path_buf(), source.to_path_buf(), kind)]);
}

pub fn record_all(entries: &[(PathBuf, PathBuf, DerivativeKind)]) {
    if entries.is_empty() {
        return;
    }
    store_entries(entries);
}

/// Drops the records of files that are gone (after a delete).
pub fn prune_missing() {
    store_entries(&[]);
}

fn store_entries(entries: &[(PathBuf, PathBuf, DerivativeKind)]) {
    let Some(file) = STORE.get() else {
        return;
    };
    if let Err(e) = record_into(file, entries) {
        log::warn!(
            "Failed to save derivative records to {}: {}",
            file.display(),
            e
        );
    }
}

pub(crate) fn record_into(
    file: &Path,
    entries: &[(PathBuf, PathBuf, DerivativeKind)],
) -> std::io::Result<()> {
    if entries.is_empty() && !file.exists() {
        return Ok(());
    }
    let _guard = WRITE_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let mut records = read_store(file);
    for (output, source, kind) in entries {
        let (output, source) = (record_key(output), record_key(source));
        if output == source {
            continue;
        }
        records.insert(
            output,
            DerivativeRecord {
                source,
                kind: *kind,
            },
        );
    }
    // A record whose file is gone is dropped, unless its whole folder is unreachable (an
    // unmounted share), so a later file at that path is never mistaken for the old output.
    records.retain(|output, _| {
        let output = Path::new(output);
        output.exists() || output.parent().is_some_and(|parent| !parent.exists())
    });
    let json = serde_json::to_vec(&records).map_err(std::io::Error::other)?;
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    crate::library::file_ops::write_file_atomic(file, &json)
}

fn read_store(file: &Path) -> BTreeMap<String, DerivativeRecord> {
    std::fs::read(file)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

fn record_key(path: &Path) -> String {
    std::path::absolute(path)
        .unwrap_or_else(|_| path.to_path_buf())
        .to_string_lossy()
        .into_owned()
}

/// Recorded derivatives by source, for planning deletes.
#[derive(Debug, Default)]
pub struct DerivativeIndex {
    by_source: HashMap<PathBuf, Vec<PathBuf>>,
}

impl DerivativeIndex {
    pub fn load() -> Self {
        STORE
            .get()
            .map(|file| Self::from_file(file))
            .unwrap_or_default()
    }

    pub fn from_file(file: &Path) -> Self {
        let mut index = Self::default();
        for (output, record) in read_store(file) {
            index
                .by_source
                .entry(PathBuf::from(record.source))
                .or_default()
                .push(PathBuf::from(output));
        }
        index
    }

    /// Every existing file recorded as written from one of `sources`, and from those in turn
    /// (an export of a denoised copy). A source is included only when it was itself recorded as
    /// written from another source (an export saved next to its raw).
    pub fn derivatives_of<'a>(&self, sources: impl IntoIterator<Item = &'a Path>) -> Vec<PathBuf> {
        let sources: Vec<PathBuf> = sources
            .into_iter()
            .map(|path| PathBuf::from(record_key(path)))
            .collect();
        let mut visited: HashSet<PathBuf> = sources.iter().cloned().collect();
        let mut queue: VecDeque<PathBuf> = sources.into();
        let mut found = Vec::new();
        let mut seen = HashSet::new();
        while let Some(source) = queue.pop_front() {
            for output in self.by_source.get(&source).into_iter().flatten() {
                if output.is_file() && seen.insert(output.clone()) {
                    found.push(output.clone());
                    if visited.insert(output.clone()) {
                        queue.push_back(output.clone());
                    }
                }
            }
        }
        found.sort();
        found
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_follow_outputs_and_drop_missing_ones() {
        let dir = tempfile::tempdir().unwrap();
        let store = dir.path().join("data").join(STORE_FILE);
        let raw = dir.path().join("IMG.ARW");
        let export = dir.path().join("Export").join("IMG.jpg");
        let reexport = dir.path().join("Export").join("IMG-web.jpg");
        let gone = dir.path().join("Export").join("IMG-old.jpg");
        std::fs::create_dir_all(export.parent().unwrap()).unwrap();
        for file in [&raw, &export, &reexport] {
            std::fs::write(file, b"x").unwrap();
        }
        record_into(
            &store,
            &[
                (export.clone(), raw.clone(), DerivativeKind::Export),
                (reexport.clone(), export.clone(), DerivativeKind::Export),
                (gone.clone(), raw.clone(), DerivativeKind::Export),
                (raw.clone(), raw.clone(), DerivativeKind::Export),
            ],
        )
        .unwrap();

        let saved = read_store(&store);
        assert_eq!(saved.len(), 2, "{saved:?}");
        let index = DerivativeIndex::from_file(&store);
        assert_eq!(
            index.derivatives_of([raw.as_path()]),
            vec![reexport.clone(), export.clone()]
        );

        std::fs::remove_file(&reexport).unwrap();
        record_into(&store, &[]).unwrap();
        assert_eq!(read_store(&store).len(), 1);
        assert_eq!(
            DerivativeIndex::from_file(&store).derivatives_of([raw.as_path()]),
            vec![export]
        );
    }
}
