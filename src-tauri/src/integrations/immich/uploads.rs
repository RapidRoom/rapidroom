use chrono::{DateTime, FixedOffset, Local};
use serde_json::json;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager};

use super::client::ImmichClient;
use super::registry::RemoteImage;
use super::{Session, registry, session, sync};
use crate::video::metadata;

const CANCEL_POLL: Duration = Duration::from_millis(100);

#[derive(Debug, Clone)]
struct ExportTarget {
    album: ExportAlbum,
    with_original: bool,
}

#[derive(Debug, Clone)]
enum ExportAlbum {
    None,
    /// The album that each photo was opened from when the export began. The list can show another
    /// one before the end (#1415).
    Source(Arc<HashMap<PathBuf, String>>),
    Album(String),
}

impl ExportAlbum {
    fn new(album: &str) -> Self {
        match album {
            "" | "none" => Self::None,
            "source" => Self::Source(Arc::new(registry::albums())),
            id => Self::Album(id.to_string()),
        }
    }
}

impl ExportTarget {
    fn album(&self, source: &Path) -> Option<String> {
        match &self.album {
            ExportAlbum::None => None,
            ExportAlbum::Source(albums) => albums.get(source).cloned(),
            ExportAlbum::Album(id) => Some(id.clone()),
        }
    }
}

static EXPORT_TARGETS: LazyLock<Mutex<HashMap<PathBuf, ExportTarget>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

pub fn prepare_export(
    app_handle: &AppHandle,
    album: &str,
    with_original: bool,
) -> Result<PathBuf, String> {
    session(app_handle)?;
    let root = app_handle
        .path()
        .app_cache_dir()
        .map_err(|e| e.to_string())?
        .join(super::rapidroom_exports::FOLDER);
    let mut targets = EXPORT_TARGETS.lock().unwrap();
    if let Ok(entries) = std::fs::read_dir(&root) {
        for entry in entries.flatten() {
            if !targets.contains_key(&entry.path()) {
                let _ = std::fs::remove_dir(entry.path());
            }
        }
    }
    let folder = root.join(uuid::Uuid::new_v4().to_string());
    std::fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
    let album = ExportAlbum::new(album);
    targets.insert(
        folder.clone(),
        ExportTarget {
            album,
            with_original,
        },
    );
    Ok(folder)
}

fn export_target(output: &Path) -> Option<ExportTarget> {
    output
        .ancestors()
        .skip(1)
        .find_map(|folder| EXPORT_TARGETS.lock().unwrap().get(folder).cloned())
}

pub fn finish_export(folder: &Path) {
    let target = EXPORT_TARGETS.lock().unwrap().remove(folder);
    if target.is_some() {
        let _ = std::fs::remove_dir(folder);
    }
}

pub(super) fn export_running(folder: &Path) -> bool {
    EXPORT_TARGETS.lock().unwrap().contains_key(folder)
}

