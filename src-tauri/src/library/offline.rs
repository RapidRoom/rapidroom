use crate::app::settings::AppSettings;
use crate::library::listing::ImageFile;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};
use tauri::{AppHandle, Manager};

const SNAPSHOT_VERSION: u32 = 1;
const MAX_FOLDER_IMAGES: usize = 5_000;
const MAX_FOLDER_BYTES: u64 = 8 * 1024 * 1024;
const MAX_SNAPSHOT_FILES: usize = 128;
const MAX_TOTAL_BYTES: u64 = 64 * 1024 * 1024;
const MAX_EXIF_VALUE_CHARS: usize = 512;
const EXIF_FIELDS: &[&str] = &[
    "DateTimeOriginal",
    "SubSecTimeOriginal",
    "PhotographicSensitivity",
    "ISOSpeedRatings",
    "ExposureTime",
    "FNumber",
    "FocalLength",
    "Make",
    "Model",
    "Lens",
    "LensMake",
    "LensModel",
];

static SNAPSHOT_WRITES: Mutex<()> = Mutex::new(());

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct FolderSnapshot {
    version: u32,
    pub path: String,
    pub recursive: bool,
    pub captured_at: u64,
    network: bool,
    pub images: Vec<ImageFile>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FolderListing {
    pub images: Vec<ImageFile>,
    pub offline: bool,
    pub snapshot_at: Option<u64>,
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn snapshot_dir(app_handle: &AppHandle) -> Result<PathBuf, String> {
    Ok(app_handle
        .path()
        .app_data_dir()
        .map_err(|error| error.to_string())?
        .join("folder-snapshots"))
}

fn snapshot_file(directory: &Path, path: &str, recursive: bool) -> PathBuf {
    let mode = if recursive { "recursive" } else { "flat" };
    directory.join(format!(
        "{}-{mode}.json",
        blake3::hash(path.as_bytes()).to_hex()
    ))
}

fn read_snapshot(
    directory: &Path,
    path: &str,
    recursive: bool,
) -> Result<Option<FolderSnapshot>, String> {
    let file = snapshot_file(directory, path, recursive);
    let bytes = match fs::read(file) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.to_string()),
    };
    let snapshot: FolderSnapshot =
        serde_json::from_slice(&bytes).map_err(|error| error.to_string())?;
    Ok((snapshot.version == SNAPSHOT_VERSION
        && snapshot.path == path
        && snapshot.recursive == recursive)
        .then_some(snapshot))
}

pub(crate) fn load_snapshot(
    app_handle: &AppHandle,
    path: &str,
    recursive: bool,
) -> Result<Option<FolderSnapshot>, String> {
    read_snapshot(&snapshot_dir(app_handle)?, path, recursive)
}

fn exif_summary(exif: &HashMap<String, String>) -> HashMap<String, String> {
    EXIF_FIELDS
        .iter()
        .filter_map(|key| {
            let value = exif.get(*key)?;
            let value = value.chars().take(MAX_EXIF_VALUE_CHARS).collect::<String>();
            (!value.is_empty()).then(|| ((*key).to_string(), value))
        })
        .collect()
}

fn merge_previous_exif(images: &mut [ImageFile], previous: Option<&FolderSnapshot>) {
    let Some(previous) = previous else {
        return;
    };
    let old = previous
        .images
        .iter()
        .filter_map(|image| {
            Some((
                (image.path.as_str(), image.thumbnail_key.as_deref()),
                image.exif.as_ref(),
            ))
        })
        .collect::<HashMap<_, _>>();
    for image in images {
        if image.exif.is_none()
            && let Some(Some(exif)) =
                old.get(&(image.path.as_str(), image.thumbnail_key.as_deref()))
        {
            image.exif = Some((**exif).clone());
        }
    }
}

fn bounded_bytes(
    snapshot: &mut FolderSnapshot,
    max_images: usize,
    max_bytes: u64,
) -> Result<Vec<u8>, String> {
    snapshot
        .images
        .sort_by(|left, right| left.path.cmp(&right.path));
    snapshot.images.truncate(max_images);
    for image in &mut snapshot.images {
        if let Some(exif) = image.exif.take() {
            let summary = exif_summary(&exif);
            image.exif = (!summary.is_empty()).then_some(summary);
        }
    }

    let mut bytes = serde_json::to_vec(snapshot).map_err(|error| error.to_string())?;
    while bytes.len() as u64 > max_bytes && !snapshot.images.is_empty() {
        let allowed = ((snapshot.images.len() as u64 * max_bytes) / bytes.len() as u64)
            .max(1)
            .min(snapshot.images.len() as u64 - 1) as usize;
        snapshot.images.truncate(allowed);
        bytes = serde_json::to_vec(snapshot).map_err(|error| error.to_string())?;
    }
    if bytes.len() as u64 > max_bytes {
        return Err("A folder snapshot row exceeds the per-folder cache bound".to_string());
    }
    Ok(bytes)
}

