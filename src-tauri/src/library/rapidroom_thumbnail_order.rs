//! #1092: on a slow drive the thumbnails of the photos on the screen come before what is read for
//! the rest of the folder, and photos that were scrolled past are left out.
use crate::app::state::{AppState, ThumbnailManager};
use crate::library::file_ops::on_network_share;
use std::collections::HashSet;
use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::{Arc, OnceLock, PoisonError};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager};

/// The lookups mostly wait for the drive, so there are more of them than processor cores.
const LOOKUPS: usize = 16;
/// How long one photo of the rest of the folder waits at most, so that it is read even while
/// thumbnails are made without a break.
const LONGEST_WAIT: Duration = Duration::from_secs(1);
const LOOK_AGAIN: Duration = Duration::from_millis(10);

type Pool = OnceLock<Option<rayon::ThreadPool>>;

fn run_in<T: Send>(
    pool: &'static Pool,
    name: &'static str,
    threads: usize,
    work: impl FnOnce() -> T + Send,
) -> T {
    let pool = pool.get_or_init(|| {
        rayon::ThreadPoolBuilder::new()
            .num_threads(threads)
            .thread_name(move |i| format!("{name}-{i}"))
            .build()
            .ok()
    });
    match pool {
        Some(pool) => pool.install(work),
        None => work(),
    }
}

/// Looks for finished thumbnails. A pool takes new work only when all it has begun is done, so
/// this one is not shared with anything that opens photos.
pub(crate) fn look_up<T: Send>(work: impl FnOnce() -> T + Send) -> T {
    static POOL: Pool = OnceLock::new();
    run_in(&POOL, "thumbnail-lookup", LOOKUPS, work)
}

/// Reads the photos of a folder that nobody is looking at yet.
pub(crate) fn read_rest_of_folder<T: Send>(work: impl FnOnce() -> T + Send) -> T {
    static POOL: Pool = OnceLock::new();
    run_in(
        &POOL,
        "folder-exif",
        rayon::current_num_threads().max(1),
        work,
    )
}

/// Counts a lookup as waiting thumbnails while it runs.
pub(crate) struct LookingUp(Arc<ThumbnailManager>);

impl LookingUp {
    pub(crate) fn start(manager: &Arc<ThumbnailManager>) -> Self {
        manager.lookups.fetch_add(1, Ordering::SeqCst);
        Self(manager.clone())
    }
}

impl Drop for LookingUp {
    fn drop(&mut self) {
        self.0.lookups.fetch_sub(1, Ordering::SeqCst);
    }
}

fn are_waiting(manager: &ThumbnailManager) -> bool {
    manager.lookups.load(Ordering::SeqCst) > 0
        || !manager
            .queue
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_empty()
        || !manager
            .processing_now
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_empty()
}

fn wait_for(manager: &ThumbnailManager, longest: Duration) {
    let start = Instant::now();
    while are_waiting(manager) && start.elapsed() < longest {
        std::thread::sleep(LOOK_AGAIN);
    }
}

/// Lets waiting thumbnails go ahead of `path`, a photo that nobody is looking at. Only on a
/// network share: a local drive is fast enough for both. Not during video work, which holds back
/// most thumbnails until it is done.
pub(crate) fn let_thumbnails_go_first(path: &Path) {
    if on_network_share(path)
        && !crate::video::is_busy()
        && let Some(state) = crate::catalog::app().and_then(|app| app.try_state::<AppState>())
    {
        wait_for(&state.thumbnail_manager, LONGEST_WAIT);
    }
}

/// Moves `first` to the front of the queue in this order, and takes `left` out of it. Gives the
/// photos that were taken out.
fn reorder(manager: &ThumbnailManager, first: &[String], left: &[String]) -> Vec<String> {
    let mut queue = manager.queue.lock().unwrap_or_else(PoisonError::into_inner);
    let left: HashSet<&String> = left.iter().collect();
    let wanted: HashSet<&String> = first.iter().collect();
    let mut dropped = Vec::new();
    let mut found = HashSet::new();
    queue.retain(|path| {
        if wanted.contains(path) {
            found.insert(path.clone());
            return false;
        }
        let is_left = left.contains(path);
        if is_left {
            dropped.push(path.clone());
        }
        !is_left
    });
    // The workers take from the back.
    for path in first.iter().rev() {
        if let Some(path) = found.take(path) {
            queue.push_back(path);
        }
    }
    dropped
}

/// `first` are the photos in view, `left` those that were scrolled past. The answer names the
/// photos that no longer wait, so that one that came back into view meanwhile is asked for again.
#[tauri::command]
pub async fn reorder_thumbnail_queue(
    first: Vec<String>,
    left: Vec<String>,
    app_handle: AppHandle,
) -> Result<Vec<String>, String> {
    let state = app_handle.state::<AppState>();
    let dropped = reorder(&state.thumbnail_manager, &first, &left);
    if dropped.is_empty() {
        return Ok(dropped);
    }
    let (current, total, is_done) = {
        let mut tracker = state
            .thumbnail_progress
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        tracker.total = tracker.total.saturating_sub(dropped.len());
        let is_done = tracker.completed >= tracker.total;
        if is_done {
            tracker.total = 0;
            tracker.completed = 0;
        }
        (tracker.completed, tracker.total, is_done)
    };
    let _ = app_handle.emit(
        "thumbnail-progress",
        serde_json::json!({ "current": current, "total": total }),
    );
    if is_done {
        let _ = app_handle.emit("thumbnail-generation-complete", true);
    }
    Ok(dropped)
}

#[cfg(test)]
#[path = "rapidroom_thumbnail_order_tests.rs"]
mod tests;
