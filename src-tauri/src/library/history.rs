use crate::library::sidecars::{parse_virtual_path, resolve_for_editor, virtual_copy};
use crate::metadata::history::{self, Snapshot};
use crate::metadata::sidecar::{ImageMetadata, SIDECAR_VERSION, try_load_sidecar, update_sidecar};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use tauri::AppHandle;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryEntry {
    id: String,
    at: i64,
    kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    label: Option<String>,
    keys: Vec<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SnapshotEntry {
    id: String,
    name: String,
    at: i64,
}

fn stored(path: &str) -> Result<ImageMetadata, String> {
    try_load_sidecar(&parse_virtual_path(path).1).map_err(|e| e.to_string())
}

fn steps(path: &str) -> Result<(Value, history::Log), String> {
    let (source_path, sidecar_path) = parse_virtual_path(path);
    let current = stored(path)?.adjustments;
    let log = history::steps(&source_path, &sidecar_path, &current);
    Ok((current, log))
}

fn state_after(path: &str, id: &str) -> Result<Value, String> {
    let (current, log) = steps(path)?;
    history::state_after(&current, &log.steps, &log.blobs, id)
        .ok_or_else(|| format!("No history step {} for {}", id, path))
}

#[tauri::command]
pub async fn history_list(path: String) -> Result<Vec<HistoryEntry>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let steps = steps(&path)?.1.steps.into_iter();
        Ok(steps
            .map(|step| HistoryEntry {
                keys: step.changes.into_keys().collect(),
                id: step.id,
                at: step.at,
                kind: step.kind,
                label: step.label,
            })
            .collect())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn history_state(path: String, id: String) -> Result<Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let (source_path, _) = parse_virtual_path(&path);
        let mut adjustments = state_after(&path, &id)?;
        resolve_for_editor(&mut adjustments, &source_path);
        Ok(adjustments)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command(async)]
pub fn history_clear(path: String) -> Result<(), String> {
    let (source_path, sidecar_path) = parse_virtual_path(&path);
    let current = stored(&path)?.adjustments;
    history::clear(&source_path, &sidecar_path, &current);
    Ok(())
}

#[tauri::command]
pub async fn snapshot_list(path: String) -> Result<Vec<SnapshotEntry>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        Ok(stored(&path)?
            .snapshots
            .into_iter()
            .map(|snapshot| SnapshotEntry {
                id: snapshot.id,
                name: snapshot.name,
                at: snapshot.at,
            })
            .collect())
    })
    .await
    .map_err(|e| e.to_string())?
}

fn add_snapshot(
    path: &str,
    name: String,
    adjustments: Option<Value>,
) -> Result<SnapshotEntry, String> {
    let (source_path, sidecar_path) = parse_virtual_path(path);
    let mut created = None;
    update_sidecar(&sidecar_path, &source_path, |metadata| {
        let mut adjustments = adjustments.unwrap_or_else(|| metadata.adjustments.clone());
        history::stash(&mut adjustments, &mut metadata.blobs);
        let at = history::now_ms();
        let id = history::unique_id("s", at, |id| {
            metadata.snapshots.iter().any(|snapshot| snapshot.id == id)
        });
        metadata.snapshots.push(Snapshot {
            id: id.clone(),
            version: SIDECAR_VERSION,
            name: name.clone(),
            at,
            adjustments,
            extra: Map::new(),
        });
        created = Some(SnapshotEntry {
            id,
            name: name.clone(),
            at,
        });
    })
    .map_err(|e| e.to_string())?;
    created.ok_or_else(|| format!("Could not create a snapshot for {}", path))
}

#[tauri::command(async)]
pub fn snapshot_create(
    path: String,
    name: String,
    adjustments: Option<Value>,
) -> Result<SnapshotEntry, String> {
    add_snapshot(&path, name, adjustments)
}

#[tauri::command(async)]
pub fn snapshot_from_step(
    path: String,
    step_id: String,
    name: String,
) -> Result<SnapshotEntry, String> {
    let adjustments = state_after(&path, &step_id)?;
    add_snapshot(&path, name, Some(adjustments))
}

fn edit_snapshot(
    path: &str,
    id: &str,
    edit: impl FnOnce(&mut ImageMetadata, usize),
) -> Result<(), String> {
    let (source_path, sidecar_path) = parse_virtual_path(path);
    let mut found = false;
    update_sidecar(&sidecar_path, &source_path, |metadata| {
        if let Some(at) = metadata.snapshots.iter().position(|s| s.id == id) {
            found = true;
            edit(metadata, at);
        }
    })
    .map_err(|e| e.to_string())?;
    if found {
        Ok(())
    } else {
        Err(format!("No snapshot {} for {}", id, path))
    }
}

#[tauri::command(async)]
pub fn snapshot_rename(path: String, id: String, name: String) -> Result<(), String> {
    edit_snapshot(&path, &id, |metadata, at| {
        metadata.snapshots[at].name = name
    })
}

/// What an update of a snapshot replaces: its name stays.
#[derive(Serialize, Deserialize)]
pub struct SnapshotContent {
    version: u32,
    at: i64,
    adjustments: Value,
}

