use base64::{
    Engine as _,
    engine::general_purpose::{STANDARD as BASE64, STANDARD_NO_PAD as BASE64_NO_PAD},
};
use futures::FutureExt;
use futures::future::{BoxFuture, Shared};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, PoisonError, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tauri::{AppHandle, Emitter, Manager};
use tokio::sync::{Notify, Semaphore};

use super::client::{ImmichClient, is_asset_id};
use super::registry::AssetDetails;
use super::{Session, registry, session};

const LAST_USED: &str = ".last-used";
const PARTIAL: &str = ".part";
const MAX_DOWNLOADS: usize = 3;
const PROGRESS_INTERVAL: Duration = Duration::from_millis(200);
const CANCELLED: &str = "Download cancelled";

type Finished = Shared<BoxFuture<'static, Result<(), String>>>;

#[derive(Clone, Copy, PartialEq)]
enum Lane {
    Open,
    Background,
}

struct Download {
    cancel: Arc<Notify>,
    promote: Arc<Notify>,
    finished: Finished,
}

static DOWNLOADS: LazyLock<Mutex<HashMap<PathBuf, Download>>> = LazyLock::new(Default::default);
static SLOTS: Semaphore = Semaphore::const_new(MAX_DOWNLOADS);
static PINNED: LazyLock<RwLock<HashSet<PathBuf>>> = LazyLock::new(Default::default);

pub async fn ensure_local(app_handle: &AppHandle, path: &Path) -> Result<(), String> {
    if ensure(app_handle, path, Lane::Open).await? {
        super::fetch_edits(app_handle, path).await;
    }
    Ok(())
}

pub async fn ensure_media(app_handle: &AppHandle, path: &Path) -> Result<(), String> {
    if ensure(app_handle, path, Lane::Background).await? {
        let (app_handle, path) = (app_handle.clone(), path.to_path_buf());
        tauri::async_runtime::spawn(async move { super::fetch_edits(&app_handle, &path).await });
    }
    Ok(())
}

async fn ensure(app_handle: &AppHandle, path: &Path, lane: Lane) -> Result<bool, String> {
    let Some(entry) = registry::get(path) else {
        return Ok(false);
    };
    if path.exists() {
        mark_used(path);
        if !super::sync::status().offline && is_replaced(path, &entry.asset_id).await {
            replace(app_handle, &entry.asset_id, path, lane).await;
        }
        return Ok(true);
    }
    let session = session(app_handle)?;
    download(app_handle, &session, &entry.asset_id, path, lane).await?;
    prune_cache_later(app_handle, &session);
    Ok(true)
}

/// Lies beside a downloaded photo: what was downloaded.
const AS_DOWNLOADED: &str = ".as-downloaded";

#[derive(Serialize, Deserialize)]
struct Downloaded {
    /// The date that the file had in Immich, in milliseconds.
    modified: i64,
    sha1: String,
}

impl Downloaded {
    fn of(photo: &Path) -> Option<Self> {
        let note = std::fs::read(photo.with_file_name(AS_DOWNLOADED)).ok()?;
        serde_json::from_slice(&note).ok()
    }

    /// For the file in `file`, which is or becomes `photo`.
    fn new(file: &Path, details: &AssetDetails) -> Option<Self> {
        let sha1 = details.content_sha1().or_else(|| sha1_file(file).ok())?;
        Some(Self {
            modified: details.modified_ms()?,
            sha1: hex::encode(sha1),
        })
    }

    fn note(&self, photo: &Path) {
        let note = json!(self).to_string();
        let _ = std::fs::write(photo.with_file_name(AS_DOWNLOADED), note);
    }
}

/// Whether Immich has another file for this photo now, and the one here is the one that was
/// downloaded (#1411). Dates of the file here say nothing: a restored backup or another program can
/// keep them. Without a note of the download the file here stays.
pub(super) async fn is_replaced(path: &Path, asset_id: &str) -> bool {
    /// Immich does not write a date with the same precision everywhere.
    const SAME_MS: u64 = 2000;
    let Some(details) = registry::details(asset_id) else {
        return false;
    };
    let path = path.to_path_buf();
    tokio::task::spawn_blocking(move || {
        let (Some(noted), Some(there)) = (Downloaded::of(&path), details.modified_ms()) else {
            return false;
        };
        if noted.modified.abs_diff(there) < SAME_MS {
            return false;
        }
        let Ok(here) = sha1_file(&path) else {
            return false;
        };
        if hex::encode(here) != noted.sha1 {
            return false;
        }
        let is_same = details.content_sha1() == Some(here);
        if is_same && let Some(now) = Downloaded::new(&path, &details) {
            now.note(&path);
        }
        !is_same
    })
    .await
    .unwrap_or(false)
}

