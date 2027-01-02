//! The number of a virtual copy, as in `IMG_edited_VC02.jpg` (#1351). It is stored in the copy's
//! `.rrdata`, so that an export gives the copy the same name whatever else is selected, and never
//! the name of another copy.
//!
//! The stored number names the copy it was given to: a `.rrdata` made from another copy's, also by
//! an older version, has no number yet. `highest` is the highest number that was ever given beside
//! the photo. Every copy of the photo has it, so a deleted copy's number isn't given again. That
//! goes for the one of such a `.rrdata` too: its copy may be all that is left.

use crate::library::sidecars::{parse_sidecar_name, parse_virtual_path};
use crate::merge::source::natural_key;
use crate::metadata::sidecar::{
    get_primary_sidecar_path, lock_sidecars, read_stored, read_stored_bytes,
};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

pub(crate) const COPY_NUMBER_KEY: &str = "copyNumber";

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
struct Given {
    id: String,
    number: u32,
    highest: u32,
}

/// The rest of a `.rrdata` can be large and isn't needed.
#[derive(Deserialize)]
struct Fields {
    #[serde(default, rename = "copyNumber")]
    copy_number: Option<Value>,
}

/// Seconds and nanoseconds.
type FileTime = (i64, i64);

struct VirtualCopy {
    id: String,
    sidecar: PathBuf,
    stored: Option<Given>,
    /// The highest number that the file knows of.
    highest: u32,
    /// False for a file that can't be read or isn't there: nothing is written to it.
    is_readable: bool,
    changed: FileTime,
}

/// When the file came to this folder or was last written. A file that was moved here or taken out
/// of the trash keeps its modification time, so that one says less.
#[cfg(unix)]
fn changed(file: &std::fs::Metadata) -> FileTime {
    use std::os::unix::fs::MetadataExt;
    (file.ctime(), file.ctime_nsec())
}

#[cfg(not(unix))]
fn changed(file: &std::fs::Metadata) -> FileTime {
    let newest = file.modified().ok().max(file.created().ok());
    let since = newest.and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok());
    since.map_or((0, 0), |since| {
        (since.as_secs() as i64, i64::from(since.subsec_nanos()))
    })
}

impl VirtualCopy {
    fn read(source: &Path, id: &str) -> Self {
        let sidecar = sidecar_of(source, id);
        let fields = read_stored_bytes(&sidecar)
            .ok()
            .flatten()
            .and_then(|bytes| serde_json::from_slice::<Fields>(&bytes).ok());
        let given = fields
            .as_ref()
            .and_then(|fields| Given::deserialize(fields.copy_number.as_ref()?).ok())
            .filter(|given| (1..=given.highest).contains(&given.number));
        Self {
            id: id.to_string(),
            highest: given.as_ref().map_or(0, |given| given.highest),
            stored: given.filter(|given| given.id == id),
            is_readable: fields.is_some(),
            changed: std::fs::metadata(&sidecar).map_or((i64::MAX, 0), |file| changed(&file)),
            sidecar,
        }
    }
}

fn sidecar_of(source: &Path, id: &str) -> PathBuf {
    parse_virtual_path(&format!("{}?vc={id}", source.to_string_lossy())).1
}

/// What every copy of one photo should have stored. A stored number stays. If two copies have the
/// same one, the later file gets the next number. Copies without one get theirs in the order in
/// which the grid shows them beside the photo, and those in `made`, which are new, after them.
fn give(copies: &[VirtualCopy], made: &[String]) -> HashMap<String, Given> {
    let mut numbered: Vec<_> = copies
        .iter()
        .filter_map(|copy| Some((copy.stored.as_ref()?.number, copy.changed, &copy.id)))
        .collect();
    numbered.sort_unstable();
    let mut numbers = HashMap::new();
    let mut taken = HashSet::new();
    for (number, _, id) in numbered {
        if taken.insert(number) {
            numbers.insert(id, number);
        }
    }

    // A file that can't be read may have any number. It has at least its place in the count.
    let unread = copies.iter().filter(|copy| !copy.is_readable).count() as u32;
    let highest = copies.iter().map(|copy| copy.highest).max();
    let mut highest = highest.unwrap_or(0).max(unread);
    let mut others: Vec<_> = copies
        .iter()
        .filter(|copy| !numbers.contains_key(&copy.id))
        .collect();
    others.sort_by_cached_key(|copy| {
        let place = made.iter().position(|id| *id == copy.id);
        (!copy.is_readable, place, natural_key(&copy.id), &copy.id)
    });
    for copy in others {
        highest = highest.saturating_add(1);
        numbers.insert(&copy.id, highest);
    }
    numbers
        .into_iter()
        .map(|(id, number)| {
            let id = id.clone();
            (
                id.clone(),
                Given {
                    id,
                    number,
                    highest,
                },
            )
        })
        .collect()
}

/// The time of a `.rrdata` says when the photo was edited, and a number is no edit. One millisecond
/// more, so that a program that syncs the folder notices the change.
fn keep_edit_time(sidecar: &Path, edited: SystemTime) {
    let times = std::fs::FileTimes::new().set_modified(edited + Duration::from_millis(1));
    if let Err(error) = std::fs::set_times(sidecar, times) {
        log::warn!("The time of {} was not kept: {error}", sidecar.display());
    }
}

