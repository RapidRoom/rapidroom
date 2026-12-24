//! #927: opening a photo while paste, reset, lens correction or undo writes many others. Those
//! commands ran in the shared rayon pool, which takes work from outside only once it has none of its
//! own left, so the decode of the opened photo got its turn after the last write.

use crate::app::settings::AppSettings;
use crate::library::thumbnails::stream_thumbnail_regeneration;
use rayon::prelude::*;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Mutex, OnceLock, PoisonError};
use tauri::AppHandle;
use tauri::async_runtime::{JoinHandle, spawn_blocking};
use tauri::ipc::Channel;

/// The photo that is being opened. A batch that has it writes it before the others.
static OPENED: Mutex<Option<String>> = Mutex::new(None);

#[tauri::command]
pub(crate) fn write_photo_first(path: String) {
    *OPENED.lock().unwrap_or_else(PoisonError::into_inner) = Some(path);
}

fn in_write_pool<R: Send>(work: impl FnOnce() -> R + Send) -> R {
    static POOL: OnceLock<Option<rayon::ThreadPool>> = OnceLock::new();
    let pool = POOL.get_or_init(|| {
        rayon::ThreadPoolBuilder::new()
            .num_threads(rayon::current_num_threads())
            .stack_size(8 * 1024 * 1024)
            .build()
            .ok()
    });
    match pool {
        Some(pool) => pool.install(work),
        None => work(),
    }
}

/// Runs a command that writes many photos on the threads that all such commands share.
pub(crate) fn spawn_write_batch<R: Send + 'static>(
    work: impl FnOnce() -> R + Send + 'static,
) -> JoinHandle<R> {
    spawn_blocking(move || in_write_pool(work))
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

pub(crate) struct WriteBatch<'a> {
    paths: &'a [String],
    written: Option<Channel<String>>,
}

pub(crate) fn write_batch(paths: &[String]) -> WriteBatch<'_> {
    WriteBatch {
        paths,
        written: None,
    }
}

impl WriteBatch<'_> {
    /// `written` gets each photo once its write has ended, also a failed one.
    pub fn report_to(self, written: Option<Channel<String>>) -> Self {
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
                        let _ = written.send(self.paths[index].clone());
                    }
                }
            });
    }
}

#[cfg(test)]
#[path = "rapidroom_write_batch_tests.rs"]
mod tests;
