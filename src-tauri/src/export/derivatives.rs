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
    /// Size and modification time of the output when it was written: a file that later takes
    /// its place (overwritten by another program, a new file at the same path) is not it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_stamp: Option<Stamp>,
    /// Size of the source then: a different photo at the source's path is not that source.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_len: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stamp {
    pub len: u64,
    pub modified_ns: Option<u64>,
}

fn stamp(path: &Path) -> Option<Stamp> {
    let meta = std::fs::metadata(path).ok().filter(|meta| meta.is_file())?;
    Some(Stamp {
        len: meta.len(),
        modified_ns: meta
            .modified()
            .ok()
            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
            .and_then(|age| u64::try_from(age.as_nanos()).ok()),
    })
}

impl DerivativeRecord {
    /// The recorded output is still the file RapidRoom wrote.
    fn output_is_current(&self, output: &Path) -> bool {
        match (&self.output_stamp, stamp(output)) {
            (Some(recorded), Some(now)) => *recorded == now,
            (None, now) => now.is_some(),
            (_, None) => false,
        }
    }

    fn source_matches(&self, source_len: Option<u64>) -> bool {
        self.source_len.is_none() || self.source_len == source_len
    }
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

/// Drops the records of outputs that were just deleted.
pub fn forget(outputs: &[PathBuf]) {
    let Some(file) = STORE.get() else {
        return;
    };
    if let Err(e) = forget_into(file, outputs) {
        log::warn!("Failed to update {}: {}", file.display(), e);
    }
}

pub(crate) fn forget_into(file: &Path, outputs: &[PathBuf]) -> std::io::Result<()> {
    if outputs.is_empty() || !file.exists() {
        return Ok(());
    }
    let _guard = WRITE_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let mut records = read_store(file)?;
    let before = records.len();
    for output in outputs {
        records.remove(&record_key(output));
    }
    if records.len() == before {
        return Ok(());
    }
    write_store(file, &records)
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
    if entries.is_empty() {
        return Ok(());
    }
    let _guard = WRITE_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let mut records = read_store(file)?;
    for (output, source, kind) in entries {
        let (output, source) = (record_key(output), record_key(source));
        if output == source {
            continue;
        }
        let output_stamp = stamp(Path::new(&output));
        if output_stamp.is_none() {
            continue;
        }
        let source_len = stamp(Path::new(&source)).map(|stamp| stamp.len);
        records.insert(
            output,
            DerivativeRecord {
                source,
                kind: *kind,
                output_stamp,
                source_len,
            },
        );
    }
    // Nothing else is checked here: stat-ing every old record on each export would wake (or
    // hang on) every share ever exported to. Stale records are ignored when read (stamps).
    write_store(file, &records)
}

fn write_store(file: &Path, records: &BTreeMap<String, DerivativeRecord>) -> std::io::Result<()> {
    let json = serde_json::to_vec(records).map_err(std::io::Error::other)?;
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    crate::library::file_ops::write_file_atomic(file, &json)
}

fn read_store(file: &Path) -> std::io::Result<BTreeMap<String, DerivativeRecord>> {
    crate::library::rapidroom_own_files::read(file)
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
    by_source: HashMap<PathBuf, Vec<(PathBuf, DerivativeRecord)>>,
    by_output: HashMap<PathBuf, DerivativeRecord>,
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
        for (output, record) in read_store(file).unwrap_or_default() {
            index
                .by_output
                .insert(PathBuf::from(&output), record.clone());
            index
                .by_source
                .entry(PathBuf::from(&record.source))
                .or_default()
                .push((PathBuf::from(output), record));
        }
        index
    }

    /// The file is one RapidRoom wrote from another photo (and nothing has replaced it since).
    pub fn is_recorded_output(&self, path: &Path) -> bool {
        self.by_output
            .get(&PathBuf::from(record_key(path)))
            .is_some_and(|record| record.output_is_current(path))
    }

