//! Stars, flags and labels that a photo gets while an XMP import runs. The import was asked for
//! first, so when it comes to that photo later, it must not put the values of the `.xmp` over them.

use crate::library::rapidroom_moved_photos::{Since, now};
use crate::metadata::sidecar::ImageMetadata;
use std::sync::{Mutex, MutexGuard, PoisonError};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Value {
    Rating,
    Flag,
    Label,
}

struct Given {
    imports: usize,
    values: Vec<(Value, Since, Vec<String>)>,
}

static GIVEN: Mutex<Given> = Mutex::new(Given {
    imports: 0,
    values: Vec::new(),
});

fn given() -> MutexGuard<'static, Given> {
    GIVEN.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What is given from here on counts, until this is dropped.
#[must_use]
pub(crate) struct Import(());

pub(crate) fn import_begins() -> Import {
    given().imports += 1;
    Import(())
}

impl Drop for Import {
    fn drop(&mut self) {
        let mut given = given();
        given.imports -= 1;
        if given.imports == 0 {
            given.values.clear();
        }
    }
}

/// Called before the value is written, so that an import can't come in between.
pub(crate) fn note(value: Value, paths: &[String]) {
    let mut given = given();
    if given.imports > 0 {
        given.values.push((value, now(), paths.to_vec()));
    }
}

/// Puts the values back that the user gave meanwhile. `before` is the photo without the import.
pub(crate) fn keep(path: &str, before: &ImageMetadata, imported: &mut ImageMetadata) {
    let is_given = |wanted: Value| {
        given().values.iter().any(|(value, since, paths)| {
            *value == wanted && paths.iter().any(|given| since.path_now(given) == path)
        })
    };
    let is_rated = is_given(Value::Rating);
    if is_rated {
        imported.rating = before.rating;
        imported.rating_is_explicit = before.rating_is_explicit;
    }
    // A reject is a rating in the `.xmp`, and stars take a reject away.
    if is_rated || is_given(Value::Flag) {
        imported.flag = before.flag;
        imported.flag_is_explicit = before.flag_is_explicit;
    }
    if is_given(Value::Label) {
        imported.meta.label.clone_from(&before.meta.label);
    }
}

#[cfg(test)]
#[path = "rapidroom_given_values_tests.rs"]
mod tests;