fn file_name_of(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn announce(app_handle: &AppHandle, file_name: &str, uploaded: bool) {
    if uploaded {
        let _ = app_handle.emit("immich-upload", json!({ "fileName": file_name }));
    }
    let _ = app_handle.emit("immich-library-changed", json!({}));
}

async fn send_edits(
    app_handle: &AppHandle,
    client: &ImmichClient,
    entry: &RemoteImage,
    source: &Path,
) {
    if let Err(e) = sync::push(app_handle, client, &entry.asset_id, source).await {
        log::warn!("Could not send the edits of {}: {e}", source.display());
    }
}

pub fn on_exported(
    app_handle: &AppHandle,
    source_path: &str,
    output_path: &Path,
) -> Result<(), String> {
    let Some(target) = export_target(output_path) else {
        return Ok(());
    };
    let session = session(app_handle)
        .inspect_err(|_| super::rapidroom_exports::keep(app_handle, output_path))?;

    let (source, _) = crate::library::sidecars::parse_virtual_path(source_path);
    let file_name = file_name_of(output_path);
    let result = tauri::async_runtime::block_on(upload_export(
        app_handle,
        &session,
        &source,
        &target,
        output_path,
    ));
    announce(app_handle, &file_name, result.is_ok());
    complete_export(output_path, result)
        .inspect_err(|_| super::rapidroom_exports::keep(app_handle, output_path))
}

fn complete_export(output_path: &Path, result: Result<(), String>) -> Result<(), String> {
    if result.is_ok() {
        let _ = std::fs::remove_file(output_path);
    }
    result.map_err(|error| {
        format!(
            "Immich upload of {} failed: {error}. Output kept at {}",
            file_name_of(output_path),
            output_path.display()
        )
    })
}

/// Immich takes the date from the file, and the one sent along when the file has none (AVIF).
/// It shows that one as it is in UTC, so it gets the camera's clock.
async fn send_photo(client: &ImmichClient, source: &Path, output: &Path) -> Result<String, String> {
    let modified = file_time(output);
    let created = crate::library::capture_dates::name_capture(source)
        .map_or_else(|| modified.clone(), |date| date.wall.and_utc().to_rfc3339());
    let uploaded = client
        .upload(output, &created, &modified, |_, _| {})
        .await?;
    Ok(uploaded.id)
}

/// An export is deleted here once it is where the user sent it, so a refusal is an error (#1413).
async fn put_in_album(client: &ImmichClient, album: &str, id: &str) -> Result<(), String> {
    let refused = client.add_to_album(album, &[id.to_string()]).await?;
    if refused.is_empty() {
        Ok(())
    } else {
        Err("It is in Immich, but the album did not take it".to_string())
    }
}

async fn upload_export(
    app_handle: &AppHandle,
    session: &Session,
    source: &Path,
    target: &ExportTarget,
    output: &Path,
) -> Result<(), String> {
    let client = &session.client;
    let entry = registry::get(source);
    let original = match &entry {
        Some(entry) => {
            send_edits(app_handle, client, entry, source).await;
            Some(entry.asset_id.clone())
        }
        None if target.with_original => Some(upload_original(app_handle, session, source).await?),
        None => None,
    };

    let new_id = send_photo(client, source, output).await?;
    let album = target.album(source);
    let is_original = original.as_deref() == Some(new_id.as_str());
    place_export(client, &new_id, album.as_deref(), original).await?;
    if entry.is_some() && !is_original {
        registry::set_listed_asset(source, &new_id);
    }
    Ok(())
}

/// Puts an uploaded export into its album and on top of the photo it was made from.
pub(super) async fn place_export(
    client: &ImmichClient,
    new_id: &str,
    album: Option<&str>,
    original: Option<String>,
) -> Result<(), String> {
    if let Some(album) = album {
        put_in_album(client, album, new_id).await?;
    }
    let Some(original) = original.filter(|original| original != new_id) else {
        return Ok(());
    };
    /// A stack is read and then replaced. Two exports at once would throw each other out (#1415).
    static STACKING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _stacking = STACKING.lock().await;
    let mut ids = vec![new_id.to_string(), original];
    let stacked = client
        .stacks()
        .await?
        .into_iter()
        .find(|stack| stack.assets.iter().any(|asset| asset.id == ids[1]));
    for asset in stacked.map(|stack| stack.assets).unwrap_or_default() {
        if !ids.contains(&asset.id) {
            ids.push(asset.id);
        }
    }
    if let Err(e) = client.create_stack(&ids).await {
        if client.owns(&ids[1]).await != Ok(false) {
            return Err(e);
        }
        log::info!("Not stacking {new_id}, its original belongs to someone else: {e}");
    }
    Ok(())
}

pub struct VideoUpload {
    session: Arc<Session>,
    target: ExportTarget,
    source: PathBuf,
    created_at: Option<DateTime<FixedOffset>>,
}

impl VideoUpload {
    pub fn prepare(
        app_handle: &AppHandle,
        source_path: &str,
        output: &Path,
    ) -> Result<Option<Self>, String> {
        let Some(target) = export_target(output) else {
            return Ok(None);
        };
        let session = session(app_handle)?;
        let (source, _) = crate::library::sidecars::parse_virtual_path(source_path);
        let captured_at = metadata::captured_at(&source);
        let created_at = registry::get(&source)
            .and_then(|entry| {
                let asset =
                    tauri::async_runtime::block_on(session.client.asset(&entry.asset_id)).ok()?;
                let listed = DateTime::parse_from_rfc3339(&asset.file_created_at?).ok()?;
                Some(captured_at.map_or_else(
                    || listed.with_timezone(&Local).fixed_offset(),
                    |date| listed.with_timezone(date.offset()),
                ))
            })
            .or(captured_at)
            .or_else(|| {
                let modified = std::fs::metadata(&source).ok()?.modified().ok()?;
                Some(DateTime::<Local>::from(modified).fixed_offset())
            });
        Ok(Some(Self {
            session,
            target,
            source,
            created_at,
        }))
    }

    pub fn created_at(&self) -> Option<DateTime<FixedOffset>> {
        self.created_at
    }

    pub fn run(
        &self,
        app_handle: &AppHandle,
        output: &Path,
        cancel: &AtomicBool,
        progress: impl Fn(u64, u64) + Send + 'static,
    ) -> Result<(), String> {
        let result =
            tauri::async_runtime::block_on(self.upload(app_handle, output, cancel, progress));
        if result.is_ok() {
            let _ = std::fs::remove_file(output);
        } else {
            super::rapidroom_exports::keep(app_handle, output);
        }
        announce(app_handle, &file_name_of(output), result.is_ok());
        result
    }

    async fn upload(
        &self,
        app_handle: &AppHandle,
        output: &Path,
        cancel: &AtomicBool,
        progress: impl Fn(u64, u64) + Send + 'static,
    ) -> Result<(), String> {
        let client = &self.session.client;
        let entry = registry::get(&self.source);
        if let Some(entry) = &entry {
            send_edits(app_handle, client, entry, &self.source).await;
        }
        let modified = file_time(output);
        let created = self
            .created_at
            .map_or_else(|| modified.clone(), |date| date.to_rfc3339());
        let new_id = tokio::select! {
            uploaded = client.upload(output, &created, &modified, progress) => uploaded?.id,
            () = cancelled(cancel) => return Err("Upload cancelled".to_string()),
        };
        if let Some(album) = self.target.album(&self.source) {
            put_in_album(client, &album, &new_id).await?;
        }
        Ok(())
    }
}

const ALBUM_PREFIX: &str = "immich:";

pub fn add_to_album(
    app_handle: &AppHandle,
    album_id: &str,
    paths: &[String],
) -> Option<Result<(), String>> {
    let target = album_id.strip_prefix(ALBUM_PREFIX)?;
    let album = uuid::Uuid::parse_str(target)
        .ok()
        .map(|_| target.to_string());
    let session = match session(app_handle) {
        Ok(session) => session,
        Err(e) => return Some(Err(e)),
    };
    let app_handle = app_handle.clone();
    let paths = paths.to_vec();
    tauri::async_runtime::spawn(async move {
        let total = paths.len();
        let mut ids = Vec::new();
        let mut sent = Vec::new();
        let mut failed = Vec::new();
        for (index, path) in paths.iter().enumerate() {
            let _ = app_handle.emit(
                "immich-transfer",
                json!({ "state": "progress", "current": index, "total": total }),
            );
            match asset_for(&app_handle, &session, path).await {
                Ok(id) => {
                    ids.push(id);
                    sent.push(path);
                }
                Err(e) => {
                    log::error!("Could not add {path} to Immich: {e}");
                    failed.push(e);
                }
            }
        }
        let mut refused = Vec::new();
        if let Some(album) = &album
            && !ids.is_empty()
        {
            match session.client.add_to_album(album, &ids).await {
                Ok(ids_refused) => {
                    let photos = ids.iter().zip(&sent);
                    refused = photos
                        .filter(|(id, _)| ids_refused.contains(id))
                        .map(|(_, path)| path)
                        .collect();
                }
                Err(e) => {
                    failed.extend(ids.iter().map(|_| e.clone()));
                    ids.clear();
                }
            }
        }
        let _ = app_handle.emit(
            "immich-transfer",
            json!({
                "state": "done",
                "added": ids.len() - refused.len(),
                "refused": refused,
                "failed": failed.len(),
                "error": failed.first(),
            }),
        );
        let _ = app_handle.emit("immich-library-changed", json!({}));
    });
    Some(Ok(()))
}

async fn asset_for(
    app_handle: &AppHandle,
    session: &Session,
    path: &str,
) -> Result<String, String> {
    let (source, _) = crate::library::sidecars::parse_virtual_path(path);
    if let Some(entry) = registry::get(&source) {
        return Ok(entry.listed_asset_id);
    }
    if path.contains("?vc=") || !source.is_file() {
        return Err(format!(
            "{} is not a file that can be uploaded",
            source.display()
        ));
    }
    upload_original(app_handle, session, &source).await
}

async fn uploaded_cache_path(session: &Session, id: &str) -> Result<PathBuf, String> {
    let asset = session.client.asset(id).await?;
    Ok(super::resolve::cache_path(&asset, &session.cache_dir))
}

type Turn = Arc<tokio::sync::Mutex<()>>;

/// A photo and its virtual copies have one original, and are exported side by side (#1415).
async fn turn_of(original: &Path) -> tokio::sync::OwnedMutexGuard<()> {
    static TURNS: LazyLock<Mutex<HashMap<PathBuf, Turn>>> = LazyLock::new(Default::default);
    let turn = {
        let mut turns = TURNS.lock().unwrap_or_else(PoisonError::into_inner);
        turns.retain(|_, turn| Arc::strong_count(turn) > 1);
        turns.entry(original.to_path_buf()).or_default().clone()
    };
    turn.lock_owned().await
}

async fn upload_original(
    app_handle: &AppHandle,
    session: &Session,
    source: &Path,
) -> Result<String, String> {
    let _turn = turn_of(source).await;
    let modified = file_time(source);
    let xmp = xmp_to_send(source);
    let uploaded = session
        .client
        .upload_with_sidecar(source, xmp, &modified, &modified, |_, _| {})
        .await?;
    let id = uploaded.id;

    let target = uploaded_cache_path(session, &id).await?;
    copy_to_cache(source, &target)?;
    registry::insert(
        target.clone(),
        registry::RemoteImage {
            asset_id: id.clone(),
            listed_asset_id: id.clone(),
            album_id: None,
        },
    );
    sync::adopt_upload(
        app_handle,
        &session.client,
        &id,
        &target,
        &crate::metadata::sidecar::get_primary_sidecar_path(source),
        uploaded.status == "duplicate",
    )
    .await?;
    Ok(id)
}

/// With its name noted, or the edits of a PNG or TIFF would never be sent (#1414).
fn copy_to_cache(source: &Path, target: &Path) -> Result<(), String> {
    std::fs::create_dir_all(target.parent().unwrap()).map_err(|e| e.to_string())?;
    if !target.exists() {
        super::files::copy_whole(source, target)
            .map_err(|e| format!("Cannot copy {}: {e}", source.display()))?;
    }
    super::files::mark_used(target);
    Ok(())
}

/// What goes to Immich with an original that has an `.xmp`: not the file, which may hold what
/// the user has since removed or marked private, but what an export of the photo would carry.
/// `None` while XMP sync is off, and the library ignores the file too.
fn xmp_to_send(source: &Path) -> Option<String> {
    use crate::metadata::{export_metadata::ExportXmp, sidecar, xmp, xmp_dom};
    if !xmp::updates_xmp() {
        return None;
    }
    let path = xmp::rapidroom::resolve_xmp_path(source)?;
    if let Err(error) = xmp_dom::read(&path) {
        let photo = source.display();
        log::warn!("Sending {photo} to Immich without its .xmp: {error}");
        return None;
    }
    let rrdata = sidecar::get_primary_sidecar_path(source);
    let metadata = match sidecar::try_load_sidecar(&rrdata) {
        Ok(metadata) => metadata,
        Err(error) => {
            let photo = source.display();
            log::warn!("Sending {photo} to Immich without its .xmp: {error}");
            return None;
        }
    };
    let shown = xmp::rapidroom::with_shown_values(source, &rrdata, metadata);
    crate::metadata::export_metadata::build_minimal_export_xmp(
        &ExportXmp::from_metadata(&shown),
        None,
    )
}

async fn cancelled(cancel: &AtomicBool) {
    while !cancel.load(Ordering::Relaxed) {
        tokio::time::sleep(CANCEL_POLL).await;
    }
}

fn file_time(path: &Path) -> String {
    std::fs::metadata(path)
        .and_then(|m| m.modified())
        .map(chrono::DateTime::<chrono::Utc>::from)
        .unwrap_or_else(|_| chrono::Utc::now())
        .to_rfc3339()
}

#[cfg(test)]
#[path = "rapidroom_uploads_tests.rs"]
mod tests;