/// Fetches the new file. The old one stays when that fails.
async fn replace(app_handle: &AppHandle, asset_id: &str, path: &Path, lane: Lane) {
    let result = match session(app_handle) {
        Ok(session) => download(app_handle, &session, asset_id, path, lane).await,
        Err(e) => Err(e),
    };
    if let Err(e) = result {
        log::warn!(
            "Could not fetch the new {} from Immich: {e}",
            path.display()
        );
        return;
    }
    let (app_handle, path) = (app_handle.clone(), path.to_path_buf());
    tauri::async_runtime::spawn_blocking(move || {
        let settings = crate::app::settings::load_settings(app_handle.clone()).unwrap_or_default();
        crate::library::thumbnails::regenerate_thumbnails(
            super::commands::with_virtual_copies(&path).into_iter(),
            &app_handle,
            &settings,
            false,
        );
    });
}

fn set_modified(path: &Path, modified: SystemTime) {
    let times = std::fs::FileTimes::new().set_modified(modified);
    let _ = std::fs::set_times(path, times);
}

/// No half file is ever under the name of the photo.
pub(super) fn copy_whole(source: &Path, target: &Path) -> std::io::Result<()> {
    let folder = target.parent().unwrap_or(Path::new(""));
    let partial = tempfile::Builder::new()
        .prefix(".")
        .suffix(PARTIAL)
        .tempfile_in(folder)?;
    std::fs::copy(source, partial.path())?;
    partial.as_file().sync_all()?;
    mark_used(target);
    partial.persist(target)?;
    Ok(())
}

/// Copies a file with its time. One that is there already stays.
pub(super) fn copy_new(source: &Path, target: &Path) -> std::io::Result<()> {
    if target.exists() {
        return Ok(());
    }
    let partial = tempfile::Builder::new()
        .prefix(".")
        .suffix(PARTIAL)
        .tempfile_in(target.parent().unwrap_or(Path::new("")))?;
    std::fs::copy(source, partial.path())?;
    partial.as_file().sync_all()?;
    set_modified(partial.path(), std::fs::metadata(source)?.modified()?);
    match partial.persist_noclobber(target) {
        Err(e) if e.error.kind() != std::io::ErrorKind::AlreadyExists => Err(e.error),
        _ => Ok(()),
    }
}

/// As `copy_new`. A photo takes no second place on the disk where a file can have two names: a
/// denoised one has hundreds of megabytes, and the app never writes into a photo that is there.
pub(super) fn take_file(source: &Path, target: &Path) -> std::io::Result<()> {
    if is_photo(source) && std::fs::hard_link(source, target).is_ok() {
        return Ok(());
    }
    copy_new(source, target)
}

/// A downloaded photo in the folder of another address takes no second place on the disk. Without
/// it, the photo is downloaded again.
pub(super) fn link_original(source: &Path, target: &Path) {
    if std::fs::hard_link(source, target).is_ok() {
        let note = |photo: &Path| photo.with_file_name(AS_DOWNLOADED);
        let _ = std::fs::copy(note(source), note(target));
    }
}

/// The name of `photo` beside it, with the time when `source` was last used.
pub(super) fn note_name_of(source: &Path, photo: &Path) {
    let marker = |photo: &Path| photo.with_file_name(LAST_USED);
    if marker(photo).exists() {
        return;
    }
    mark_used(photo);
    if let Ok(used) = std::fs::metadata(marker(source)).and_then(|file| file.modified()) {
        set_modified(&marker(photo), used);
    }
}

impl AssetDetails {
    fn modified_time(&self) -> Option<SystemTime> {
        let time = chrono::DateTime::parse_from_rfc3339(self.modified.as_deref()?).ok()?;
        Some(SystemTime::from(time))
    }

    fn modified_ms(&self) -> Option<i64> {
        let time = chrono::DateTime::parse_from_rfc3339(self.modified.as_deref()?).ok()?;
        Some(time.timestamp_millis())
    }

