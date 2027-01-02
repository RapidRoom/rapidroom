//! HDR merges that run one after the other while the user goes on working (#1228).
//! The steps are those of the merge window: session, preview, save. Only the threads are quieter.
use super::*;
use rayon::ThreadPool;
use serde::Serialize;
use std::cell::Cell;
use std::sync::atomic::AtomicU64;
use std::sync::{LazyLock, MutexGuard, TryLockError};
use std::time::Duration;

static ONE_MERGE: Mutex<()> = Mutex::new(());
/// Every background merge up to this number is to stop.
static STOPPED: AtomicU64 = AtomicU64::new(0);

thread_local! {
    static IS_QUIET: Cell<bool> = const { Cell::new(false) };
}

/// Threads of low priority. At least two: one waits in `load_all` for the work of the others.
static QUIET_THREADS: LazyLock<Option<ThreadPool>> = LazyLock::new(|| {
    rayon::ThreadPoolBuilder::new()
        .num_threads(rayon::current_num_threads().max(2))
        .stack_size(8 * 1024 * 1024)
        .start_handler(|_| {
            IS_QUIET.set(true);
            crate::decode::image_preload::set_current_thread_background(true);
        })
        .build()
        .inspect_err(|error| log::warn!("merge: no quiet threads: {error}"))
        .ok()
});

/// The threads for the parts of a merge, when the merge itself runs on them.
pub(super) fn quiet_threads() -> Option<&'static ThreadPool> {
    IS_QUIET.get().then(|| QUIET_THREADS.as_ref()).flatten()
}

pub(super) fn run_on<T: Send>(threads: Option<&ThreadPool>, work: impl FnOnce() -> T + Send) -> T {
    match threads {
        Some(threads) => threads.install(work),
        None => work(),
    }
}

