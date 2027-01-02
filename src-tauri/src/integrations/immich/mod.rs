mod client;
pub mod commands;
mod config;
mod files;
mod media;
mod rapidroom_capture_date;
pub mod rapidroom_exports;
pub(crate) mod registry;
mod resolve;
mod secrets;
mod sync;
mod thumbnails;
mod trash;
mod uploads;

use futures::StreamExt;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, RwLock};
use tauri::AppHandle;

use client::ImmichClient;

pub use config::ImmichSettings;
pub use files::{ensure_local, ensure_media, make_folder, project_originals_size};
pub use rapidroom_exports::exports_size;
pub use thumbnails::placeholder_thumbnail;
pub use trash::trash_remote;
pub use uploads::{VideoUpload, add_to_album, finish_export, on_exported};

const MIN_VERSION: (u32, u32, u32) = (2, 5, 0);

struct Session {
    settings: ImmichSettings,
    client: Arc<ImmichClient>,
    server: String,
    cache_dir: PathBuf,
}

static SESSION: LazyLock<RwLock<Option<Arc<Session>>>> = LazyLock::new(|| RwLock::new(None));
static SESSION_GENERATION: AtomicU64 = AtomicU64::new(0);

fn cache_session(session: Arc<Session>, generation: u64) -> Option<Arc<Session>> {
    let mut cached = SESSION.write().unwrap();
    if generation != SESSION_GENERATION.load(Ordering::Acquire) {
        return None;
    }
    if let Some(current) = cached.as_ref() {
        return Some(current.clone());
    }
    *cached = Some(session.clone());
    Some(session)
}

fn session(app_handle: &AppHandle) -> Result<Arc<Session>, String> {
    loop {
        if let Some(session) = SESSION.read().unwrap().as_ref() {
            return Ok(session.clone());
        }
        let generation = SESSION_GENERATION.load(Ordering::Acquire);
        let settings = config::load(app_handle);
        let api_key = if settings.server_url.trim().is_empty() {
            String::new()
        } else {
            config::load_api_key(app_handle).api_key
        };
        if api_key.is_empty() {
            return Err(
                "Immich is not set up yet. Add the server in Settings → Immich.".to_string(),
            );
        }
        let client = Arc::new(ImmichClient::new(&settings.server_url, &api_key)?);
        let server = server_id(&settings);
        let cache_dir = config::default_cache_dir(app_handle)?.join(&server);
        let session = Arc::new(Session {
            settings,
            client,
            server,
            cache_dir,
        });
        let Some(session) = cache_session(session, generation) else {
            continue;
        };
        files::prune_cache_later(app_handle, &session);
        sync::start(app_handle);
        return Ok(session);
    }
}

pub async fn fetch_edits(app_handle: &AppHandle, path: &Path) {
    let Some(entry) = registry::get(path) else {
        return;
    };
    if sync::status().offline {
        return;
    }
    let Ok(session) = session(app_handle) else {
        return;
    };
    if let Err(e) = sync::pull(app_handle, &session.client, &entry.asset_id, path).await {
        log::warn!(
            "Could not fetch the edits of {} from Immich: {e}",
            path.display()
        );
        // A server that answers and refuses is not offline (#1412).
        if !session.client.is_there().await {
            sync::mark_offline(app_handle);
        }
        return;
    }
    ASKED.lock().unwrap().insert(path.to_path_buf());
}

/// Photos whose edits were asked for since the session began.
static ASKED: LazyLock<Mutex<HashSet<PathBuf>>> = LazyLock::new(Default::default);

/// Another computer may have changed these photos since: the list was loaded again (#1414).
fn ask_again<'a>(listed: impl Iterator<Item = &'a Path>) {
    let mut asked = ASKED.lock().unwrap();
    for source in listed {
        asked.remove(source);
    }
}

/// Questions to the server at the same time.
const AT_ONCE: usize = 8;

fn not_asked_yet(paths: &[String]) -> Vec<PathBuf> {
    let asked = ASKED.lock().unwrap();
    let sources: HashSet<PathBuf> = paths
        .iter()
        .map(|path| crate::library::sidecars::parse_virtual_path(path).0)
        .filter(|source| is_remote(source) && !asked.contains(source))
        .collect();
    sources.into_iter().collect()
}

