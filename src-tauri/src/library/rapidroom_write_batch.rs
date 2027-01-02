//! #927: opening a photo while paste, reset, lens correction or undo writes many others. Those
//! commands ran in the shared rayon pool, which takes work from outside only once it has none of its
//! own left, so the decode of the opened photo got its turn after the last write.

use crate::app::settings::AppSettings;
use crate::library::file_ops::on_network_share;
use crate::library::thumbnails::stream_thumbnail_regeneration;
use rayon::prelude::*;
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};
use tauri::AppHandle;
use tauri::async_runtime::{JoinHandle, spawn_blocking};
use tauri::ipc::Channel;

/// The photo that is being opened. A batch that has it writes it before the others.
static OPENED: Mutex<Option<String>> = Mutex::new(None);

#[tauri::command]
pub(crate) fn write_photo_first(path: String) {
    *OPENED.lock().unwrap_or_else(PoisonError::into_inner) = Some(path);
}

/// Writing a photo is mostly waiting for the drive, and the drive syncs many files in about the time
/// of one (#957). So these are more threads than the processor has cores.
const WRITERS: usize = 32;
/// A share has other users, and more requests at once than it can serve only wait in its queue.
const SHARE_WRITERS: usize = 8;

fn in_write_pool<R: Send>(is_share: bool, work: impl FnOnce() -> R + Send) -> R {
    static POOLS: [OnceLock<Option<rayon::ThreadPool>>; 2] = [OnceLock::new(), OnceLock::new()];
    let pool = POOLS[usize::from(is_share)].get_or_init(|| {
        rayon::ThreadPoolBuilder::new()
            .num_threads(if is_share {
                SHARE_WRITERS
            } else {
                WRITERS.max(rayon::current_num_threads())
            })
            .stack_size(8 * 1024 * 1024)
            .build()
            .ok()
    });
    match pool {
        Some(pool) => pool.install(work),
        None => work(),
    }
}

/// Runs a command that writes many photos on the threads that all such commands share. `paths` are
/// its photos.
pub(crate) fn spawn_write_batch<R: Send + 'static>(
    paths: Vec<String>,
    work: impl FnOnce() -> R + Send + 'static,
) -> JoinHandle<R> {
    spawn_write_batch_after(paths, |_| {}, work)
}

/// `prepare` runs before the batch gets its turn, so that a download does not hold up the others.
pub(crate) fn spawn_write_batch_after<R: Send + 'static>(
    paths: Vec<String>,
    prepare: impl FnOnce(&[String]) + Send + 'static,
    work: impl FnOnce() -> R + Send + 'static,
) -> JoinHandle<R> {
    // One command at a time: a worker waiting for the end of one would otherwise help out in the next.
    static TURN: Mutex<()> = Mutex::new(());
    spawn_blocking(move || {
        // Looks at the folders, so a share that hangs must not hold up the async threads.
        let is_share = paths.iter().any(|path| on_network_share(Path::new(path)));
        crate::integrations::immich::fetch_edits_of(&paths);
        prepare(&paths);
        let _turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
        in_write_pool(is_share, work)
    })
}

/// For the thumbnails of the photos that a batch writes. They start when it has ended and dropped the
/// sender: side by side, they would slow the batch and the opening of a photo down.
pub(crate) fn thumbnails_after_batch(
    app_handle: &AppHandle,
    settings: &AppSettings,
) -> Sender<String> {
    let (sender, written) = channel();
    let thumbnails = stream_thumbnail_regeneration(app_handle, settings);
    spawn_blocking(move || {
        let written: Vec<String> = written.into_iter().collect();
        written
            .into_iter()
            .try_for_each(|path| thumbnails.send(path))
    });
    sender
}

/// A fast drive takes thousands of photos a second: those that nobody waits for share a message.
const REPORT_EVERY: Duration = Duration::from_millis(200);

struct Report {
    channel: Channel<Vec<String>>,
    unsent: Mutex<(Vec<String>, Instant)>,
}

impl Report {
    fn add(&self, path: &str) {
        let mut unsent = self.unsent.lock().unwrap_or_else(PoisonError::into_inner);
        unsent.0.push(path.to_string());
        let is_opened = OPENED
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_deref()
            == Some(path);
        if is_opened || unsent.1.elapsed() >= REPORT_EVERY {
            let written = std::mem::take(&mut unsent.0);
            unsent.1 = Instant::now();
            let _ = self.channel.send(written);
        }
    }
}

pub(crate) struct WriteBatch<'a> {
    paths: &'a [String],
    written: Option<Report>,
}

pub(crate) fn write_batch(paths: &[String]) -> WriteBatch<'_> {
    WriteBatch {
        paths,
        written: None,
    }
}

impl WriteBatch<'_> {
    /// `written` gets the photos whose write has ended, also a failed one: the opened photo at once,
    /// the others together. The end of the command stands for the last ones.
    pub fn report_to(self, written: Option<Channel<Vec<String>>>) -> Self {
        let written = written.map(|channel| Report {
            channel,
            unsent: Mutex::new((Vec::new(), Instant::now())),
        });
        Self { written, ..self }
    }

    pub fn for_each_with<T: Clone + Send>(
        self,
        init: T,
        write: impl Fn(&mut T, &String) + Send + Sync,
    ) {
        let paths = self.paths.iter().enumerate();
        let index_of: HashMap<&str, usize> = paths.map(|(index, path)| (&**path, index)).collect();
        let started: Vec<AtomicBool> = self.paths.iter().map(|_| AtomicBool::new(false)).collect();
        let opened = || {
            let opened = OPENED.lock().unwrap_or_else(PoisonError::into_inner);
            index_of.get(opened.as_deref()?).copied()
        };
        started
            .par_iter()
            .enumerate()
            .for_each_with(init, |init, (index, _)| {
                for index in opened().into_iter().chain([index]) {
                    if started[index].swap(true, Ordering::Relaxed) {
                        continue;
                    }
                    write(init, &self.paths[index]);
                    if let Some(written) = &self.written {
                        written.add(&self.paths[index]);
                    }
                }
            });
    }
}

#[cfg(test)]
#[path = "rapidroom_write_batch_tests.rs"]
mod tests;
