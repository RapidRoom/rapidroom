use serde_json::json;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use tauri::{AppHandle, Emitter};

use super::client::ImmichClient;
use super::{registry, session};
use crate::library::rapidroom_file_ops::insert_virtual_copy_files;

/// The frontend knows these words: the message about it has been shown already.
pub const NOT_TRASHED: &str = "Immich did not delete the photos, so nothing was deleted";

/// What is left to do on this computer once Immich has moved its photos to its trash.
pub struct RemoteTrash {
    /// The other files of the selection.
    pub local: Vec<String>,
    sources: Vec<PathBuf>,
    cache_dir: PathBuf,
}

impl RemoteTrash {
    pub fn remove_cached(self, app_handle: &AppHandle) {
        for source in &self.sources {
            if let Some(folder) = source.parent()
                && folder.parent() == Some(self.cache_dir.as_path())
            {
                remove_cached(source, folder);
            }
        }
        if !self.sources.is_empty() {
            let _ = app_handle.emit("immich-library-changed", json!({}));
        }
    }
}

/// Waits for the answer: nothing is deleted here when Immich refuses (#1416).
pub fn trash_remote(
    app_handle: &AppHandle,
    paths: Vec<String>,
    whole_stack: bool,
) -> Result<RemoteTrash, String> {
    let (remote, local): (Vec<_>, Vec<_>) = paths.into_iter().partition(|p| {
        !p.contains("?vc=")
            && registry::get(&crate::library::sidecars::parse_virtual_path(p).0).is_some()
    });
    let mut trash = RemoteTrash {
        local,
        sources: remote
            .iter()
            .map(|path| crate::library::sidecars::parse_virtual_path(path).0)
            .collect(),
        cache_dir: PathBuf::new(),
    };
    if trash.sources.is_empty() {
        return Ok(trash);
    }
    let result = session(app_handle).and_then(|session| {
        trash.cache_dir = session.cache_dir.clone();
        tokio::task::block_in_place(|| {
            tauri::async_runtime::block_on(send(&session.client, &trash.sources, whole_stack))
        })
    });
    result.map(|()| trash).map_err(|e| {
        log::error!("Could not move images to Immich's trash: {e}");
        let _ = app_handle.emit("immich-trash", json!({ "error": e }));
        NOT_TRASHED.to_string()
    })
}

/// A photo that Immich refuses to delete stays a photo of Immich.
pub(super) async fn send(
    client: &ImmichClient,
    sources: &[PathBuf],
    whole_stack: bool,
) -> Result<(), String> {
    let mut ids = Vec::new();
    for entry in sources.iter().filter_map(|source| registry::get(source)) {
        for id in [entry.asset_id, entry.listed_asset_id] {
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
    }
    trash_assets(client, ids, whole_stack).await?;
    for source in sources {
        registry::remove(source);
    }
    Ok(())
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
    mut ids: Vec<String>,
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
    client.trash(&ids).await
}
