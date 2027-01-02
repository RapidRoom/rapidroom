use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use tauri::AppHandle;
use tokio::sync::Semaphore;

use super::{is_placeholder, registry, session};

const SMALL: u32 = 480;
const MEDIUM: u32 = 1280;
const MAX_DOWNLOADS: usize = 6;

/// The pictures that are on their way, and for whom: a photo and its virtual copies share one (#1409).
static IN_FLIGHT: LazyLock<Mutex<HashMap<String, Vec<String>>>> = LazyLock::new(Default::default);

fn is_first_to_want(asset_id: &str, path: &str) -> bool {
    let mut in_flight = IN_FLIGHT.lock().unwrap();
    let wanted_for = in_flight.entry(asset_id.to_string()).or_default();
    wanted_for.push(path.to_string());
    wanted_for.len() == 1
}

/// A photo that was replaced or turned in Immich gets a new picture (#1411).
pub(super) fn cache_files(folder: &Path, asset_id: &str) -> [PathBuf; 2] {
    let picture = registry::picture(asset_id).map_or_else(String::new, |thumbhash| {
        format!("_{}", &blake3::hash(thumbhash.as_bytes()).to_hex()[..8])
    });
    ["small", "medium"].map(|size| folder.join(format!("immich_{asset_id}{picture}_{size}.jpg")))
}

pub fn placeholder_thumbnail(
    app_handle: &AppHandle,
    path_str: &str,
    thumb_cache_dir: &Path,
) -> Option<Option<(String, String)>> {
    let (source, _) = crate::library::sidecars::parse_virtual_path(path_str);
    if !is_placeholder(&source) {
        return None;
    }
    let asset_id = registry::get(&source)?.listed_asset_id;
    let [small, medium] = cache_files(thumb_cache_dir, &asset_id);
    let as_strings = |small: &Path, medium: &Path| {
        (
            small.to_string_lossy().into_owned(),
            medium.to_string_lossy().into_owned(),
        )
    };
    if small.exists() && medium.exists() {
        crate::app::storage::mark_used(&small);
        return Some(Some(as_strings(&small, &medium)));
    }

    if !is_first_to_want(&asset_id, path_str) {
        return Some(None);
    }

    let app_handle = app_handle.clone();
    tauri::async_runtime::spawn(async move {
        let result = fetch(&app_handle, &asset_id, &small, &medium).await;
        let wanted_for = IN_FLIGHT.lock().unwrap().remove(&asset_id);
        match result {
            Ok(()) => {
                let (small, medium) = as_strings(&small, &medium);
                let settings =
                    crate::app::settings::load_settings(app_handle.clone()).unwrap_or_default();
                for path_str in wanted_for.unwrap_or_default() {
                    let Some((rating, is_edited)) =
                        crate::library::listing::rating_and_edited(&path_str, &settings)
                    else {
                        continue;
                    };
                    crate::library::thumbnails::emit_thumbnail_generated(
                        &app_handle,
                        &path_str,
                        &small,
                        &medium,
                        rating,
                        is_edited,
                    );
                }
            }
            Err(e) => log::warn!("Immich thumbnail for {asset_id} failed: {e}"),
        }
    });
    Some(None)
}

async fn fetch(
    app_handle: &AppHandle,
    asset_id: &str,
    small: &Path,
    medium: &Path,
) -> Result<(), String> {
    static DOWNLOADS: LazyLock<Semaphore> = LazyLock::new(|| Semaphore::new(MAX_DOWNLOADS));
    let _permit = DOWNLOADS.acquire().await.map_err(|e| e.to_string())?;
    let session = session(app_handle)?;
    let bytes = session.client.thumbnail(asset_id, "preview").await?;
    let small = small.to_path_buf();
    let medium = medium.to_path_buf();
    tokio::task::spawn_blocking(move || {
        let image = image::load_from_memory(&bytes).map_err(|e| e.to_string())?;
        for (target, size) in [(&small, SMALL), (&medium, MEDIUM)] {
            let resized = if image.width().max(image.height()) > size {
                image.thumbnail(size, size)
            } else {
                image.clone()
            };
            let mut encoded = Vec::new();
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut encoded, 85)
                .encode_image(&resized.to_rgb8())
                .map_err(|e| e.to_string())?;
            crate::library::file_ops::write_file_atomic(target, &encoded)
                .map_err(|e| e.to_string())?;
            crate::app::storage::record_thumbnail_write(encoded.len() as u64);
        }
        Ok::<(), String>(())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;

    // #1409: the one that asked second stayed without a picture.
    #[test]
    fn a_virtual_copy_gets_the_picture_that_is_fetched_for_its_photo() {
        assert!(is_first_to_want("asset", "/cache/IMG.ARW"));
        assert!(!is_first_to_want("asset", "/cache/IMG.ARW?vc=a1b2c3"));
        let wanted_for = IN_FLIGHT.lock().unwrap().remove("asset").unwrap();
        assert_eq!(wanted_for, ["/cache/IMG.ARW", "/cache/IMG.ARW?vc=a1b2c3"]);
    }
}
