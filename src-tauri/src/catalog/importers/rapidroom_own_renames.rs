//! The renames and moves done in RapidRoom since the last import (#1347). An import notes where each
//! photo is. With these applied to its note, a photo that is at another place was renamed outside,
//! and then its `.rrdata` and the albums did not go along.

use super::*;
use std::io::Write;

const FILE: &str = "renames.jsonl";
static FILE_LOCK: Mutex<()> = Mutex::new(());

#[derive(Serialize, Deserialize)]
struct Renames {
    /// Nanoseconds.
    at: i64,
    moved: Vec<(PathBuf, PathBuf)>,
}

pub(super) fn now() -> i64 {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    now.map_or(0, |now| now.as_nanos() as i64)
}

fn folder() -> Option<PathBuf> {
    crate::catalog::data_dir().map(|dir| dir.join(BASES_DIR))
}

/// Without an earlier import there is no folder and nothing to note.
pub(crate) fn note(moved: &[(PathBuf, PathBuf)]) {
    let Some(folder) = folder().filter(|folder| folder.is_dir()) else {
        return;
    };
    let _file = FILE_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let renames = Renames {
        at: now(),
        moved: moved.to_vec(),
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
    let renames: Vec<(i64, HashMap<PathBuf, PathBuf>)> = renames
        .filter(|renames| renames.at > base.named_at)
        .map(|renames| (renames.at, renames.moved.into_iter().collect()))
        .collect();
    let Some((last, _)) = renames.last() else {
        return;
    };
    base.named_at = *last;
    let follow = |entity: &mut String| {
        let (file, copy) = match entity.rsplit_once("?vc=") {
            Some((file, copy)) => (file, Some(copy)),
            None => (entity.as_str(), None),
        };
        let mut path = PathBuf::from(file);
        for (_, moved) in &renames {
            path = moved_photos::after(moved, path);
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
    let Some(oldest) = std::fs::read_dir(&folder).ok().and_then(|files| {
        files
            .filter_map(|file| std::fs::read(file.ok()?.path()).ok())
            .filter_map(|bytes| serde_json::from_slice::<Base>(&bytes).ok())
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
