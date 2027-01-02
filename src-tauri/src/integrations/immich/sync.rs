use futures::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, UNIX_EPOCH};
use tauri::{AppHandle, Emitter};

use super::client::{ImmichClient, MetadataEntry, is_asset_id};
use super::{Session, current_session};
use crate::decode::formats::is_video_file;
use crate::library::rapidroom_copy_numbers::number_new_copies;

const EDITS_KEY: &str = "rapidraw";
const STATE_FILE: &str = ".immich-sync.json";
const INTERVAL: Duration = Duration::from_secs(5);

#[derive(Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct SyncState {
    local_modified_ms: Option<u64>,
    local_hash: Option<String>,
    remote_updated_at: Option<String>,
    shared_by_others: bool,
    /// The file is there but can't be read now: nothing is compared with it or written over it.
    #[serde(skip)]
    is_unread: bool,
}

#[derive(Serialize, Clone, Copy, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct SyncStatus {
    pub offline: bool,
    pub pending: usize,
}

static STATUS: LazyLock<Mutex<SyncStatus>> = LazyLock::new(Default::default);

pub fn status() -> SyncStatus {
    *STATUS.lock().unwrap()
}

pub fn mark_offline(app_handle: &AppHandle) {
    let pending = status().pending;
    report(
        app_handle,
        SyncStatus {
            offline: true,
            pending,
        },
    );
}

fn report(app_handle: &AppHandle, status: SyncStatus) {
    let changed = {
        let mut current = STATUS.lock().unwrap();
        let changed = *current != status;
        *current = status;
        changed
    };
    if changed {
        let _ = app_handle.emit("immich-sync", status);
    }
}

fn sidecar_of(source: &Path) -> PathBuf {
    crate::metadata::sidecar::get_primary_sidecar_path(source)
}

fn state_file(source: &Path) -> PathBuf {
    source.with_file_name(STATE_FILE)
}

fn load_state(source: &Path) -> SyncState {
    // A lost one is made again from both sides. At worst an edit is kept as a virtual copy.
    crate::library::rapidroom_own_files::read_replaceable(&state_file(source)).unwrap_or_else(|e| {
        log::warn!(
            "Could not read what was synced of {}: {e}",
            source.display()
        );
        SyncState {
            is_unread: true,
            ..SyncState::default()
        }
    })
}

fn save_state(source: &Path, state: &SyncState) {
    if state.is_unread {
        return;
    }
    let saved = serde_json::to_vec(state)
        .map_err(std::io::Error::other)
        .and_then(|json| crate::library::file_ops::write_file_atomic(&state_file(source), &json));
    if let Err(e) = saved {
        log::warn!(
            "Could not note what was synced of {}: {e}",
            source.display()
        );
    }
}

/// Whether the edits that the server has are in the file here, from this session or an earlier one.
pub(super) fn has_fetched(source: &Path) -> bool {
    load_state(source).remote_updated_at.is_some()
}

fn modified_ms(path: &Path) -> Result<Option<u64>, String> {
    let modified = match fs::metadata(path).and_then(|file| file.modified()) {
        Ok(modified) => modified,
        Err(error) if crate::metadata::sidecar::is_absent(&error) => return Ok(None),
        Err(error) => return Err(format!("{} could not be read: {error}", path.display())),
    };
    let since = modified.duration_since(UNIX_EPOCH).ok();
    Ok(since.map(|since| since.as_millis() as u64))
}

/// `None` without edits. Edits that can't be read are an error: taken for none, the edits on the
/// server would replace them, or nothing would replace those on the server (#1193).
fn read_edits(sidecar: &Path) -> Result<Option<Value>, String> {
    let failed = |error: std::io::Error| {
        format!(
            "The edits in {} could not be read: {error}",
            sidecar.display()
        )
    };
    crate::metadata::sidecar::read_to_write(sidecar)
        .map_err(failed)?
        .map(|bytes| serde_json::from_slice(&bytes).map_err(|error| failed(error.into())))
        .transpose()
}

fn shared(mut value: Value) -> Value {
    if let Some(map) = value.as_object_mut() {
        map.remove("exif");
    }
    value
}

fn fingerprint(value: &Value) -> String {
    blake3::hash(value.to_string().as_bytes())
        .to_hex()
        .to_string()
}

fn is_blank(value: &Value) -> bool {
    const GIVEN: &[&str] = &[
        "adjustments",
        "rating",
        "flag",
        "tags",
        "title",
        "caption",
        "creator",
        "copyright",
        "location",
        "gps",
    ];
    !GIVEN.iter().any(|key| value.get(key).is_some_and(is_set))
}

