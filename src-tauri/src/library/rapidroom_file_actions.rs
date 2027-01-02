//! Keeps two file actions (rename, move, delete, copy, import, folder actions) out of the same
//! folder at the same time. They run on worker threads, so the window no longer keeps them apart.
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError, TryLockError};
use std::time::{Duration, Instant};

/// How long an action waits for the one before it. One that hangs on a share must not hold back
/// the others for good.
const WAIT: Duration = Duration::from_secs(30);
const TOO_LONG: &str = "Another file action is taking too long";
const RENAMED: &str = "Photos in this folder were just renamed. Check the selection and try again";

static ACTIONS: Mutex<Queue> = Mutex::new(Queue {
    next: 0,
    entries: Vec::new(),
});
static FINISHED: Condvar = Condvar::new();

/// Running and waiting actions, oldest first. An action runs once no older one shares a folder
/// with it, so a long import cannot keep a rename waiting past the photo it is copying.
struct Queue {
    next: u64,
    entries: Vec<Entry>,
}

struct Entry {
    id: u64,
    areas: HashSet<Area>,
    /// Gives photos other names, so names chosen before it can mean other photos after it.
    renames: bool,
    /// The folders that it takes photos from and to.
    moving: HashSet<PathBuf>,
    /// Only writes beside a photo. Those don't wait for each other.
    writes: bool,
}

impl Entry {
    fn overlaps(&self, other: &Self) -> bool {
        if self.writes && other.writes {
            return false;
        }
        let mut areas = self.areas.iter();
        areas.any(|area| other.areas.iter().any(|other| area.overlaps(other)))
    }
}

impl Queue {
    /// The older actions that share a folder with `id`.
    fn before(&self, id: u64) -> impl Iterator<Item = &Entry> {
        let entry = self.entries.iter().find(|entry| entry.id == id);
        let older = self.entries.iter().take_while(move |entry| entry.id != id);
        older.filter(move |older| entry.is_some_and(|entry| entry.overlaps(older)))
    }
}

#[derive(PartialEq, Eq, Hash)]
enum Area {
    /// The files directly in a folder.
    Files(PathBuf),
    /// A folder with everything below it.
    Tree(PathBuf),
}