    /// Not for a photo of an external library: that one has the checksum of its path.
    fn content_sha1(&self) -> Option<[u8; 20]> {
        let digest = decode_sha1_checksum(self.checksum.as_deref()?.trim())?;
        let path = self.original_path.as_deref().unwrap_or_default();
        (path.is_empty() || !is_path_checksum(&digest, path)).then_some(digest)
    }
}

pub(super) fn mark_used(original: &Path) {
    let Some(folder) = original.parent() else {
        return;
    };
    let marker = folder.join(LAST_USED);
    let name = original.file_name().unwrap_or_default().to_string_lossy();
    if std::fs::read_to_string(&marker).is_ok_and(|known| known == name) {
        crate::app::storage::mark_used(&marker);
    } else {
        let _ = std::fs::write(&marker, name.as_bytes());
    }
}

fn noted_name(folder: &Path) -> Option<String> {
    std::fs::read_to_string(folder.join(LAST_USED))
        .ok()
        .filter(|name| !name.is_empty())
}

/// For a photo that is not downloaded: the folder that its first edit goes to (#1348). With its name,
/// or the edit of a PNG or TIFF would be taken for that of a file made here and never be sent.
pub fn make_folder(original: &Path) {
    let Some(folder) = original.parent() else {
        return;
    };
    if registry::is_placeholder(original)
        && std::fs::create_dir_all(folder).is_ok()
        && noted_name(folder).is_none()
    {
        mark_used(original);
    }
}

/// Denoise, Edit in and merges write these. In a folder without a noted name such a file can be all
/// that is left: the older versions could remove the original and keep the copy.
fn could_be_made_here(name: &str) -> bool {
    let name = name.to_lowercase();
    name.contains("_denoised")
        || [".tif", ".tiff", ".png"]
            .iter()
            .any(|end| name.ends_with(end))
}

/// For a PNG or TIFF from before its name was noted at the upload: its edits are sent too (#1414).
pub(super) fn note_original(original: &Path) {
    let name = original.file_name().unwrap_or_default().to_string_lossy();
    if could_be_made_here(&name) && original.parent().is_some_and(|f| noted_name(f).is_none()) {
        mark_used(original);
    }
}

/// The name of the photo that the folder belongs to, which may not be downloaded. Denoise, Edit in
/// and merges put their results beside it, as `<name>_…` (#1301).
pub(super) fn original_name(folder: &Path) -> Option<String> {
    if let Some(noted) = noted_name(folder) {
        return Some(noted);
    }
    // A folder from before the name was noted there. When in doubt nothing is removed or sent; the
    // name is noted when the photo is opened.
    std::fs::read_dir(folder)
        .ok()?
        .flatten()
        .filter_map(|file| {
            let name = file.file_name().to_string_lossy().into_owned();
            match crate::library::sidecars::parse_sidecar_name(&name) {
                Some((photo, None)) => Some(photo.to_string()),
                Some(_) => None,
                None => is_photo(Path::new(&name)).then_some(name),
            }
        })
        .min_by_key(|name| {
            let stem = Path::new(name).file_stem().map_or(0, |stem| stem.len());
            let is_raw = crate::decode::formats::is_raw_file(name);
            (stem, !is_raw, name.clone())
        })
        .filter(|name| !could_be_made_here(name))
}

fn is_photo(path: &Path) -> bool {
    crate::decode::formats::is_supported_image_file(path)
        || crate::decode::formats::is_video_file(path)
}

/// The photos in the folder of `original` that were made here. They exist nowhere else.
pub(super) fn made_here(original: &Path) -> Vec<PathBuf> {
    let Some(folder) = original.parent() else {
        return Vec::new();
    };
    let Ok(files) = std::fs::read_dir(folder) else {
        return Vec::new();
    };
    let known = noted_name(folder);
    files
        .flatten()
        .filter(|file| {
            let name = file.file_name();
            Some(name.as_os_str()) != original.file_name()
                && Some(name.to_string_lossy().as_ref()) != known.as_deref()
                && is_photo(Path::new(&name))
        })
        .map(|file| file.path())
        .collect()
}

/// `photos` with the files that hold their edits and History.
pub(super) fn with_companions(photos: &[PathBuf]) -> Vec<PathBuf> {
    let mut all = photos.to_vec();
    let folder = photos.first().and_then(|photo| photo.parent());
    for file in folder
        .and_then(|folder| std::fs::read_dir(folder).ok())
        .into_iter()
        .flatten()
        .flatten()
    {
        let path = file.path();
        if !all.contains(&path)
            && photos
                .iter()
                .any(|photo| crate::library::rapidroom_delete::belongs_to(&path, photo))
        {
            all.push(path);
        }
    }
    all
}

