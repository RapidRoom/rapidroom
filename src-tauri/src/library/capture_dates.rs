//! Per-photo capture dates, folder dates, and moving photos to the folder for their date (#745).
//!
//! The folder-date rules live only here. The library badge, filter and counts ask
//! `folder_date_windows` for each folder's window, and the move planner uses the same parse,
//! so the two always agree.

use crate::library::rapidroom_copy_undo::are_gone_from;
use crate::library::rapidroom_folder_listing::{FolderListing, TakenNames};
use crate::library::sidecars::{UnsavedPhoto, parse_virtual_path};
use crate::metadata::exif_processing;
use chrono::{DateTime, Datelike, Duration, FixedOffset, NaiveDate, NaiveDateTime, Utc};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use tauri::{AppHandle, Manager};

// Defaults for the three open questions in #745. Each is one switch here (and, for the shift on
// top of a photo date, the matching constant in `src/utils/captureTime.ts`).
//
// 1. Folder clock shifts keep their scope from before #745: they change the displayed time (and
//    with it the date-folder check, so the badge matches what is shown). Rename and export file
//    names and the export `{year}` use `name_capture`, which ignores shifts.
// 2. A per-photo date is final; the folder shift is not added on top.
pub const SHIFT_ADDS_TO_PHOTO_DATE: bool = false;
// 3. A photo taken before this hour on the day after its folder's date still belongs there
//    (late nights, New Year's Eve).
pub const LATE_NIGHT_GRACE_HOURS: i64 = 4;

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

