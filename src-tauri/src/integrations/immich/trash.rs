use serde_json::json;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use tauri::{AppHandle, Emitter};

use super::client::ImmichClient;
use super::{registry, session};
use crate::library::rapidroom_file_ops::insert_virtual_copy_files;

pub fn trash_remote(
    app_handle: &AppHandle,
    paths: Vec<String>,
    whole_stack: bool,
) -> Result<Vec<String>, String> {
    let (remote, local): (Vec<_>, Vec<_>) = paths.into_iter().partition(|p| {
        !p.contains("?vc=")
            && registry::get(&crate::library::sidecars::parse_virtual_path(p).0).is_some()
    });
    if remote.is_empty() {
        return Ok(local);
    }
    let session = match session(app_handle) {
        Ok(session) => session,
        Err(e) => {
            let _ = app_handle.emit("immich-trash", json!({ "error": e }));
            return Ok(local);
        }
    };

    let mut ids = Vec::new();
    let mut sources = Vec::new();
    for path in &remote {
        let (source, _) = crate::library::sidecars::parse_virtual_path(path);
        let Some(entry) = registry::get(&source) else {
            continue;
        };
        for id in [entry.asset_id, entry.listed_asset_id] {
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
        registry::remove(&source);
        sources.push(source);
    }
    registry::mark_trashing(&ids);

    let app_handle = app_handle.clone();
    tauri::async_runtime::spawn(async move {
        let mut ids = ids;
        let result = trash_assets(&session.client, &mut ids, whole_stack).await;
        registry::done_trashing(&ids);
        match &result {
            Ok(()) => {
                for source in &sources {
                    if let Some(folder) = source.parent()
                        && folder.parent() == Some(session.cache_dir.as_path())
                    {
                        remove_cached(source, folder);
                    }
                }
            }
            Err(e) => {
                log::error!("Could not move images to Immich's trash: {e}");
                let _ = app_handle.emit("immich-trash", json!({ "error": e }));
            }
        }
        let _ = app_handle.emit("immich-library-changed", json!({}));
    });
    Ok(local)
}

/// What was made here from the photo goes to the trash of this computer with its edits, or stays (#1301).
fn remove_cached(source: &Path, folder: &Path) {
    let only_here = only_here(source);
    if only_here.is_empty() || crate::library::rapidroom_delete::system_trash(&only_here).is_ok() {
        let _ = std::fs::remove_dir_all(folder);
    }
}

/// Immich has none of these: the photos made here, and the virtual copies with their History (#1409).
pub(super) fn only_here(source: &Path) -> Vec<PathBuf> {
    let made_here = super::files::made_here(source);
    let mut all = HashSet::from_iter(super::files::with_companions(&made_here));
    for copy in super::commands::virtual_copies(source) {
        let (_, sidecar) = crate::library::sidecars::parse_virtual_path(&copy);
        insert_virtual_copy_files(&mut all, sidecar);
    }
    all.into_iter().collect()
}

async fn trash_assets(
    client: &ImmichClient,
    ids: &mut Vec<String>,
    whole_stack: bool,
) -> Result<(), String> {
    if whole_stack {
        for stack in client.stacks().await? {
            if stack.assets.iter().any(|a| ids.contains(&a.id)) {
                for asset in stack.assets {
                    if !ids.contains(&asset.id) {
                        ids.push(asset.id);
                    }
                }
            }
        }
    }
    client.trash(ids).await
}