fn downloads() -> std::sync::MutexGuard<'static, HashMap<PathBuf, Download>> {
    DOWNLOADS.lock().unwrap_or_else(PoisonError::into_inner)
}

async fn download(
    app_handle: &AppHandle,
    session: &Arc<Session>,
    asset_id: &str,
    path: &Path,
    lane: Lane,
) -> Result<(), String> {
    let finished = {
        let mut downloads = downloads();
        match downloads.get(path) {
            Some(download) => {
                if lane == Lane::Open {
                    download.promote.notify_one();
                }
                download.finished.clone()
            }
            None => {
                let cancel = Arc::new(Notify::new());
                let promote = Arc::new(Notify::new());
                let task = tauri::async_runtime::spawn(run(
                    app_handle.clone(),
                    session.clone(),
                    asset_id.to_string(),
                    path.to_path_buf(),
                    lane,
                    cancel.clone(),
                    promote.clone(),
                ));
                let finished = async move { task.await.unwrap_or_else(|e| Err(e.to_string())) }
                    .boxed()
                    .shared();
                downloads.insert(
                    path.to_path_buf(),
                    Download {
                        cancel,
                        promote,
                        finished: finished.clone(),
                    },
                );
                finished
            }
        }
    };
    finished.await
}

pub fn cancel_download(path: &Path) {
    if let Some(download) = downloads().get(path) {
        download.cancel.notify_one();
    }
}

fn report(app_handle: &AppHandle, path: &Path, mut payload: Value) {
    payload["path"] = json!(path);
    let _ = app_handle.emit("immich-download", payload);
}

async fn run(
    app_handle: AppHandle,
    session: Arc<Session>,
    asset_id: String,
    path: PathBuf,
    lane: Lane,
    cancel: Arc<Notify>,
    promote: Arc<Notify>,
) -> Result<(), String> {
    report(
        &app_handle,
        &path,
        json!({ "state": "queued", "video": crate::decode::formats::is_video_file(&path) }),
    );
    let result = tokio::select! {
        result = fetch(&app_handle, &session, &asset_id, &path, lane, &promote) => result,
        () = cancel.notified() => Err(CANCELLED.to_string()),
    };
    downloads().remove(&path);
    let state = match &result {
        Ok(()) => "done",
        Err(e) if e == CANCELLED => "cancelled",
        Err(_) => "error",
    };
    report(
        &app_handle,
        &path,
        json!({ "state": state, "error": result.as_ref().err() }),
    );
    result
}

pub(super) fn partial_path(path: &Path, asset_id: &str) -> Result<PathBuf, String> {
    let parent = path.parent().ok_or("Invalid cache path")?;
    let name = path.file_name().ok_or("Invalid cache path")?;
    // A hash, not the name itself, so a long server file name can't exceed NAME_MAX.
    let hash = blake3::hash(name.as_encoded_bytes()).to_hex();
    Ok(parent.join(format!(".{asset_id}.{}{PARTIAL}", &hash[..16])))
}

async fn fetch(
    app_handle: &AppHandle,
    session: &Session,
    asset_id: &str,
    path: &Path,
    lane: Lane,
    promote: &Notify,
) -> Result<(), String> {
    let _slot = match lane {
        Lane::Open => None,
        Lane::Background => tokio::select! {
            slot = SLOTS.acquire() => Some(slot.map_err(|e| e.to_string())?),
            () = promote.notified() => None,
        },
    };
    if path.exists() && !is_replaced(path, asset_id).await {
        return Ok(());
    }
    let parent = path.parent().ok_or("Invalid cache path")?;
    tokio::fs::create_dir_all(parent)
        .await
        .map_err(|e| format!("Cannot create '{}': {e}", parent.display()))?;
    let mut reported: Option<Instant> = None;
    let mut progress = |current: u64, total: Option<u64>| {
        if reported.is_some_and(|at| at.elapsed() < PROGRESS_INTERVAL) {
            return;
        }
        reported = Some(Instant::now());
        report(
            app_handle,
            path,
            json!({ "state": "progress", "current": current, "total": total }),
        );
    };
    store_original(&session.client, asset_id, path, &mut progress).await
}

