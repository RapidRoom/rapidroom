use serde::Serialize;
use std::collections::HashMap;
use std::path::Path;
use tauri::AppHandle;

use super::client::{Album, ImmichClient, Stack, TimelineMonth};
use super::config::{self, ApiKeyInfo};
use super::media::{self, LinkedMedia, MediaRef, Original};
use super::{MIN_VERSION, files, registry, reset_session, resolve, session, sync};
use crate::library::listing::ImageFile;

#[tauri::command]
pub async fn immich_media_refs(paths: Vec<String>, app_handle: AppHandle) -> Vec<Option<MediaRef>> {
    media::refs(&app_handle, &paths)
}

#[tauri::command]
pub async fn immich_link_media(
    media: Vec<LinkedMedia>,
    app_handle: AppHandle,
) -> Vec<Option<Original>> {
    media::link(&app_handle, &media)
}

/// For the question before a delete (#1423). `whole_stack` as in `trash_remote`.
#[tauri::command]
pub fn immich_stands_for_two(paths: Vec<String>, whole_stack: bool) -> bool {
    let source = |path: &String| crate::library::sidecars::parse_virtual_path(path).0;
    paths
        .iter()
        .any(|path| registry::stands_for_two(&source(path), whole_stack))
}

#[tauri::command]
pub fn immich_cancel_download(path: String) {
    files::cancel_download(Path::new(&path));
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionInfo {
    pub version: String,
    pub user_name: String,
    pub user_email: String,
}

#[tauri::command]
pub fn immich_get_api_key(app_handle: AppHandle) -> ApiKeyInfo {
    config::load_api_key(&app_handle)
}

#[tauri::command]
pub fn immich_set_api_key(api_key: String, app_handle: AppHandle) -> Result<ApiKeyInfo, String> {
    let info = config::save_api_key(&app_handle, &api_key)?;
    reset_session(true);
    Ok(info)
}

#[tauri::command]
pub async fn immich_test_connection(
    server_url: String,
    api_key: String,
) -> Result<ConnectionInfo, String> {
    let client = ImmichClient::new(&server_url, &api_key)?;
    let version = client.version_numbers().await?;
    let version_text = format!("{}.{}.{}", version.0, version.1, version.2);
    if version < MIN_VERSION {
        return Err(format!(
            "Immich {version_text} is too old. RapidRAW needs Immich {}.{}.{} or newer.",
            MIN_VERSION.0, MIN_VERSION.1, MIN_VERSION.2
        ));
    }
    let user = client.me().await?;
    Ok(ConnectionInfo {
        version: version_text,
        user_name: user.name,
        user_email: user.email,
    })
}

#[tauri::command]
pub async fn immich_list_albums(app_handle: AppHandle) -> Result<Vec<Album>, String> {
    let session = session(&app_handle)?;
    let mut albums = session.client.albums().await?;
    albums.sort_by_key(|a| a.album_name.to_lowercase());
    Ok(albums)
}

#[tauri::command]
pub async fn immich_create_album(app_handle: AppHandle, name: String) -> Result<Album, String> {
    let session = session(&app_handle)?;
    session.client.create_album(name.trim()).await
}

#[tauri::command]
pub async fn immich_timeline(app_handle: AppHandle) -> Result<Vec<TimelineMonth>, String> {
    session(&app_handle)?.client.timeline_months().await
}

#[tauri::command]
pub fn immich_prepare_export(
    album: String,
    with_original: bool,
    app_handle: AppHandle,
) -> Result<String, String> {
    super::uploads::prepare_export(&app_handle, &album, with_original)
        .map(|folder| folder.to_string_lossy().into_owned())
}

#[tauri::command]
pub fn immich_finish_export(folder: String) {
    super::uploads::finish_export(Path::new(&folder));
}

/// Returns the photos that the album kept.
#[tauri::command]
pub async fn immich_remove_from_album(
    album_id: String,
    paths: Vec<String>,
    app_handle: AppHandle,
) -> Result<Vec<String>, String> {
    let session = session(&app_handle)?;
    let photos: Vec<(String, String)> = paths
        .into_iter()
        .filter(|path| !path.contains("?vc="))
        .filter_map(|path| {
            let entry = registry::get(&crate::library::sidecars::parse_virtual_path(&path).0)?;
            Some((path, entry.listed_asset_id))
        })
        .collect();
    if photos.is_empty() {
        return Ok(Vec::new());
    }
    take_out(&session.client, &album_id, photos).await
}

pub(super) async fn take_out(
    client: &ImmichClient,
    album_id: &str,
    photos: Vec<(String, String)>,
) -> Result<Vec<String>, String> {
    // The list shows a stack as one photo, and every version of it can be in the album (#1308).
    let stacks = client.stacks().await?;
    let ids = photos.iter().map(|(_, id)| id.clone()).collect();
    let refused = client
        .remove_from_album(album_id, &with_stacks(ids, &stacks))
        .await?;
    let refused = with_stacks(refused, &stacks);
    Ok(photos
        .into_iter()
        .filter(|(_, id)| refused.contains(id))
        .map(|(path, _)| path)
        .collect())
}

#[tauri::command]
pub async fn immich_flush(app_handle: AppHandle) -> sync::SyncStatus {
    match super::current_session() {
        Some(session) => sync::flush(&app_handle, &session).await,
        None => sync::status(),
    }
}

/// The stars, flags, labels and keywords that `paths` have on the server, before an action replaces
/// them: its Undo brings back what was there (#1348). A photo is left out if nobody could say.
#[tauri::command]
pub async fn immich_read_values(paths: Vec<String>) -> Result<Vec<ImageFile>, String> {
    let (downloaded, others): (Vec<String>, Vec<String>) =
        tauri::async_runtime::spawn_blocking(move || {
            super::fetch_edits_of(&paths);
            let source = |path: &String| crate::library::sidecars::parse_virtual_path(path).0;
            paths
                .into_iter()
                .filter(|path| super::is_known(&source(path)))
                .partition(|path| source(path).exists())
        })
        .await
        .map_err(|e| e.to_string())?;
    let mut files = crate::library::albums::get_album_images(downloaded, None).await?;
    files.extend(
        others
            .into_iter()
            .map(|path| placeholder_file(path, None, None)),
    );
    Ok(files)
}

#[tauri::command]
pub fn immich_sync_status() -> sync::SyncStatus {
    sync::status()
}

#[tauri::command]
pub async fn immich_get_images(
    filter: resolve::Filter,
    app_handle: AppHandle,
) -> Result<Vec<ImageFile>, String> {
    let session = session(&app_handle)?;
    let resolved = resolve::listing(&session.client, &filter, &session.cache_dir).await?;

    super::ask_again(resolved.iter().map(|item| item.path.as_path()));
    let mut local_paths = Vec::new();
    let mut placeholders = Vec::new();
    for item in resolved {
        for made in files::made_here(&item.path) {
            local_paths.extend(virtual_copies(&made));
            local_paths.push(made.to_string_lossy().into_owned());
        }
        if item.path.exists() {
            files::note_original(&item.path);
            local_paths.extend(with_virtual_copies(&item.path));
        } else {
            placeholders.extend(placeholder_files(&item));
        }
        registry::insert(item.path, item.image);
    }

    let mut files = crate::library::albums::get_album_images(local_paths, None).await?;
    files.extend(placeholders);
    Ok(files)
}

/// A photo that is not downloaded and its virtual copies, which are still here (#1409).
fn placeholder_files(item: &resolve::Resolved) -> Vec<ImageFile> {
    with_virtual_copies(&item.path)
        .into_iter()
        .map(|path| {
            let modified = item.file_modified_at.as_deref();
            placeholder_file(path, modified, item.capture_exif.clone())
        })
        .collect()
}

fn placeholder_file(
    path: String,
    file_modified_at: Option<&str>,
    capture_exif: Option<HashMap<String, String>>,
) -> ImageFile {
    let modified = file_modified_at
        .and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok())
        .map(|t| t.timestamp().max(0) as u64)
        .unwrap_or(0);
    let mut file = crate::library::listing::remote_placeholder_file(path, modified);
    file.exif = capture_exif;
    file
}

