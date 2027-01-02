//! Reads what the last import of a catalog left (#1433). Without it the next one is a first import:
//! albums and virtual copies that were renamed or deleted here come back. So never do that unasked.

use super::*;
use crate::library::rapidroom_own_files::{self as own_files, Reason};

pub(in crate::catalog::importers) const RECORD_LOST: &str = "The record of the last import of this catalog was damaged, so the import stopped. Import the catalog again by hand to add it as a new one";

/// Also whether it was damaged, and is set aside now.
pub(super) fn read(source_id: &str) -> Result<(Base, bool), String> {
    let Some(path) = base_path(source_id) else {
        return Ok(Default::default());
    };
    let (mut base, is_damaged) = own_files::read_whole(&path, Reason::ImportRecord)
        .map_err(|e| format!("{} could not be read: {e}", path.display()))?;
    rapidroom_own_renames::apply(&mut base);
    Ok((base, is_damaged))
}

/// The next import starts anew: by then the person has seen the message.
pub(super) fn read_to_import(source_id: &str) -> Result<Base, String> {
    match read(source_id)? {
        (_, true) => Err(RECORD_LOST.to_string()),
        (base, false) => Ok(base),
    }
}

pub(in crate::catalog::importers) fn is_record_lost(source_id: &str) -> bool {
    !source_id.is_empty() && base_path(source_id).is_some_and(|path| own_files::is_lost(&path))
}

#[cfg(test)]
#[path = "rapidroom_base_file_tests.rs"]
mod tests;