/// Downloads to `path`. Only a whole file gets there (#1411).
pub(super) async fn store_original(
    client: &ImmichClient,
    asset_id: &str,
    path: &Path,
    progress: &mut (impl FnMut(u64, Option<u64>) + Send),
) -> Result<(), String> {
    let partial = partial_path(path, asset_id)?;
    let mut details = match registry::details(asset_id) {
        Some(details) => details,
        None => AssetDetails::from(client.asset(asset_id).await?),
    };
    let is_checked = details.content_sha1().is_some();
    let is_length_known = client
        .download_original(asset_id, &partial, is_checked, &mut *progress)
        .await?;
    if !is_checked && !is_length_known {
        refuse_half(client, asset_id, &partial).await?;
    }
    if !matches_checksum(&partial, &details).await {
        // It can have been replaced since the photos were listed.
        details = AssetDetails::from(client.asset(asset_id).await?);
        registry::set_details(asset_id, details.clone());
    }
    if !matches_checksum(&partial, &details).await {
        let _ = tokio::fs::remove_file(&partial).await;
        client
            .download_original(asset_id, &partial, is_checked, &mut *progress)
            .await?;
        if !matches_checksum(&partial, &details).await {
            let _ = tokio::fs::remove_file(&partial).await;
            return Err("The downloaded file does not match the original on Immich".to_string());
        }
    }
    if let Some(modified) = details.modified_time() {
        set_modified(&partial, modified);
    }
    let downloaded = {
        let (partial, details) = (partial.clone(), details.clone());
        tokio::task::spawn_blocking(move || Downloaded::new(&partial, &details)).await
    };
    mark_used(path);
    let version_file = super::client::version_file(&partial);
    // It can have been changed here during the download.
    if path.exists() && !is_replaced(path, asset_id).await {
        let _ = std::fs::remove_file(&partial);
        let _ = std::fs::remove_file(version_file);
        return Ok(());
    }
    std::fs::rename(&partial, path)
        .map_err(|e| format!("Cannot write '{}': {e}", path.display()))?;
    // Only now: a note that does not fit the file keeps it from being fetched again.
    if let Ok(Some(downloaded)) = downloaded {
        downloaded.note(path);
    }
    let _ = std::fs::remove_file(version_file);
    Ok(())
}

/// For a file with no checksum and no length in the answer: Immich knows its size from the last scan
/// of the library. It can have grown since, so that only a shorter one is taken for a half.
async fn refuse_half(client: &ImmichClient, asset_id: &str, partial: &Path) -> Result<(), String> {
    let asset = client.asset(asset_id).await?;
    let size = asset.exif_info.and_then(|exif| exif.size).unwrap_or(0);
    let stored = std::fs::metadata(partial).map_or(0, |file| file.len());
    if stored < size {
        return Err(format!(
            "Download interrupted after {stored} of {size} bytes"
        ));
    }
    Ok(())
}

async fn matches_checksum(file: &Path, details: &AssetDetails) -> bool {
    let Some(expected) = details
        .checksum
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return true;
    };
    let expected = expected.to_string();
    let original_path = details.original_path.clone();
    let file = file.to_path_buf();
    tokio::task::spawn_blocking(move || {
        checksum_matches_file(&file, &expected, original_path.as_deref())
    })
    .await
    .unwrap_or(false)
}

fn checksum_matches_file(file: &Path, expected: &str, original_path: Option<&str>) -> bool {
    let trimmed = expected.trim();
    if trimmed.is_empty() {
        return true;
    }
    let Some(expected_digest) = decode_sha1_checksum(trimmed) else {
        return false;
    };
    // External library assets in Immich store sha1("path:" + originalPath)
    // instead of a content hash, so comparing downloaded file bytes against it
    // would fail every time. Skip content comparison only when the checksum
    // matches that path formula.
    original_path.is_some_and(|path| !path.is_empty() && is_path_checksum(&expected_digest, path))
        || sha1_file(file).is_ok_and(|actual| actual == expected_digest)
}

fn decode_sha1_checksum(checksum: &str) -> Option<[u8; 20]> {
    if checksum.len() == 40
        && let Ok(bytes) = hex::decode(checksum)
    {
        return bytes.try_into().ok();
    }
    let decoded = BASE64
        .decode(checksum)
        .or_else(|_| BASE64_NO_PAD.decode(checksum))
        .ok()?;
    decoded.try_into().ok()
}

fn is_path_checksum(expected: &[u8; 20], original_path: &str) -> bool {
    let prefixed = format!("path:{original_path}");
    sha1_bytes(prefixed.as_bytes()) == *expected
        || sha1_bytes(original_path.as_bytes()) == *expected
}

