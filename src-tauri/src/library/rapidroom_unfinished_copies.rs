//! Copies that are being written into a folder of the user. Closing the app in the middle of an
//! import removes them; what a crash leaves goes when its folder is opened a day later
//! (`remove_stale_lock_files`).

use std::collections::HashSet;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::mpsc::channel;
use std::time::{Duration, Instant};

/// A network drive that doesn't answer must not keep the app from closing.
const REMOVED_WITHIN: Duration = Duration::from_secs(5);

#[derive(Default)]
struct Copies {
    unfinished: HashSet<PathBuf>,
    closing: bool,
}

impl Copies {
    /// Nothing new is started after this. Gives what has to be removed.
    fn close(&mut self) -> Vec<PathBuf> {
        self.closing = true;
        self.unfinished.drain().collect()
    }
}

/// Each on its own, so that one drive that hangs leaves nothing on the others.
fn remove(
    paths: Vec<PathBuf>,
    limit: Duration,
    remove_file: impl Fn(&Path) -> io::Result<()> + Clone + Send + 'static,
) {
    let (done, finished) = channel();
    let count = paths.len();
    for path in paths {
        let (done, remove_file) = (done.clone(), remove_file.clone());
        std::thread::spawn(move || {
            if let Err(error) = remove_file(&path)
                && error.kind() != io::ErrorKind::NotFound
            {
                log::warn!("Unfinished copy {} stays: {error}", path.display());
            }
            let _ = done.send(());
        });
    }
    let end = Instant::now() + limit;
    for _ in 0..count {
        if finished
            .recv_timeout(end.saturating_duration_since(Instant::now()))
            .is_err()
        {
            log::warn!("A drive doesn't answer: its unfinished copy stays");
            return;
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
    remove(with_copies(Copies::close), REMOVED_WITHIN, |path| {
        std::fs::remove_file(path)
    });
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
        remove(copies.close(), REMOVED_WITHIN, |path| {
            std::fs::remove_file(path)
        });
        assert!(copies.closing);
        assert!(!half.path().exists());
        assert!(photo.exists());

        drop(half_note);
        assert!(!is_unfinished(half.path()));
    }

    #[test]
    fn a_drive_that_hangs_does_not_keep_the_others_or_the_app() {
        let folder = tempfile::tempdir().unwrap();
        let paths: Vec<PathBuf> = ["hangs", "a", "b"]
            .map(|name| folder.path().join(name))
            .into();
        for path in &paths {
            std::fs::write(path, b"half").unwrap();
        }
        let (_answer, never) = channel::<()>();
        let never = std::sync::Arc::new(Mutex::new(never));
        let start = Instant::now();
        remove(paths.clone(), Duration::from_secs(2), move |path| {
            if path.ends_with("hangs") {
                let _ = never.lock().unwrap().recv();
            }
            std::fs::remove_file(path)
        });
        assert!(start.elapsed() < Duration::from_secs(20));
        assert!(!paths[1].exists() && !paths[2].exists());
    }
}