/// The edits that photos have on the server, before a paste, a Style or a reset changes photos that
/// were never opened (#1348): written without them, they would come back as a virtual copy.
/// Not for an async thread. Stars, flags, labels and keywords are added to them later (#1302).
pub fn fetch_edits_of(paths: &[String]) {
    let sources = not_asked_yet(paths);
    let Some(app_handle) = crate::catalog::app().filter(|_| !sources.is_empty()) else {
        return;
    };
    tauri::async_runtime::block_on(futures::stream::iter(sources).for_each_concurrent(
        AT_ONCE,
        |source| async move {
            fetch_edits(app_handle, &source).await;
        },
    ));
}

/// Whether the values shown for a photo are those on the server: an Undo writes them back. Not for a
/// photo that is not downloaded, when the server did not answer (#1348).
fn is_known(source: &Path) -> bool {
    !registry::is_placeholder(source)
        || ASKED.lock().unwrap().contains(source)
        || sync::has_fetched(source)
}

/// The first edit of a photo starts from values that lie in the file, and it is not downloaded.
/// Saved without them, they would be missing for good. `is_reset`: every reset starts there again.
pub fn lacks_first_values(path: &str, is_reset: bool) -> bool {
    let (source, sidecar) = crate::library::sidecars::parse_virtual_path(path);
    registry::is_placeholder(&source)
        && crate::adjustments::develop_defaults::start_in_file(&source)
        && (is_reset
            || crate::metadata::sidecar::load_sidecar(&sidecar)
                .adjustments
                .is_null())
}

pub const NOT_DOWNLOADED: &str = "The photo could not be downloaded from Immich";

/// Downloads the photos that a batch can't edit without. One that fails is refused by the batch.
/// Not for an async thread.
pub fn download_for_first_edit(paths: &[String], is_reset: bool) {
    let sources: HashSet<PathBuf> = paths
        .iter()
        .filter(|path| lacks_first_values(path, is_reset))
        .map(|path| crate::library::sidecars::parse_virtual_path(path).0)
        .collect();
    let Some(app_handle) = crate::catalog::app().filter(|_| !sources.is_empty()) else {
        return;
    };
    tauri::async_runtime::block_on(futures::stream::iter(sources).for_each_concurrent(
        AT_ONCE,
        |source| async move {
            if let Err(e) = ensure_local(app_handle, &source).await {
                log::warn!("Could not download {}: {e}", source.display());
            }
        },
    ));
}

pub fn start(app_handle: &AppHandle) {
    rapidroom_exports::prune_on_start(app_handle);
    let app_handle = app_handle.clone();
    tauri::async_runtime::spawn(async move {
        let _ = session(&app_handle);
    });
}

fn current_session() -> Option<Arc<Session>> {
    SESSION.read().unwrap().clone()
}

fn reset_session(forget_images: bool) {
    SESSION_GENERATION.fetch_add(1, Ordering::AcqRel);
    *SESSION.write().unwrap() = None;
    ASKED.lock().unwrap().clear();
    sync::forget_not_sent();
    if forget_images {
        registry::clear();
    }
}

pub fn apply_settings(settings: &ImmichSettings) {
    let current = SESSION.read().unwrap().as_ref().map(|s| s.settings.clone());
    match current {
        Some(current) if current != *settings => {
            reset_session(!current.same_library(settings));
        }
        None => reset_session(false),
        _ => {}
    }
}

fn server_id(settings: &ImmichSettings) -> String {
    let server = settings
        .server_url
        .trim()
        .trim_end_matches('/')
        .to_lowercase();
    blake3::hash(server.as_bytes()).to_hex()[..16].to_string()
}

pub fn clear_cache(app_handle: &AppHandle) -> Result<(), String> {
    files::clear_originals(
        &config::default_cache_dir(app_handle)?,
        &files::kept(app_handle),
    )
}

pub fn is_in_cache(app_handle: &AppHandle, path: &Path) -> bool {
    let Ok(root) = config::default_cache_dir(app_handle) else {
        return false;
    };
    path.starts_with(&root)
        || std::fs::canonicalize(path)
            .ok()
            .zip(std::fs::canonicalize(&root).ok())
            .is_some_and(|(path, root)| path.starts_with(root))
}

pub fn is_placeholder(path: &Path) -> bool {
    registry::is_placeholder(path)
}

pub fn is_remote(path: &Path) -> bool {
    registry::get(path).is_some()
}

/// Whether opening this downloaded photo fetches another file.
pub async fn is_replaced(path: &Path) -> bool {
    match registry::get(path) {
        Some(entry) if !sync::status().offline => files::is_replaced(path, &entry.asset_id).await,
        _ => false,
    }
}

#[cfg(test)]
mod rapidroom_test_server;

#[cfg(test)]
#[path = "rapidroom_immich_tests.rs"]
mod tests;

#[cfg(test)]
mod rapidroom_files_tests;
