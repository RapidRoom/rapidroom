use futures::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant, UNIX_EPOCH};
use tauri::{AppHandle, Emitter};

use super::client::{ImmichClient, MetadataEntry, is_asset_id};
use super::{Session, current_session};
use crate::library::rapidroom_copy_numbers::number_new_copies;

const EDITS_KEY: &str = "rapidraw";
pub(super) const STATE_FILE: &str = ".immich-sync.json";
const INTERVAL: Duration = Duration::from_secs(5);

#[derive(Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct SyncState {
    local_modified_ms: Option<u64>,
    local_hash: Option<String>,
    remote_updated_at: Option<String>,
    shared_by_others: bool,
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
    fs::read_to_string(state_file(source))
        .ok()
        .and_then(|content| serde_json::from_str(&content).ok())
        .unwrap_or_default()
}

fn save_state(source: &Path, state: &SyncState) {
    let _ = try_save_state(source, state);
}

fn try_save_state(source: &Path, state: &SyncState) -> std::io::Result<()> {
    fs::write(state_file(source), serde_json::to_string(state)?)
}

pub(super) fn is_shared_by_others(source: &Path) -> bool {
    load_state(source).shared_by_others
}

/// Whether the server wrote `this` edit before `known`. That happens when its backup was restored.
fn is_older(this: &str, known: &str) -> bool {
    let time = |text| chrono::DateTime::parse_from_rfc3339(text).ok();
    time(this)
        .zip(time(known))
        .is_some_and(|(this, known)| this < known)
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
        "capture_time_override",
        "stack",
        "snapshots",
        "denoise",
        "exportFraming",
        "cleared",
        "rating_is_explicit",
        "flag_is_explicit",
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
    let sidecar = sidecar_of(source);
    let modified = modified_ms(&sidecar)?;
    // Without an edit on the server, this can be one that an older version took for none (#1414).
    let is_synced = state.remote_updated_at.is_some();
    if state.local_modified_ms == modified && (is_synced || modified.is_none()) {
        return Ok(None);
    }
    let local = match modified {
        Some(_) => match read_edits(&sidecar)? {
            Some(edits) => shared(edits),
            None => return Ok(None),
        },
        None => json!({}),
    };
    let unchanged = is_synced && state.local_hash.as_deref() == Some(fingerprint(&local).as_str());
    let never_edited = !is_synced && is_blank(&local);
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
    let cleared = still_cleared(local, remote);
    if !cleared.is_empty() {
        map.insert("cleared".to_string(), json!(cleared));
    }
    Some(merged)
}