fn remember(
    source: &Path,
    modified: Option<u64>,
    local: &Value,
    remote_updated_at: Option<String>,
) {
    let mut state = load_state(source);
    state.local_modified_ms = modified;
    state.local_hash = Some(fingerprint(local));
    if remote_updated_at.is_some() {
        state.remote_updated_at = remote_updated_at;
    }
    save_state(source, &state);
}

fn local_changes(source: &Path, state: &SyncState) -> Result<Option<Value>, String> {
    if state.is_unread {
        return Err(format!(
            "{} could not be read",
            state_file(source).display()
        ));
    }
    let sidecar = sidecar_of(source);
    let modified = modified_ms(&sidecar)?;
    if state.local_modified_ms == modified {
        return Ok(None);
    }
    let local = match modified {
        Some(_) => match read_edits(&sidecar)? {
            Some(edits) => shared(edits),
            None => return Ok(None),
        },
        None => json!({}),
    };
    let unchanged = state.local_hash.as_deref() == Some(fingerprint(&local).as_str());
    let never_edited = state.local_hash.is_none() && is_blank(&local);
    if unchanged || never_edited {
        remember(source, modified, &local, None);
        return Ok(None);
    }
    Ok(Some(local))
}

/// What can be given to a photo in the list, before it is downloaded and its edits are fetched.
const LIST_VALUES: &[&str] = &[
    "rating",
    "rating_is_explicit",
    "flag",
    "flag_is_explicit",
    "title",
    "caption",
    "creator",
    "copyright",
    "location",
    "gps",
    "capture_time_override",
    "stack",
];

fn is_set(value: &Value) -> bool {
    !(value.is_null()
        || value == &json!(0)
        || value == &json!(false)
        || value == &json!("")
        || value.as_array().is_some_and(Vec::is_empty)
        || value.as_object().is_some_and(|map| map.is_empty()))
}

/// The edits on the server with the values given here, when those were given without knowing of any
/// edits there (#1302). `None` if something else was edited here: that is a conflict.
fn with_list_values(state: &SyncState, local: &Value, remote: &Value) -> Option<Value> {
    let edited = ["adjustments", "snapshots", "denoise", "exportFraming"]
        .iter()
        .any(|key| local.get(key).is_some_and(is_set));
    if state.remote_updated_at.is_some() || edited {
        return None;
    }
    let mut merged = remote.clone();
    let map = merged.as_object_mut()?;
    for key in LIST_VALUES {
        if let Some(value) = local.get(key).filter(|value| is_set(value)) {
            map.insert(key.to_string(), value.clone());
        }
    }
    let tags_of = |value: &Value| value.get("tags").and_then(Value::as_array).cloned();
    let is_color = |tag: &Value| tag.as_str().is_some_and(|tag| tag.starts_with("color:"));
    let given = tags_of(local).unwrap_or_default();
    if !given.is_empty() {
        let mut tags = tags_of(remote).unwrap_or_default();
        if given.iter().any(is_color) {
            tags.retain(|tag| !is_color(tag));
        }
        for tag in given {
            if !tags.contains(&tag) {
                tags.push(tag);
            }
        }
        map.insert("tags".to_string(), json!(tags));
    }
    Some(merged)
}

/// Writes the remote edit over the primary sidecar, keeping its EXIF block. The caller
/// holds the sidecar lock (`lock_sidecars`), so this writes without re-locking.
fn write_sidecar_locked(source: &Path, value: &Value) -> Result<(), String> {
    let mut value = value.clone();
    if let (Some(map), Some(exif)) = (
        value.as_object_mut(),
        read_edits(&sidecar_of(source))?.and_then(|old| old.get("exif").cloned()),
    ) {
        map.insert("exif".to_string(), exif);
    }
    let json = serde_json::to_string_pretty(&value).map_err(|e| e.to_string())?;
    crate::metadata::sidecar::write_sidecar_locked(&sidecar_of(source), json.as_bytes())
        .map_err(|e| e.to_string())
}

/// The file of a new virtual copy and its id.
fn conflict_copy_path(source: &Path) -> Result<(PathBuf, String), String> {
    let file_name = source
        .file_name()
        .ok_or("Invalid file name")?
        .to_string_lossy()
        .into_owned();
    let copy_id: String = uuid::Uuid::new_v4()
        .simple()
        .to_string()
        .chars()
        .take(6)
        .collect();
    let copy = source.with_file_name(format!("{file_name}.{copy_id}.rrdata"));
    Ok((copy, copy_id))
}

fn emit_conflict(app_handle: &AppHandle, source: &Path) {
    let file_name = source
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let _ = app_handle.emit(
        "immich-edits-conflict",
        json!({ "path": source, "fileName": file_name }),
    );
}

/// Keeps a remote edit that clashes with local changes as a new virtual copy.
fn keep_as_virtual_copy(
    app_handle: &AppHandle,
    source: &Path,
    value: &Value,
) -> Result<(), String> {
    if is_video_file(source) {
        return Ok(());
    }
    write_virtual_copy(source, value)?;
    emit_conflict(app_handle, source);
    Ok(())
}

