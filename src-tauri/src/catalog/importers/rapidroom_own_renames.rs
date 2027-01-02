//! The renames and moves done in RapidRoom since the last import (#1347). An import notes where each
//! photo is. With these applied to its note, a photo that is at another place was renamed outside,
//! and then its `.rrdata` and the albums did not go along.

use super::*;
use std::io::Write;

const FILE: &str = "renames.jsonl";
static FILE_LOCK: Mutex<()> = Mutex::new(());

/// The photo at each place.
type Photos = HashMap<PathBuf, (u64, u64)>;

#[derive(Serialize, Deserialize)]
struct Renames {
    /// Nanoseconds.
    at: i64,
    moved: Vec<(PathBuf, PathBuf)>,
    /// Done by another program, and noted by the import that found it: the photos at the new places.
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    found: Photos,
}

pub(super) fn now() -> i64 {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    now.map_or(0, |now| now.as_nanos() as i64)
}

fn folder() -> Option<PathBuf> {
    crate::catalog::data_dir().map(|dir| dir.join(BASES_DIR))
}

pub(crate) fn note(moved: &[(PathBuf, PathBuf)]) {
    write(moved, HashMap::new());
}

pub(super) fn note_found(moved: &[(PathBuf, PathBuf)]) {
    let stamp = |(_, new): &(PathBuf, PathBuf)| {
        Some((
            new.clone(),
            crate::metadata::rapidroom_edit_of::stamp_of(new)?,
        ))
    };
    write(moved, moved.iter().filter_map(stamp).collect());
}

/// Without an earlier import there is no folder and nothing to note.
fn write(moved: &[(PathBuf, PathBuf)], found: Photos) {
    let Some(folder) = folder().filter(|folder| folder.is_dir()) else {
        return;
    };
    let _file = FILE_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let renames = Renames {
        at: now(),
        moved: moved.to_vec(),
        found,
    };
    let written = serde_json::to_string(&renames)
        .map_err(std::io::Error::other)
        .and_then(|line| {
            let mut options = std::fs::OpenOptions::new();
            let mut file = options.create(true).append(true).open(folder.join(FILE))?;
            file.write_all(format!("{line}\n").as_bytes())
        });
    if let Err(e) = written {
        log::warn!("Could not note a rename for the next import: {e}");
    }
}

fn read(folder: &Path) -> Vec<Renames> {
    let lines = std::fs::read_to_string(folder.join(FILE)).unwrap_or_default();
    lines
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect()
}

/// Brings the note of an import up to date.
pub(super) fn apply(base: &mut Base) {
    let Some(folder) = folder().filter(|_| !base.images.is_empty()) else {
        return;
    };
    let _file = FILE_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let renames = read(&folder).into_iter();
    let renames: Vec<Renames> = renames
        .filter(|renames| renames.at > base.named_at)
        .collect();
    let Some(last) = renames.last() else {
        return;
    };
    base.named_at = last.at;
    let renames: Vec<(Photos, HashMap<PathBuf, PathBuf>)> = renames
        .into_iter()
        .map(|renames| (renames.found, renames.moved.into_iter().collect()))
        .collect();
    let rows = base.images.iter();
    let photos: HashMap<String, (u64, u64)> = rows
        .filter_map(|(key, row)| Some((row.entity.clone(), base.seen.get(key)?.photo)))
        .collect();
    let follow = |entity: &mut String| {
        let (file, copy) = match entity.rsplit_once("?vc=") {
            Some((file, copy)) => (file, Some(copy)),
            None => (entity.as_str(), None),
        };
        let photo = photos.get(file);
        let mut path = PathBuf::from(file);
        for (found, moved) in &renames {
            let new = moved_photos::after(moved, path.clone());
            let is_at = |place: &Path| photo.is_some() && found.get(place) == photo;
            // Found by the import of another catalog, when this one knew the new name already.
            if new == path || !is_at(&path) || is_at(&new) {
                path = new;
            }
        }
        let path = path.to_string_lossy();
        *entity = match copy {
            Some(copy) => virtual_path(&path, copy),
            None => path.into_owned(),
        };
    };
    let images = base.images.par_iter_mut();
    images.for_each(|(_, row)| follow(&mut row.entity));
    let orphans = base.orphans.values_mut();
    orphans.for_each(|row| follow(&mut row.entity));
}

/// Drops what the notes of all imports have already. Each was last written when its import ended.
pub(super) fn prune() {
    let Some(folder) = folder() else {
        return;
    };
    let _file = FILE_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let renames = read(&folder);
    // A note that can't be read now can still need all of them.
    let notes = std::fs::read_dir(&folder).and_then(|files| {
        files
            .map(|file| std::fs::read(file?.path()))
            .collect::<std::io::Result<Vec<_>>>()
    });
    let Some(oldest) = notes.ok().and_then(|notes| {
        notes
            .iter()
            .filter_map(|bytes| serde_json::from_slice::<Base>(bytes).ok())
            .map(|base| base.named_at)
            .min()
    }) else {
        return;
    };
    let count = renames.len();
    let left: Vec<String> = renames
        .iter()
        .filter(|renames| renames.at > oldest)
        .filter_map(|renames| serde_json::to_string(renames).ok())
        .collect();
    if left.len() < count {
        let lines: String = left.iter().map(|line| format!("{line}\n")).collect();
        if let Err(e) = write_file_atomic(&folder.join(FILE), lines.as_bytes()) {
            log::warn!("Could not shorten the list of renames: {e}");
        }
    }
}

#[cfg(test)]
#[path = "rapidroom_own_renames_tests.rs"]
mod tests;