fn with_stacks(ids: Vec<String>, stacks: &[Stack]) -> Vec<String> {
    let mut all = ids.clone();
    for stack in stacks {
        if stack.assets.iter().any(|asset| ids.contains(&asset.id)) {
            all.extend(stack.assets.iter().map(|asset| asset.id.clone()));
        }
    }
    all.sort();
    all.dedup();
    all
}

pub(super) fn with_virtual_copies(photo: &Path) -> Vec<String> {
    let mut paths = virtual_copies(photo);
    paths.push(photo.to_string_lossy().into_owned());
    paths
}

pub(super) fn virtual_copies(path: &Path) -> Vec<String> {
    let (Some(folder), Some(name)) = (path.parent(), path.file_name()) else {
        return Vec::new();
    };
    let name = name.to_string_lossy();
    let Ok(files) = std::fs::read_dir(folder) else {
        return Vec::new();
    };
    files
        .flatten()
        .filter_map(|file| {
            let file_name = file.file_name().to_string_lossy().into_owned();
            match crate::library::sidecars::parse_sidecar_name(&file_name) {
                Some((base, Some(id))) if base == name => {
                    Some(format!("{}?vc={id}", path.display()))
                }
                _ => None,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_photo_leaves_the_album_with_every_version_of_its_stack() {
        let id = |n: u8| format!("00000000-0000-0000-0000-00000000000{n}");
        let stack = |ids: &[u8]| -> Stack {
            let asset = |n: &u8| serde_json::json!({ "id": id(*n), "type": "IMAGE", "originalFileName": "a.jpg" });
            let assets: Vec<_> = ids.iter().map(asset).collect();
            serde_json::from_value(
                serde_json::json!({ "primaryAssetId": id(ids[0]), "assets": assets }),
            )
            .unwrap()
        };
        let stacks = [stack(&[1, 2, 3]), stack(&[4, 5])];
        let ids = with_stacks(vec![id(1), id(6)], &stacks);
        assert_eq!(ids, [id(1), id(2), id(3), id(6)]);
    }

    // #1409: "Clear" and the limit of the cache remove the photo, never a copy of it.
    #[test]
    fn virtual_copies_stay_listed_when_the_photo_is_not_downloaded() {
        let dir = tempfile::tempdir().unwrap();
        let photo = dir.path().join("IMG_1.ARW");
        for (name, rating) in [("IMG_1.ARW.rrdata", 1), ("IMG_1.ARW.a1b2c3.rrdata", 4)] {
            let edits = format!(r#"{{"rating": {rating}}}"#);
            std::fs::write(dir.path().join(name), edits).unwrap();
        }
        let item = resolve::Resolved {
            path: photo.clone(),
            image: registry::RemoteImage {
                asset_id: "a".into(),
                listed_asset_id: "a".into(),
                album_id: None,
            },
            file_modified_at: None,
            capture_exif: None,
        };
        let listed: Vec<_> = placeholder_files(&item)
            .into_iter()
            .map(|file| serde_json::to_value(file).unwrap())
            .map(|file| {
                let is_placeholder = file["is_cloud_placeholder"] == true;
                (file["path"].clone(), file["rating"].clone(), is_placeholder)
            })
            .collect();
        let path = photo.to_string_lossy();
        let expected = [
            (format!("{path}?vc=a1b2c3").into(), 4.into(), true),
            (path.into_owned().into(), 1.into(), true),
        ];
        assert_eq!(listed, expected);
    }

    // #1302: the star is in the file of its edits, also before the photo is downloaded.
    #[test]
    fn a_photo_that_is_not_downloaded_shows_its_star() {
        let dir = tempfile::tempdir().unwrap();
        let photo = dir.path().join("IMG_1.ARW");
        let path = photo.to_string_lossy().into_owned();
        assert_eq!(placeholder_file(path.clone(), None, None).rating, 0);
        std::fs::write(dir.path().join("IMG_1.ARW.rrdata"), r#"{"rating": 4}"#).unwrap();
        let file = placeholder_file(path, None, None);
        let file = serde_json::to_value(file).unwrap();
        assert_eq!(file["rating"], 4);
        assert_eq!(file["is_cloud_placeholder"], true);
    }
}