fn store(source: &Path, copy: &VirtualCopy, given: &Given) -> std::io::Result<()> {
    let Some(bytes) = read_stored_bytes(&copy.sidecar)? else {
        return Ok(());
    };
    let mut document: Value = serde_json::from_slice(&bytes)?;
    let fields = document
        .as_object_mut()
        .ok_or_else(|| std::io::Error::other("Sidecar must be a JSON object"))?;
    fields.insert(COPY_NUMBER_KEY.into(), json!(given));
    let bytes = serde_json::to_vec_pretty(&document)?;
    let edited = std::fs::metadata(&copy.sidecar).and_then(|file| file.modified());
    crate::library::file_ops::write_file_atomic_unmerged(&copy.sidecar, &bytes)?;
    if let Ok(edited) = edited {
        keep_edit_time(&copy.sidecar, edited);
    }
    // Otherwise the next listing reads the file again.
    if let Some((metadata, _)) = read_stored(&copy.sidecar)? {
        crate::catalog::index::note_sidecar_written(source, &copy.sidecar, &metadata);
    }
    Ok(())
}

/// The numbers of all copies of one photo. Those without one get it here, all at once and under the
/// lock, so that another export finds the same. Where nothing can be stored, such as on a card, the
/// same copies still get the same numbers each time.
fn numbers_beside(source: &Path, ids: &BTreeSet<String>, made: &[String]) -> HashMap<String, u32> {
    let read = || -> Vec<_> { ids.iter().map(|id| VirtualCopy::read(source, id)).collect() };
    let is_stored = |copies: &[VirtualCopy], given: &HashMap<String, Given>| {
        copies
            .iter()
            .all(|copy| !copy.is_readable || copy.stored.as_ref() == given.get(&copy.id))
    };
    let copies = read();
    let mut given = give(&copies, made);
    if !is_stored(&copies, &given) {
        let mut sidecars: Vec<_> = copies
            .into_iter()
            .filter(|copy| copy.is_readable)
            .map(|copy| copy.sidecar)
            .collect();
        sidecars.push(get_primary_sidecar_path(source));
        let stored = lock_sidecars(&sidecars).and_then(|_guard| {
            let copies = read();
            given = give(&copies, made);
            let stale = copies
                .iter()
                .filter(|copy| copy.is_readable && copy.stored.as_ref() != given.get(&copy.id));
            // One that fails doesn't keep the others from being stored.
            let results: Vec<_> = stale
                .map(|copy| store(source, copy, &given[&copy.id]))
                .collect();
            results.into_iter().collect::<std::io::Result<()>>()
        });
        if let Err(error) = stored {
            log::warn!(
                "The numbers of the virtual copies of {} were not stored: {error}",
                source.display()
            );
        }
    }
    given
        .into_iter()
        .map(|(id, given)| (id, given.number))
        .collect()
}

/// The virtual copies that lie beside the `sources` of one folder.
fn copies_beside<'a>(
    folder: &Path,
    sources: impl Iterator<Item = &'a Path>,
) -> HashMap<String, BTreeSet<String>> {
    let name = |source: &Path| Some(source.file_name()?.to_string_lossy().into_owned());
    let mut copies: HashMap<String, BTreeSet<String>> = sources
        .filter_map(|source| Some((name(source)?, BTreeSet::new())))
        .collect();
    let folder = match folder.as_os_str().is_empty() {
        true => Path::new("."),
        false => folder,
    };
    for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        if let Some((photo, Some(id))) = parse_sidecar_name(&entry.file_name().to_string_lossy())
            && let Some(ids) = copies.get_mut(photo)
        {
            ids.insert(id.to_string());
        }
    }
    copies
}

/// The id and the path of a virtual copy.
type Asked<'a> = (&'a str, &'a String);

/// The number of each virtual copy among `paths`. Photos themselves are left out.
pub(crate) fn copy_numbers(paths: &[String]) -> HashMap<String, usize> {
    let mut folders: HashMap<PathBuf, HashMap<PathBuf, Vec<Asked>>> = HashMap::new();
    for path in paths {
        if let Some((_, id)) = path.rsplit_once("?vc=") {
            let source = parse_virtual_path(path).0;
            let folder = source.parent().unwrap_or(Path::new("")).to_path_buf();
            let photos = folders.entry(folder).or_default();
            photos.entry(source).or_default().push((id, path));
        }
    }
    folders
        .into_par_iter()
        .flat_map(|(folder, photos)| {
            let beside = copies_beside(&folder, photos.keys().map(PathBuf::as_path));
            let photos: Vec<_> = photos
                .into_iter()
                .map(|(source, asked)| {
                    let name = source.file_name().unwrap_or_default().to_string_lossy();
                    let mut ids = beside.get(&*name).cloned().unwrap_or_default();
                    ids.extend(asked.iter().map(|(id, _)| id.to_string()));
                    (source, ids, asked)
                })
                .collect();
            photos
                .into_par_iter()
                .flat_map_iter(|(source, ids, asked)| {
                    let numbers = numbers_beside(&source, &ids, &[]);
                    let number =
                        move |(id, path): Asked| Some((path.clone(), *numbers.get(id)? as usize));
                    asked.into_iter().filter_map(number).collect::<Vec<_>>()
                })
        })
        .collect()
}

/// Gives the copies in `made`, which were just created in this order, the next numbers. The caller
/// holds no sidecar lock.
pub(crate) fn number_new_copies(source: &Path, made: &[String]) {
    let folder = source.parent().unwrap_or(Path::new(""));
    let beside = copies_beside(folder, std::iter::once(source));
    let mut ids: BTreeSet<String> = beside.into_values().flatten().collect();
    ids.extend(made.iter().cloned());
    numbers_beside(source, &ids, made);
}

#[cfg(test)]
#[path = "rapidroom_copy_numbers_tests.rs"]
mod tests;