fn write_virtual_copy(source: &Path, value: &Value) -> Result<String, String> {
    let (copy, id) = conflict_copy_path(source)?;
    let json = serde_json::to_string_pretty(value).map_err(|e| e.to_string())?;
    crate::library::file_ops::write_file_atomic(&copy, json.as_bytes())
        .map_err(|e| e.to_string())?;
    number_new_copies(source, &[id]);
    Ok(source
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default())
}

pub async fn pull(
    app_handle: &AppHandle,
    client: &ImmichClient,
    asset_id: &str,
    source: &Path,
) -> Result<(), String> {
    let Some(remote) = client.metadata(asset_id, EDITS_KEY).await? else {
        return Ok(());
    };
    if apply_remote(app_handle, source, &remote)? {
        announce_edits(app_handle, source, &remote.value);
    }
    Ok(())
}

fn announce_edits(app_handle: &AppHandle, source: &Path, remote: &Value) {
    // A star given here stays when the edits are fetched.
    let saved = read_edits(&sidecar_of(source)).ok().flatten();
    let saved = saved.as_ref().unwrap_or(remote);
    let app = app_handle.clone();
    let path = source.to_string_lossy().into_owned();
    tauri::async_runtime::spawn_blocking(move || {
        let settings = crate::app::settings::load_settings(app.clone()).unwrap_or_default();
        crate::library::thumbnails::regenerate_thumbnails(
            std::iter::once(path),
            &app,
            &settings,
            false,
        );
    });
    let _ = app_handle.emit(
        "immich-edits-fetched",
        json!({
            "path": source,
            "rating": saved.get("rating").and_then(Value::as_u64).unwrap_or(0),
        }),
    );
}

#[derive(Debug, PartialEq)]
enum RemoteOutcome {
    AlreadyApplied,
    KeptAsCopy,
    Applied,
}

fn apply_remote(
    app_handle: &AppHandle,
    source: &Path,
    remote: &MetadataEntry,
) -> Result<bool, String> {
    let outcome = apply_remote_locked(source, remote)?;
    if outcome == RemoteOutcome::KeptAsCopy {
        emit_conflict(app_handle, source);
    }
    Ok(outcome == RemoteOutcome::Applied)
}

/// Checks for local changes and writes the remote edit (or the conflict copy) while
/// holding the sidecar lock, so a local save cannot slip in between (#422). The conflict
/// copy gets a fresh random name that no other writer uses, so it needs no file lock of
/// its own, and no lock file is left behind.
fn apply_remote_locked(source: &Path, remote: &MetadataEntry) -> Result<RemoteOutcome, String> {
    if let Some(parent) = source.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let sidecar = sidecar_of(source);
    let guard = crate::metadata::sidecar::lock_sidecar(&sidecar).map_err(|e| e.to_string())?;
    let mut state = load_state(source);
    if state.remote_updated_at.as_deref() == Some(remote.updated_at.as_str()) {
        return Ok(RemoteOutcome::AlreadyApplied);
    }
    match local_changes(source, &state)? {
        Some(local) if local != remote.value => {
            if let Some(merged) = with_list_values(&state, &local, &remote.value) {
                write_sidecar_locked(source, &merged)?;
                // As it is on the server, so that what was added here still goes there.
                let fetched = Some(remote.updated_at.clone());
                remember(source, None, &remote.value, fetched);
                return Ok(RemoteOutcome::Applied);
            }
            let (copy, id) = conflict_copy_path(source)?;
            let json = serde_json::to_string_pretty(&remote.value).map_err(|e| e.to_string())?;
            crate::metadata::sidecar::write_sidecar_locked(&copy, json.as_bytes())
                .map_err(|e| e.to_string())?;
            state.remote_updated_at = Some(remote.updated_at.clone());
            save_state(source, &state);
            drop(guard);
            number_new_copies(source, &[id]);
            Ok(RemoteOutcome::KeptAsCopy)
        }
        _ => {
            write_sidecar_locked(source, &remote.value)?;
            remember(
                source,
                modified_ms(&sidecar)?,
                &remote.value,
                Some(remote.updated_at.clone()),
            );
            Ok(RemoteOutcome::Applied)
        }
    }
}