fn publish(directory: &Path, file: &Path, bytes: &[u8]) -> Result<(), String> {
    fs::create_dir_all(directory).map_err(|error| error.to_string())?;
    let mut temp = tempfile::NamedTempFile::new_in(directory).map_err(|error| error.to_string())?;
    temp.write_all(bytes).map_err(|error| error.to_string())?;
    temp.persist(file)
        .map_err(|error| error.error.to_string())?;
    Ok(())
}

#[derive(Debug)]
struct SnapshotDiskEntry {
    file: PathBuf,
    captured_at: u64,
    bytes: u64,
    current: bool,
}

fn enforce_limits(
    directory: &Path,
    current: &Path,
    max_files: usize,
    max_bytes: u64,
) -> Result<(), String> {
    let mut entries = Vec::new();
    let read_dir = match fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.to_string()),
    };
    for entry in read_dir.filter_map(Result::ok) {
        let file = entry.path();
        if file.extension().and_then(|value| value.to_str()) != Some("json") {
            continue;
        }
        let Ok(metadata) = entry.metadata() else {
            continue;
        };
        let captured_at = fs::read(&file)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<FolderSnapshot>(&bytes).ok())
            .map_or(0, |snapshot| snapshot.captured_at);
        entries.push(SnapshotDiskEntry {
            captured_at,
            bytes: metadata.len(),
            current: file == current,
            file,
        });
    }
    entries.sort_by(|left, right| {
        left.captured_at
            .cmp(&right.captured_at)
            .then_with(|| left.file.cmp(&right.file))
    });
    let mut total = entries.iter().map(|entry| entry.bytes).sum::<u64>();
    let mut count = entries.len();
    for entry in entries {
        if count <= max_files && total <= max_bytes {
            break;
        }
        if entry.current {
            continue;
        }
        fs::remove_file(&entry.file).map_err(|error| error.to_string())?;
        count -= 1;
        total = total.saturating_sub(entry.bytes);
    }
    Ok(())
}

fn save_snapshot_at(
    directory: &Path,
    path: &str,
    recursive: bool,
    network: bool,
    mut images: Vec<ImageFile>,
    captured_at: u64,
) -> Result<u64, String> {
    let _guard = SNAPSHOT_WRITES
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let file = snapshot_file(directory, path, recursive);
    let previous = read_snapshot(directory, path, recursive)?;
    merge_previous_exif(&mut images, previous.as_ref());
    let mut snapshot = FolderSnapshot {
        version: SNAPSHOT_VERSION,
        path: path.to_string(),
        recursive,
        captured_at,
        network,
        images,
    };
    let bytes = bounded_bytes(&mut snapshot, MAX_FOLDER_IMAGES, MAX_FOLDER_BYTES)?;
    if let Some(previous) = previous
        && previous.path == snapshot.path
        && previous.recursive == snapshot.recursive
        && previous.network == snapshot.network
        && serde_json::to_vec(&previous.images).ok() == serde_json::to_vec(&snapshot.images).ok()
    {
        return Ok(previous.captured_at);
    }
    publish(directory, &file, &bytes)?;
    enforce_limits(directory, &file, MAX_SNAPSHOT_FILES, MAX_TOTAL_BYTES)?;
    Ok(captured_at)
}

pub(crate) fn record_snapshot(
    app_handle: &AppHandle,
    path: &str,
    recursive: bool,
    images: Vec<ImageFile>,
) -> Result<u64, String> {
    save_snapshot_at(
        &snapshot_dir(app_handle)?,
        path,
        recursive,
        crate::library::linux_mounts::is_network_path(Path::new(path)),
        images,
        now_secs(),
    )
}

