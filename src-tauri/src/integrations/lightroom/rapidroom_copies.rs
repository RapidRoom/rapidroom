//! The virtual copies that were imported from a catalog. One that is gone since was deleted in
//! RapidRoom, and the import window does not select it by itself.

use crate::catalog::importers::apply::imported_copies;
use crate::library::file_ops::write_file_atomic;
use std::collections::BTreeSet;
use std::path::PathBuf;

fn record_path(source_id: &str) -> Option<PathBuf> {
    let dir = crate::catalog::data_dir()?.join("imports");
    Some(dir.join(format!("{source_id}.copies.json")))
}

fn recorded(source_id: &str) -> BTreeSet<i64> {
    record_path(source_id)
        .and_then(|path| std::fs::read(path).ok())
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

/// The ones that this import made, and the ones from "Import from Another App".
pub(super) fn known(source_id: &str) -> BTreeSet<i64> {
    let mut copies = recorded(source_id);
    copies.extend(imported_copies(source_id));
    copies
}

pub(super) fn note(source_id: &str, copies: impl IntoIterator<Item = i64>) {
    let before = recorded(source_id);
    let mut all = before.clone();
    all.extend(copies);
    let Some(path) = record_path(source_id).filter(|_| all != before) else {
        return;
    };
    let save = || {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        write_file_atomic(&path, &serde_json::to_vec(&all)?)
    };
    if let Err(e) = save() {
        log::warn!("The imported virtual copies were not noted: {e}");
    }
}