fn sha1_bytes(bytes: &[u8]) -> [u8; 20] {
    let digest = ring::digest::digest(&ring::digest::SHA1_FOR_LEGACY_USE_ONLY, bytes);
    digest
        .as_ref()
        .try_into()
        .expect("SHA-1 digest is 20 bytes")
}

fn sha1_file(file: &Path) -> std::io::Result<[u8; 20]> {
    let mut context = ring::digest::Context::new(&ring::digest::SHA1_FOR_LEGACY_USE_ONLY);
    let mut reader = std::fs::File::open(file)?;
    let mut buffer = vec![0; 1 << 20];
    loop {
        let read = reader.read(&mut buffer)?;
        if read == 0 {
            return Ok(context
                .finish()
                .as_ref()
                .try_into()
                .expect("SHA-1 digest is 20 bytes"));
        }
        context.update(&buffer[..read]);
    }
}

pub fn pin(paths: HashSet<PathBuf>) {
    *PINNED.write().unwrap_or_else(PoisonError::into_inner) = paths;
}

pub(super) struct Kept {
    files: HashSet<PathBuf>,
    folders: HashSet<PathBuf>,
}

impl Kept {
    fn new(projects: impl IntoIterator<Item = PathBuf>) -> Self {
        let mut files = PINNED
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        files.extend(projects);
        let folders = downloads()
            .keys()
            .filter_map(|path| path.parent().map(Path::to_path_buf))
            .collect();
        Self { files, folders }
    }

    fn contains(&self, file: &Path) -> bool {
        self.files.contains(file) || file.parent().is_some_and(|f| self.folders.contains(f))
    }
}

/// What the Editor or another program has open, and what an export or a copy reads (#1410).
pub(super) fn open_files(app_handle: &AppHandle) -> Vec<PathBuf> {
    let state = app_handle.state::<crate::app::state::AppState>();
    let in_editor = state
        .original_image
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .as_ref()
        .map(|image| crate::library::sidecars::parse_virtual_path(&image.path).0);
    let mut open = crate::library::rapidroom_eject::CardUse::paths();
    open.extend(in_editor);
    open.extend(crate::integrations::edit_in::open_source());
    open
}

pub(super) fn kept(app_handle: &AppHandle) -> Kept {
    let projects = crate::video::project_files::recent_media(app_handle);
    Kept::new(projects.into_iter().chain(open_files(app_handle)))
}

pub fn project_originals_size(app_handle: &AppHandle) -> u64 {
    let Ok(root) = super::config::default_cache_dir(app_handle) else {
        return 0;
    };
    Kept::new(crate::video::project_files::recent_media(app_handle))
        .files
        .iter()
        .filter(|file| file.starts_with(&root))
        .filter_map(|file| std::fs::metadata(file).ok())
        .map(|meta| meta.len())
        .sum()
}

pub fn prune_cache_later(app_handle: &AppHandle, session: &Arc<Session>) {
    let dir = session.cache_dir.clone();
    let limit = u64::from(session.settings.cache_limit_gb) * 1024 * 1024 * 1024;
    let app_handle = app_handle.clone();
    tauri::async_runtime::spawn_blocking(move || {
        prune_cache(&dir, limit, || kept(&app_handle));
    });
}

fn modified_ms(path: &Path) -> Option<u64> {
    let modified = std::fs::metadata(path).ok()?.modified().ok()?;
    Some(modified.duration_since(UNIX_EPOCH).ok()?.as_millis() as u64)
}

fn is_cached_data(name: &str, original: Option<&str>) -> bool {
    Some(name) == original || (name.starts_with('.') && name.ends_with(PARTIAL))
}

struct CachedFile {
    used: u64,
    size: u64,
    path: PathBuf,
}

impl CachedFile {
    /// Once it is gone, what was made from it must not pass for it.
    fn note_name(&self) {
        if self.path.extension().is_none_or(|ending| ending != "part") {
            mark_used(&self.path);
        }
    }
}