/// What was cleared here stays so, except where the server has a value. A star that was given and taken
/// back leaves its name here too, and must not count as an edit that replaces those on the server.
fn still_cleared(local: &Value, remote: &Value) -> Vec<Value> {
    let names = |value: &Value| value.get("cleared").and_then(Value::as_array).cloned();
    let is_given = |name: &Value| {
        let name = name.as_str().and_then(|name| name.split(':').next());
        let key = match name.unwrap_or_default() {
            "label" | "keywords" => "tags",
            crate::metadata::rapidroom_location::FILE_GPS => "gps",
            name => name,
        };
        remote.get(key).is_some_and(is_set)
    };
    let mut cleared = names(remote).unwrap_or_default();
    for name in names(local).unwrap_or_default() {
        if !cleared.contains(&name) && !is_given(&name) {
            cleared.push(name);
        }
    }
    cleared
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

/// What the window has to know about the edits of a photo.
enum News<'a> {
    KeptAsCopy,
    UploadKeptAsCopy,
    Fetched(&'a Value),
    StayLocal,
    NotSent(&'a str),
}

fn tell(app_handle: &AppHandle, source: &Path, news: News) {
    let (event, error) = match news {
        News::Fetched(remote) => return announce_edits(app_handle, source, remote),
        News::KeptAsCopy => ("immich-edits-conflict", None),
        News::UploadKeptAsCopy => ("immich-upload-kept-copy", None),
        News::StayLocal => ("immich-edits-local", None),
        News::NotSent(error) => ("immich-edits-not-sent", Some(error)),
    };
    let name = source.file_name().unwrap_or_default().to_string_lossy();
    let _ = app_handle.emit(
        event,
        json!({ "path": source, "fileName": name, "error": error }),
    );
}

fn write_virtual_copy(source: &Path, value: &Value) -> Result<(), String> {
    let (copy, id) = conflict_copy_path(source)?;
    let json = serde_json::to_string_pretty(value).map_err(|e| e.to_string())?;
    crate::library::file_ops::write_file_atomic(&copy, json.as_bytes())
        .map_err(|e| e.to_string())?;
    number_new_copies(source, &[id]);
    Ok(())
}

pub async fn pull(
    app_handle: &AppHandle,
    client: &ImmichClient,
    asset_id: &str,
    source: &Path,
) -> Result<(), String> {
    pull_telling(client, asset_id, source, &|news| {
        tell(app_handle, source, news)
    })
    .await
}

async fn pull_telling(
    client: &ImmichClient,
    asset_id: &str,
    source: &Path,
    tell: &(impl Fn(News) + Sync),
) -> Result<(), String> {
    match client.metadata(asset_id, EDITS_KEY).await? {
        Some(remote) => apply_remote(source, &remote, tell),
        None => Ok(()),
    }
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

fn apply_remote(source: &Path, remote: &MetadataEntry, tell: &impl Fn(News)) -> Result<(), String> {
    match apply_remote_locked(source, remote)? {
        RemoteOutcome::KeptAsCopy => tell(News::KeptAsCopy),
        RemoteOutcome::Applied => tell(News::Fetched(&remote.value)),
        RemoteOutcome::AlreadyApplied => {}
    }
    Ok(())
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
    let known = state.remote_updated_at.as_deref();
    let is_older = known.is_some_and(|known| is_older(&remote.updated_at, known));
    let local = match local_changes(source, &state)? {
        // It doesn't replace the newer one here, which was on the server already (#1421).
        None if is_older => read_edits(&sidecar)?.map(shared),
        changed => changed,
    };
    match local {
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
            if is_older {
                // The server gets the newer one again.
                (state.local_modified_ms, state.local_hash) = (None, None);
            }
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

/// The edits that `source` has in the folder of an earlier address go to `target` (#1421): as its own
/// if it has none, otherwise as a virtual copy, unless the server had them and has newer ones now.
/// `files` are the names of the edits, the History and so on.
pub(super) fn take_edits(source: &Path, target: &Path, files: &[String]) -> Result<(), String> {
    let failed = |e: std::io::Error| e.to_string();
    let from = sidecar_of(source);
    let Some(edits) = read_edits(&from)?.map(shared) else {
        return Ok(());
    };
    let copy_others = || {
        let others = files.iter().filter(|file| !file.ends_with(".rrdata"));
        others.into_iter().try_for_each(|file| {
            super::files::copy_new(&source.with_file_name(file), &target.with_file_name(file))
        })
    };
    let state = load_state(source);
    let sidecar = sidecar_of(target);
    let guard = crate::metadata::sidecar::lock_sidecar(&sidecar).map_err(failed)?;
    let here = load_state(target);
    let edits_here = read_edits(&sidecar)?.map(shared);
    let was_fetched = here.remote_updated_at.is_some();
    let has_none = match &edits_here {
        // Not if they were removed here, which goes to the server too.
        None => !was_fetched || here.local_modified_ms.is_none(),
        // Opening a photo already writes such a file.
        Some(edits) => !was_fetched && is_blank(edits),
    };
    if has_none {
        copy_others().map_err(failed)?;
        if edits_here.is_some() {
            // First: with the state below, it would be sent over the edits on the server.
            fs::remove_file(&sidecar).map_err(failed)?;
        }
        // What the server knows of them comes first: without it they would be sent over newer ones.
        // Without their time they are compared once more.
        let state = SyncState {
            local_modified_ms: None,
            ..state
        };
        try_save_state(target, &state).map_err(failed)?;
        // Without the edits, a star given now would go over those on the server.
        let copied = super::files::copy_new(&from, &sidecar);
        return copied.map_err(|e| {
            save_state(target, &here);
            failed(e)
        });
    }
    if edits_here.as_ref() == Some(&edits) {
        return copy_others().map_err(failed);
    }
    let was_sent = state.local_hash.as_deref() == Some(fingerprint(&edits).as_str());
    let is_replaced = was_sent
        && state
            .remote_updated_at
            .zip(here.remote_updated_at)
            .is_some_and(|(sent, now)| !is_older(&now, &sent));
    if is_replaced || is_blank(&edits) {
        return Ok(());
    }
    drop(guard);
    let bytes = fs::read(&from).map_err(failed)?;
    // The same name at a second try.
    let id = blake3::hash(&bytes).to_hex()[..6].to_string();
    let copy =
        crate::library::sidecars::parse_virtual_path(&format!("{}?vc={id}", target.display()));
    let history = |sidecar: &Path| sidecar.with_extension("rrhistory");
    if history(&from).exists() {
        super::files::copy_new(&history(&from), &history(&copy.1)).map_err(failed)?;
    }
    super::files::copy_new(&from, &copy.1).map_err(failed)?;
    number_new_copies(target, &[id]);
    Ok(())
}

pub async fn adopt_upload(
    app_handle: &AppHandle,
    client: &ImmichClient,
    asset_id: &str,
    target: &Path,
    local_sidecar: &Path,
    duplicate: bool,
) -> Result<(), String> {
    adopt_telling(
        client,
        asset_id,
        target,
        local_sidecar,
        duplicate,
        &|news| tell(app_handle, target, news),
    )
    .await
}

async fn adopt_telling(
    client: &ImmichClient,
    asset_id: &str,
    target: &Path,
    local_sidecar: &Path,
    duplicate: bool,
    tell: &(impl Fn(News) + Sync),
) -> Result<(), String> {
    let local = read_edits(local_sidecar)?.map(shared);
    let remote = if duplicate {
        client.metadata(asset_id, EDITS_KEY).await?
    } else {
        None
    };
    // Edits of the photo in the cache that were not sent yet, or that Immich refuses.
    let here = read_edits(&sidecar_of(target))?.map(shared);
    let others = [remote.as_ref().map(|remote| &remote.value), here.as_ref()];
    let has_others = |local: &Value| {
        let mut others = others.iter().flatten();
        others.any(|edits| !is_blank(edits) && *edits != local)
    };
    match local {
        Some(local) if has_others(&local) => {
            write_virtual_copy(target, &local)?;
            tell(News::UploadKeptAsCopy);
            pull_telling(client, asset_id, target, tell).await
        }
        Some(_) => {
            fs::copy(local_sidecar, sidecar_of(target)).map_err(|e| e.to_string())?;
            push_telling(client, asset_id, target, tell)
                .await
                .map(|_| ())
        }
        None => pull_telling(client, asset_id, target, tell).await,
    }
}

pub async fn push(
    app_handle: &AppHandle,
    client: &ImmichClient,
    asset_id: &str,
    source: &Path,
) -> Result<bool, String> {
    push_telling(client, asset_id, source, &|news| {
        tell(app_handle, source, news)
    })
    .await
}

async fn push_telling(
    client: &ImmichClient,
    asset_id: &str,
    source: &Path,
    tell: &(impl Fn(News) + Sync),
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
        // A copy that is made here is noted with it: the next try doesn't make another (#1412).
        apply_remote(source, &remote, tell)?;
        state = load_state(source);
        modified = modified_ms(&sidecar_of(source))?;
        let Some(now) = local_changes(source, &state)? else {
            return Ok(false);
        };
        local = now;
    }

    let updated_at = match client.set_metadata(asset_id, EDITS_KEY, &local).await {
        Ok(updated_at) => updated_at,
        Err(e) if client.owns(asset_id).await == Ok(false) => {
            log::info!("{} belongs to someone else: {e}", source.display());
            let mut state = load_state(source);
            state.shared_by_others = true;
            save_state(source, &state);
            tell(News::StayLocal);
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

/// Edits that could not be sent although the server answers, for example with a key that may not
/// change anything. Each waits for a while or until it changes, and only the first is told (#1412).
/// That begins with the second failure: a server that wakes its disks up answers the next round.
static NOT_SENT: LazyLock<Mutex<HashMap<PathBuf, NotSent>>> = LazyLock::new(Default::default);
const PAUSE: Duration = Duration::from_secs(300);

struct NotSent {
    at: Instant,
    modified: Option<u64>,
    tries: u32,
}

impl NotSent {
    fn waits(&self, source: &Path) -> bool {
        self.tries > 1
            && self.at.elapsed() < PAUSE
            && modified_ms(&sidecar_of(source)).is_ok_and(|modified| modified == self.modified)
    }
}

pub(super) fn forget_not_sent() {
    NOT_SENT.lock().unwrap().clear();
}

async fn send_unsent(app_handle: &AppHandle, session: &Session, waits: bool) {
    let tell = |source: &Path, news: News| tell(app_handle, source, news);
    let status = send_all(
        &session.client,
        &session.cache_dir,
        waits,
        status().offline,
        &tell,
    )
    .await;
    report(app_handle, status);
}

async fn find_unsent(cache_dir: &Path) -> Vec<(String, PathBuf)> {
    let cache_dir = cache_dir.to_path_buf();
    tauri::async_runtime::spawn_blocking(move || unsent_edits(&cache_dir))
        .await
        .unwrap_or_default()
}

/// `waits`: what the server did not take a moment ago is left for later.
async fn send_all(
    client: &ImmichClient,
    cache_dir: &Path,
    waits: bool,
    was_offline: bool,
    tell: &(impl Fn(&Path, News) + Sync),
) -> SyncStatus {
    let mut unsent = find_unsent(cache_dir).await;
    let mut pending = unsent.len();
    {
        let mut not_sent = NOT_SENT.lock().unwrap();
        not_sent.retain(|known, _| {
            !known.starts_with(cache_dir) || unsent.iter().any(|(_, source)| source == known)
        });
        unsent.retain(|(_, source)| {
            !waits || !not_sent.get(source).is_some_and(|edit| edit.waits(source))
        });
    }
    let mut offline = unsent.is_empty() && was_offline && client.version_numbers().await.is_err();
    // A star on 200 photos is 400 questions: several at a time (#1348).
    let mut sent = futures::stream::iter(unsent)
        .map(|(asset_id, source)| async move {
            let modified = modified_ms(&sidecar_of(&source)).ok().flatten();
            let result =
                push_telling(client, &asset_id, &source, &|news| tell(&source, news)).await;
            (source, modified, result)
        })
        .buffer_unordered(super::AT_ONCE);
    while let Some((source, modified, result)) = sent.next().await {
        match result {
            Ok(_) => {
                pending -= 1;
                NOT_SENT.lock().unwrap().remove(&source);
            }
            Err(e) => {
                log::warn!("Could not send edits of {}: {e}", source.display());
                if client.version_numbers().await.is_err() {
                    offline = true;
                    break;
                }
                let is_first = {
                    let mut not_sent = NOT_SENT.lock().unwrap();
                    let tries = not_sent.get(&source).map_or(0, |edit| edit.tries) + 1;
                    let is_told = not_sent
                        .iter()
                        .any(|(known, edit)| edit.tries > 1 && known.starts_with(cache_dir));
                    let edit = NotSent {
                        at: Instant::now(),
                        modified,
                        tries,
                    };
                    not_sent.insert(source.clone(), edit);
                    tries > 1 && !is_told
                };
                if is_first {
                    tell(&source, News::NotSent(&e));
                }
            }
        }
    }
    SyncStatus { offline, pending }
}

/// Before the window closes: everything once more.
pub async fn flush(app_handle: &AppHandle, session: &Session) -> SyncStatus {
    const LIMIT: Duration = Duration::from_secs(8);
    let sent = tokio::time::timeout(LIMIT, send_unsent(app_handle, session, false)).await;
    let mut status = status();
    if sent.is_err() {
        // It ended before it could say what is left.
        status.pending = find_unsent(&session.cache_dir).await.len();
    }
    status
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
                send_unsent(&app_handle, &session, true).await;
            }
        }
    });
}

#[cfg(test)]
pub(super) fn tests_remember(source: &Path, edits: &Value, updated_at: &str, is_current: bool) {
    let modified = modified_ms(&sidecar_of(source)).unwrap();
    let modified = modified.filter(|_| is_current);
    remember(source, modified, edits, Some(updated_at.into()));
}

#[cfg(test)]
pub(super) fn tests_has_changes(source: &Path) -> bool {
    local_changes(source, &load_state(source))
        .unwrap()
        .is_some()
}

#[cfg(test)]
#[path = "rapidroom_sync_tests.rs"]
mod tests;
