//! Copies that are being written into a folder of the user. Closing the app in the middle of an
//! import removes them; what a crash leaves goes when its folder is opened a day later
//! (`remove_stale_lock_files`).

use std::collections::HashSet;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

#[derive(Default)]
struct Copies {
    unfinished: HashSet<PathBuf>,
    closing: bool,
}

impl Copies {
    /// Nothing new is started after this.
    fn close(&mut self) {
        self.closing = true;
        for path in self.unfinished.drain() {
            if let Err(error) = std::fs::remove_file(&path)
                && error.kind() != io::ErrorKind::NotFound
            {
                log::warn!("Unfinished copy {} stays: {error}", path.display());
            }
        }
    }
}

static COPIES: Mutex<Option<Copies>> = Mutex::new(None);

fn with_copies<T>(run: impl FnOnce(&mut Copies) -> T) -> T {
    let mut copies = COPIES.lock().unwrap_or_else(|error| error.into_inner());
    run(copies.get_or_insert_default())
}

/// Counts as unfinished until it is dropped.
pub(crate) struct Unfinished(PathBuf);

impl Drop for Unfinished {
    fn drop(&mut self) {
        with_copies(|copies| copies.unfinished.remove(&self.0));
    }
}

/// An empty file for a copy, with a name that the clean-up of folders knows.
pub(crate) fn new_copy_in(folder: &Path) -> io::Result<(tempfile::NamedTempFile, Unfinished)> {
    let temp = tempfile::Builder::new()
        .prefix(".rr-")
        .suffix(".tmp")
        .tempfile_in(folder)?;
    let path = temp.path().to_path_buf();
    with_copies(|copies| {
        if copies.closing {
            return Err(io::Error::other("The app is closing"));
        }
        copies.unfinished.insert(path.clone());
        Ok(())
    })?;
    Ok((temp, Unfinished(path)))
}

pub(crate) fn is_unfinished(path: &Path) -> bool {
    with_copies(|copies| copies.unfinished.contains(path))
}

/// For the end of the app: a copy that is still running can't be finished any more.
pub(crate) fn remove_all() {
    with_copies(Copies::close);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closing_removes_a_copy_in_the_making_and_never_a_finished_one() {
        let folder = tempfile::tempdir().unwrap();
        let (mut half, half_note) = new_copy_in(folder.path()).unwrap();
        io::Write::write_all(&mut half, b"half").unwrap();
        let (done, done_note) = new_copy_in(folder.path()).unwrap();
        let photo = folder.path().join("A.ARW");
        done.persist_noclobber(&photo).unwrap();
        assert!(is_unfinished(half.path()));

        // The other tests of this process go on copying.
        let mut copies = Copies {
            unfinished: HashSet::from([half_note.0.clone(), done_note.0.clone()]),
            closing: false,
        };
        copies.close();
        assert!(copies.closing);
        assert!(!half.path().exists());
        assert!(photo.exists());

        drop(half_note);
        assert!(!is_unfinished(half.path()));
    }
}