/// `photo date ?? (camera date + folder shift)`.
pub fn effective_capture(
    exif: &HashMap<String, String>,
    capture_time_override: Option<&str>,
    shift_minutes: i32,
) -> Option<EffectiveCapture> {
    let (wall, shift) = match capture_time_override {
        Some(value) => (
            parse_override(value)?,
            if SHIFT_ADDS_TO_PHOTO_DATE {
                shift_minutes
            } else {
                0
            },
        ),
        None => (
            exif_processing::parse_creation_datetime(
                exif.get("DateTimeOriginal")
                    .or_else(|| exif.get("CreateDate"))?,
            )?,
            shift_minutes,
        ),
    };
    let wall = wall + Duration::minutes(i64::from(shift));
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

/// The photo date stored for a physical file. Virtual copies share their original's date: it
/// always lives in the primary `.rrdata`, so every reader agrees.
pub fn photo_capture_override(physical: &Path) -> Option<String> {
    let sidecar = crate::metadata::sidecar::get_primary_sidecar_path(physical);
    if !sidecar.is_file() {
        return None;
    }
    crate::metadata::sidecar::load_sidecar_unlocked(&sidecar).capture_time_override
}

fn capture_for_path(
    path: &Path,
    shifts: Option<&HashMap<String, i32>>,
    read_only: bool,
) -> Option<EffectiveCapture> {
    let physical = parse_virtual_path(&path.to_string_lossy()).0;
    let sidecar_path = crate::metadata::sidecar::get_primary_sidecar_path(&physical);
    let metadata = crate::metadata::sidecar::load_sidecar_unlocked(&sidecar_path);
    // Camera data in the sidecar comes first there too: no need to read it again.
    let exif = metadata
        .exif
        .or_else(|| crate::library::listing::exif_for_path(&physical.to_string_lossy(), read_only));
    let exif = exif.unwrap_or_default();
    effective_capture(
        &exif,
        metadata.capture_time_override.as_deref(),
        folder_capture_shift(&physical, shifts),
    )
}

/// The capture time shown in the library, which the date-folder check also uses.
pub fn displayed_capture(
    path: &Path,
    shifts: Option<&HashMap<String, i32>>,
) -> Option<EffectiveCapture> {
    capture_for_path(path, shifts, true)
}

/// The capture time used for rename and export file names and the export `{year}`:
/// the photo date, else the camera date. Folder shifts are display-only.
pub fn name_capture(path: &Path) -> Option<EffectiveCapture> {
    capture_for_path(path, None, true)
}

pub fn name_date_or_legacy(path: &Path) -> DateTime<FixedOffset> {
    name_capture(path)
        .map(|capture| exif_processing::on_camera_clock(capture.wall, capture.instant))
        .unwrap_or_else(|| exif_processing::get_creation_date_from_path(path))
}

pub fn name_capture_year(path: &Path) -> Option<i32> {
    name_capture(path).map(|capture| capture.wall.year())
}

// ---------------------------------------------------------------------------------------------
// Folder dates

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Precision {
    Year,
    Month,
    Day,
}

/// Date text inside one path component, rewritten when the photo moves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PieceKind {
    Year,
    YearMonth,
    YearMonthDay,
    MonthNumber,
    DayNumber,
    /// `MM-DD` under a year folder: the import's default `YYYY/MM-DD` layout.
    MonthDay,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Piece {
    component: usize,
    start: usize,
    end: usize,
    kind: PieceKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct DateMatch {
    date: NaiveDate,
    precision: Precision,
    pieces: Vec<Piece>,
    /// Index of the highest component this match uses.
    top: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Found {
    None,
    /// Two dates, or date-like text that isn't a valid date: never flag, never move.
    Ambiguous,
    Date(DateMatch),
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct FolderDate {
    root: PathBuf,
    parts: Vec<String>,
    main: DateMatch,
    /// Dated folders above the main one, nearest first.
    ancestors: Vec<Found>,
}

const MIN_YEAR: i32 = 1900;
const MAX_YEAR: i32 = 2100;

fn digit_run(bytes: &[u8], start: usize) -> usize {
    bytes[start..]
        .iter()
        .take_while(|b| b.is_ascii_digit())
        .count()
}

/// A `-NN` group right after `at`: exactly two digits, then a non-digit or the end.
fn two_digit_group(bytes: &[u8], at: usize) -> Option<u32> {
    if bytes.get(at) != Some(&b'-') || digit_run(bytes, at + 1) != 2 {
        return None;
    }
    std::str::from_utf8(&bytes[at + 1..at + 3])
        .ok()?
        .parse()
        .ok()
}

/// Date tokens in one folder name: `YYYY`, `YYYY-MM` or `YYYY-MM-DD`, with the year in
/// 1900-2100 and bounded by non-digits. `Room 1205`, `1080p` and `20240601` have none.
fn component_date(component: &str) -> Found {
    let bytes = component.as_bytes();
    let mut found: Option<DateMatch> = None;
    let mut i = 0;
    while i < bytes.len() {
        if !bytes[i].is_ascii_digit() {
            i += 1;
            continue;
        }
        let run = digit_run(bytes, i);
        let year: i32 = component[i..i + run].parse().unwrap_or(0);
        if run != 4 || !(MIN_YEAR..=MAX_YEAR).contains(&year) {
            i += run;
            continue;
        }
        let (mut end, mut date, mut precision, mut kind) = (
            i + 4,
            NaiveDate::from_ymd_opt(year, 1, 1),
            Precision::Year,
            PieceKind::Year,
        );
        if let Some(month) = two_digit_group(bytes, end) {
            date = NaiveDate::from_ymd_opt(year, month, 1);
            (end, precision, kind) = (end + 3, Precision::Month, PieceKind::YearMonth);
            if let Some(day) = two_digit_group(bytes, end) {
                date = NaiveDate::from_ymd_opt(year, month, day);
                (end, precision, kind) = (end + 3, Precision::Day, PieceKind::YearMonthDay);
            }
        }
        // `2024_06_15`, `2024.06.15`, `15.06.2024`: a date written another way. Reading only the
        // year would rename it to a made-up date (`2025_06_15`), so it counts as no date.
        let joined = |at: usize, next: usize| {
            matches!(bytes.get(at), Some(b'-' | b'_' | b'.'))
                && bytes.get(next).is_some_and(u8::is_ascii_digit)
        };
        if (i >= 2 && joined(i - 1, i - 2)) || joined(end, end + 1) {
            return Found::Ambiguous;
        }
        let Some(date) = date else {
            return Found::Ambiguous;
        };
        if found.is_some() {
            return Found::Ambiguous;
        }
        found = Some(DateMatch {
            date,
            precision,
            pieces: vec![Piece {
                component: 0,
                start: i,
                end,
                kind,
            }],
            top: 0,
        });
        i = end;
    }
    found.map_or(Found::None, Found::Date)
}

fn pure_number(part: &str, digits: usize) -> Option<u32> {
    (part.len() == digits && part.bytes().all(|b| b.is_ascii_digit()))
        .then(|| part.parse().ok())
        .flatten()
}

fn pure_year(part: &str) -> Option<i32> {
    pure_number(part, 4)
        .map(|year| year as i32)
        .filter(|year| (MIN_YEAR..=MAX_YEAR).contains(year))
}

fn whole(component: usize, part: &str, kind: PieceKind) -> Piece {
    Piece {
        component,
        start: 0,
        end: part.len(),
        kind,
    }
}

/// `MM-DD` at the start of a folder name, then the end or a non-digit (`06-15`, `06-15 Party`).
fn month_day(part: &str) -> Option<(u32, u32)> {
    let bytes = part.as_bytes();
    let digits = |range: std::ops::Range<usize>| bytes[range].iter().all(u8::is_ascii_digit);
    if bytes.len() < 5
        || !digits(0..2)
        || bytes[2] != b'-'
        || !digits(3..5)
        || bytes
            .get(5)
            .is_some_and(|b| b.is_ascii_digit() || matches!(b, b'-' | b'_' | b'.'))
    {
        return None;
    }
    Some((part[0..2].parse().ok()?, part[3..5].parse().ok()?))
}

/// The date at component `i`: a `YYYY/MM/DD`, `YYYY/MM-DD` or `YYYY/MM` tree ending there, or a
/// date in its name.
fn date_at(parts: &[String], i: usize) -> Found {
    if i >= 1
        && let Some((month, day)) = month_day(&parts[i])
        && let Some(year) = pure_year(&parts[i - 1])
    {
        return NaiveDate::from_ymd_opt(year, month, day).map_or(Found::Ambiguous, |date| {
            Found::Date(DateMatch {
                date,
                precision: Precision::Day,
                pieces: vec![
                    whole(i - 1, &parts[i - 1], PieceKind::Year),
                    Piece {
                        component: i,
                        start: 0,
                        end: 5,
                        kind: PieceKind::MonthDay,
                    },
                ],
                top: i - 1,
            })
        });
    }
    if let Some(last) = pure_number(&parts[i], 2) {
        if i >= 2
            && let Some(month) = pure_number(&parts[i - 1], 2)
            && let Some(year) = pure_year(&parts[i - 2])
        {
            return NaiveDate::from_ymd_opt(year, month, last).map_or(Found::Ambiguous, |date| {
                Found::Date(DateMatch {
                    date,
                    precision: Precision::Day,
                    pieces: vec![
                        whole(i - 2, &parts[i - 2], PieceKind::Year),
                        whole(i - 1, &parts[i - 1], PieceKind::MonthNumber),
                        whole(i, &parts[i], PieceKind::DayNumber),
                    ],
                    top: i - 2,
                })
            });
        }
        if i >= 1
            && let Some(year) = pure_year(&parts[i - 1])
        {
            return NaiveDate::from_ymd_opt(year, last, 1).map_or(Found::Ambiguous, |date| {
                Found::Date(DateMatch {
                    date,
                    precision: Precision::Month,
                    pieces: vec![
                        whole(i - 1, &parts[i - 1], PieceKind::Year),
                        whole(i, &parts[i], PieceKind::MonthNumber),
                    ],
                    top: i - 1,
                })
            });
        }
        return Found::None;
    }
    match component_date(&parts[i]) {
        Found::Date(mut found) => {
            found.top = i;
            for piece in &mut found.pieces {
                piece.component = i;
            }
            Found::Date(found)
        }
        other => other,
    }
}

fn root_for<'a>(path: &Path, roots: &'a [PathBuf]) -> Option<&'a PathBuf> {
    roots
        .iter()
        .filter(|root| path.starts_with(root))
        .max_by_key(|root| root.components().count())
}

/// The date of `folder`, read from its path below the longest matching library root. The
/// nearest dated folder wins; a folder name with two dates (a range) means "no date".
fn folder_date(folder: &Path, roots: &[PathBuf]) -> Option<FolderDate> {
    let root = root_for(folder, roots)?;
    let parts: Vec<String> = folder
        .strip_prefix(root)
        .ok()?
        .components()
        .map(|part| part.as_os_str().to_string_lossy().into_owned())
        .collect();
    let mut i = parts.len();
    while i > 0 {
        i -= 1;
        match date_at(&parts, i) {
            Found::None => continue,
            Found::Ambiguous => return None,
            Found::Date(main) => {
                let mut ancestors = Vec::new();
                let mut j = main.top;
                while j > 0 {
                    j -= 1;
                    match date_at(&parts, j) {
                        Found::None => {}
                        Found::Date(found) => {
                            j = found.top;
                            ancestors.push(Found::Date(found));
                        }
                        Found::Ambiguous => ancestors.push(Found::Ambiguous),
                    }
                }
                return Some(FolderDate {
                    root: root.clone(),
                    parts,
                    main,
                    ancestors,
                });
            }
        }
    }
    None
}

fn period_start(found: &DateMatch) -> NaiveDate {
    match found.precision {
        Precision::Year => NaiveDate::from_ymd_opt(found.date.year(), 1, 1),
        Precision::Month => NaiveDate::from_ymd_opt(found.date.year(), found.date.month(), 1),
        Precision::Day => Some(found.date),
    }
    .unwrap_or(found.date)
}

fn period_end(found: &DateMatch) -> NaiveDate {
    let start = period_start(found);
    match found.precision {
        Precision::Year => NaiveDate::from_ymd_opt(start.year() + 1, 1, 1),
        Precision::Month => start.checked_add_months(chrono::Months::new(1)),
        Precision::Day => start.succ_opt(),
    }
    .unwrap_or(start)
}

fn covers(found: &DateMatch, date: NaiveDate) -> bool {
    (period_start(found)..period_end(found)).contains(&date)
}

/// The capture times a folder accepts: its period, plus the late-night grace on the next day.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct FolderDateWindow {
    /// Inclusive, `YYYY-MM-DDTHH:MM:SS` wall clock.
    pub start: String,
    /// Exclusive, same format, so a plain string comparison works.
    pub end: String,
}

fn window(found: &DateMatch) -> (NaiveDateTime, NaiveDateTime) {
    let start = period_start(found).and_time(chrono::NaiveTime::MIN);
    let end = period_end(found).and_time(chrono::NaiveTime::MIN)
        + Duration::hours(LATE_NIGHT_GRACE_HOURS);
    (start, end)
}

fn outside_window(folder: &FolderDate, wall: NaiveDateTime) -> bool {
    let (start, end) = window(&folder.main);
    wall < start || wall >= end
}

pub fn folder_date_window(folder: &Path, roots: &[PathBuf]) -> Option<FolderDateWindow> {
    let date = folder_date(folder, roots)?;
    let (start, end) = window(&date.main);
    let format = |value: NaiveDateTime| value.format("%Y-%m-%dT%H:%M:%S").to_string();
    Some(FolderDateWindow {
        start: format(start),
        end: format(end),
    })
}

fn render_piece(kind: PieceKind, date: NaiveDate) -> String {
    date.format(match kind {
        PieceKind::Year => "%Y",
        PieceKind::YearMonth => "%Y-%m",
        PieceKind::YearMonthDay => "%Y-%m-%d",
        PieceKind::MonthNumber => "%m",
        PieceKind::DayNumber => "%d",
        PieceKind::MonthDay => "%m-%d",
    })
    .to_string()
}

/// The folder for `captured`: the same path with its date text replaced. Event names and
/// subfolders stay. `None` when that can't be done safely, e.g. `2024 Trips/2024-12-31 NYE`
/// for a 2025 photo, where "2024 Trips" would become wrong too.
fn destination_folder(folder: &FolderDate, captured: NaiveDate) -> Option<PathBuf> {
    // Below a year or month folder, a subfolder may name a smaller period the parser can't read
    // (`2024/June`, `2024-06/15 Party`); keeping it would file the photo under the wrong one.
    let lowest = folder
        .main
        .pieces
        .iter()
        .map(|piece| piece.component)
        .max()?;
    let below = &folder.parts[lowest + 1..];
    let unsafe_below = match folder.main.precision {
        Precision::Year => !below.is_empty(),
        Precision::Month => below
            .iter()
            .any(|part| part.bytes().any(|b| b.is_ascii_digit())),
        Precision::Day => false,
    };
    if unsafe_below {
        return None;
    }
    let mut pieces = folder.main.pieces.clone();
    for ancestor in &folder.ancestors {
        let Found::Date(found) = ancestor else {
            return None;
        };
        if !covers(found, folder.main.date) || covers(found, captured) {
            continue;
        }
        let pure = found
            .pieces
            .iter()
            .all(|piece| piece.start == 0 && piece.end == folder.parts[piece.component].len());
        if !pure {
            return None;
        }
        pieces.extend(found.pieces.iter().copied());
    }
    let mut parts = folder.parts.clone();
    pieces.sort_by_key(|piece| (piece.component, std::cmp::Reverse(piece.start)));
    for piece in pieces {
        parts[piece.component]
            .replace_range(piece.start..piece.end, &render_piece(piece.kind, captured));
    }
    Some(
        parts
            .iter()
            .fold(folder.root.clone(), |path, part| path.join(part)),
    )
}

#[tauri::command]
pub fn folder_date_windows(
    folders: Vec<String>,
    roots: Vec<String>,
) -> HashMap<String, Option<FolderDateWindow>> {
    let roots: Vec<PathBuf> = roots.iter().map(PathBuf::from).collect();
    folders
        .into_iter()
        .map(|folder| {
            let window = folder_date_window(Path::new(&folder), &roots);
            (folder, window)
        })
        .collect()
}

// ---------------------------------------------------------------------------------------------
// Moving photos to the folder for their date

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DateFolderMove {
    /// Every photo of the unit (a RAW+JPEG pair moves together).
    pub photos: Vec<PathBuf>,
    pub destination: PathBuf,
    pub capture_date: String,
    /// Every file that goes with the photos, as the normal move finds them.
    pub files: Vec<PathBuf>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", tag = "reason")]
pub enum SkippedReason {
    /// The folder's date can't be swapped for the capture date safely.
    FolderNotMappable,
    /// The photos of a RAW+JPEG pair have different dates.
    PairDatesDiffer,
    /// A different file with the same name is already in the destination.
    NameTaken { destination: PathBuf },
    /// No capture date (Immich placeholders have none until downloaded).
    NoCaptureDate,
    /// The folder has a display clock shift. It is stored per folder, so it would not follow
    /// the photo: in its new folder the photo would show the camera time again and be flagged
    /// back. Setting the photo's own date makes the time final and lets it move.
    FolderClockShift,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SkippedPhoto {
    pub source: PathBuf,
    #[serde(flatten)]
    pub reason: SkippedReason,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub struct DateFolderMovePreview {
    pub moves: Vec<DateFolderMove>,
    /// Photos whose date differs from their folder but that won't be moved.
    pub skipped: Vec<SkippedPhoto>,
    pub folders_to_create: Vec<PathBuf>,
}

/// Images that share `source`'s folder and exact stem: the other half of a RAW+JPEG pair.
fn pair_photos(source: &Path) -> Vec<PathBuf> {
    let folder = source.parent().map(FolderListing::read);
    pair_photos_in(source, &folder.and_then(Result::ok).unwrap_or_default())
}

pub(crate) fn pair_photos_in(source: &Path, folder: &FolderListing) -> Vec<PathBuf> {
    let mut photos: Vec<PathBuf> = folder
        .files_with_stem_of(source)
        .filter(|path| crate::decode::formats::is_supported_image_file(path))
        .cloned()
        .collect();
    if !photos.contains(&source.to_path_buf()) {
        photos.push(source.to_path_buf());
    }
    photos.sort();
    photos
}

fn missing_folders(folder: &Path, root: &Path, output: &mut BTreeSet<PathBuf>) {
    let mut current = Some(folder);
    while let Some(path) = current {
        if !path.starts_with(root) || path == root || path.exists() {
            break;
        }
        output.insert(path.to_path_buf());
        current = path.parent();
    }
}

fn file_key(path: &Path) -> String {
    path.to_string_lossy().to_lowercase()
}

/// Read-only: what "Move to the folder for its date" would do. Nothing is created or moved.
pub fn plan_date_folder_moves(
    paths: &[String],
    roots: &[PathBuf],
    shifts: Option<&HashMap<String, i32>>,
) -> Result<DateFolderMovePreview, String> {
    let mut preview = DateFolderMovePreview::default();
    let mut folders: HashMap<PathBuf, FolderListing> = HashMap::new();
    let mut destinations: HashMap<PathBuf, TakenNames> = HashMap::new();
    let mut folders_to_create = BTreeSet::new();
    let mut planned_folders: HashSet<PathBuf> = HashSet::new();
    let mut claimed: HashSet<String> = HashSet::new();
    let mut seen: HashSet<PathBuf> = HashSet::new();
    let mut sources: Vec<PathBuf> = paths
        .iter()
        .map(|path| parse_virtual_path(path).0)
        .collect();
    sources.sort();
    sources.dedup();
    let mut units = Vec::new();
    for source in sources {
        let Some(parent) = source.parent().filter(|_| !seen.contains(&source)) else {
            continue;
        };
        let Some(folder) = folder_date(parent, roots) else {
            continue;
        };
        if !folders.contains_key(parent) {
            let listing = FolderListing::read(parent)
                .map_err(|e| format!("Could not read {}: {e}", parent.display()))?;
            folders.insert(parent.to_path_buf(), listing);
        }
        let listing = &folders[parent];
        if !listing.has_file(&source) && !source.is_file() {
            continue;
        }
        let photos = pair_photos_in(&source, listing);
        seen.extend(photos.iter().cloned());
        units.push((source, folder, photos));
    }
    let walls: Vec<Vec<Option<NaiveDateTime>>> = units
        .par_iter()
        .map(|(_, _, photos)| {
            let displayed = |photo: &PathBuf| Some(displayed_capture(photo, shifts)?.wall);
            photos.iter().map(displayed).collect()
        })
        .collect();
    let count = units.len();
    for ((source, folder, photos), walls) in units.into_iter().zip(walls) {
        let Some(wall) = walls
            .iter()
            .flatten()
            .find(|wall| outside_window(&folder, **wall))
            .copied()
        else {
            if walls.iter().all(Option::is_none) && crate::integrations::immich::is_remote(&source)
            {
                preview.skipped.push(SkippedPhoto {
                    source,
                    reason: SkippedReason::NoCaptureDate,
                });
            }
            continue;
        };
        let skip = |reason| SkippedPhoto {
            source: source.clone(),
            reason,
        };
        if photos.iter().any(|photo| {
            folder_capture_shift(photo, shifts) != 0 && photo_capture_override(photo).is_none()
        }) {
            preview.skipped.push(skip(SkippedReason::FolderClockShift));
            continue;
        }
        if walls
            .iter()
            .any(|other| other.is_some_and(|other| other.date() != wall.date()))
        {
            preview.skipped.push(skip(SkippedReason::PairDatesDiffer));
            continue;
        }
        let Some(destination) = destination_folder(&folder, wall.date()) else {
            preview.skipped.push(skip(SkippedReason::FolderNotMappable));
            continue;
        };
        if source.parent() == Some(destination.as_path()) {
            continue;
        }
        let listing = &folders[source.parent().unwrap_or(&source)];
        let mut files = Vec::new();
        for photo in &photos {
            for file in listing.owned_by(photo)? {
                if !files.contains(&file) {
                    files.push(file);
                }
            }
        }
        let names = destinations
            .entry(destination.clone())
            .or_insert_with(|| TakenNames::read(&destination, count));
        let taken = files.iter().find_map(|file| {
            let target = destination.join(file.file_name()?);
            let is_free = names.is_free(file.file_name()?);
            let differs = !is_free
                && match fs::symlink_metadata(&target) {
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
                    Ok(meta) if meta.is_file() => {
                        !crate::library::file_transfer::identical(file, &target).unwrap_or(false)
                    }
                    _ => true,
                };
            (differs || claimed.contains(&file_key(&target))).then_some(target)
        });
        if let Some(target) = taken {
            preview.skipped.push(skip(SkippedReason::NameTaken {
                destination: target,
            }));
            continue;
        }
        for file in &files {
            if let Some(name) = file.file_name() {
                claimed.insert(file_key(&destination.join(name)));
            }
        }
        if planned_folders.insert(destination.clone()) {
            missing_folders(&destination, &folder.root, &mut folders_to_create);
        }
        preview.moves.push(DateFolderMove {
            photos,
            destination,
            capture_date: wall.date().format("%Y-%m-%d").to_string(),
            files,
        });
    }
    preview.folders_to_create = folders_to_create.into_iter().collect();
    Ok(preview)
}

/// Creates the confirmed new folders that `destination` needs, parents first.
fn create_planned_folders(
    planned: &[PathBuf],
    destination: &Path,
    created: &mut Vec<PathBuf>,
) -> Result<(), String> {
    for folder in planned {
        if destination.starts_with(folder) && !folder.exists() {
            fs::create_dir(folder)
                .map_err(|e| format!("Cannot create {}: {e}", folder.display()))?;
            created.push(folder.clone());
        }
    }
    Ok(())
}

fn same_plan(a: &DateFolderMovePreview, b: &DateFolderMovePreview) -> bool {
    a.moves == b.moves && a.folders_to_create == b.folders_to_create
}

/// Runs a confirmed preview through the normal move (`move_files_and_update_references`): the
/// move lock, receipts, hard links on one filesystem, the pair XMP rules and album updates
/// all behave exactly as when photos are moved by hand.
fn execute_preview_with(
    preview: &DateFolderMovePreview,
    roots: &[PathBuf],
    shifts: Option<&HashMap<String, i32>>,
    mut move_group: impl FnMut(
        &[String],
        &Path,
    ) -> Result<crate::library::rapidroom_file_ops::MoveOutcome, String>,
) -> Result<crate::library::rapidroom_file_ops::MoveOutcome, String> {
    let paths: Vec<String> = preview
        .moves
        .iter()
        .flat_map(|planned| &planned.photos)
        .map(|path| path.to_string_lossy().into_owned())
        .collect();
    let current = plan_date_folder_moves(&paths, roots, shifts)?;
    if !same_plan(&current, preview) {
        return Err("The move plan changed. Review the new preview before moving.".into());
    }
    for folder in &preview.folders_to_create {
        crate::library::file_ops::ensure_card_writable(folder)?;
    }
    let mut groups: Vec<(&Path, Vec<String>)> = Vec::new();
    for planned in &preview.moves {
        let photos = planned
            .photos
            .iter()
            .map(|path| path.to_string_lossy().into_owned());
        match groups
            .iter_mut()
            .find(|(destination, _)| *destination == planned.destination)
        {
            Some((_, group)) => group.extend(photos),
            None => groups.push((&planned.destination, photos.collect())),
        }
    }
    // Each group's new folders are made just before its move. After a failure, the folders this
    // run made that are still empty are removed again; `remove_dir` never removes a full one.
    let mut moved = HashMap::new();
    let mut error = None;
    let mut created = Vec::new();
    for (destination, group) in groups {
        if let Err(create_error) =
            create_planned_folders(&preview.folders_to_create, destination, &mut created)
        {
            error = Some(create_error);
            break;
        }
        match move_group(&group, destination) {
            Ok(outcome) => {
                moved.extend(outcome.moved);
                if outcome.error.is_some() {
                    error = outcome.error;
                    break;
                }
            }
            Err(group_error) => {
                error = Some(group_error);
                break;
            }
        }
    }
    if error.is_some() {
        for folder in created.iter().rev() {
            let _ = fs::remove_dir(folder);
        }
    }
    Ok(crate::library::rapidroom_file_ops::MoveOutcome { moved, error })
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CaptureOverrideSaved {
    pub value: Option<String>,
    /// Physical photos whose date changed: the photo and the other half of its pair.
    pub paths: Vec<String>,
    /// What each of them had, for the undo.
    pub before: Vec<Option<String>>,
}

/// Stores a photo date in the primary `.rrdata` of the physical photo and of its pair partner,
/// so virtual copies, the move planner, rename and export all read the same value. The image
/// file itself is never written.
pub fn set_photo_capture_override(
    path: &str,
    value: Option<&str>,
) -> Result<CaptureOverrideSaved, String> {
    let normalized = value
        .filter(|value| !value.trim().is_empty())
        .map(|value| {
            normalize_capture_override(value).ok_or_else(|| {
                "Use a valid date and time in YYYY-MM-DD HH:MM:SS format".to_string()
            })
        })
        .transpose()?;
    let physical = parse_virtual_path(path).0;
    crate::library::file_ops::ensure_card_tree_writable(&physical)?;
    let photos = pair_photos(&physical);
    let write = |photo: &PathBuf, value: Option<String>| {
        let sidecar = crate::metadata::sidecar::get_primary_sidecar_path(photo);
        crate::metadata::sidecar::update_capture_time_override(&sidecar, value)
    };
    let mut before = Vec::new();
    for photo in &photos {
        match write(photo, normalized.clone()) {
            Ok(value) => before.push(value),
            Err(error) => {
                // Both halves of a pair, or none: there is no step to take one back.
                for (photo, value) in photos.iter().zip(before) {
                    if let Err(error) = write(photo, value) {
                        log::warn!("{}: {error}", photo.display());
                    }
                }
                return Err(error);
            }
        }
    }
    Ok(CaptureOverrideSaved {
        value: normalized,
        paths: photos
            .iter()
            .map(|photo| photo.to_string_lossy().into_owned())
            .collect(),
        before,
    })
}

/// One photo of a date step: what the step left, and what it gets back.
#[derive(Debug, Deserialize)]
pub struct DateRestore {
    path: String,
    from: Option<String>,
    to: Option<String>,
}

#[derive(Debug, Default, Serialize)]
pub struct DatesRestored {
    restored: Vec<String>,
    /// With another date since: they keep it.
    changed: Vec<String>,
    gone: Vec<String>,
    unsaved: Vec<UnsavedPhoto>,
}

/// Undo and redo of a photo date, which the two halves of a pair can have had different ones.
#[tauri::command(async)]
pub fn restore_capture_times(times: Vec<DateRestore>) -> Result<DatesRestored, String> {
    let mut answer = DatesRestored::default();
    for DateRestore { path, from, to } in times {
        let photo = Path::new(&path);
        crate::library::file_ops::ensure_card_tree_writable(photo)?;
        let folder = photo.parent().unwrap_or_else(|| Path::new(""));
        if are_gone_from(folder.to_string_lossy().into_owned(), vec![path.clone()]) {
            answer.gone.push(path);
            continue;
        }
        let sidecar = crate::metadata::sidecar::get_primary_sidecar_path(photo);
        // A share that is gone for a moment does not say that the date changed.
        let now = crate::metadata::rapidroom_sidecar::refuse_missing_photo(photo)
            .and_then(|()| crate::metadata::rapidroom_sidecar::load_to_write(&sidecar))
            .map(|metadata| metadata.capture_time_override);
        let written = match now {
            Ok(now) if now != from && now != to => {
                answer.changed.push(path);
                continue;
            }
            Ok(_) => crate::metadata::sidecar::update_capture_time_override(&sidecar, to),
            Err(error) => Err(error.to_string()),
        };
        match written {
            Ok(_) => answer.restored.push(path),
            Err(reason) => answer.unsaved.push(UnsavedPhoto { path, reason }),
        }
    }
    Ok(answer)
}

#[tauri::command(async)]
pub fn set_capture_time_override(
    path: String,
    capture_time_override: Option<String>,
) -> Result<CaptureOverrideSaved, String> {
    set_photo_capture_override(&path, capture_time_override.as_deref())
}

fn to_roots(roots: &[String]) -> Vec<PathBuf> {
    roots
        .iter()
        .map(PathBuf::from)
        .filter(|root| root.is_absolute() && root.is_dir())
        .collect()
}

#[tauri::command]
pub async fn preview_date_folder_moves(
    paths: Vec<String>,
    roots: Vec<String>,
    app_handle: AppHandle,
) -> Result<DateFolderMovePreview, String> {
    let settings = crate::app::settings::load_settings(app_handle).unwrap_or_default();
    tauri::async_runtime::spawn_blocking(move || {
        plan_date_folder_moves(
            &paths,
            &to_roots(&roots),
            settings.folder_capture_time_shift_minutes.as_ref(),
        )
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn move_photos_to_date_folders(
    preview: DateFolderMovePreview,
    roots: Vec<String>,
    confirmed: bool,
    app_handle: AppHandle,
) -> Result<crate::library::rapidroom_file_ops::move_undo::MovedFiles, String> {
    if !confirmed {
        return Err("Move confirmation is required".into());
    }
    let photos: Vec<String> = preview
        .moves
        .iter()
        .flat_map(|planned| &planned.photos)
        .map(|photo| photo.to_string_lossy().into_owned())
        .collect();
    crate::library::sidecars::ensure_online(&photos)?;
    let _card_use =
        crate::library::rapidroom_eject::CardUse::hold(photos.iter().chain(roots.iter()));
    crate::video::project_files::settle_writes(&photos)?;
    // Immich placeholders are downloaded first, as in the normal move.
    for planned in &preview.moves {
        for photo in &planned.photos {
            crate::integrations::immich::ensure_local(&app_handle, photo).await?;
        }
    }
    let settings = crate::app::settings::load_settings(app_handle.clone()).unwrap_or_default();
    let receipts = app_handle
        .path()
        .app_data_dir()
        .map_err(|e| e.to_string())?
        .join("move-receipts");
    tauri::async_runtime::spawn_blocking(move || {
        use crate::library::rapidroom_file_ops::move_undo::{MovedFiles, note_merged};
        let albums = crate::library::albums::stored_albums(&app_handle).unwrap_or_default();
        let albums = albums.unwrap_or_default();
        let mut merged = HashMap::new();
        let outcome = execute_preview_with(
            &preview,
            &to_roots(&roots),
            settings.folder_capture_time_shift_minutes.as_ref(),
            |group, destination| {
                let destination = destination.to_string_lossy();
                let moved = note_merged(group, &destination, &albums, || {
                    crate::library::rapidroom_file_ops::move_files_and_update_references(
                        group,
                        &destination,
                        &receipts,
                        |renames| {
                            crate::library::albums::sync_album_path_changes_checked(
                                &app_handle,
                                Some(renames),
                                None,
                                None,
                            )
                        },
                    )
                })?;
                merged.extend(moved.merged);
                Ok(moved.outcome)
            },
        )?;
        Ok(MovedFiles { outcome, merged })
    })
    .await
    .map_err(|e| e.to_string())?
}

#[cfg(all(test, target_os = "linux", target_env = "gnu"))]
#[path = "rapidroom_date_move_tests.rs"]
mod date_move_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn write_photo(folder: &Path, name: &str, date: &str) -> PathBuf {
        fs::create_dir_all(folder).unwrap();
        let source = folder.join(name);
        fs::write(&source, format!("photo bytes {name}")).unwrap();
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

    fn wall(text: &str) -> NaiveDateTime {
        NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M").unwrap()
    }

    /// (folder, window, capture date, destination). The library badge reads these same windows
    /// through `folder_date_windows`, so it can't disagree with the move.
    type FolderCase = (
        &'static str,
        Option<(&'static str, &'static str)>,
        &'static str,
        Option<&'static str>,
    );

    const FOLDER_CASES: &[FolderCase] = &[
        (
            "/lib/2024/2024-12-31",
            Some(("2024-12-31T00:00:00", "2025-01-01T04:00:00")),
            "2025-01-01",
            Some("/lib/2025/2025-01-01"),
        ),
        (
            "/lib/2024/06",
            Some(("2024-06-01T00:00:00", "2024-07-01T04:00:00")),
            "2025-01-01",
            Some("/lib/2025/01"),
        ),
        (
            "/lib/2024/06/15",
            Some(("2024-06-15T00:00:00", "2024-06-16T04:00:00")),
            "2024-06-16",
            Some("/lib/2024/06/16"),
        ),
        (
            "/lib/2024-06-01 Wedding/Selects",
            Some(("2024-06-01T00:00:00", "2024-06-02T04:00:00")),
            "2025-01-01",
            Some("/lib/2025-01-01 Wedding/Selects"),
        ),
        (
            "/lib/2024/2024-06/2024-06-15 Party",
            Some(("2024-06-15T00:00:00", "2024-06-16T04:00:00")),
            "2024-07-01",
            Some("/lib/2024/2024-07/2024-07-01 Party"),
        ),
        (
            "/lib/Trip 2024-06",
            Some(("2024-06-01T00:00:00", "2024-07-01T04:00:00")),
            "2024-08-02",
            Some("/lib/Trip 2024-08"),
        ),
        (
            "/lib/2024",
            Some(("2024-01-01T00:00:00", "2025-01-01T04:00:00")),
            "2023-05-05",
            Some("/lib/2023"),
        ),
        (
            "/lib/trip-2024",
            Some(("2024-01-01T00:00:00", "2025-01-01T04:00:00")),
            "2023-05-05",
            Some("/lib/trip-2023"),
        ),
        // The import's default `YYYY/MM-DD` layout.
        (
            "/lib/2024/12-31",
            Some(("2024-12-31T00:00:00", "2025-01-01T04:00:00")),
            "2025-01-01",
            Some("/lib/2025/01-01"),
        ),
        (
            "/lib/2024/06-15 Party",
            Some(("2024-06-15T00:00:00", "2024-06-16T04:00:00")),
            "2024-06-20",
            Some("/lib/2024/06-20 Party"),
        ),
        // A subfolder below a year or month folder may be a period the parser can't read:
        // flag, don't move.
        (
            "/lib/2024/June",
            Some(("2024-01-01T00:00:00", "2025-01-01T04:00:00")),
            "2025-03-01",
            None,
        ),
        (
            "/lib/2024/06/15 Party",
            Some(("2024-06-01T00:00:00", "2024-07-01T04:00:00")),
            "2024-07-01",
            None,
        ),
        // The year folder above would be wrong too, and it has a name: flag, don't move.
        (
            "/lib/2024 Trips/2024-12-31 NYE",
            Some(("2024-12-31T00:00:00", "2025-01-01T04:00:00")),
            "2025-01-02",
            None,
        ),
        // A range above the dated folder: flag, don't move.
        (
            "/lib/2024-06-01 to 2024-06-05/2024-06-02",
            Some(("2024-06-02T00:00:00", "2024-06-03T04:00:00")),
            "2024-06-04",
            None,
        ),
        // Not dates, or not one date: never flagged.
        ("/lib/Room 1205", None, "2025-01-01", None),
        ("/lib/Video 1080p", None, "2025-01-01", None),
        (
            "/lib/2024-06-01 to 2024-06-05 Trip",
            None,
            "2025-01-01",
            None,
        ),
        ("/lib/2023-2024 season", None, "2025-01-01", None),
        ("/lib/20240601", None, "2025-01-01", None),
        // Dates written another way: reading only the year would make up a date.
        ("/lib/2024/2024_06_15", None, "2025-01-01", None),
        ("/lib/2024.06.15", None, "2025-01-01", None),
        ("/lib/15.06.2024", None, "2025-01-01", None),
        ("/lib/15-06-2024", None, "2025-01-01", None),
        ("/lib/2024-02-30", None, "2025-01-01", None),
        ("/lib/2024/13", None, "2025-01-01", None),
        ("/lib/holiday", None, "2025-01-01", None),
        // Only the path below the library root counts.
        ("/lib", None, "2025-01-01", None),
        ("/elsewhere/2024", None, "2025-01-01", None),
    ];

    #[test]
    fn folder_dates_windows_and_destinations() {
        let roots = [PathBuf::from("/lib")];
        for &(folder, window, captured, destination) in FOLDER_CASES {
            let expected = window.map(|(start, end)| FolderDateWindow {
                start: start.into(),
                end: end.into(),
            });
            assert_eq!(
                folder_date_window(Path::new(folder), &roots),
                expected,
                "{folder}"
            );
            let captured = NaiveDate::parse_from_str(captured, "%Y-%m-%d").unwrap();
            let moved = folder_date(Path::new(folder), &roots)
                .and_then(|date| destination_folder(&date, captured));
            assert_eq!(moved.as_deref(), destination.map(Path::new), "{folder}");
        }
        let nested = [PathBuf::from("/lib"), PathBuf::from("/lib/2024")];
        assert_eq!(
            folder_date_window(Path::new("/lib/2024/Hawaii"), &nested),
            None
        );
    }

    #[test]
    fn late_night_grace_and_photo_dates_are_final() {
        let roots = [PathBuf::from("/lib")];
        let folder = folder_date(Path::new("/lib/2024-12-31 NYE"), &roots).unwrap();
        assert!(!outside_window(&folder, wall("2025-01-01 03:59")));
        assert!(outside_window(&folder, wall("2025-01-01 04:00")));
        assert!(outside_window(&folder, wall("2024-12-30 23:59")));

        let exif = HashMap::from([
            (
                "DateTimeOriginal".to_string(),
                "2026:10:19 23:30:00".to_string(),
            ),
            ("OffsetTimeOriginal".to_string(), "-10:00".to_string()),
        ]);
        assert_eq!(
            effective_capture(&exif, None, 60).unwrap().wall,
            wall("2026-10-20 00:30")
        );
        let fixed = effective_capture(&exif, Some("2025-01-02T03:04:00"), 60).unwrap();
        assert_eq!(fixed.wall, wall("2025-01-02 03:04"));
        assert_eq!(
            fixed.instant,
            DateTime::parse_from_rfc3339("2025-01-02T13:04:00Z")
                .unwrap()
                .with_timezone(&Utc)
        );
        assert!(effective_capture(&HashMap::new(), None, 60).is_none());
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
    fn undo_of_a_date_gives_each_half_of_a_pair_its_own_back() {
        let root = tempfile::tempdir().unwrap();
        let raw = write_photo(root.path(), "IMG.ARW", "2026:01:01 10:00:00");
        let jpeg = write_photo(root.path(), "IMG.JPG", "2026:01:01 10:00:00");
        let sidecar = crate::metadata::sidecar::get_primary_sidecar_path;
        let old = Some("2020-01-01T00:00:00".to_string());
        crate::metadata::sidecar::update_capture_time_override(&sidecar(&jpeg), old.clone())
            .unwrap();
        let dates = || [&raw, &jpeg].map(|photo| photo_capture_override(photo));
        let copy = format!("{}?vc=a1b2c3", raw.display());
        let saved = set_photo_capture_override(&copy, Some("2026-03-03 12:00")).unwrap();
        assert_eq!(saved.before, [None, old.clone()]);
        let after = dates();

        let step = |is_undo: bool| {
            let photos = saved.paths.iter().zip(&saved.before);
            let times = photos.map(|(path, before)| {
                let (path, before, after) = (path.clone(), before.clone(), saved.value.clone());
                let (from, to) = if is_undo {
                    (after, before)
                } else {
                    (before, after)
                };
                DateRestore { path, from, to }
            });
            restore_capture_times(times.collect()).unwrap()
        };
        assert_eq!(step(true).restored, saved.paths);
        assert_eq!(dates(), [None, old.clone()]);
        assert_eq!(step(false).restored, saved.paths);
        assert_eq!(dates(), after);

        // A newer date stays, and a photo that can't be read does not hold back the other.
        set_photo_capture_override(&copy, Some("2026-04-04 12:00")).unwrap();
        assert_eq!(step(true).changed, saved.paths);
        set_photo_capture_override(&copy, saved.value.as_deref()).unwrap();
        fs::write(sidecar(&raw), b"{ not json").unwrap();
        let undone = step(true);
        assert_eq!(undone.restored, saved.paths[1..]);
        assert_eq!(undone.unsaved[0].path, saved.paths[0]);
        assert_eq!(photo_capture_override(&jpeg), old);

        // Setting one is for both halves or none.
        assert!(set_photo_capture_override(&copy, Some("2026-05-05 12:00")).is_err());
        assert_eq!(photo_capture_override(&jpeg), old);
        fs::write(sidecar(&raw), b"{\"version\":1}").unwrap();
        fs::write(sidecar(&jpeg), b"{ not json").unwrap();
        assert!(set_photo_capture_override(&copy, Some("2026-05-05 12:00")).is_err());
        assert_eq!(photo_capture_override(&raw), None);
        fs::remove_file(&jpeg).unwrap();
        assert_eq!(step(true).gone, saved.paths[1..]);
    }

    #[test]
    fn undo_of_a_date_on_a_share_that_is_gone_can_be_tried_again() {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("share");
        fs::create_dir(&folder).unwrap();
        let photo = write_photo(&folder, "IMG.JPG", "2026:01:01 10:00:00");
        let time = || DateRestore {
            path: photo.to_string_lossy().into_owned(),
            from: Some("2026-03-03T12:00:00".into()),
            to: Some("2020-01-01T00:00:00".into()),
        };
        set_photo_capture_override(&time().path, time().from.as_deref()).unwrap();
        let away = root.path().join("away");
        fs::rename(&folder, &away).unwrap();
        let answer = restore_capture_times(vec![time()]).unwrap();
        assert_eq!(answer.unsaved.len(), 1);
        assert!(answer.changed.is_empty() && answer.gone.is_empty());
        fs::rename(&away, &folder).unwrap();
        assert_eq!(
            restore_capture_times(vec![time()]).unwrap().restored.len(),
            1
        );
        assert_eq!(photo_capture_override(&photo), time().to);
    }

    #[test]
    fn a_virtual_copy_date_lands_on_the_original_and_its_pair() {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("2026-01-01");
        let raw = write_photo(&folder, "IMG.ARW", "2026:01:01 10:00:00");
        let jpeg = write_photo(&folder, "IMG.JPG", "2026:01:01 10:00:00");
        fs::write(folder.join("IMG.ARW.a1b2c3.rrdata"), b"{\"version\":1}").unwrap();
        let virtual_copy = format!("{}?vc=a1b2c3", raw.display());

        let saved = set_photo_capture_override(&virtual_copy, Some("2026-03-03 12:00")).unwrap();
        assert_eq!(saved.value.as_deref(), Some("2026-03-03T12:00:00"));
        assert_eq!(saved.paths.len(), 2);
        for photo in [&raw, &jpeg] {
            assert_eq!(
                photo_capture_override(photo).as_deref(),
                Some("2026-03-03T12:00:00")
            );
        }
        let vc_sidecar: Value =
            serde_json::from_slice(&fs::read(folder.join("IMG.ARW.a1b2c3.rrdata")).unwrap())
                .unwrap();
        assert!(vc_sidecar.get("capture_time_override").is_none());
        assert_eq!(
            displayed_capture(Path::new(&virtual_copy), None)
                .unwrap()
                .wall,
            wall("2026-03-03 12:00")
        );
        assert_eq!(name_capture_year(&raw), Some(2026));

        let roots = [root.path().to_path_buf()];
        let preview = plan_date_folder_moves(&[virtual_copy], &roots, None).unwrap();
        assert_eq!(preview.moves.len(), 1);
        assert_eq!(preview.moves[0].photos, [raw, jpeg]);
        assert_eq!(preview.moves[0].destination, root.path().join("2026-03-03"));
        assert!(
            preview.moves[0]
                .files
                .contains(&folder.join("IMG.ARW.a1b2c3.rrdata"))
        );
    }

    #[test]
    fn preview_skips_taken_names_and_split_pairs_and_never_writes() {
        let root = tempfile::tempdir().unwrap();
        let wrong = root.path().join("2026-01-01 Trip");
        let right = root.path().join("2026-01-02 Trip");
        let taken = write_photo(&wrong, "taken.ARW", "2026:01:02 12:00:00");
        fs::create_dir_all(&right).unwrap();
        fs::write(right.join("taken.ARW"), b"a different photo").unwrap();
        let raw = write_photo(&wrong, "pair.ARW", "2026:01:02 12:00:00");
        write_photo(&wrong, "pair.JPG", "2026:01:03 12:00:00");
        let roots = [root.path().to_path_buf()];
        let before = std::fs::read_dir(root.path()).unwrap().count();
        let preview = plan_date_folder_moves(
            &[
                taken.to_string_lossy().into_owned(),
                raw.to_string_lossy().into_owned(),
            ],
            &roots,
            None,
        )
        .unwrap();
        assert!(preview.moves.is_empty());
        assert_eq!(
            preview.skipped,
            [
                SkippedPhoto {
                    source: raw,
                    reason: SkippedReason::PairDatesDiffer
                },
                SkippedPhoto {
                    source: taken,
                    reason: SkippedReason::NameTaken {
                        destination: right.join("taken.ARW")
                    }
                },
            ]
        );
        assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), before);
    }

    #[test]
    fn execute_creates_folders_after_confirmation_and_uses_the_normal_move() {
        let root = tempfile::tempdir().unwrap();
        let wrong = root.path().join("2024/2024-12-31");
        let source = write_photo(&wrong, "photo.ARW", "2025:01:01 12:00:00");
        for name in [
            "photo.ARW.rrhistory",
            "photo.ARW.a1b2c3.rrdata",
            "photo.xmp",
        ] {
            fs::write(wrong.join(name), name).unwrap();
        }
        let roots = [root.path().to_path_buf()];
        let paths = vec![source.to_string_lossy().into_owned()];
        let preview = plan_date_folder_moves(&paths, &roots, None).unwrap();
        let right = root.path().join("2025/2025-01-01");
        assert_eq!(preview.moves[0].destination, right);
        assert_eq!(preview.moves[0].files.len(), 5);
        assert_eq!(
            preview.folders_to_create,
            [root.path().join("2025"), right.clone()]
        );
        assert!(!root.path().join("2025").exists());

        let receipts = root.path().join("receipts");
        let mut album_changes = None;
        let outcome = execute_preview_with(&preview, &roots, None, |group, destination| {
            crate::library::rapidroom_file_ops::move_files_and_update_references(
                group,
                &destination.to_string_lossy(),
                &receipts,
                |changes| {
                    album_changes = Some(changes.clone());
                    Ok(())
                },
            )
        })
        .unwrap();
        assert_eq!(outcome.error, None);
        assert_eq!(
            album_changes.unwrap(),
            HashMap::from([(
                source.to_string_lossy().into_owned(),
                right.join("photo.ARW").to_string_lossy().into_owned()
            )])
        );
        for name in [
            "photo.ARW",
            "photo.ARW.rrdata",
            "photo.ARW.rrhistory",
            "photo.ARW.a1b2c3.rrdata",
            "photo.xmp",
        ] {
            assert!(right.join(name).is_file(), "missing {name}");
            assert!(!wrong.join(name).exists(), "left behind {name}");
        }

        let stale = execute_preview_with(&preview, &roots, None, |_, _| {
            Ok(crate::library::rapidroom_file_ops::MoveOutcome {
                moved: HashMap::new(),
                error: None,
            })
        });
        assert!(stale.is_err(), "a changed plan must not run");
    }

    #[test]
    fn a_retry_after_an_interrupted_move_finishes_it_without_duplicates() {
        let root = tempfile::tempdir().unwrap();
        let wrong = root.path().join("2026-01-01");
        let right = root.path().join("2026-01-02");
        let source = write_photo(&wrong, "photo.ARW", "2026:01:02 12:00:00");
        fs::write(wrong.join("photo.xmp"), b"xmp").unwrap();
        // The app stopped after publishing every file but before removing the sources.
        fs::create_dir_all(&right).unwrap();
        for name in ["photo.ARW", "photo.ARW.rrdata", "photo.xmp"] {
            fs::copy(wrong.join(name), right.join(name)).unwrap();
        }
        let roots = [root.path().to_path_buf()];
        let preview =
            plan_date_folder_moves(&[source.to_string_lossy().into_owned()], &roots, None).unwrap();
        assert!(preview.skipped.is_empty(), "{:?}", preview.skipped);
        assert_eq!(preview.moves.len(), 1);
        let receipts = root.path().join("receipts");
        let outcome = execute_preview_with(&preview, &roots, None, |group, destination| {
            crate::library::rapidroom_file_ops::move_files_and_update_references(
                group,
                &destination.to_string_lossy(),
                &receipts,
                |_| Ok(()),
            )
        })
        .unwrap();
        assert_eq!(outcome.error, None);
        assert_eq!(fs::read_dir(&wrong).unwrap().count(), 0);
        let mut names: Vec<String> = fs::read_dir(&right)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(names, ["photo.ARW", "photo.ARW.rrdata", "photo.xmp"]);
    }

    #[test]
    fn a_folder_clock_shift_blocks_the_move_until_the_photo_has_its_own_date() {
        let root = tempfile::tempdir().unwrap();
        let tokyo = root.path().join("2024-06-01 Tokyo");
        let photo = write_photo(&tokyo, "p.ARW", "2024:06:01 20:00:00");
        let roots = [root.path().to_path_buf()];
        let shifts = HashMap::from([(tokyo.to_string_lossy().replace('\\', "/"), 600)]);
        let paths = [photo.to_string_lossy().into_owned()];
        let preview = plan_date_folder_moves(&paths, &roots, Some(&shifts)).unwrap();
        assert!(preview.moves.is_empty());
        assert_eq!(
            preview.skipped,
            [SkippedPhoto {
                source: photo.clone(),
                reason: SkippedReason::FolderClockShift
            }]
        );
        set_photo_capture_override(&paths[0], Some("2024-06-02 06:00")).unwrap();
        let preview = plan_date_folder_moves(&paths, &roots, Some(&shifts)).unwrap();
        assert_eq!(
            preview.moves[0].destination,
            root.path().join("2024-06-02 Tokyo")
        );
    }

    #[test]
    fn a_failed_group_keeps_earlier_moves_and_removes_its_empty_new_folder() {
        let root = tempfile::tempdir().unwrap();
        let a = write_photo(
            &root.path().join("2026-01-01"),
            "a.ARW",
            "2026:01:02 12:00:00",
        );
        let b = write_photo(
            &root.path().join("2026-02-01"),
            "b.ARW",
            "2026:02:02 12:00:00",
        );
        let roots = [root.path().to_path_buf()];
        let paths = [a, b].map(|path| path.to_string_lossy().into_owned());
        let preview = plan_date_folder_moves(&paths, &roots, None).unwrap();
        assert_eq!(preview.folders_to_create.len(), 2);
        let receipts = root.path().join("receipts");
        let mut calls = 0;
        let outcome = execute_preview_with(&preview, &roots, None, |group, destination| {
            calls += 1;
            if calls == 2 {
                return Ok(crate::library::rapidroom_file_ops::MoveOutcome {
                    moved: HashMap::new(),
                    error: Some("network gone".into()),
                });
            }
            crate::library::rapidroom_file_ops::move_files_and_update_references(
                group,
                &destination.to_string_lossy(),
                &receipts,
                |_| Ok(()),
            )
        })
        .unwrap();
        assert_eq!(outcome.error.as_deref(), Some("network gone"));
        assert_eq!(outcome.moved.len(), 1);
        assert!(root.path().join("2026-01-02/a.ARW").is_file());
        assert!(!root.path().join("2026-02-02").exists());
    }
}

#[cfg(test)]
#[path = "rapidroom_camera_clock_tests.rs"]
mod camera_clock_tests;