fn cached_files(server_dir: &Path) -> Vec<CachedFile> {
    let Ok(folders) = std::fs::read_dir(server_dir) else {
        return Vec::new();
    };
    folders
        .filter_map(Result::ok)
        .filter(|folder| folder.file_name().to_str().is_some_and(is_asset_id))
        .flat_map(|folder| {
            let last_used = modified_ms(&folder.path().join(LAST_USED));
            let original = original_name(&folder.path());
            std::fs::read_dir(folder.path())
                .into_iter()
                .flatten()
                .filter_map(Result::ok)
                .filter(move |file| {
                    is_cached_data(&file.file_name().to_string_lossy(), original.as_deref())
                })
                .filter_map(move |file| {
                    let path = file.path();
                    Some(CachedFile {
                        used: last_used.max(modified_ms(&path)).unwrap_or(0),
                        size: file.metadata().ok()?.len(),
                        path,
                    })
                })
        })
        .collect()
}

fn an_hour_ago_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
        .saturating_sub(3_600_000)
}

pub(super) fn clear_originals(cache_root: &Path, kept: &Kept) -> Result<(), String> {
    let an_hour_ago = an_hour_ago_ms();
    let Ok(servers) = std::fs::read_dir(cache_root) else {
        return Ok(());
    };
    for server in servers.filter_map(Result::ok) {
        for file in cached_files(&server.path()) {
            if file.used <= an_hour_ago && !kept.contains(&file.path) {
                file.note_name();
                std::fs::remove_file(&file.path)
                    .map_err(|e| format!("Failed to remove {}: {}", file.path.display(), e))?;
            }
        }
    }
    Ok(())
}

