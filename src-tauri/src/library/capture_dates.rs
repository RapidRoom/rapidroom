use crate::library::file_transfer::{self, BundleMovePlan, PlannedFileMove};
use crate::library::rapidroom_file_ops::MoveOutcome;
use crate::library::sidecars::parse_virtual_path;
use crate::metadata::exif_processing;
use chrono::{DateTime, Datelike, Duration, NaiveDate, NaiveDateTime, Utc};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use tauri::AppHandle;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectiveCapture {
    pub wall: NaiveDateTime,
    pub instant: DateTime<Utc>,
}

pub fn normalize_capture_override(value: &str) -> Option<String> {
    let text = value.trim();
    for format in [
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%d %H:%M:%S%.f",
        "%Y:%m:%d %H:%M:%S%.f",
        "%Y-%m-%dT%H:%M",
        "%Y-%m-%d %H:%M",
    ] {
        if let Ok(date) = NaiveDateTime::parse_from_str(text, format) {
            return Some(date.format("%Y-%m-%dT%H:%M:%S").to_string());
        }
    }
    None
}

fn parse_override(value: &str) -> Option<NaiveDateTime> {
    normalize_capture_override(value)
        .and_then(|normalized| NaiveDateTime::parse_from_str(&normalized, "%Y-%m-%dT%H:%M:%S").ok())
}

pub fn effective_capture(
    exif: &HashMap<String, String>,
    capture_time_override: Option<&str>,
    shift_minutes: i32,
) -> Option<EffectiveCapture> {
    let mut wall = match capture_time_override {
        Some(value) => parse_override(value)?,
        None => exif_processing::parse_creation_datetime(
            exif.get("DateTimeOriginal")
                .or_else(|| exif.get("CreateDate"))?,
        )?,
    };
    wall += Duration::minutes(i64::from(shift_minutes));
    let instant = exif_processing::creation_datetime_with_offset(
        wall,
        exif_processing::recorded_capture_offset(exif),
    );
    Some(EffectiveCapture { wall, instant })
}

pub fn folder_capture_shift(path: &Path, shifts: Option<&HashMap<String, i32>>) -> i32 {
    let Some(parent) = path.parent() else {
        return 0;
    };
    let parent = parent.to_string_lossy().replace('\\', "/");
    shifts
        .and_then(|values| values.get(&parent))
        .copied()
        .filter(|minutes| minutes.abs() <= 2880)
        .unwrap_or(0)
}

pub fn effective_capture_for_path(
    path: &Path,
    shifts: Option<&HashMap<String, i32>>,
    read_only: bool,
) -> Option<EffectiveCapture> {
    let sidecar_path = crate::metadata::sidecar::get_primary_sidecar_path(path);
    let metadata = if sidecar_path.is_file() {
        crate::metadata::sidecar::load_sidecar_unlocked(&sidecar_path)
    } else {
        crate::metadata::sidecar::ImageMetadata::default()
    };
    let exif = crate::library::listing::exif_for_path(&path.to_string_lossy(), read_only)
        .or(metadata.exif)
        .unwrap_or_default();
    effective_capture(
        &exif,
        metadata.capture_time_override.as_deref(),
        folder_capture_shift(path, shifts),
    )
}

pub fn effective_or_legacy_date(
    path: &Path,
    shifts: Option<&HashMap<String, i32>>,
) -> DateTime<Utc> {
    effective_capture_for_path(path, shifts, false)
        .map(|capture| capture.instant)
        .unwrap_or_else(|| exif_processing::get_creation_date_from_path(path))
}

pub fn effective_capture_year(path: &Path, shifts: Option<&HashMap<String, i32>>) -> Option<i32> {
    effective_capture_for_path(path, shifts, true).map(|capture| capture.wall.year())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Precision {
    Year,
    Month,
    Day,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct FolderDate {
    root: PathBuf,
    date: NaiveDate,
    precision: Precision,
    tree: bool,
}

static FOLDER_DAY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?:^|[^\d])(\d{4})-(\d{2})-(\d{2})(?:$|[^\d])").unwrap());
static FOLDER_MONTH: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?:^|[^\d])(\d{4})-(\d{2})(?:$|[^\d-])").unwrap());
static FOLDER_YEAR: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?:^|[^\d-])(\d{4})(?:$|[^\d-])").unwrap());

fn date_parts(year: &str, month: &str, day: &str) -> Option<NaiveDate> {
    NaiveDate::from_ymd_opt(year.parse().ok()?, month.parse().ok()?, day.parse().ok()?)
}