    /// RapidRoom wrote the file from one of `sources` (and nothing has replaced it since).
    pub fn is_output_of(&self, path: &Path, sources: &[PathBuf]) -> bool {
        self.by_output
            .get(&PathBuf::from(record_key(path)))
            .is_some_and(|record| {
                record.output_is_current(path)
                    && sources.iter().any(|source| {
                        record_key(source) == record.source
                            && record.source_matches(stamp(source).map(|stamp| stamp.len))
                    })
            })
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
            let Some(outputs) = self.by_source.get(&source) else {
                continue;
            };
            let source_len = stamp(&source).map(|stamp| stamp.len);
            for (output, record) in outputs {
                if record.source_matches(source_len)
                    && record.output_is_current(output)
                    && seen.insert(output.clone())
                {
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

        let saved = read_store(&store).unwrap();
        assert_eq!(saved.len(), 2, "{saved:?}");
        let index = DerivativeIndex::from_file(&store);
        assert_eq!(
            index.derivatives_of([raw.as_path()]),
            vec![reexport.clone(), export.clone()]
        );

        std::fs::remove_file(&reexport).unwrap();
        assert_eq!(
            DerivativeIndex::from_file(&store).derivatives_of([raw.as_path()]),
            vec![export.clone()]
        );
        forget_into(&store, std::slice::from_ref(&reexport)).unwrap();
        assert_eq!(read_store(&store).unwrap().len(), 1);
    }

    #[test]
    fn a_replaced_output_or_a_different_source_at_the_same_path_is_not_a_derivative() {
        let dir = tempfile::tempdir().unwrap();
        let store = dir.path().join(STORE_FILE);
        let raw = dir.path().join("DSC_0001.ARW");
        let export = dir.path().join("Share").join("photo.jpg");
        std::fs::create_dir_all(export.parent().unwrap()).unwrap();
        std::fs::write(&raw, b"first photo").unwrap();
        std::fs::write(&export, b"export").unwrap();
        record_into(
            &store,
            &[(export.clone(), raw.clone(), DerivativeKind::Export)],
        )
        .unwrap();
        let index = || DerivativeIndex::from_file(&store);
        assert_eq!(
            index().derivatives_of([raw.as_path()]),
            vec![export.clone()]
        );
        assert!(index().is_recorded_output(&export));

        // Another program writes a different file at the output's path.
        std::fs::write(&export, b"an unrelated screenshot").unwrap();
        assert!(index().derivatives_of([raw.as_path()]).is_empty());
        assert!(!index().is_recorded_output(&export));

        // A different photo lands at the source's path (re-import with a reused number).
        std::fs::write(&export, b"export").unwrap();
        record_into(
            &store,
            &[(export.clone(), raw.clone(), DerivativeKind::Export)],
        )
        .unwrap();
        std::fs::remove_file(&raw).unwrap();
        std::fs::write(&raw, b"a different, longer photo").unwrap();
        assert!(index().derivatives_of([raw.as_path()]).is_empty());
        // The export is still known as something RapidRoom made.
        assert!(index().is_recorded_output(&export));
    }

    // #1433: the next export replaced the links of all others.
    #[test]
    fn links_that_cannot_be_read_are_set_aside_or_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let store = dir.path().join(STORE_FILE);
        let [raw, export] = ["IMG.ARW", "IMG.jpg"].map(|name| dir.path().join(name));
        std::fs::write(&raw, b"raw").unwrap();
        std::fs::write(&export, b"export").unwrap();
        let entry = [(export.clone(), raw.clone(), DerivativeKind::Export)];
        let newer = r#"{"/old.jpg":{"source":"/old.ARW","kind":"export"},"/new.jpg":{"source":"/new.ARW","kind":"collage"}}"#;
        std::fs::write(&store, newer).unwrap();
        record_into(&store, &entry).unwrap();
        let saved = read_store(&store).unwrap();
        assert_eq!(saved.len(), 2);
        assert!(saved.contains_key("/old.jpg"));
        let notices = crate::library::rapidroom_own_files::take_notices_in(dir.path());
        let copy = notices[0].copy.as_ref().unwrap();
        assert_eq!(std::fs::read_to_string(copy).unwrap(), newer);

        std::fs::remove_file(&store).unwrap();
        std::fs::create_dir(&store).unwrap();
        assert!(record_into(&store, &entry).is_err());
        assert!(store.is_dir());
    }
}