pub async fn adopt_upload(
    app_handle: &AppHandle,
    client: &ImmichClient,
    asset_id: &str,
    target: &Path,
    local_sidecar: &Path,
    duplicate: bool,
) -> Result<(), String> {
    let local = read_edits(local_sidecar)?.map(shared);
    let remote = if duplicate {
        client.metadata(asset_id, EDITS_KEY).await?
    } else {
        None
    };
    match (local, remote) {
        (Some(local), Some(remote))
            if !is_blank(&remote.value) && remote.value != local && !is_video_file(target) =>
        {
            let file_name = write_virtual_copy(target, &local)?;
            let _ = app_handle.emit(
                "immich-upload-kept-copy",
                json!({ "path": target, "fileName": file_name }),
            );
            pull(app_handle, client, asset_id, target).await
        }
        (Some(_), _) => {
            fs::copy(local_sidecar, sidecar_of(target)).map_err(|e| e.to_string())?;
            push(app_handle, client, asset_id, target).await.map(|_| ())
        }
        (None, _) => pull(app_handle, client, asset_id, target).await,
    }
}

pub async fn push(
    app_handle: &AppHandle,
    client: &ImmichClient,
    asset_id: &str,
    source: &Path,
) -> Result<bool, String> {
    let mut state = load_state(source);
    if state.shared_by_others {
        return Ok(false);
    }
    let mut modified = modified_ms(&sidecar_of(source))?;
    let Some(mut local) = local_changes(source, &state)? else {
        return Ok(false);
    };

    if let Some(remote) = client.metadata(asset_id, EDITS_KEY).await?
        && state.remote_updated_at.as_deref() != Some(remote.updated_at.as_str())
    {
        if remote.value == local {
            remember(source, modified, &local, Some(remote.updated_at));
            return Ok(false);
        }
        if with_list_values(&state, &local, &remote.value).is_some() {
            if apply_remote(app_handle, source, &remote)? {
                announce_edits(app_handle, source, &remote.value);
            }
            state = load_state(source);
            modified = modified_ms(&sidecar_of(source))?;
            let Some(merged) = local_changes(source, &state)? else {
                return Ok(false);
            };
            local = merged;
        } else {
            keep_as_virtual_copy(app_handle, source, &remote.value)?;
        }
    }

    let updated_at = match client.set_metadata(asset_id, EDITS_KEY, &local).await {
        Ok(updated_at) => updated_at,
        Err(e) if client.owns(asset_id).await == Ok(false) => {
            log::info!("{} belongs to someone else: {e}", source.display());
            let mut state = load_state(source);
            state.shared_by_others = true;
            save_state(source, &state);
            let _ = app_handle.emit(
                "immich-edits-local",
                json!({
                    "path": source,
                    "fileName": source.file_name().map(|n| n.to_string_lossy()),
                }),
            );
            return Ok(false);
        }
        Err(e) => return Err(e),
    };
    remember(source, modified, &local, Some(updated_at));
    Ok(true)
}

pub(super) fn unsent_edits(cache_dir: &Path) -> Vec<(String, PathBuf)> {
    let Ok(folders) = fs::read_dir(cache_dir) else {
        return Vec::new();
    };
    folders
        .flatten()
        .filter_map(|folder| {
            let asset_id = folder.file_name().to_str()?.to_string();
            if !is_asset_id(&asset_id) {
                return None;
            }
            let source = folder
                .path()
                .join(super::files::original_name(&folder.path())?);
            let state = load_state(&source);
            let changed = modified_ms(&sidecar_of(&source)).ok()? != state.local_modified_ms;
            (changed && !state.shared_by_others).then_some((asset_id, source))
        })
        .collect()
}

pub async fn send_unsent(app_handle: &AppHandle, session: &Session) {
    let cache_dir = session.cache_dir.clone();
    let unsent = tauri::async_runtime::spawn_blocking(move || unsent_edits(&cache_dir))
        .await
        .unwrap_or_default();
    let mut pending = unsent.len();
    let mut offline =
        unsent.is_empty() && status().offline && session.client.version_numbers().await.is_err();
    // A star on 200 photos is 400 questions: several at a time (#1348).
    let mut sent = futures::stream::iter(unsent)
        .map(|(asset_id, source)| async move {
            let result = push(app_handle, &session.client, &asset_id, &source).await;
            (source, result)
        })
        .buffer_unordered(super::AT_ONCE);
    while let Some((source, result)) = sent.next().await {
        match result {
            Ok(_) => pending -= 1,
            Err(e) => {
                log::warn!("Could not send edits of {}: {e}", source.display());
                if session.client.version_numbers().await.is_err() {
                    offline = true;
                    break;
                }
            }
        }
    }
    report(app_handle, SyncStatus { offline, pending });
}

pub fn start(app_handle: &AppHandle) {
    static STARTED: AtomicBool = AtomicBool::new(false);
    if STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    let app_handle = app_handle.clone();
    tauri::async_runtime::spawn(async move {
        loop {
            tokio::time::sleep(INTERVAL).await;
            if let Some(session) = current_session() {
                send_unsent(&app_handle, &session).await;
            }
        }
    });
}

#[cfg(test)]
#[path = "rapidroom_sync_tests.rs"]
mod tests;
