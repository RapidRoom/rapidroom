use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

const QUIET_MS: u64 = 5000;

static ACTIVE_AT: AtomicU64 = AtomicU64::new(0);

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_millis() as u64)
}

pub fn is_idle() -> bool {
    now_ms().saturating_sub(ACTIVE_AT.load(Ordering::Relaxed)) >= QUIET_MS
        && !crate::video::is_busy()
}

#[tauri::command]
pub fn note_user_activity() {
    ACTIVE_AT.store(now_ms(), Ordering::Relaxed);
}

type Pool = OnceLock<Option<rayon::ThreadPool>>;

pub fn run<R: Send>(work: impl FnOnce() -> R + Send) -> R {
    static POOL: Pool = OnceLock::new();
    run_in(&POOL, "library-background", 2, work)
}

/// Lists a folder nobody waits for. This mostly waits for the drive, so it gets a thread per core,
/// but not the ones that list the folder the user opens.
pub fn list<R: Send>(work: impl FnOnce() -> R + Send) -> R {
    static POOL: Pool = OnceLock::new();
    run_in(&POOL, "library-list", 1, work)
}

fn run_in<R: Send>(
    pool: &'static Pool,
    name: &'static str,
    cores_per_thread: usize,
    work: impl FnOnce() -> R + Send,
) -> R {
    let pool = pool.get_or_init(|| {
        let threads = std::thread::available_parallelism()
            .map_or(2, |count| (count.get() / cores_per_thread).max(1));
        rayon::ThreadPoolBuilder::new()
            .num_threads(threads)
            .stack_size(8 * 1024 * 1024)
            .thread_name(move |index| format!("{name}-{index}"))
            .start_handler(|_| crate::decode::image_preload::set_current_thread_background(true))
            .build()
            .ok()
    });
    match pool {
        Some(pool) => pool.install(work),
        None => work(),
    }
}