fn component_date(component: &str) -> Option<(NaiveDate, Precision)> {
    if let Some(caps) = FOLDER_DAY.captures(component) {
        return date_parts(&caps[1], &caps[2], &caps[3]).map(|date| (date, Precision::Day));
    }
    if let Some(caps) = FOLDER_MONTH.captures(component) {
        return date_parts(&caps[1], &caps[2], "1").map(|date| (date, Precision::Month));
    }
    FOLDER_YEAR
        .captures(component)
        .and_then(|caps| date_parts(&caps[1], "1", "1"))
        .map(|date| (date, Precision::Year))
}

fn folder_date(path: &Path, root_path: &Path) -> Option<FolderDate> {
    let relative = path.parent()?.strip_prefix(root_path).ok()?;
    let parts: Vec<String> = relative
        .components()
        .map(|part| part.as_os_str().to_string_lossy().into_owned())
        .collect();
    for i in (0..parts.len()).rev() {
        if i >= 2
            && let (Some(year), Some(month), Some(day)) = (
                Some(parts[i - 2].as_str()).filter(|s| s.len() == 4),
                Some(parts[i - 1].as_str()).filter(|s| s.len() == 2),
                Some(parts[i].as_str()).filter(|s| s.len() == 2),
            )
            && year.bytes().all(|b| b.is_ascii_digit())
            && month.bytes().all(|b| b.is_ascii_digit())
            && day.bytes().all(|b| b.is_ascii_digit())
            && let Some(date) = date_parts(year, month, day)
        {
            return Some(FolderDate {
                root: root_path.join(parts[..i - 2].join("/")),
                date,
                precision: Precision::Day,
                tree: true,
            });
        }
        if let Some((date, precision)) = component_date(&parts[i]) {
            return Some(FolderDate {
                root: root_path.join(parts[..i].join("/")),
                date,
                precision,
                tree: false,
            });
        }
    }
    None
}

fn differs(folder: &FolderDate, captured: NaiveDate) -> bool {
    match folder.precision {
        Precision::Year => folder.date.year() != captured.year(),
        Precision::Month => {
            (folder.date.year(), folder.date.month()) != (captured.year(), captured.month())
        }
        Precision::Day => folder.date != captured,
    }
}

