//! Where a photo is now (#980). AI jobs, tagging and the denoise queue know a photo by the path it had
//! when they were started, and write to it minutes later.

use crate::library::rapidroom_file_actions::{FileAction, begin_photo, begin_write};
use crate::library::sidecars::parse_virtual_path;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

/// Every rename and move of this session, of photos and of folders.
static MOVES: Mutex<Vec<HashMap<PathBuf, PathBuf>>> = Mutex::new(Vec::new());

fn moves() -> MutexGuard<'static, Vec<HashMap<PathBuf, PathBuf>>> {
    MOVES.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Called while the file action that moved the photos still holds their folders.
pub(crate) fn note(moved: &[(PathBuf, PathBuf)]) {
    if !moved.is_empty() {
        moves().push(moved.iter().cloned().collect());
        crate::catalog::importers::apply::rapidroom_own_renames::note(moved);
    }
}

/// Where a path is after one rename or move, of itself or of a folder around it.
pub(crate) fn after(moved: &HashMap<PathBuf, PathBuf>, path: PathBuf) -> PathBuf {
    let found = path
        .ancestors()
        .find_map(|part| moved.get_key_value(part))
        .map(|(from, to)| match path.strip_prefix(from) {
            Ok(rest) if rest != Path::new("") => to.join(rest),
            _ => to.clone(),
        });
    found.unwrap_or(path)
}

/// The folders that photos came to in this session, where they are now.
pub(crate) fn folders() -> HashSet<PathBuf> {
    let mut folders = HashSet::new();
    for moved in moves().iter() {
        folders = folders.into_iter().map(|path| after(moved, path)).collect();
        let places = moved.values().filter_map(|path| path.parent());
        folders.extend(places.map(Path::to_path_buf));
    }
    folders
}

/// The moment at which a job got its paths.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Since(usize);

pub(crate) fn now() -> Since {
    Since(moves().len())
}

impl Since {
    pub fn path_now(self, path: &str) -> String {
        let (file, copy) = match path.split_once("?vc=") {
            Some((file, copy)) => (file, Some(copy)),
            None => (path, None),
        };
        let mut now = PathBuf::from(file);
        for moved in &moves()[self.0..] {
            now = after(moved, now);
        }
        let now = now.to_string_lossy();
        copy.map_or_else(|| now.to_string(), |copy| format!("{now}?vc={copy}"))
    }

    pub fn paths_now(self, paths: &[String]) -> Vec<String> {
        paths.iter().map(|path| self.path_now(path)).collect()
    }

    /// Runs `write` with the photo's path of now, and keeps renames and moves away from it until then.
    /// `None` when the photo or virtual copy is gone: a write would leave a lone sidecar behind.
    pub fn write<R>(
        self,
        path: &str,
        write: impl FnOnce(&str) -> Result<R, String>,
    ) -> Result<Option<R>, String> {
        loop {
            let now = self.path_now(path);
            let (source, sidecar) = parse_virtual_path(&now);
            let _action = begin_photo(&source, &source)?;
            if self.path_now(path) != now {
                continue;
            }
            let is_there = source.exists() && (!now.contains("?vc=") || sidecar.exists());
            return is_there.then(|| write(&now)).transpose();
        }
    }

    /// The same for a job with many workers: they don't wait for each other.
    pub fn begin_write(self, path: &Path) -> Option<(PathBuf, FileAction)> {
        let path = path.to_string_lossy();
        loop {
            let now = PathBuf::from(self.path_now(&path));
            let action = begin_write(&now);
            if Path::new(&self.path_now(&path)) == now {
                return now.is_file().then_some((now, action));
            }
        }
    }
}

#[cfg(test)]
#[path = "rapidroom_moved_photos_tests.rs"]
mod tests;