impl Area {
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

/// The folders of `targets`, each once: a batch can have thousands of photos in one folder.
fn areas_of<P: AsRef<Path>>(targets: &[P]) -> HashSet<Area> {
    let mut folders: HashMap<PathBuf, PathBuf> = HashMap::new();
    let mut areas = HashSet::new();
    for target in targets {
        let target = target.as_ref().to_string_lossy();
        let path = crate::library::sidecars::parse_virtual_path(&target).0;
        let found = path.metadata();
        if found.as_ref().is_ok_and(|found| found.is_dir()) {
            areas.insert(Area::Tree(real_path(&path)));
            continue;
        }
        let parent = path.parent().unwrap_or(&path);
        let folder = folders
            .entry(parent.to_path_buf())
            .or_insert_with(|| real_path(parent));
        // Can become a folder, like the target of a folder copy.
        if found.is_err()
            && let Some(name) = path.file_name()
        {
            areas.insert(Area::Tree(folder.join(name)));
        }
        areas.insert(Area::Files(folder.clone()));
    }
    areas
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

impl FileAction {
    /// For an action that gives these photos other names or folders, see `moving_folders`.
    pub fn moving<P: AsRef<Path>>(self, photos: &[P]) -> Self {
        let folder_of = |photo: &P| {
            let photo = photo.as_ref().to_string_lossy();
            let path = crate::library::sidecars::parse_virtual_path(&photo).0;
            path.parent().map(Path::to_path_buf)
        };
        let folders: Vec<PathBuf> = photos.iter().filter_map(folder_of).collect();
        let mut queue = queue();
        let mut entries = queue.entries.iter_mut();
        if let Some(entry) = entries.find(|entry| entry.id == self.0) {
            entry.moving.extend(folders);
        }
        drop(queue);
        self
    }
}

/// Where photos are being renamed or moved right now. The index can miss them, or not know their values.
pub fn moving_folders() -> HashSet<PathBuf> {
    let queue = queue();
    let moving = queue.entries.iter().flat_map(|entry| &entry.moving);
    moving.cloned().collect()
}

impl Drop for FileAction {
    fn drop(&mut self) {
        queue().entries.retain(|entry| entry.id != self.0);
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
    begin_settled(targets, false).map(|(action, _)| action)
}

/// `begin` for an action that gives photos other names.
pub fn begin_rename<P: AsRef<Path>>(targets: &[P]) -> Result<FileAction, String> {
    begin_settled(targets, true).map(|(action, _)| action.moving(targets))
}

/// `begin` for an action that takes photos away. Refuses if it had to wait for a rename: the names
/// it was given can belong to other photos now.
pub fn begin_removal<P: AsRef<Path>>(targets: &[P]) -> Result<FileAction, String> {
    unless_renamed(begin_settled(targets, false)?)
}

/// `begin_removal` for photos that go to `destination`. They are never folders, so the disk is not
/// asked about each of them.
pub fn begin_photo_move(photos: &[String], destination: &Path) -> Result<FileAction, String> {
    let folders: HashSet<&Path> = photos
        .iter()
        .filter_map(|photo| Path::new(photo).parent())
        .chain([destination])
        .collect();
    let files_in = |folder| Area::Files(real_path(folder));
    let areas = || folders.into_iter().map(files_in).collect();
    let action = unless_renamed(begin_areas(areas, photos, false)?)?;
    Ok(action.moving(photos).moving(&[destination.join("photo")]))
}

fn unless_renamed((action, renamed): (FileAction, bool)) -> Result<FileAction, String> {
    if renamed {
        return Err(RENAMED.into());
    }
    Ok(action)
}

fn begin_settled<P: AsRef<Path>>(
    targets: &[P],
    renames: bool,
) -> Result<(FileAction, bool), String> {
    begin_areas(|| areas_of(targets), targets, renames)
}

fn begin_areas<P: AsRef<Path>>(
    areas: impl FnOnce() -> HashSet<Area>,
    targets: &[P],
    renames: bool,
) -> Result<(FileAction, bool), String> {
    let start = || {
        let action = wait_for(Some(WAIT), areas(), renames)?;
        crate::video::project_files::settle_writes(targets)?;
        Ok(action)
    };
    // Commands run on the async workers; those that wait here must not use them all up.
    tokio::task::block_in_place(start)
}

/// One photo of a copy or import. It waits as long as needed: a refused photo would be missing
/// from the batch.
pub fn begin_photo(source: &Path, destination: &Path) -> Result<FileAction, String> {
    begin_within(None, &[source, destination], false).map(|(action, _)| action)
}

/// For a job that needs the names of the photos in these folders: no rename or move changes them until
/// this is dropped.
pub fn begin_in(folders: &HashSet<PathBuf>) -> Result<FileAction, String> {
    let areas = folders.iter().map(|folder| Area::Files(real_path(folder)));
    wait_for(Some(WAIT), areas.collect(), false).map(|(action, _)| action)
}

/// For a job with many workers that writes the edit file of `photo`: no other file action comes in
/// between, but the other writes go on.
pub fn begin_write(photo: &Path) -> FileAction {
    let folder = photo.parent().unwrap_or(photo);
    let areas = HashSet::from([Area::Files(real_path(folder))]);
    wait_in_line(None, areas, false, true).0
}

/// The action, and whether a rename came before it.
fn begin_within<P: AsRef<Path>>(
    timeout: Option<Duration>,
    targets: &[P],
    renames: bool,
) -> Result<(FileAction, bool), String> {
    // Asks the disk, so before the queue is locked.
    wait_for(timeout, areas_of(targets), renames)
}

fn wait_for(
    timeout: Option<Duration>,
    areas: HashSet<Area>,
    renames: bool,
) -> Result<(FileAction, bool), String> {
    let (action, renamed, timed_out) = wait_in_line(timeout, areas, renames, false);
    if timed_out {
        return Err(TOO_LONG.into());
    }
    Ok((action, renamed))
}

/// The action, whether a rename came before it, and whether that took too long.
fn wait_in_line(
    timeout: Option<Duration>,
    areas: HashSet<Area>,
    renames: bool,
    writes: bool,
) -> (FileAction, bool, bool) {
    let mut queue = queue();
    let id = queue.next;
    queue.next += 1;
    queue.entries.push(Entry {
        id,
        areas,
        renames,
        moving: HashSet::new(),
        writes,
    });
    let renamed = queue.before(id).any(|older| older.renames);
    let blocked = |queue: &mut Queue| queue.before(id).next().is_some();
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
    (FileAction(id), renamed, timed_out)
}

/// The rename journal belongs to one rename or undo at a time.
pub fn lock_rename(lock: &Mutex<()>) -> Result<MutexGuard<'_, ()>, String> {
    tokio::task::block_in_place(|| lock_within(lock, WAIT)).ok_or_else(|| TOO_LONG.into())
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