pub(crate) fn update_snapshot_exif(
    app_handle: &AppHandle,
    path: &str,
    recursive: bool,
    updates: &HashMap<String, HashMap<String, String>>,
) -> Result<(), String> {
    if updates.is_empty() {
        return Ok(());
    }
    let _guard = SNAPSHOT_WRITES
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let directory = snapshot_dir(app_handle)?;
    let Some(mut snapshot) = read_snapshot(&directory, path, recursive)? else {
        return Ok(());
    };
    let before = serde_json::to_vec(&snapshot.images).map_err(|error| error.to_string())?;
    for image in &mut snapshot.images {
        let Some(update) = updates.get(&image.path) else {
            continue;
        };
        let mut exif = image.exif.take().unwrap_or_default();
        exif.extend(update.clone());
        let summary = exif_summary(&exif);
        image.exif = (!summary.is_empty()).then_some(summary);
    }
    if serde_json::to_vec(&snapshot.images).map_err(|error| error.to_string())? == before {
        return Ok(());
    }
    let bytes = bounded_bytes(&mut snapshot, MAX_FOLDER_IMAGES, MAX_FOLDER_BYTES)?;
    let file = snapshot_file(&directory, path, recursive);
    publish(&directory, &file, &bytes)?;
    enforce_limits(&directory, &file, MAX_SNAPSHOT_FILES, MAX_TOTAL_BYTES)
}

fn configured_root(path: &str, settings: &AppSettings) -> bool {
    let normalize = |value: &str| value.trim_end_matches(['/', '\\']);
    let path = normalize(path);
    settings
        .root_folders
        .iter()
        .chain(settings.pinned_folders.iter())
        .chain(settings.last_root_path.iter())
        .any(|root| normalize(root) == path)
}

pub(crate) fn is_offline_error(
    path: &str,
    error: &std::io::Error,
    snapshot: &FolderSnapshot,
    settings: &AppSettings,
) -> bool {
    if snapshot.network || crate::library::linux_mounts::is_network_path(Path::new(path)) {
        return true;
    }
    if error.kind() != std::io::ErrorKind::NotFound {
        return true;
    }
    if configured_root(path, settings) {
        return true;
    }
    Path::new(path)
        .parent()
        .is_none_or(|parent| !parent.is_dir() || fs::read_dir(parent).is_err())
}

pub(crate) fn offline_listing(snapshot: FolderSnapshot) -> FolderListing {
    FolderListing {
        images: snapshot.images,
        offline: true,
        snapshot_at: Some(snapshot.captured_at),
    }
}

pub(crate) fn online_listing(images: Vec<ImageFile>, snapshot_at: Option<u64>) -> FolderListing {
    FolderListing {
        images,
        offline: false,
        snapshot_at,
    }
}

