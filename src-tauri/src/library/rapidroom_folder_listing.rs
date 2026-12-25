//! One look at a folder for all photos of a move. On a network drive every question to the disk is
//! a round trip, and listing the folder again for each photo takes longer the more photos it holds.
use super::file_transfer::has_remaining_sidecar_owner_among;
use super::rapidroom_file_ops::find_files_owned_by_photo_in;
use crate::decode::formats::is_video_file;
use std::collections::{BTreeMap, HashSet};
use std::ffi::OsStr;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

/// The files of a folder, by the start of their name: a photo and its sidecars have it in common.
#[derive(Default)]
pub(crate) struct FolderListing {
    files: BTreeMap<String, Vec<PathBuf>>,
    links: HashSet<PathBuf>,
    broken_links: Vec<PathBuf>,
}

fn start_of(path: &Path) -> String {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    // A name can begin with a dot.
    let end = name.char_indices().skip(1).find(|(_, c)| *c == '.');
    name[..end.map_or(name.len(), |(at, _)| at)].to_lowercase()
}

impl FolderListing {
    /// A folder that is gone is empty. One that can't be read is an error: a photo would leave its
    /// sidecars behind.
    pub(crate) fn read(folder: &Path) -> std::io::Result<Self> {
        let mut listing = Self::default();
        let entries = match fs::read_dir(folder) {
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(listing),
            entries => entries?,
        };
        for entry in entries {
            let entry = entry?;
            let (path, kind) = (entry.path(), entry.file_type()?);
            if kind.is_symlink() {
                if !path.exists() {
                    listing.broken_links.push(path);
                    continue;
                }
                listing.links.insert(path.clone());
            }
            if kind.is_file() || (!kind.is_dir() && path.is_file()) {
                listing.files.entry(start_of(&path)).or_default().push(path);
            }
        }
        // Some disks give the files in another order once one is saved again, and a move plan is
        // compared with an earlier one.
        listing.files.values_mut().for_each(|files| files.sort());
        Ok(listing)
    }

    fn near(&self, path: &Path) -> &[PathBuf] {
        self.files.get(&start_of(path)).map_or(&[], Vec::as_slice)
    }

    pub(crate) fn has_file(&self, path: &Path) -> bool {
        self.near(path).iter().any(|file| file == path)
    }

    /// Not a link, so moving it moves what it holds.
    pub(crate) fn has_regular_file(&self, path: &Path) -> bool {
        self.has_file(path) && !self.links.contains(path)
    }

    pub(crate) fn files_with_stem_of(&self, photo: &Path) -> impl Iterator<Item = &PathBuf> {
        let stem = photo.file_stem().map(OsStr::to_os_string);
        let files = self.near(photo).iter();
        files.filter(move |file| file.file_stem() == stem.as_deref())
    }

    /// `find_files_owned_by_photo` without another look at the folder.
    pub(crate) fn owned_by(&self, photo: &Path) -> Result<Vec<PathBuf>, String> {
        if is_video_file(photo) {
            // A camera gives the files of a video other names: GX010001.MP4 has GL010001.LRV.
            let files: Vec<PathBuf> = self.files.values().flatten().cloned().collect();
            return find_files_owned_by_photo_in(photo, &files);
        }
        find_files_owned_by_photo_in(photo, self.near(photo))
    }

    /// `has_remaining_sidecar_owner` without another look at the folder.
    pub(crate) fn has_remaining_owner(&self, sidecar: &Path, moved: &HashSet<PathBuf>) -> bool {
        let files = self.near(sidecar).iter().chain(&self.broken_links);
        has_remaining_sidecar_owner_among(sidecar, moved, files.cloned().map(Some))
    }
}

/// From this many photos on, listing the target folder is cheaper than asking for each name.
const MANY: usize = 5;

/// Tells which names in a target folder are certainly free, without asking the disk for each. The
/// move itself never replaces a file, whatever this says.
pub(crate) struct TakenNames(Option<HashSet<String>>);

impl TakenNames {
    pub(crate) fn read(folder: &Path, photos: usize) -> Self {
        let is_gone = |error: &std::io::Error| error.kind() == ErrorKind::NotFound;
        if photos < MANY {
            let is_new = fs::symlink_metadata(folder).is_err_and(|error| is_gone(&error));
            return Self(is_new.then(HashSet::new));
        }
        let names = fs::read_dir(folder).and_then(|entries| {
            entries
                .map(|entry| Ok(entry?.file_name().to_string_lossy().to_lowercase()))
                .collect()
        });
        match names {
            Err(error) if is_gone(&error) => Self(Some(HashSet::new())),
            names => Self(names.ok()),
        }
    }

    /// Disks differ in which accented names they take for the same one, so those are always asked.
    pub(crate) fn is_free(&self, name: &OsStr) -> bool {
        let name = name.to_string_lossy();
        name.is_ascii()
            && self
                .0
                .as_ref()
                .is_some_and(|taken| !taken.contains(&name.to_lowercase()))
    }
}
