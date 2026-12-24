//! Keeps two file actions (rename, move, delete, copy, import, folder actions) out of the same
//! folder at the same time. They run on worker threads, so the window no longer keeps them apart.
use std::path::{Path, PathBuf};
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError, TryLockError};
use std::time::{Duration, Instant};

/// How long an action waits for the one before it. One that hangs on a share must not hold back
/// the others for good.
const WAIT: Duration = Duration::from_secs(30);
const TOO_LONG: &str = "Another file action is taking too long";

static ACTIONS: Mutex<Queue> = Mutex::new(Queue {
    next: 0,
    entries: Vec::new(),
});
static FINISHED: Condvar = Condvar::new();

/// Running and waiting actions, oldest first. An action runs once no older one shares a folder
/// with it, so a long import cannot keep a rename waiting past the photo it is copying.
struct Queue {
    next: u64,
    entries: Vec<(u64, Vec<Area>)>,
}

impl Queue {
    fn must_wait(&self, id: u64) -> bool {
        let Some(at) = self.entries.iter().position(|(entry, _)| *entry == id) else {
            return false;
        };
        let (older, rest) = self.entries.split_at(at);
        older
            .iter()
            .flat_map(|(_, areas)| areas)
            .any(|older| rest[0].1.iter().any(|area| area.overlaps(older)))
    }
}

enum Area {
    /// The files directly in a folder.
    Files(PathBuf),
    /// A folder with everything below it.
    Tree(PathBuf),
}

impl Area {
    fn of(target: &Path) -> Self {
        let path = crate::library::sidecars::parse_virtual_path(&target.to_string_lossy()).0;
        if path.is_dir() {
            Self::Tree(real_path(&path))
        } else {
            Self::Files(real_path(path.parent().unwrap_or(&path)))
        }
    }

    fn overlaps(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Files(a), Self::Files(b)) => a == b,
            (Self::Files(files), Self::Tree(tree)) | (Self::Tree(tree), Self::Files(files)) => {
                files.starts_with(tree)
            }
            (Self::Tree(a), Self::Tree(b)) => a.starts_with(b) || b.starts_with(a),
        }
    }
}

/// The same folder can be reached through a link. The last parts may not exist yet.
fn real_path(path: &Path) -> PathBuf {
    path.ancestors()
        .find_map(|known| {
            let real = known.canonicalize().ok()?;
            Some(real.join(path.strip_prefix(known).ok()?))
        })
        .unwrap_or_else(|| path.to_path_buf())
}

/// A running file action; the next one in the same folder starts when this is dropped.
#[must_use]
#[derive(Debug)]
pub struct FileAction(u64);

impl Drop for FileAction {
    fn drop(&mut self) {
        queue().entries.retain(|(id, _)| *id != self.0);
        FINISHED.notify_all();
    }
}

fn queue() -> MutexGuard<'static, Queue> {
    ACTIONS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Starts an action on `targets` (photos, with everything next to them, or whole folders): waits
/// for the actions already there, then for the ratings and `.xmp` files still being saved.
///
/// Can wait for a long time, so commands that call this must not run on the window's thread.
pub fn begin<P: AsRef<Path>>(targets: &[P]) -> Result<FileAction, String> {
    let action = begin_within(Some(WAIT), targets)?;
    crate::video::project_files::settle_writes(targets)?;
    Ok(action)
}

/// One photo of a copy or import. It waits as long as needed: a refused photo would be missing
/// from the batch.
pub fn begin_photo(source: &Path, destination: &Path) -> Result<FileAction, String> {
    begin_within(None, &[source, destination])
}

fn begin_within<P: AsRef<Path>>(
    timeout: Option<Duration>,
    targets: &[P],
) -> Result<FileAction, String> {
    // Asks the disk, so before the queue is locked.
    let areas = targets.iter().map(|target| Area::of(target.as_ref()));
    let areas = areas.collect();
    let mut queue = queue();
    let id = queue.next;
    queue.next += 1;
    queue.entries.push((id, areas));
    let blocked = |queue: &mut Queue| queue.must_wait(id);
    let (queue, timed_out) = match timeout {
        Some(timeout) => {
            let (queue, waited) = FINISHED
                .wait_timeout_while(queue, timeout, blocked)
                .unwrap_or_else(PoisonError::into_inner);
            (queue, waited.timed_out())
        }
        None => {
            let queue = FINISHED.wait_while(queue, blocked);
            (queue.unwrap_or_else(PoisonError::into_inner), false)
        }
    };
    // Dropping the action locks the queue again.
    drop(queue);
    let action = FileAction(id);
    if timed_out {
        return Err(TOO_LONG.into());
    }
    Ok(action)
}

/// The rename journal belongs to one rename or undo at a time.
pub fn lock_rename(lock: &Mutex<()>) -> Result<MutexGuard<'_, ()>, String> {
    lock_within(lock, WAIT).ok_or_else(|| TOO_LONG.into())
}

/// `None` after `timeout`. A holder that crashed is over, although it left the lock poisoned.
pub(crate) fn lock_within(lock: &Mutex<()>, timeout: Duration) -> Option<MutexGuard<'_, ()>> {
    let end = Instant::now() + timeout;
    loop {
        match lock.try_lock() {
            Ok(guard) => return Some(guard),
            Err(TryLockError::Poisoned(crashed)) => return Some(crashed.into_inner()),
            Err(TryLockError::WouldBlock) if Instant::now() >= end => return None,
            Err(TryLockError::WouldBlock) => std::thread::sleep(Duration::from_millis(10)),
        }
    }
}

#[cfg(test)]
#[path = "rapidroom_file_actions_tests.rs"]
mod tests;