#[tauri::command]
pub async fn clear_offline_snapshots(app_handle: AppHandle) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        let _guard = SNAPSHOT_WRITES
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let directory = snapshot_dir(&app_handle)?;
        match fs::remove_dir_all(directory) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error.to_string()),
        }
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
pub fn get_offline_snapshot_usage(app_handle: AppHandle) -> Result<u64, String> {
    let directory = snapshot_dir(&app_handle)?;
    let entries = match fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(error) => return Err(error.to_string()),
    };
    let mut bytes = 0;
    for entry in entries.filter_map(Result::ok) {
        if entry.path().extension().and_then(|value| value.to_str()) == Some("json") {
            bytes += entry.metadata().map_err(|error| error.to_string())?.len();
        }
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image(path: &str, rating: u8) -> ImageFile {
        let mut image = ImageFile::placeholder(path.to_string(), 123);
        image.size = 456;
        image.rating = rating;
        image.thumbnail_key = Some(format!("key-{path}"));
        image
    }

    #[test]
    fn snapshot_round_trip_skips_unchanged_writes_and_refreshes_reconnect() {
        let directory = tempfile::tempdir().unwrap();
        let path = "/mnt/build/tmp/747/share/photos";
        let first = image(&format!("{path}/a.arw"), 4);
        assert_eq!(
            save_snapshot_at(directory.path(), path, false, true, vec![first.clone()], 10).unwrap(),
            10
        );
        let stored = read_snapshot(directory.path(), path, false)
            .unwrap()
            .unwrap();
        assert_eq!(stored.images.len(), 1);
        assert_eq!(stored.images[0].size, 456);
        assert_eq!(stored.images[0].rating, 4);
        assert_eq!(
            stored.images[0].thumbnail_key.as_deref(),
            first.thumbnail_key.as_deref()
        );

        assert_eq!(
            save_snapshot_at(directory.path(), path, false, true, vec![first.clone()], 20).unwrap(),
            10
        );
        let second = image(&format!("{path}/b.arw"), 2);
        assert_eq!(
            save_snapshot_at(directory.path(), path, false, true, vec![first, second], 30).unwrap(),
            30
        );
        assert_eq!(
            read_snapshot(directory.path(), path, false)
                .unwrap()
                .unwrap()
                .images
                .len(),
            2
        );
    }

    #[test]
    fn exif_is_bounded_to_library_fields_and_survives_unchanged_listings() {
        let directory = tempfile::tempdir().unwrap();
        let path = "/mnt/build/tmp/747/exif";
        let mut with_exif = image(&format!("{path}/a.jpg"), 1);
        with_exif.exif = Some(HashMap::from([
            (
                "DateTimeOriginal".to_string(),
                "2026:12:05 10:00:00".to_string(),
            ),
            ("GPSLatitude".to_string(), "private".to_string()),
        ]));
        save_snapshot_at(directory.path(), path, false, false, vec![with_exif], 10).unwrap();
        let mut relisted = image(&format!("{path}/a.jpg"), 1);
        relisted.exif = None;
        save_snapshot_at(directory.path(), path, false, false, vec![relisted], 20).unwrap();
        let stored = read_snapshot(directory.path(), path, false)
            .unwrap()
            .unwrap();
        let exif = stored.images[0].exif.as_ref().unwrap();
        assert_eq!(exif.get("DateTimeOriginal").unwrap(), "2026:12:05 10:00:00");
        assert!(!exif.contains_key("GPSLatitude"));
    }

    #[test]
    fn per_folder_and_total_limits_evict_only_old_snapshots() {
        let directory = tempfile::tempdir().unwrap();
        let mut bounded = FolderSnapshot {
            version: SNAPSHOT_VERSION,
            path: "/bounded".to_string(),
            recursive: false,
            captured_at: 1,
            network: false,
            images: vec![
                image("/bounded/c.jpg", 0),
                image("/bounded/a.jpg", 0),
                image("/bounded/b.jpg", 0),
            ],
        };
        let bytes = bounded_bytes(&mut bounded, 2, MAX_FOLDER_BYTES).unwrap();
        assert!(bytes.len() as u64 <= MAX_FOLDER_BYTES);
        assert_eq!(
            bounded
                .images
                .iter()
                .map(|image| image.path.as_str())
                .collect::<Vec<_>>(),
            ["/bounded/a.jpg", "/bounded/b.jpg"]
        );

        for (index, name) in ["old", "middle", "new"].iter().enumerate() {
            save_snapshot_at(
                directory.path(),
                &format!("/{name}"),
                false,
                false,
                vec![image(&format!("/{name}/a.jpg"), 0)],
                index as u64 + 1,
            )
            .unwrap();
        }
        let current = snapshot_file(directory.path(), "/new", false);
        enforce_limits(directory.path(), &current, 2, MAX_TOTAL_BYTES).unwrap();
        assert!(
            read_snapshot(directory.path(), "/old", false)
                .unwrap()
                .is_none()
        );
        assert!(
            read_snapshot(directory.path(), "/middle", false)
                .unwrap()
                .is_some()
        );
        assert!(
            read_snapshot(directory.path(), "/new", false)
                .unwrap()
                .is_some()
        );
    }

    #[test]
    fn deleted_folder_is_not_mislabeled_but_disconnected_roots_and_shares_are_offline() {
        let directory = tempfile::tempdir().unwrap();
        let parent = directory.path().join("parent");
        fs::create_dir(&parent).unwrap();
        let deleted = parent.join("deleted");
        let deleted_path = deleted.to_string_lossy().into_owned();
        save_snapshot_at(
            directory.path(),
            &deleted_path,
            false,
            false,
            vec![image(&format!("{deleted_path}/a.jpg"), 0)],
            1,
        )
        .unwrap();
        let snapshot = read_snapshot(directory.path(), &deleted_path, false)
            .unwrap()
            .unwrap();
        let not_found = std::io::Error::new(std::io::ErrorKind::NotFound, "missing");
        let settings = AppSettings::default();
        assert!(!is_offline_error(
            &deleted_path,
            &not_found,
            &snapshot,
            &settings
        ));

        let root_settings = AppSettings {
            root_folders: vec![deleted_path.clone()],
            ..AppSettings::default()
        };
        assert!(is_offline_error(
            &deleted_path,
            &not_found,
            &snapshot,
            &root_settings
        ));
        assert!(is_offline_error(
            &deleted_path,
            &std::io::Error::new(std::io::ErrorKind::PermissionDenied, "unreadable"),
            &snapshot,
            &settings,
        ));

        let missing_parent = parent.join("unplugged").join("photos");
        let missing_path = missing_parent.to_string_lossy().into_owned();
        save_snapshot_at(directory.path(), &missing_path, false, false, vec![], 1).unwrap();
        let missing = read_snapshot(directory.path(), &missing_path, false)
            .unwrap()
            .unwrap();
        assert!(is_offline_error(
            &missing_path,
            &not_found,
            &missing,
            &settings
        ));
    }
}
