//! One rename at a time, also between two RapidRooms: an export from the command line can start while
//! the window renames photos. Without the lock, the journal of a rename belongs to somebody else (#1300).

use super::rapidroom_file_actions::{TOO_LONG, WAIT, lock_within};
use std::fs::{File, TryLockError};
use std::path::Path;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Manager};

/// A start waits no longer than this for another RapidRoom.
const WAIT_AT_START: Duration = Duration::from_secs(2);

/// Two threads of this process.
static SESSION: Mutex<()> = Mutex::new(());

pub struct RenameLock {
    /// The system lets go of it when the process ends, however it ends. `None` where files can't be
    /// locked, and then only this process is kept out.
    file: Option<File>,
    _session: MutexGuard<'static, ()>,
}

impl Drop for RenameLock {
    fn drop(&mut self) {
        // Closing it is not enough while a program is being started, which has it open for a moment.
        if let Some(file) = &self.file {
            let _ = file.unlock();
        }
    }
}

/// The rename journal belongs to one rename or undo at a time.
pub fn lock(app_handle: &AppHandle) -> Result<RenameLock, String> {
    tokio::task::block_in_place(|| lock_for(app_handle, WAIT)).ok_or_else(|| TOO_LONG.into())
}

/// `None` when another RapidRoom is in the middle of a rename. That one is not to be recovered.
pub fn lock_at_start(app_handle: &AppHandle) -> Option<RenameLock> {
    lock_for(app_handle, WAIT_AT_START)
}

fn lock_for(app_handle: &AppHandle, wait: Duration) -> Option<RenameLock> {
    // Not the folder of the journal, which Windows can keep on a server.
    let folder = app_handle.path().app_local_data_dir();
    lock_in(folder.ok().as_deref(), wait)
}

pub(super) fn lock_in(folder: Option<&Path>, wait: Duration) -> Option<RenameLock> {
    let end = Instant::now() + wait;
    let session = lock_within(&SESSION, wait)?;
    let mut file = folder.and_then(open);
    while let Some(Err(error)) = file.as_ref().map(File::try_lock) {
        match error {
            TryLockError::WouldBlock if Instant::now() >= end => return None,
            TryLockError::WouldBlock => std::thread::sleep(Duration::from_millis(10)),
            TryLockError::Error(error) => {
                log::warn!("Renames of another RapidRoom can't be seen: {error}");
                file = None;
            }
        }
    }
    Some(RenameLock {
        file,
        _session: session,
    })
}

fn open(folder: &Path) -> Option<File> {
    let path = folder.join("rename.lock");
    // The lock of a server can stay after the process, or not answer.
    if super::file_ops::on_network_share(&path) {
        return None;
    }
    let mut options = File::options();
    options.create(true).truncate(false).write(true);
    std::fs::create_dir_all(folder)
        .and_then(|()| options.open(&path))
        .inspect_err(|error| log::warn!("Could not open {}: {error}", path.display()))
        .ok()
}