fn prune_cache(cache_dir: &Path, limit_bytes: u64, kept: impl FnOnce() -> Kept) {
    let files = cached_files(cache_dir);
    if files.iter().map(|file| file.size).sum::<u64>() <= limit_bytes {
        return;
    }
    let kept = kept();
    let mut files: Vec<CachedFile> = files
        .into_iter()
        .filter(|file| !kept.contains(&file.path))
        .collect();
    let mut total: u64 = files.iter().map(|file| file.size).sum();
    let an_hour_ago = an_hour_ago_ms();
    files.sort_by_key(|file| file.used);
    for file in files {
        if total <= limit_bytes {
            break;
        }
        if file.used <= an_hour_ago {
            file.note_name();
            if std::fs::remove_file(&file.path).is_ok() {
                total = total.saturating_sub(file.size);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_temp_file(bytes: &[u8]) -> tempfile::NamedTempFile {
        use std::io::Write;
        let mut file = tempfile::NamedTempFile::new().unwrap();
        file.write_all(bytes).unwrap();
        file.flush().unwrap();
        file
    }

    #[test]
    fn matches_content_sha1_in_base64_and_hex() {
        let content = b"raw camera bytes";
        let file = write_temp_file(content);
        let digest = sha1_bytes(content);
        let base64_checksum = BASE64.encode(digest);
        let no_pad_checksum = BASE64_NO_PAD.encode(digest);
        let hex_checksum = hex::encode(digest);

        assert!(checksum_matches_file(
            file.path(),
            &base64_checksum,
            Some("/library/IMG_0001.DNG")
        ));
        assert!(checksum_matches_file(file.path(), &no_pad_checksum, None));
        assert!(checksum_matches_file(file.path(), &hex_checksum, None));
        assert!(checksum_matches_file(file.path(), "   ", None));
    }

    #[test]
    fn accepts_immich_external_library_path_checksum() {
        let file = write_temp_file(b"downloaded original raw bytes");
        let original_path = "/external-photos/2026/IMG_1234.CR3";
        let path_checksum = BASE64.encode(sha1_bytes(format!("path:{original_path}").as_bytes()));
        let legacy_path_checksum = BASE64.encode(sha1_bytes(original_path.as_bytes()));

        assert!(checksum_matches_file(
            file.path(),
            &path_checksum,
            Some(original_path)
        ));
        assert!(checksum_matches_file(
            file.path(),
            &legacy_path_checksum,
            Some(original_path)
        ));
    }

    #[test]
    fn rejects_corrupted_download_when_neither_content_nor_path_matches() {
        let file = write_temp_file(b"truncated bytes");
        let wrong_checksum = BASE64.encode(sha1_bytes(b"actual server file bytes"));

        assert!(!checksum_matches_file(
            file.path(),
            &wrong_checksum,
            Some("/library/IMG_1234.CR3")
        ));
        assert!(!checksum_matches_file(
            file.path(),
            "not-a-valid-hash",
            None
        ));
    }

    #[test]
    fn partial_downloads_are_unique_to_the_target_file_name() {
        let id = "00000000-0000-0000-0000-000000000001";
        let first = partial_path(Path::new("/cache/asset/First.ARW"), id).unwrap();
        let second = partial_path(Path::new("/cache/asset/Second.ARW"), id).unwrap();
        assert_ne!(first, second);
        assert_eq!(first.parent(), Some(Path::new("/cache/asset")));
        let long = partial_path(&Path::new("/cache/asset").join("x".repeat(250)), id).unwrap();
        assert!(long.file_name().unwrap().len() < 255);
    }

    // #1301: a denoised or retouched copy lies beside the original, and exists nowhere else.
    #[test]
    fn photos_made_here_are_neither_cleared_nor_taken_for_the_original() {
        let cache = tempfile::tempdir().unwrap();
        let folder = cache
            .path()
            .join("server/00000000-0000-0000-0000-000000000001");
        std::fs::create_dir_all(&folder).unwrap();
        let (original, copy) = (folder.join("IMG_1.ARW"), folder.join("IMG_1_Denoised.tiff"));
        let old = SystemTime::now() - Duration::from_secs(7200);
        for path in [&original, &copy] {
            std::fs::write(path, b"photo").unwrap();
            let file = std::fs::File::options().write(true).open(path).unwrap();
            file.set_modified(old).unwrap();
        }
        assert_eq!(made_here(&original), std::slice::from_ref(&copy));

        clear_originals(cache.path(), &Kept::new([])).unwrap();
        assert!(!original.exists() && copy.exists());
        // Not with the original gone either.
        assert_eq!(original_name(&folder).as_deref(), Some("IMG_1.ARW"));
        clear_originals(cache.path(), &Kept::new([])).unwrap();
        assert!(copy.exists());
    }

    // #1410
    #[test]
    fn files_in_use_are_neither_cleared_nor_pruned() {
        let cache = tempfile::tempdir().unwrap();
        let server = cache.path().join("server");
        let old = SystemTime::now() - Duration::from_secs(7200);
        let photos = [1, 2, 3].map(|n| {
            let folder = server.join(format!("00000000-0000-0000-0000-00000000000{n}"));
            std::fs::create_dir_all(&folder).unwrap();
            let photo = folder.join("IMG_1.ARW");
            std::fs::write(&photo, b"photo").unwrap();
            let file = std::fs::File::options().write(true).open(&photo).unwrap();
            file.set_modified(old).unwrap();
            photo
        });
        let [project, exported, unused] = &photos;
        let export = crate::library::rapidroom_eject::CardUse::hold([format!(
            "{}?vc=abc123",
            exported.display()
        )]);
        let in_use = || {
            let open = crate::library::rapidroom_eject::CardUse::paths();
            Kept::new(open.into_iter().chain([project.clone()]))
        };
        prune_cache(&server, 1, in_use);
        assert!(!unused.exists());
        std::fs::write(unused, b"photo").unwrap();
        let file = std::fs::File::options().write(true).open(unused).unwrap();
        file.set_modified(old).unwrap();
        std::fs::remove_file(unused.with_file_name(LAST_USED)).unwrap();
        clear_originals(cache.path(), &in_use()).unwrap();
        assert!(!unused.exists() && project.exists() && exported.exists());
        drop(export);
        clear_originals(cache.path(), &in_use()).unwrap();
        assert!(project.exists() && !exported.exists());
    }

    // #1301: older versions noted no name, and could clear the original and leave the copy.
    #[test]
    fn a_copy_alone_in_an_old_folder_is_kept_and_listed() {
        let cache = tempfile::tempdir().unwrap();
        let folder = cache
            .path()
            .join("server/00000000-0000-0000-0000-000000000001");
        std::fs::create_dir_all(&folder).unwrap();
        let copy = folder.join("IMG_1_Denoised.tiff");
        let edits = folder.join("IMG_1_Denoised.tiff.rrdata");
        let old = SystemTime::now() - Duration::from_secs(7200);
        for path in [&copy, &folder.join(LAST_USED), &edits] {
            std::fs::write(path, []).unwrap();
            let file = std::fs::File::options().write(true).open(path).unwrap();
            file.set_modified(old).unwrap();
        }
        clear_originals(cache.path(), &Kept::new([])).unwrap();
        assert!(copy.exists());
        assert_eq!(original_name(&folder), None);
        let made = made_here(&folder.join("IMG_1.ARW"));
        assert_eq!(made, std::slice::from_ref(&copy));
        assert_eq!(with_companions(&made), [copy, edits]);
    }
}