fn replace_content(
    metadata: &mut ImageMetadata,
    at: usize,
    mut content: SnapshotContent,
) -> SnapshotContent {
    let snapshot = &metadata.snapshots[at];
    let mut before = SnapshotContent {
        version: snapshot.version,
        at: snapshot.at,
        adjustments: snapshot.adjustments.clone(),
    };
    // Masks that only this snapshot has leave the file with it.
    history::resolve(&mut before.adjustments, &metadata.blobs);
    history::stash(&mut content.adjustments, &mut metadata.blobs);
    let snapshot = &mut metadata.snapshots[at];
    snapshot.adjustments = content.adjustments;
    snapshot.version = content.version;
    snapshot.at = content.at;
    before
}

#[derive(Serialize)]
pub struct SnapshotUpdated {
    at: i64,
    before: Option<SnapshotContent>,
}

#[tauri::command(async)]
pub fn snapshot_update(path: String, id: String) -> Result<SnapshotUpdated, String> {
    let mut updated = SnapshotUpdated {
        at: history::now_ms(),
        before: None,
    };
    edit_snapshot(&path, &id, |metadata, at| {
        // Two updates must not look the same to their undo steps.
        updated.at = updated.at.max(metadata.snapshots[at].at + 1);
        let content = SnapshotContent {
            version: SIDECAR_VERSION,
            at: updated.at,
            adjustments: metadata.adjustments.clone(),
        };
        updated.before = Some(replace_content(metadata, at, content));
    })?;
    Ok(updated)
}

/// Undo and redo of an update: gives what it replaced, or nothing when the snapshot was updated since.
#[tauri::command(async)]
pub fn snapshot_put_back(
    path: String,
    id: String,
    expected_at: i64,
    content: SnapshotContent,
) -> Result<Option<SnapshotContent>, String> {
    let mut before = None;
    edit_snapshot(&path, &id, |metadata, at| {
        if metadata.snapshots[at].at == expected_at {
            before = Some(replace_content(metadata, at, content));
        }
    })?;
    Ok(before)
}

#[tauri::command(async)]
pub fn snapshot_delete(path: String, id: String) -> Result<(), String> {
    edit_snapshot(&path, &id, |metadata, at| {
        metadata.snapshots.remove(at);
    })
}

fn snapshot_adjustments(path: &str, id: &str) -> Result<Value, String> {
    history::snapshot_adjustments(&stored(path)?, id)
        .ok_or_else(|| format!("No snapshot {} for {}", id, path))
}

#[tauri::command]
pub async fn snapshot_state(path: String, id: String) -> Result<Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let (source_path, _) = parse_virtual_path(&path);
        let mut adjustments = snapshot_adjustments(&path, &id)?;
        resolve_for_editor(&mut adjustments, &source_path);
        Ok(adjustments)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command(async)]
pub fn snapshot_to_virtual_copy(
    path: String,
    id: String,
    target_album_id: Option<String>,
    app_handle: AppHandle,
) -> Result<String, String> {
    let adjustments = snapshot_adjustments(&path, &id)?;
    virtual_copy(&path, Some(adjustments), target_album_id, &app_handle)
}

#[cfg(test)]
mod undo_tests {
    use super::*;
    use serde_json::json;

    fn current(path: &str) -> (String, i64, Value) {
        let metadata = stored(path).unwrap();
        let [snapshot] = metadata.snapshots.as_slice() else {
            panic!("one snapshot")
        };
        let adjustments = history::snapshot_adjustments(&metadata, &snapshot.id).unwrap();
        (snapshot.name.clone(), snapshot.at, adjustments)
    }

    #[test]
    fn undo_of_a_snapshot_update_brings_back_the_old_edit_with_its_mask() {
        let root = tempfile::tempdir().unwrap();
        let photo = root.path().join("a.jpg");
        std::fs::write(&photo, b"photo").unwrap();
        let path = photo.to_string_lossy().into_owned();
        let sidecar = parse_virtual_path(&path).1;
        let edit =
            |exposure: f64, mask: &str| json!({"exposure": exposure, "mask": mask.repeat(20_000)});
        let set = |adjustments: Value| {
            crate::metadata::sidecar::update_sidecar_file(&sidecar, |m| {
                m.adjustments = adjustments
            })
            .unwrap();
        };
        set(edit(1.0, "a"));
        let id = snapshot_create(path.clone(), "Warm".into(), None)
            .unwrap()
            .id;
        let old = current(&path);
        set(edit(2.0, "b"));
        let updated = snapshot_update(path.clone(), id.clone()).unwrap();
        let new = current(&path);
        assert_eq!((updated.at, new.2["exposure"].as_f64()), (new.1, Some(2.0)));
        // The old mask has left the file.
        assert!(
            !std::fs::read_to_string(&sidecar)
                .unwrap()
                .contains(&"a".repeat(1000))
        );

        let put_back = |expected_at: i64, content: SnapshotContent| {
            snapshot_put_back(path.clone(), id.clone(), expected_at, content).unwrap()
        };
        set(edit(3.0, "c"));
        let redo = put_back(updated.at, updated.before.unwrap()).unwrap();
        assert_eq!(current(&path), old);
        assert_eq!(stored(&path).unwrap().adjustments["exposure"], 3.0);

        // A name given since stays.
        snapshot_rename(path.clone(), id.clone(), "Cold".into()).unwrap();
        let undo = put_back(old.1, redo).unwrap();
        assert_eq!(current(&path), ("Cold".into(), new.1, new.2));

        // Updated again since: that stays.
        let newer = snapshot_update(path.clone(), id.clone()).unwrap();
        assert!(newer.at > new.1);
        assert!(put_back(new.1, undo).is_none());
        assert_eq!(current(&path).2["exposure"], 3.0);
    }
}