fn destination_folder(folder: &FolderDate, captured: NaiveDate) -> PathBuf {
    match (folder.precision, folder.tree) {
        (Precision::Year, _) => folder.root.join(captured.format("%Y").to_string()),
        (Precision::Month, _) => folder.root.join(captured.format("%Y-%m").to_string()),
        (Precision::Day, false) => folder.root.join(captured.format("%Y-%m-%d").to_string()),
        (Precision::Day, true) => folder
            .root
            .join(captured.format("%Y").to_string())
            .join(captured.format("%m").to_string())
            .join(captured.format("%d").to_string()),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DateFolderMove {
    pub source: PathBuf,
    pub destination: PathBuf,
    pub capture_date: String,
    pub files: Vec<PlannedFileMove>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub struct DateFolderMovePreview {
    pub moves: Vec<DateFolderMove>,
    pub folders_to_create: Vec<PathBuf>,
}

fn missing_folders(folder: &Path, root: &Path, output: &mut HashSet<PathBuf>) {
    let mut current = Some(folder);
    while let Some(path) = current {
        if !path.starts_with(root) || path.exists() {
            break;
        }
        output.insert(path.to_path_buf());
        current = path.parent();
    }
}

pub fn plan_date_folder_moves(
    paths: &[String],
    root_path: &Path,
    shifts: Option<&HashMap<String, i32>>,
) -> Result<DateFolderMovePreview, String> {
    let root = root_path;
    if !root.is_absolute() || !root.is_dir() {
        return Err("The library root is not an existing folder".into());
    }
    let mut sources: Vec<PathBuf> = paths
        .iter()
        .map(|path| parse_virtual_path(path).0)
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    sources.sort();
    let mut preview = DateFolderMovePreview::default();
    let mut reserved: HashMap<String, PathBuf> = HashMap::new();
    for source in sources {
        if !source.starts_with(root) || !source.is_file() {
            continue;
        }
        let Some(folder) = folder_date(&source, root) else {
            continue;
        };
        let Some(capture) = effective_capture_for_path(&source, shifts, true) else {
            continue;
        };
        let captured = capture.wall.date();
        if !differs(&folder, captured) {
            continue;
        }
        let destination_folder = destination_folder(&folder, captured);
        let destination = destination_folder.join(source.file_name().ok_or("Missing filename")?);
        if destination == source {
            continue;
        }
        let plan = file_transfer::plan_move(&source, &destination, &reserved)?;
        for file in &plan.files {
            reserved
                .entry(file_transfer::move_path_key(&file.destination))
                .or_insert_with(|| file.source.clone());
        }
        let mut folders: HashSet<PathBuf> = preview.folders_to_create.drain(..).collect();
        missing_folders(&destination_folder, root, &mut folders);
        preview.folders_to_create = folders.into_iter().collect();
        preview.moves.push(DateFolderMove {
            source: plan.source,
            destination: plan.destination,
            capture_date: captured.format("%Y-%m-%d").to_string(),
            files: plan.files,
        });
    }
    preview.folders_to_create.sort();
    Ok(preview)
}

fn execute_preview_with(
    preview: &DateFolderMovePreview,
    root_path: &Path,
    shifts: Option<&HashMap<String, i32>>,
    create_folders: bool,
    mut remove: impl FnMut(&Path) -> Result<(), String>,
    update: impl FnOnce(&HashMap<String, String>) -> Result<(), String>,
) -> Result<MoveOutcome, String> {
    if !create_folders && !preview.folders_to_create.is_empty() {
        return Err("Creating the destination folders was not confirmed".into());
    }
    let paths: Vec<String> = preview
        .moves
        .iter()
        .map(|planned| planned.source.to_string_lossy().into_owned())
        .collect();
    let current = plan_date_folder_moves(&paths, root_path, shifts)?;
    if &current != preview {
        return Err("The move plan changed. Review the new preview before moving.".into());
    }
    for path in &paths {
        crate::library::file_ops::ensure_card_tree_writable(Path::new(path))?;
    }
    for folder in &preview.folders_to_create {
        crate::library::file_ops::ensure_card_writable(folder)?;
    }
    for folder in &preview.folders_to_create {
        fs::create_dir_all(folder)
            .map_err(|e| format!("Cannot create {}: {e}", folder.display()))?;
    }
    let mut moved = HashMap::new();
    let mut result = Ok(());
    for planned in &preview.moves {
        let plan = BundleMovePlan {
            source: planned.source.clone(),
            destination: planned.destination.clone(),
            files: planned.files.clone(),
        };
        match file_transfer::execute_move(&plan, &mut remove) {
            Ok(()) => {
                moved.insert(
                    planned.source.to_string_lossy().into_owned(),
                    planned.destination.to_string_lossy().into_owned(),
                );
            }
            Err(error) => {
                result = Err(error);
                break;
            }
        }
    }
    if !moved.is_empty()
        && let Err(error) = update(&moved)
    {
        result = result.and(Err(format!(
            "Files moved, but album references could not be saved: {error}"
        )));
    }
    Ok(MoveOutcome {
        moved,
        error: result.err(),
    })
}

#[tauri::command]
pub fn set_capture_time_override(
    path: String,
    capture_time_override: Option<String>,
) -> Result<Option<String>, String> {
    let normalized = capture_time_override
        .as_deref()
        .filter(|value| !value.trim().is_empty())
        .map(|value| {
            normalize_capture_override(value).ok_or_else(|| {
                "Use a valid date and time in YYYY-MM-DD HH:MM:SS format".to_string()
            })
        })
        .transpose()?;
    let (_, sidecar) = parse_virtual_path(&path);
    crate::metadata::sidecar::update_capture_time_override(&sidecar, normalized.clone())?;
    Ok(normalized)
}

#[tauri::command]
pub async fn preview_date_folder_moves(
    paths: Vec<String>,
    root_path: String,
    app_handle: AppHandle,
) -> Result<DateFolderMovePreview, String> {
    let settings = crate::app::settings::load_settings(app_handle).unwrap_or_default();
    tauri::async_runtime::spawn_blocking(move || {
        plan_date_folder_moves(
            &paths,
            Path::new(&root_path),
            settings.folder_capture_time_shift_minutes.as_ref(),
        )
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn move_photos_to_date_folders(
    preview: DateFolderMovePreview,
    root_path: String,
    create_folders: bool,
    confirmed: bool,
    app_handle: AppHandle,
) -> Result<MoveOutcome, String> {
    if !confirmed {
        return Err("Move confirmation is required".into());
    }
    let settings = crate::app::settings::load_settings(app_handle.clone()).unwrap_or_default();
    tauri::async_runtime::spawn_blocking(move || {
        execute_preview_with(
            &preview,
            Path::new(&root_path),
            settings.folder_capture_time_shift_minutes.as_ref(),
            create_folders,
            |path| crate::library::rapidroom_delete::system_trash(&[path.to_path_buf()]),
            |renames| {
                crate::library::albums::sync_album_path_changes_checked(
                    &app_handle,
                    Some(renames),
                    None,
                    None,
                )
            },
        )
    })
    .await
    .map_err(|e| e.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn exif(date: &str) -> HashMap<String, String> {
        HashMap::from([
            ("DateTimeOriginal".into(), date.into()),
            ("OffsetTimeOriginal".into(), "-10:00".into()),
        ])
    }

    fn write_photo(folder: &Path, name: &str, date: &str) -> PathBuf {
        fs::create_dir_all(folder).unwrap();
        let source = folder.join(name);
        fs::write(&source, b"original photo bytes").unwrap();
        fs::write(
            folder.join(format!("{name}.rrdata")),
            serde_json::to_vec(&json!({
                "version": 1,
                "rating": 0,
                "adjustments": null,
                "exif": {"DateTimeOriginal": date}
            }))
            .unwrap(),
        )
        .unwrap();
        source
    }

    #[test]
    fn effective_time_precedence_covers_override_shift_original_and_missing_exif() {
        let original = exif("2026:10:19 23:30:00");
        let overridden = effective_capture(&original, Some("2025-01-02T03:04:05"), 60).unwrap();
        assert_eq!(
            overridden.wall,
            NaiveDate::from_ymd_opt(2025, 1, 2)
                .unwrap()
                .and_hms_opt(4, 4, 5)
                .unwrap()
        );
        assert_eq!(
            overridden.instant,
            DateTime::parse_from_rfc3339("2025-01-02T14:04:05Z")
                .unwrap()
                .with_timezone(&Utc)
        );
        assert_eq!(
            effective_capture(&original, None, 60).unwrap().wall,
            NaiveDate::from_ymd_opt(2026, 10, 20)
                .unwrap()
                .and_hms_opt(0, 30, 0)
                .unwrap()
        );
        assert!(effective_capture(&HashMap::new(), None, 60).is_none());
        assert_eq!(
            effective_capture(&HashMap::new(), Some("2025-01-02T03:04:05"), -60)
                .unwrap()
                .wall,
            NaiveDate::from_ymd_opt(2025, 1, 2)
                .unwrap()
                .and_hms_opt(2, 4, 5)
                .unwrap()
        );
    }

    #[test]
    fn folder_patterns_include_trees_and_prefer_the_nearest_month() {
        let root = Path::new("/library");
        for (path, precision, expected) in [
            ("/library/2026/a.jpg", Precision::Year, "2026-01-01"),
            ("/library/2026-10/a.jpg", Precision::Month, "2026-10-01"),
            (
                "/library/Trip 2026-10-19/a.jpg",
                Precision::Day,
                "2026-10-19",
            ),
            ("/library/2026/10/19/a.jpg", Precision::Day, "2026-10-19"),
            (
                "/library/2026/2026-10/a.jpg",
                Precision::Month,
                "2026-10-01",
            ),
        ] {
            let folder = folder_date(Path::new(path), root).unwrap();
            assert_eq!(folder.precision, precision, "{path}");
            assert_eq!(folder.date.to_string(), expected, "{path}");
        }
        assert!(folder_date(Path::new("/library/holiday/a.jpg"), root).is_none());
        assert!(folder_date(Path::new("/library/2026-02-30/a.jpg"), root).is_none());
    }

    #[test]
    fn override_round_trip_preserves_unknown_fields_and_never_changes_the_photo() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("scan.tif");
        fs::write(&source, b"untouched source").unwrap();
        let sidecar = root.path().join("scan.tif.rrdata");
        fs::write(
            &sidecar,
            serde_json::to_vec(&json!({
                "version": 1,
                "rating": 2,
                "adjustments": {"exposure": 0.5},
                "unknown": {"keep": true}
            }))
            .unwrap(),
        )
        .unwrap();
        crate::metadata::sidecar::update_capture_time_override(
            &sidecar,
            Some("2025-01-02T03:04:05".into()),
        )
        .unwrap();
        let saved: Value = serde_json::from_slice(&fs::read(&sidecar).unwrap()).unwrap();
        assert_eq!(saved["capture_time_override"], "2025-01-02T03:04:05");
        assert_eq!(saved["unknown"], json!({"keep": true}));
        assert_eq!(saved["adjustments"]["exposure"], 0.5);
        assert_eq!(fs::read(&source).unwrap(), b"untouched source");

        let stale = json!({"version": 1, "rating": 3, "adjustments": null});
        crate::library::file_ops::write_file_atomic(&sidecar, &serde_json::to_vec(&stale).unwrap())
            .unwrap();
        let after_stale: Value = serde_json::from_slice(&fs::read(&sidecar).unwrap()).unwrap();
        assert_eq!(after_stale["capture_time_override"], "2025-01-02T03:04:05");

        crate::metadata::sidecar::update_capture_time_override(&sidecar, None).unwrap();
        let cleared: Value = serde_json::from_slice(&fs::read(&sidecar).unwrap()).unwrap();
        assert!(cleared.get("capture_time_override").is_none());
        assert_eq!(fs::read(&source).unwrap(), b"untouched source");
    }

    #[test]
    fn preview_and_execute_move_the_whole_bundle_without_overwriting_and_update_albums() {
        let root = tempfile::tempdir().unwrap();
        let wrong = root.path().join("2026-01-01");
        let right = root.path().join("2026-01-02");
        let source = write_photo(&wrong, "photo.ARW", "2026:01:02 03:04:05");
        for name in [
            "photo.ARW.rrhistory",
            "photo.ARW.a1b2c3.rrdata",
            "photo.xmp",
        ] {
            fs::write(wrong.join(name), name).unwrap();
        }
        fs::create_dir(&right).unwrap();
        fs::write(right.join("photo.ARW"), b"existing destination").unwrap();
        let paths = vec![source.to_string_lossy().into_owned()];
        let preview = plan_date_folder_moves(&paths, root.path(), None).unwrap();
        assert_eq!(preview.moves.len(), 1);
        assert_eq!(preview.moves[0].destination, right.join("photo_1.ARW"));
        assert_eq!(preview.moves[0].files.len(), 5);
        assert!(preview.folders_to_create.is_empty());
        assert!(!right.join("photo_1.ARW").exists());
        assert_eq!(fs::read(&source).unwrap(), b"original photo bytes");
        assert_eq!(
            fs::read(right.join("photo.ARW")).unwrap(),
            b"existing destination"
        );

        let mut album_changes = None;
        let outcome = execute_preview_with(
            &preview,
            root.path(),
            None,
            true,
            |path| fs::remove_file(path).map_err(|e| e.to_string()),
            |changes| {
                album_changes = Some(changes.clone());
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(outcome.error, None);
        assert_eq!(outcome.moved.len(), 1);
        assert_eq!(album_changes, Some(outcome.moved.clone()));
        assert_eq!(
            fs::read(right.join("photo_1.ARW")).unwrap(),
            b"original photo bytes"
        );
        assert_eq!(
            fs::read(right.join("photo.ARW")).unwrap(),
            b"existing destination"
        );
        for name in [
            "photo_1.ARW.rrdata",
            "photo_1.ARW.rrhistory",
            "photo_1.ARW.a1b2c3.rrdata",
            "photo_1.xmp",
        ] {
            assert!(right.join(name).is_file(), "missing {name}");
        }
        assert!(!source.exists());
    }

    #[test]
    fn batch_planning_reserves_suffixes_and_folder_creation_requires_confirmation() {
        let root = tempfile::tempdir().unwrap();
        let mut paths = Vec::new();
        for index in 0..3 {
            paths.push(
                write_photo(
                    &root.path().join(format!("2026-01-01/source-{index}")),
                    "same.jpg",
                    "2026:01:02 03:04:05",
                )
                .to_string_lossy()
                .into_owned(),
            );
        }
        let preview = plan_date_folder_moves(&paths, root.path(), None).unwrap();
        let destinations: Vec<String> = preview
            .moves
            .iter()
            .map(|planned| {
                planned
                    .destination
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        assert_eq!(destinations, ["same.jpg", "same_1.jpg", "same_2.jpg"]);

        let tree_source = write_photo(
            &root.path().join("2026/01/01"),
            "tree.jpg",
            "2026:01:02 03:04:05",
        );
        let tree_preview = plan_date_folder_moves(
            &[tree_source.to_string_lossy().into_owned()],
            root.path(),
            None,
        )
        .unwrap();
        assert_eq!(
            tree_preview.folders_to_create,
            [root.path().join("2026/01/02")]
        );
        let error = execute_preview_with(
            &tree_preview,
            root.path(),
            None,
            false,
            |_| Ok(()),
            |_| Ok(()),
        );
        assert!(error.is_err());
        assert!(!root.path().join("2026/01/02").exists());
        assert!(tree_source.exists());
    }
}
