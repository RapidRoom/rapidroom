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

fn recorded(source_id: &str) -> std::io::Result<BTreeSet<i64>> {
    record_path(source_id).map_or_else(
        || Ok(BTreeSet::new()),
        |path| crate::library::rapidroom_own_files::read(&path),
    )
}

/// The ones that this import made, and the ones from "Import from Another App".
pub(super) fn known(source_id: &str) -> BTreeSet<i64> {
    let mut copies = recorded(source_id).unwrap_or_default();
    copies.extend(imported_copies(source_id));
    copies
}

pub(super) fn note(source_id: &str, copies: impl IntoIterator<Item = i64>) {
    let before = match recorded(source_id) {
        Ok(copies) => copies,
        Err(e) => {
            log::warn!("The imported virtual copies were not noted: {e}");
            return;
        }
    };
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

// #1433
#[cfg(test)]
#[test]
fn imported_copies_that_cannot_be_read_are_not_replaced() {
    let dir = tempfile::tempdir().unwrap();
    crate::catalog::TEST_DATA_DIR.set(Some(dir.path().into()));
    let path = record_path("src").unwrap();
    std::fs::create_dir_all(&path).unwrap();
    note("src", [1]);
    assert!(path.is_dir());
    std::fs::remove_dir(&path).unwrap();
    std::fs::write(&path, "[1, 2").unwrap();
    note("src", [3]);
    assert_eq!(recorded("src").unwrap(), BTreeSet::from([3]));
    crate::catalog::TEST_DATA_DIR.set(None);
    let notices = crate::library::rapidroom_own_files::take_notices_in(dir.path());
    let copy = notices[0].copy.as_ref().unwrap();
    assert_eq!(std::fs::read(copy).unwrap(), b"[1, 2");
}