/// A merge needs about 3 GB, so there is never a second one: the window waits for the background.
pub(super) fn wait_for_turn(context: &MergeContext) -> Result<MutexGuard<'static, ()>, String> {
    let mut is_told = false;
    loop {
        match ONE_MERGE.try_lock() {
            Ok(turn) => return Ok(turn),
            Err(TryLockError::Poisoned(turn)) => return Ok(turn.into_inner()),
            Err(TryLockError::WouldBlock) => context.ensure_active()?,
        }
        if !is_told {
            context.report("Waiting for another merge to finish...");
            is_told = true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[derive(Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct BackgroundMerge {
    path: String,
    unaligned_count: usize,
}

fn merge_and_save(
    paths: &[String],
    settings: &Value,
    context: &MergeContext,
    destination: Option<&Path>,
) -> Result<BackgroundMerge, String> {
    // Before the minute of work, not after it.
    if let Some(directory) = destination.or_else(|| Path::new(&paths[0]).parent()) {
        probe_destination(directory)?;
    }
    let mut session = build_session(MergeKind::Hdr, paths, context)?;
    let unaligned_count = session.preview(settings)?.unaligned_count;
    let slot = Mutex::new(MergeSlot {
        session: Some(session),
        ..MergeSlot::default()
    });
    let save = || render_and_save_merge(&slot, settings, context, destination);
    let path = match save() {
        // The image is there. Saving again writes only its settings.
        Err(error) if error.starts_with(SIDECAR_INCOMPLETE) => save().map_err(|error| {
            let text = error.trim_start_matches(SIDECAR_INCOMPLETE);
            text.split(" Save again").next().unwrap_or(text).to_string()
        }),
        saved => saved,
    }?;
    Ok(BackgroundMerge {
        path,
        unaligned_count,
    })
}

#[tauri::command]
pub async fn merge_hdr_in_background(
    id: u64,
    paths: Vec<String>,
    settings: Value,
    destination_dir: Option<String>,
    app_handle: AppHandle,
    state: tauri::State<'_, AppState>,
) -> Result<BackgroundMerge, String> {
    if paths.len() < 2 {
        return Err("Please select at least two images.".to_string());
    }
    let memory_budget = state.memory_budget.clone();
    tokio::task::spawn_blocking(move || {
        let app_settings = load_settings(app_handle.clone()).unwrap_or_default();
        let progress = |message: String| {
            let _ = app_handle.emit("background-merge-progress", (id, message));
        };
        let cancelled = || STOPPED.load(Ordering::SeqCst) >= id;
        let context = MergeContext {
            app_handle: Some(&app_handle),
            settings: &app_settings,
            memory_budget: &memory_budget,
            progress: &progress,
            cancelled: &cancelled,
        };
        let _turn = wait_for_turn(&context)?;
        let start = std::time::Instant::now();
        let paths = source_paths(&paths);
        let destination = destination_dir.as_deref().map(Path::new);
        let result = run_on(QUIET_THREADS.as_ref(), || {
            merge_and_save(&paths, &settings, &context, destination)
        });
        match &result {
            Ok(merge) => log::info!("Merged {} in {:.2?}", merge.path, start.elapsed()),
            Err(error) => log::warn!("No HDR merge of {}: {error}", paths[0]),
        }
        result
    })
    .await
    .map_err(|e| format!("Merge task failed: {}", e))?
}

#[tauri::command]
pub fn stop_background_merge(id: u64) {
    STOPPED.fetch_max(id, Ordering::SeqCst);
}

#[derive(Serialize, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct BracketFacts {
    /// The name of a merged photo that lies beside these photos already.
    merged: Option<String>,
    /// Whether a merged photo can be saved there.
    is_writable: bool,
}

/// `stem_HDR.dng`, `stem_HDR_1.dng` and Lightroom's `stem-HDR.dng`.
fn is_merge_of(name: &str, stem: &str) -> bool {
    let (name, stem) = (name.to_lowercase(), stem.to_lowercase());
    let Some((name, "dng" | "tif" | "tiff")) = name.rsplit_once('.') else {
        return false;
    };
    let Some(rest) = name.strip_prefix(&stem) else {
        return false;
    };
    let Some(number) = rest.strip_prefix("_hdr").or(rest.strip_prefix("-hdr")) else {
        return false;
    };
    number.is_empty()
        || number
            .strip_prefix(['_', '-'])
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

fn facts(brackets: &[Vec<String>]) -> Vec<BracketFacts> {
    let mut folders: std::collections::HashMap<PathBuf, (Vec<String>, bool)> = Default::default();
    brackets
        .iter()
        .map(|paths| {
            let Some(folder) = paths.first().and_then(|path| Path::new(path).parent()) else {
                return BracketFacts {
                    merged: None,
                    is_writable: false,
                };
            };
            let (names, is_writable) = folders.entry(folder.to_path_buf()).or_insert_with(|| {
                let names = std::fs::read_dir(folder)
                    .map(|entries| {
                        entries
                            .flatten()
                            .map(|entry| entry.file_name().to_string_lossy().into_owned())
                            .collect()
                    })
                    .unwrap_or_default();
                (names, probe_destination(folder).is_ok())
            });
            let stems: Vec<_> = paths
                .iter()
                .filter_map(|path| Path::new(path).file_stem()?.to_str())
                .collect();
            BracketFacts {
                merged: names
                    .iter()
                    .filter(|name| stems.iter().any(|stem| is_merge_of(name, stem)))
                    .min()
                    .cloned(),
                is_writable: *is_writable,
            }
        })
        .collect()
}

#[tauri::command]
pub async fn read_bracket_facts(brackets: Vec<Vec<String>>) -> Result<Vec<BracketFacts>, String> {
    tokio::task::spawn_blocking(move || facts(&brackets))
        .await
        .map_err(|e| format!("Task failed: {}", e))
}

#[cfg(test)]
#[path = "rapidroom_background_tests.rs"]
mod tests;
