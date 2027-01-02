//! Folder-scoped stacks use an ID and position, never absolute member paths.
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};

use chrono::NaiveDateTime;
use serde::{Deserialize, Serialize};

use crate::library::file_ops::{ensure_card_writable_for_paths, write_file_atomic_unmerged};
use crate::library::rapidroom_copy_undo::are_gone_from;
use crate::library::sidecars::{UnsavedPhoto, parse_virtual_path};
use crate::metadata::sidecar::ImageMetadata;

static STACK_WRITES: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct StackMember {
    pub id: String,
    pub position: u32,
}

#[derive(Debug, Serialize)]
pub struct StackUpdate {
    path: String,
    stack: Option<StackMember>,
    /// What it was right before, for the undo.
    before: Option<StackMember>,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StackAction {
    Stack,
    Unstack,
    Cover,
}

fn metadata(path: &Path) -> Result<ImageMetadata, String> {
    let Some(bytes) = crate::metadata::sidecar::read_to_write(path).map_err(|e| e.to_string())?
    else {
        return Ok(ImageMetadata::default());
    };
    serde_json::from_slice(&bytes)
        .map_err(|e| format!("Cannot read sidecar {}: {e}", path.display()))
}

fn source(path: &str) -> Result<PathBuf, String> {
    if path.contains('?') {
        return Err("Virtual copies cannot be stacked".into());
    }
    let logical = PathBuf::from(path);
    let physical = std::fs::canonicalize(&logical).map_err(|e| e.to_string())?;
    if !physical.is_file() || !crate::decode::formats::is_supported_image_file(&logical) {
        return Err("Stacks require local image files".into());
    }
    Ok(logical)
}

// Preflight every sidecar, then replace each atomically. Restore exact bytes on
// an I/O error and report any rollback failures rather than claiming success.
fn persist(updates: &[(PathBuf, Option<StackMember>)]) -> Result<Vec<StackUpdate>, String> {
    persist_with(updates, |path, bytes| {
        write_file_atomic_unmerged(path, bytes)
    })
}

fn persist_with(
    updates: &[(PathBuf, Option<StackMember>)],
    write: impl Fn(&Path, &[u8]) -> std::io::Result<()>,
) -> Result<Vec<StackUpdate>, String> {
    let paths: Vec<String> = updates
        .iter()
        .map(|(p, _)| p.to_string_lossy().into_owned())
        .collect();
    ensure_card_writable_for_paths(&paths)?;
    let sidecars: Vec<_> = updates
        .iter()
        .map(|(p, _)| parse_virtual_path(&p.to_string_lossy()).1)
        .collect();
    let _guard = crate::metadata::sidecar::lock_sidecars(&sidecars).map_err(|e| e.to_string())?;
    let mut writes = Vec::new();
    let mut befores = Vec::new();
    for (path, stack) in updates {
        let (_, sidecar) = parse_virtual_path(&path.to_string_lossy());
        let old = match std::fs::read(&sidecar) {
            Ok(bytes) => Some(bytes),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(e.to_string()),
        };
        // Validate the document but keep unknown destination-owned fields.
        let before = metadata(&sidecar)?.stack;
        let mut value =
            crate::metadata::sidecar::sidecar_document(&sidecar).map_err(|e| e.to_string())?;
        value
            .as_object_mut()
            .ok_or("Sidecar must be an object")?
            .insert(
                "stack".into(),
                serde_json::to_value(stack).map_err(|e| e.to_string())?,
            );
        // An explicit null is a tombstone: a later stale ordinary save must
        // not resurrect membership after Unstack.
        let json = serde_json::to_string_pretty(&value).map_err(|e| e.to_string())?;
        writes.push((sidecar, old, json));
        befores.push(before);
    }
    for (index, (sidecar, _, json)) in writes.iter().enumerate() {
        if let Err(error) = write(sidecar, json.as_bytes()) {
            let mut failures = Vec::new();
            for (saved, old, _) in writes[..index].iter().rev() {
                let result = match old {
                    Some(bytes) => write(saved, bytes),
                    None => std::fs::remove_file(saved),
                };
                if let Err(e) = result {
                    failures.push(format!("{}: {e}", saved.display()));
                }
            }
            return Err(format!(
                "Stack save failed: {}: {error}; rollback failures: {}",
                sidecar.display(),
                failures.join(", ")
            ));
        }
    }
    for (path, _) in updates {
        let (_, sidecar) = parse_virtual_path(&path.to_string_lossy());
        let saved = metadata(&sidecar)?;
        crate::metadata::sidecar::note_rapidroom_sidecar_written(&sidecar, &saved);
    }
    Ok(updates
        .iter()
        .zip(befores)
        .map(|((p, stack), before)| StackUpdate {
            path: p.to_string_lossy().into_owned(),
            stack: stack.clone(),
            before,
        })
        .collect())
}

pub(crate) fn expanded(paths: &[String]) -> Result<Vec<PathBuf>, String> {
    expand(paths, true)
}

/// Stack structure edits stay strict. Only metadata commands pass unsupported
/// paths through untouched and ignore unreadable neighbour sidecars.
fn expand(paths: &[String], strict: bool) -> Result<Vec<PathBuf>, String> {
    let mut all = Vec::with_capacity(paths.len());
    let mut selected = Vec::new();
    for path in paths {
        match source(path) {
            Ok(source) => {
                all.push(source.clone());
                selected.push(source);
            }
            Err(error) if strict => return Err(error),
            Err(_) => all.push(PathBuf::from(path)),
        }
    }
    let mut ids: HashMap<PathBuf, HashSet<String>> = HashMap::new();
    for path in &selected {
        let (_, sidecar) = parse_virtual_path(&path.to_string_lossy());
        let own = match metadata(&sidecar) {
            Err(error) if strict => return Err(error),
            // The write of this photo names it, and the others are saved (#1194).
            own => own.ok().and_then(|meta| meta.stack),
        };
        if let Some(stack) = own {
            ids.entry(path.parent().unwrap().to_path_buf())
                .or_default()
                .insert(stack.id);
        }
    }
    for (folder, stack_ids) in ids {
        let mut members = Vec::new();
        for entry in std::fs::read_dir(folder).map_err(|e| e.to_string())? {
            let path = entry.map_err(|e| e.to_string())?.path();
            if !path.is_file() || !crate::decode::formats::is_supported_image_file(&path) {
                continue;
            }
            let (_, sidecar) = parse_virtual_path(&path.to_string_lossy());
            let neighbour = if strict {
                metadata(&sidecar)?.stack
            } else {
                metadata(&sidecar).ok().and_then(|meta| meta.stack)
            };
            if let Some(stack) = neighbour
                && stack_ids.contains(&stack.id)
            {
                members.push((stack.position, source(&path.to_string_lossy())?));
            }
        }
        members.sort();
        all.extend(members.into_iter().map(|(_, p)| p));
    }
    let mut seen = HashSet::new();
    all.retain(|p| seen.insert(std::fs::canonicalize(p).unwrap_or_else(|_| p.clone())));
    Ok(all)
}

pub(crate) fn metadata_paths(paths: &[String]) -> Result<Vec<String>, String> {
    let (virtual_paths, physical): (Vec<_>, Vec<_>) =
        paths.iter().cloned().partition(|p| p.contains("?vc="));
    let mut targets: Vec<String> = expand(&physical, false)?
        .iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect();
    targets.extend(virtual_paths);
    let mut seen = HashSet::new();
    targets.retain(|p| seen.insert(p.clone()));
    Ok(targets)
}

/// The photos that a star or flag for the whole stack reaches, also those that the list does not have.
#[tauri::command]
pub async fn stack_member_paths(paths: Vec<String>) -> Result<Vec<String>, String> {
    tauri::async_runtime::spawn_blocking(move || metadata_paths(&paths))
        .await
        .map_err(|e| e.to_string())?
}

fn group_updates(paths: &[PathBuf]) -> Result<Vec<(PathBuf, Option<StackMember>)>, String> {
    if paths.len() < 2 {
        return Err("Select at least two images to stack".into());
    }
    let folder = parent_identity(&paths[0]);
    if paths.iter().any(|p| parent_identity(p) != folder) {
        return Err("A stack must be in one folder".into());
    }
    let id = uuid::Uuid::new_v4().to_string();
    Ok(paths
        .iter()
        .enumerate()
        .map(|(i, p)| {
            (
                p.clone(),
                Some(StackMember {
                    id: id.clone(),
                    position: i as u32,
                }),
            )
        })
        .collect())
}

#[tauri::command]
pub async fn edit_photo_stack(
    paths: Vec<String>,
    action: StackAction,
) -> Result<Vec<StackUpdate>, String> {
    tauri::async_runtime::spawn_blocking(move || edit_photo_stack_on_disk(paths, action))
        .await
        .map_err(|e| e.to_string())?
}

pub(crate) fn edit_photo_stack_on_disk(
    paths: Vec<String>,
    action: StackAction,
) -> Result<Vec<StackUpdate>, String> {
    let _lock = STACK_WRITES.lock().unwrap_or_else(|e| e.into_inner());
    ensure_card_writable_for_paths(&paths)?;
    if paths.is_empty() {
        return Err("No images selected".into());
    }
    let all = expanded(&paths)?;
    let updates = match action {
        StackAction::Stack => group_updates(&all)?,
        StackAction::Unstack => {
            let mut updates = Vec::new();
            for path in all {
                let (_, sidecar) = parse_virtual_path(&path.to_string_lossy());
                if metadata(&sidecar)?.stack.is_some() {
                    updates.push((path, None));
                }
            }
            updates
        }
        StackAction::Cover => {
            if paths.len() != 1 {
                return Err("Choose one cover image".into());
            }
            let (_, sidecar) = parse_virtual_path(&paths[0]);
            if metadata(&sidecar)?.stack.is_none() {
                return Err("Image is not stacked".into());
            }
            group_updates(&all)?
        }
    };
    persist(&updates)
}

/// Stacks photos in this order, the cover first. Changes nothing and returns false when one of them
/// is in a stack or was taken out of one: that was decided in RapidRoom.
pub(crate) fn stack_unless_stacked(paths: &[PathBuf]) -> Result<bool, String> {
    let _lock = STACK_WRITES.lock().unwrap_or_else(|e| e.into_inner());
    for path in paths {
        let path = source(&path.to_string_lossy())?;
        let (_, sidecar) = parse_virtual_path(&path.to_string_lossy());
        let stored =
            crate::metadata::sidecar::read_to_write(&sidecar).map_err(|e| e.to_string())?;
        if let Some(bytes) = stored {
            let value: serde_json::Value = serde_json::from_slice(&bytes)
                .map_err(|e| format!("Cannot read sidecar {}: {e}", sidecar.display()))?;
            if value.get("stack").is_some() {
                return Ok(false);
            }
        }
    }
    persist(&group_updates(paths)?).map(|_| true)
}

fn capture_time(exif: &HashMap<String, String>) -> Option<NaiveDateTime> {
    let date = exif.get("DateTimeOriginal")?.trim().trim_matches('"');
    let base = NaiveDateTime::parse_from_str(date, "%Y:%m:%d %H:%M:%S")
        .or_else(|_| NaiveDateTime::parse_from_str(date, "%Y-%m-%d %H:%M:%S"))
        .ok()?;
    let digits = exif
        .get("SubSecTimeOriginal")
        .map(|s| s.trim().trim_matches('"'))
        .unwrap_or("");
    if !digits.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let digits: String = digits.chars().take(9).collect();
    let nanos = digits.parse::<i64>().unwrap_or(0) * 10i64.pow(9 - digits.len() as u32);
    let time = base.checked_add_signed(chrono::Duration::nanoseconds(nanos))?;
    // Offset-less photos keep legacy camera-clock grouping; only recorded zones define an instant.
    let seconds = crate::metadata::exif_processing::recorded_capture_offset(exif)
        .map_or(0, |zone| zone.local_minus_utc());
    time.checked_sub_signed(chrono::Duration::seconds(i64::from(seconds)))
}

// ExposureBiasValue is a plain number for RAW files and may be a fraction or
// carry a unit in other sources.
fn exposure_bias(exif: &HashMap<String, String>) -> Option<f64> {
    let text = exif.get("ExposureBiasValue")?.trim().trim_matches('"');
    if let Some((n, d)) = text.split_once('/') {
        let (n, d) = (n.trim().parse::<f64>().ok()?, d.trim().parse::<f64>().ok()?);
        return (d != 0.0).then_some(n / d);
    }
    let number: String = text
        .chars()
        .take_while(|c| c.is_ascii_digit() || matches!(c, '+' | '-' | '.'))
        .collect();
    number.parse().ok().filter(|v: &f64| v.is_finite())
}

// A bracket's cover is its normal exposure: when the members' exposure bias
// differs, the member at the median bias leads. The median stays correct with
// a camera exposure compensation dial offset (a +/-1 bracket at -0.7 is
// -1.7/-0.7/+0.3). Otherwise (bursts) capture order stays.
fn bracket_cover_first(groups: &mut [Vec<String>], bias: &HashMap<String, f64>) {
    for group in groups {
        let values: Option<Vec<f64>> = group.iter().map(|p| bias.get(p).copied()).collect();
        let Some(values) = values else { continue };
        let (lo, hi) = values
            .iter()
            .fold((f64::MAX, f64::MIN), |(lo, hi), v| (lo.min(*v), hi.max(*v)));
        if hi - lo < 0.25 {
            continue;
        }
        let mut order: Vec<usize> = (0..values.len()).collect();
        order.sort_by(|a, b| values[*a].total_cmp(&values[*b]));
        let best = if order.len() == 2 {
            // With only two exposures, the lower median can be the dark frame.
            // Prefer the recorded compensation nearest neutral, retaining
            // capture order when the pair is symmetric.
            (0..values.len())
                .min_by(|a, b| values[*a].abs().total_cmp(&values[*b].abs()))
                .unwrap()
        } else {
            order[(order.len() - 1) / 2]
        };
        group[..=best].rotate_right(1);
    }
}

fn parent_identity(path: &Path) -> PathBuf {
    let parent = path.parent().unwrap_or_else(|| Path::new(""));
    std::fs::canonicalize(parent).unwrap_or_else(|_| parent.to_path_buf())
}

fn exposure_duration(exif: &HashMap<String, String>) -> chrono::Duration {
    let seconds = exif
        .get("ExposureTime")
        .and_then(|value| {
            let text = value
                .trim()
                .trim_matches('"')
                .split_whitespace()
                .next()?
                .trim_end_matches('s');
            let value = if let Some((n, d)) = text.split_once('/') {
                n.parse::<f64>().ok()? / d.parse::<f64>().ok()?
            } else {
                text.parse::<f64>().ok()?
            };
            (value.is_finite() && (0.0..=86400.0).contains(&value)).then_some(value)
        })
        .unwrap_or(0.0);
    chrono::Duration::nanoseconds((seconds * 1e9).round() as i64)
}

fn time_groups(
    photos: Vec<(PathBuf, NaiveDateTime, chrono::Duration)>,
    seconds: f64,
) -> Result<Vec<Vec<String>>, String> {
    if !seconds.is_finite() || !(0.0..=3600.0).contains(&seconds) {
        return Err("Use a capture-time gap from 0 to 3600 seconds".into());
    }
    // Resolve each folder once, rather than doing filesystem I/O in sort comparisons.
    let mut photos: Vec<_> = photos
        .into_iter()
        .map(|(path, start, duration)| {
            let folder = parent_identity(&path);
            let end = start.checked_add_signed(duration).unwrap_or(start);
            (folder, path, start, end)
        })
        .collect();
    photos.sort_by(|a, b| a.0.cmp(&b.0).then(a.2.cmp(&b.2)).then(a.1.cmp(&b.1)));
    let starts: HashMap<_, _> = photos
        .iter()
        .map(|(_, p, t, _)| (p.to_string_lossy().into_owned(), *t))
        .collect();
    let gap = chrono::Duration::nanoseconds((seconds * 1e9).round() as i64);
    let mut groups: Vec<Vec<String>> = Vec::new();
    let mut previous: Option<(PathBuf, NaiveDateTime)> = None;
    for (folder, path, start, end) in photos {
        let same = previous.as_ref().is_some_and(|(prev_folder, prev_end)| {
            *prev_folder == folder && start - *prev_end <= gap
        });
        if !same {
            groups.push(Vec::new());
        }
        groups
            .last_mut()
            .unwrap()
            .push(path.to_string_lossy().into_owned());
        let last_end = if same {
            previous.as_ref().unwrap().1.max(end)
        } else {
            end
        };
        previous = Some((folder, last_end));
    }
    groups.retain(|group| {
        if group.len() < 2 {
            return false;
        }
        if group.len() != 2 {
            return true;
        }
        let a = Path::new(&group[0]);
        let b = Path::new(&group[1]);
        let jpeg = |p: &Path| {
            p.extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("jpg") || e.eq_ignore_ascii_case("jpeg"))
        };
        let same_stem = a
            .file_stem()
            .zip(b.file_stem())
            .is_some_and(|(a, b)| a.eq_ignore_ascii_case(b));
        let pair = same_stem
            && ((crate::decode::formats::is_raw_file(a) && jpeg(b))
                || (jpeg(a) && crate::decode::formats::is_raw_file(b)))
            && (starts[&group[0]] - starts[&group[1]]).abs() <= chrono::Duration::milliseconds(10);
        !pair
    });
    Ok(groups)
}

#[tauri::command]
pub async fn preview_photo_stacks(
    paths: Vec<String>,
    seconds: f64,
) -> Result<Vec<Vec<String>>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let mut photos = Vec::new();
        let mut bias = HashMap::new();
        let mut seen = HashSet::new();
        for path in paths {
            let path = match source(&path) {
                Ok(path) => path,
                Err(_) => continue,
            };
            let Ok(identity) = std::fs::canonicalize(&path) else {
                continue;
            };
            if !seen.insert(identity) {
                continue;
            }
            let (_, sidecar) = parse_virtual_path(&path.to_string_lossy());
            // Apply refuses a batch holding an unreadable sidecar, so such a photo is not offered.
            let Ok(meta) = metadata(&sidecar) else {
                continue;
            };
            if meta.stack.is_some() {
                continue;
            }
            let exif = meta.exif.unwrap_or_else(|| {
                crate::decode::rapidroom_image_loader::RawFile::open(&path)
                    .map(|file| {
                        crate::metadata::exif_processing::read_exif_data_in(
                            &path.to_string_lossy(),
                            &file,
                        )
                    })
                    .unwrap_or_default()
            });
            if let Some(time) = capture_time(&exif) {
                if let Some(ev) = exposure_bias(&exif) {
                    bias.insert(path.to_string_lossy().into_owned(), ev);
                }
                photos.push((path, time, exposure_duration(&exif)));
            }
        }
        let mut groups = time_groups(photos, seconds)?;
        bracket_cover_first(&mut groups, &bias);
        Ok(groups)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn apply_photo_stacks(groups: Vec<Vec<String>>) -> Result<Vec<StackUpdate>, String> {
    tauri::async_runtime::spawn_blocking(move || apply_photo_stacks_on_disk(groups))
        .await
        .map_err(|e| e.to_string())?
}

fn apply_photo_stacks_on_disk(groups: Vec<Vec<String>>) -> Result<Vec<StackUpdate>, String> {
    let _lock = STACK_WRITES.lock().unwrap_or_else(|e| e.into_inner());
    let mut updates = Vec::new();
    let mut seen = HashSet::new();
    for group in groups {
        let paths = group
            .iter()
            .map(|p| source(p))
            .collect::<Result<Vec<_>, _>>()?;
        for path in &paths {
            if !seen.insert(std::fs::canonicalize(path).map_err(|e| e.to_string())?) {
                return Err("An image belongs to multiple preview groups".into());
            }
            let (_, sidecar) = parse_virtual_path(&path.to_string_lossy());
            if metadata(&sidecar)?.stack.is_some() {
                return Err("Stacks changed; preview again before applying".into());
            }
        }
        updates.extend(group_updates(&paths)?);
    }
    persist(&updates)
}

/// One photo of a stack step: what the step left, and what it gets back.
#[derive(Debug, Deserialize)]
pub struct StackRestore {
    path: String,
    from: Option<StackMember>,
    to: Option<StackMember>,
}

#[derive(Debug, Default, Serialize)]
pub struct StacksRestored {
    updates: Vec<StackUpdate>,
    /// In another stack since, or in none: they stay as they are.
    changed: Vec<String>,
    gone: Vec<String>,
    unsaved: Vec<UnsavedPhoto>,
}

/// Undo and redo of a stack step. Each group is one stack: it comes back whole or stays as it is.
#[tauri::command]
pub async fn restore_photo_stacks(
    groups: Vec<Vec<StackRestore>>,
) -> Result<StacksRestored, String> {
    tauri::async_runtime::spawn_blocking(move || restore_photo_stacks_on_disk(groups))
        .await
        .map_err(|e| e.to_string())
}

fn restore_photo_stacks_on_disk(groups: Vec<Vec<StackRestore>>) -> StacksRestored {
    let _lock = STACK_WRITES.lock().unwrap_or_else(|e| e.into_inner());
    let mut restored = StacksRestored::default();
    for group in groups {
        let is_gone = |photo: &StackRestore| {
            let folder = Path::new(&photo.path)
                .parent()
                .unwrap_or_else(|| Path::new(""));
            let folder = folder.to_string_lossy().into_owned();
            are_gone_from(folder, vec![photo.path.clone()])
        };
        let (gone, group): (Vec<_>, Vec<_>) = group.into_iter().partition(is_gone);
        restored
            .gone
            .extend(gone.into_iter().map(|photo| photo.path));
        match restore_group(&group) {
            Ok(Some(updates)) => restored.updates.extend(updates),
            Ok(None) => restored
                .changed
                .extend(group.into_iter().map(|photo| photo.path)),
            Err(reason) => restored
                .unsaved
                .extend(group.into_iter().map(|photo| UnsavedPhoto {
                    path: photo.path,
                    reason: reason.clone(),
                })),
        }
    }
    restored
}

/// `None` when one of the photos is not in the stack any more that the step left it in.
fn restore_group(group: &[StackRestore]) -> Result<Option<Vec<StackUpdate>>, String> {
    let mut updates = Vec::new();
    for photo in group {
        let path = source(&photo.path)?;
        let (_, sidecar) = parse_virtual_path(&photo.path);
        let now = metadata(&sidecar)?.stack;
        if now != photo.from && now != photo.to {
            return Ok(None);
        }
        updates.push((path, photo.to.clone()));
    }
    persist(&updates).map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::file_ops::card_mode_test_support::{CardMode, folders, snapshot};
    use crate::library::file_ops::write_file_atomic;

    fn time(date: &str, sub: &str) -> NaiveDateTime {
        capture_time(&HashMap::from([
            ("DateTimeOriginal".into(), date.into()),
            ("SubSecTimeOriginal".into(), sub.into()),
        ]))
        .unwrap()
    }

    #[test]
    fn subseconds_order_and_split_precisely_without_crossing_folders() {
        let date = "2026:10:12 12:00:00";
        let groups = time_groups(
            vec![
                (
                    PathBuf::from("/a/late.jpg"),
                    time(date, "90"),
                    chrono::Duration::zero(),
                ),
                (
                    PathBuf::from("/a/first.jpg"),
                    time(date, "1"),
                    chrono::Duration::zero(),
                ),
                (
                    PathBuf::from("/a/second.jpg"),
                    time(date, "200000001"),
                    chrono::Duration::zero(),
                ),
                (
                    PathBuf::from("/b/other.jpg"),
                    time(date, "1"),
                    chrono::Duration::zero(),
                ),
            ],
            0.100000001,
        )
        .unwrap();
        assert_eq!(groups, vec![vec!["/a/first.jpg", "/a/second.jpg"]]);
        assert!(capture_time(&HashMap::new()).is_none());
        assert!(
            capture_time(&HashMap::from([
                ("DateTimeOriginal".into(), date.into()),
                ("SubSecTimeOriginal".into(), "bad".into())
            ]))
            .is_none()
        );
        assert!(time_groups(Vec::new(), f64::NAN).is_err());
        assert!(time_groups(Vec::new(), -1.0).is_err());
    }

    #[test]
    fn bracket_cover_is_the_median_exposure_and_bursts_keep_capture_order() {
        let ev = |pairs: &[(&str, f64)]| -> HashMap<String, f64> {
            pairs.iter().map(|(p, v)| (p.to_string(), *v)).collect()
        };
        let names = |a: &str, b: &str, c: &str| vec![a.to_string(), b.to_string(), c.to_string()];
        let mut groups = vec![names("dark", "normal", "light")];
        bracket_cover_first(
            &mut groups,
            &ev(&[("dark", -2.0), ("normal", 0.0), ("light", 2.0)]),
        );
        assert_eq!(groups[0], names("normal", "dark", "light"));
        let mut groups = vec![names("normal", "dark", "light")];
        bracket_cover_first(
            &mut groups,
            &ev(&[("dark", -2.0), ("normal", 0.0), ("light", 2.0)]),
        );
        assert_eq!(groups[0], names("normal", "dark", "light"));
        // Camera dial at -0.7: a +/-1 bracket records -1.7/-0.7/+0.3.
        let mut offset = vec![names("dark", "normal", "light")];
        bracket_cover_first(
            &mut offset,
            &ev(&[("dark", -1.7), ("normal", -0.7), ("light", 0.3)]),
        );
        assert_eq!(offset[0], names("normal", "dark", "light"));
        let mut burst = vec![names("a", "b", "c")];
        bracket_cover_first(&mut burst, &ev(&[("a", 0.0), ("b", 0.0), ("c", 0.0)]));
        assert_eq!(burst[0], names("a", "b", "c"));
        let mut unknown = vec![names("a", "b", "c")];
        bracket_cover_first(&mut unknown, &ev(&[("a", -1.0), ("b", 1.0)]));
        assert_eq!(unknown[0], names("a", "b", "c"));
        let one = |v: &str| HashMap::from([("ExposureBiasValue".to_string(), v.to_string())]);
        assert_eq!(exposure_bias(&one("-0.666")), Some(-0.666));
        assert_eq!(exposure_bias(&one("+2 EV")), Some(2.0));
        assert_eq!(exposure_bias(&one("-2/3")), Some(-2.0 / 3.0));
        assert_eq!(exposure_bias(&HashMap::new()), None);
    }

    #[test]
    fn two_frame_brackets_prefer_neutral_and_pairs_do_not_become_bursts() {
        let mut groups = vec![vec!["dark".to_owned(), "neutral".to_owned()]];
        bracket_cover_first(
            &mut groups,
            &HashMap::from([("dark".into(), -1.0), ("neutral".into(), 0.0)]),
        );
        assert_eq!(groups[0], vec!["neutral", "dark"]);
        let start = time("2026:10:19 21:00:00", "");
        let d = |value: &str| {
            exposure_duration(&HashMap::from([("ExposureTime".into(), value.into())]))
        };
        let pair = vec![
            (PathBuf::from("/photos/DSC001.ARW"), start, d("30 s")),
            (PathBuf::from("/photos/DSC001.JPG"), start, d("30")),
        ];
        assert!(time_groups(pair.clone(), 1.0).unwrap().is_empty());
        let mut bracket = pair;
        bracket.push((
            PathBuf::from("/photos/DSC002.ARW"),
            start + chrono::Duration::seconds(31),
            d("1/2"),
        ));
        assert_eq!(time_groups(bracket.clone(), 1.0).unwrap()[0].len(), 3);
        assert!(time_groups(bracket, 0.9).unwrap().is_empty());
        assert_eq!(d("1/2"), chrono::Duration::milliseconds(500));
        assert_eq!(d("1/0"), chrono::Duration::zero());
    }

    #[test]
    fn metadata_expansion_keeps_videos_and_ignores_unreadable_neighbours() {
        let dir = tempfile::tempdir().unwrap();
        let first = dir.path().join("first.jpg");
        let second = dir.path().join("second.jpg");
        let broken = dir.path().join("broken.jpg");
        let video = dir.path().join("clip.mp4");
        for path in [&first, &second, &broken, &video] {
            std::fs::write(path, b"fixture").unwrap();
        }
        for (path, position) in [(&first, 0), (&second, 1)] {
            let (_, sidecar) = parse_virtual_path(&path.to_string_lossy());
            std::fs::write(
                sidecar,
                serde_json::to_vec(&serde_json::json!({
                    "stack": {"id": "stack-1", "position": position}
                }))
                .unwrap(),
            )
            .unwrap();
        }
        let (_, broken_sidecar) = parse_virtual_path(&broken.to_string_lossy());
        std::fs::write(broken_sidecar, b"{ broken").unwrap();

        let mut paths = metadata_paths(&[
            first.to_string_lossy().into_owned(),
            video.to_string_lossy().into_owned(),
        ])
        .unwrap();
        paths.sort();
        let mut expected = vec![
            std::fs::canonicalize(first)
                .unwrap()
                .to_string_lossy()
                .into_owned(),
            std::fs::canonicalize(second)
                .unwrap()
                .to_string_lossy()
                .into_owned(),
            video.to_string_lossy().into_owned(),
        ];
        expected.sort();
        assert_eq!(paths, expected);
    }

    #[test]
    fn preview_skips_videos_video_projects_and_missing_files() {
        let dir = tempfile::tempdir().unwrap();
        let first = dir.path().join("first.jpg");
        let second = dir.path().join("second.jpg");
        let video = dir.path().join("clip.mp4");
        let project = dir.path().join("project.rrproj");
        let missing = dir.path().join("missing.jpg");
        for path in [&first, &second, &video, &project] {
            std::fs::write(path, b"fixture").unwrap();
        }
        for (path, date) in [
            (&first, "2026:10:12 12:00:00"),
            (&second, "2026:10:12 12:00:01"),
        ] {
            let (_, sidecar) = parse_virtual_path(&path.to_string_lossy());
            std::fs::write(
                sidecar,
                serde_json::to_vec(&serde_json::json!({
                    "exif": {"DateTimeOriginal": date, "ExposureTime": "1/100"}
                }))
                .unwrap(),
            )
            .unwrap();
        }
        let paths = [first.clone(), video, project, missing, second.clone()]
            .map(|path| path.to_string_lossy().into_owned())
            .into();
        let groups = tauri::async_runtime::block_on(preview_photo_stacks(paths, 1.0)).unwrap();
        assert_eq!(
            groups,
            vec![vec![
                first.to_string_lossy().into_owned(),
                second.to_string_lossy().into_owned(),
            ]]
        );
    }

    fn jpeg_taken_at(date: &str) -> Vec<u8> {
        let mut tiff = b"II*\0\x08\0\0\0".to_vec();
        // IFD0: one entry, a pointer to the Exif IFD at offset 26.
        tiff.extend([1, 0, 0x69, 0x87, 4, 0, 1, 0, 0, 0, 26, 0, 0, 0, 0, 0, 0, 0]);
        // Exif IFD: DateTimeOriginal, 20 ASCII bytes at offset 44.
        tiff.extend([1, 0, 0x03, 0x90, 2, 0, 20, 0, 0, 0, 44, 0, 0, 0, 0, 0, 0, 0]);
        tiff.extend(date.as_bytes());
        tiff.push(0);
        let mut app1 = b"Exif\0\0".to_vec();
        app1.extend(tiff);
        let length = (app1.len() as u16 + 2).to_be_bytes();
        let fixture = include_bytes!("../../tests/fixtures/jpeg-metadata/progressive.jpg");
        let mut jpeg = vec![0xFF, 0xD8, 0xFF, 0xE1, length[0], length[1]];
        jpeg.extend(app1);
        jpeg.extend(&fixture[2..]);
        jpeg
    }

    #[test]
    fn preview_skips_corrupt_sidecars_and_apply_stays_strict() {
        let dir = tempfile::tempdir().unwrap();
        let first = dir.path().join("first.jpg");
        let second = dir.path().join("second.jpg");
        let broken = dir.path().join("broken.jpg");
        for (path, date) in [
            (&first, "2026:10:12 12:00:00"),
            (&broken, "2026:10:12 12:00:00"),
            (&second, "2026:10:12 12:00:01"),
        ] {
            std::fs::write(path, jpeg_taken_at(date)).unwrap();
        }
        let (_, broken_sidecar) = parse_virtual_path(&broken.to_string_lossy());
        std::fs::write(broken_sidecar, b"{ broken").unwrap();

        let name = |path: &Path| path.to_string_lossy().into_owned();
        let paths = [&first, &broken, &second].map(|path| name(path)).into();
        let groups = tauri::async_runtime::block_on(preview_photo_stacks(paths, 1.0)).unwrap();
        assert_eq!(groups, vec![vec![name(&first), name(&second)]]);
        // Every group the preview offers can be applied.
        assert_eq!(apply_photo_stacks_on_disk(groups).unwrap().len(), 2);
        let refused = apply_photo_stacks_on_disk(vec![vec![name(&broken), name(&first)]]);
        assert!(refused.unwrap_err().contains("Cannot read sidecar"));
    }

    #[test]
    fn stack_edits_still_reject_videos() {
        let dir = tempfile::tempdir().unwrap();
        let photo = dir.path().join("a.jpg");
        let video = dir.path().join("clip.mp4");
        std::fs::write(&photo, b"fixture").unwrap();
        std::fs::write(&video, b"fixture").unwrap();
        let paths = vec![
            photo.to_string_lossy().into_owned(),
            video.to_string_lossy().into_owned(),
        ];
        assert!(edit_photo_stack_on_disk(paths, StackAction::Stack).is_err());
        assert!(!dir.path().join("clip.mp4.rrdata").exists());
    }

    #[test]
    fn malformed_stack_becomes_none_without_losing_the_rest_of_the_sidecar() {
        for bad in [
            "\"oops\"",
            "{\"id\":1}",
            "{\"id\":\"a\",\"position\":-3}",
            "[1]",
        ] {
            let json =
                format!("{{\"version\":1,\"rating\":4,\"adjustments\":null,\"stack\":{bad}}}");
            let meta: ImageMetadata = serde_json::from_str(&json).unwrap();
            assert!(meta.stack.is_none(), "{bad}");
            assert_eq!(meta.rating, 4);
        }
    }

    #[test]
    fn stale_batch_saves_cannot_erase_membership_or_resurrect_unstacked_photos() {
        let _mode = CardMode::off();
        let f = folders();
        let a = f.library.join("one.jpg");
        let b = f.library.join("two.jpg");
        std::fs::write(&a, b"fixture").unwrap();
        std::fs::write(&b, b"fixture").unwrap();
        let paths = vec![
            a.to_string_lossy().into_owned(),
            b.to_string_lossy().into_owned(),
        ];
        let (_, sidecar) = parse_virtual_path(&paths[0]);
        let original = serde_json::json!({"version":1,"rating":4,"adjustments":{"exposure":0.7},"appliedPreset":{"name":"trip"},"futureField":{"preserve":true}});
        write_file_atomic(&sidecar, &serde_json::to_vec(&original).unwrap()).unwrap();
        edit_photo_stack_on_disk(paths.clone(), StackAction::Stack).unwrap();
        let stacked: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&sidecar).unwrap()).unwrap();
        assert_eq!(stacked["futureField"], original["futureField"]);
        write_file_atomic(&sidecar, &serde_json::to_vec(&original).unwrap()).unwrap();
        assert!(metadata(&sidecar).unwrap().stack.is_some());
        edit_photo_stack_on_disk(vec![paths[0].clone()], StackAction::Unstack).unwrap();
        crate::metadata::sidecar::update_sidecar_file(&sidecar, |m| m.rating = 5).unwrap();
        write_file_atomic(&sidecar, &serde_json::to_vec(&stacked).unwrap()).unwrap();
        let cleared: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&sidecar).unwrap()).unwrap();
        assert_eq!(cleared.get("stack"), Some(&serde_json::Value::Null));
        assert_eq!(cleared["appliedPreset"], original["appliedPreset"]);
        assert_eq!(cleared["adjustments"], original["adjustments"]);
        assert!(metadata(&sidecar).unwrap().stack.is_none());
    }

    #[test]
    fn bloated_exif_normalization_does_not_reenter_the_sidecar_write_lock() {
        let _mode = CardMode::off();
        let f = folders();
        let path = f.library.join("bloated.jpg");
        std::fs::write(&path, b"fixture").unwrap();
        let (_, sidecar) = parse_virtual_path(&path.to_string_lossy());
        let original = serde_json::json!({
            "version": 1, "rating": 2, "adjustments": {"exposure": 0.75},
            "exif": {"MakerNote": "x".repeat(2000)},
            "stack": {"id": "bracket", "position": 0},
            "appliedPreset": {"id": "kept"}
        });
        std::fs::write(&sidecar, serde_json::to_vec(&original).unwrap()).unwrap();
        let pure = crate::metadata::sidecar::load_sidecar_unlocked(&sidecar);
        assert!(pure.exif.unwrap()["MakerNote"].len() < 500);
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&std::fs::read(&sidecar).unwrap()).unwrap(),
            original
        );
        let (tx, rx) = std::sync::mpsc::channel();
        let target = sidecar.clone();
        let worker = std::thread::spawn(move || {
            let result = crate::metadata::sidecar::update_sidecar_file(&target, |m| m.rating = 4);
            tx.send(result.map(|_| ())).unwrap();
        });
        rx.recv_timeout(std::time::Duration::from_secs(5))
            .unwrap()
            .unwrap();
        worker.join().unwrap();
        let saved: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&sidecar).unwrap()).unwrap();
        assert_eq!(saved["rating"], 4);
        assert!(saved["exif"]["MakerNote"].as_str().unwrap().len() < 500);
        assert_eq!(saved["stack"], original["stack"]);
        assert_eq!(saved["appliedPreset"], original["appliedPreset"]);
        // The public reader still persists healing, through a fresh guarded RMW.
        std::fs::write(&sidecar, serde_json::to_vec(&original).unwrap()).unwrap();
        crate::metadata::sidecar::load_sidecar(&sidecar);
        assert!(metadata(&sidecar).unwrap().exif.unwrap()["MakerNote"].len() < 500);
    }

    #[test]
    fn stack_preflight_waits_for_the_shared_cross_process_sidecar_lock() {
        let _mode = CardMode::off();
        let f = folders();
        let a = f.library.join("one.jpg");
        let b = f.library.join("two.jpg");
        std::fs::write(&a, b"fixture").unwrap();
        std::fs::write(&b, b"fixture").unwrap();
        let (_, sidecar) = parse_virtual_path(&a.to_string_lossy());
        let guard = crate::metadata::sidecar::lock_sidecar_as_external_writer(&sidecar).unwrap();
        let updates = group_updates(&[a, b]).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            persist_with(&updates, |path, bytes| {
                tx.send(()).unwrap();
                write_file_atomic_unmerged(path, bytes)
            })
            .unwrap()
        });
        assert!(
            rx.recv_timeout(std::time::Duration::from_millis(150))
                .is_err()
        );
        drop(guard);
        rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
        worker.join().unwrap();
        assert!(metadata(&sidecar).unwrap().stack.is_some());
    }

    #[test]
    fn membership_survives_rename_and_subset_cover_and_unstack() {
        let _mode = CardMode::off();
        let f = folders();
        let a = f.library.join("one.jpg");
        let b = f.library.join("two.jpg");
        std::fs::write(&a, b"fixture").unwrap();
        std::fs::write(&b, b"fixture").unwrap();
        let paths = vec![
            a.to_string_lossy().into_owned(),
            b.to_string_lossy().into_owned(),
        ];
        let (_, sidecar) = parse_virtual_path(&paths[0]);
        let original = ImageMetadata {
            meta: crate::metadata::sidecar::Meta {
                rating: 4,
                ..Default::default()
            },
            adjustments: serde_json::json!({"exposure": 1.2}),
            ..Default::default()
        };
        write_file_atomic(&sidecar, &serde_json::to_vec(&original).unwrap()).unwrap();
        let updates = edit_photo_stack_on_disk(paths.clone(), StackAction::Stack).unwrap();
        assert_eq!(updates[0].stack.as_ref().unwrap().position, 0);
        assert_eq!(
            updates[0].stack.as_ref().unwrap().id,
            updates[1].stack.as_ref().unwrap().id
        );
        let saved = metadata(&sidecar).unwrap();
        assert_eq!(saved.rating, 4);
        assert_eq!(saved.adjustments, original.adjustments);
        let renamed = f.library.join("renamed.jpg");
        let (_, new_sidecar) = parse_virtual_path(&renamed.to_string_lossy());
        std::fs::rename(&a, &renamed).unwrap();
        std::fs::rename(sidecar, new_sidecar).unwrap();
        let updates = edit_photo_stack_on_disk(vec![paths[1].clone()], StackAction::Cover).unwrap();
        assert_eq!(updates.len(), 2);
        assert_eq!(updates[0].path, paths[1]);
        assert_eq!(updates[0].stack.as_ref().unwrap().position, 0);
        let updates =
            edit_photo_stack_on_disk(vec![paths[1].clone()], StackAction::Unstack).unwrap();
        assert_eq!(updates.len(), 2);
        assert!(updates.iter().all(|u| u.stack.is_none()));
    }

    #[test]
    fn old_sidecars_and_stale_preview_and_card_refusal() {
        let f = folders();
        let _mode = CardMode::on(&f.card);
        let paths: Vec<String> = ["one.jpg", "two.jpg"]
            .map(|n| {
                let p = f.dcim.join(n);
                std::fs::write(&p, b"fixture").unwrap();
                p.to_string_lossy().into_owned()
            })
            .into();
        let before = snapshot(&f.card);
        assert!(edit_photo_stack_on_disk(paths.clone(), StackAction::Stack).is_err());
        assert!(apply_photo_stacks_on_disk(vec![paths.clone()]).is_err());
        assert_eq!(snapshot(&f.card), before);
        drop(_mode);
        let _mode = CardMode::off();
        edit_photo_stack_on_disk(paths.clone(), StackAction::Stack).unwrap();
        assert!(
            apply_photo_stacks_on_disk(vec![paths])
                .unwrap_err()
                .contains("preview again")
        );
        let old: ImageMetadata =
            serde_json::from_str(r#"{"version":1,"rating":3,"adjustments":null,"tags":null}"#)
                .unwrap();
        assert!(old.stack.is_none());
        assert!(!serde_json::to_string(&old).unwrap().contains("stack"));
    }
}

#[cfg(test)]
mod failure_tests {
    use super::*;
    use crate::library::file_ops::card_mode_test_support::{CardMode, folders};
    #[test]
    fn failed_batch_restores_existing_bytes_and_removes_new_sidecars() {
        let _mode = CardMode::off();
        let f = folders();
        let paths: Vec<PathBuf> = ["a.jpg", "b.jpg", "c.jpg"]
            .map(|n| f.library.join(n))
            .into();
        for path in &paths {
            std::fs::write(path, b"photo").unwrap();
        }
        let (_, first) = parse_virtual_path(&paths[0].to_string_lossy());
        let original = b"{\"version\":1, \"rating\":5, \"adjustments\":null}";
        std::fs::write(&first, original).unwrap();
        let updates = group_updates(&paths).unwrap();
        let (_, last) = parse_virtual_path(&paths[2].to_string_lossy());
        let err = persist_with(&updates, |path, bytes| {
            if path == last {
                return Err(std::io::Error::other("injected I/O failure"));
            }
            write_file_atomic_unmerged(path, bytes)
        })
        .err()
        .unwrap();
        assert!(err.contains("injected I/O failure"));
        assert_eq!(std::fs::read(first).unwrap(), original);
        let (_, second) = parse_virtual_path(&paths[1].to_string_lossy());
        assert!(!second.exists());
    }
}

#[cfg(all(test, unix))]
mod alias_tests {
    use super::*;
    use crate::library::file_ops::card_mode_test_support::{CardMode, folders};
    #[test]
    fn symlinked_library_updates_preserve_ui_paths_across_stack_actions() {
        let _mode = CardMode::off();
        let f = folders();
        for name in ["one.jpg", "two.jpg"] {
            std::fs::write(f.library.join(name), b"fixture").unwrap();
        }
        let alias = f.card.parent().unwrap().join("alias-library");
        std::os::unix::fs::symlink(&f.library, &alias).unwrap();
        let paths: Vec<String> = ["one.jpg", "two.jpg"]
            .map(|n| alias.join(n).to_string_lossy().into_owned())
            .into();
        let updates = edit_photo_stack_on_disk(paths.clone(), StackAction::Stack).unwrap();
        assert_eq!(
            updates.iter().map(|u| u.path.clone()).collect::<Vec<_>>(),
            paths
        );
        let updates = edit_photo_stack_on_disk(vec![paths[1].clone()], StackAction::Cover).unwrap();
        assert!(updates.iter().all(|u| paths.contains(&u.path)));
        assert_eq!(updates[0].path, paths[1]);
        let targets = metadata_paths(&[paths[0].clone()]).unwrap();
        assert!(targets.iter().all(|p| paths.contains(p)));
        assert_eq!(targets.len(), 2);
        let updates =
            edit_photo_stack_on_disk(vec![paths[0].clone()], StackAction::Unstack).unwrap();
        assert!(
            updates
                .iter()
                .all(|u| paths.contains(&u.path) && u.stack.is_none())
        );
        let updates = apply_photo_stacks_on_disk(vec![paths.clone()]).unwrap();
        assert_eq!(
            updates.iter().map(|u| u.path.clone()).collect::<Vec<_>>(),
            paths
        );
        let real = f.library.join("one.jpg").to_string_lossy().into_owned();
        assert_eq!(expanded(&[paths[0].clone(), real]).unwrap().len(), 2);
    }
}

#[cfg(test)]
mod concurrency_tests {
    use super::*;
    use crate::library::file_ops::card_mode_test_support::{CardMode, folders};
    use crate::metadata::sidecar::update_sidecar_file as update_sidecar;
    #[test]
    fn stack_batch_and_adjustment_write_are_serialized_without_losing_either_change() {
        let _mode = CardMode::off();
        let f = folders();
        let a = f.library.join("one.jpg");
        let b = f.library.join("two.jpg");
        std::fs::write(&a, b"fixture").unwrap();
        std::fs::write(&b, b"fixture").unwrap();
        let (_, sidecar) = parse_virtual_path(&a.to_string_lossy());
        update_sidecar(&sidecar, |m| {
            m.adjustments = serde_json::json!({"exposure":1.2})
        })
        .unwrap();
        let updates = group_updates(&[a.clone(), b]).unwrap();
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (allow_tx, allow_rx) = std::sync::mpsc::channel();
        let allow_rx = Mutex::new(allow_rx);
        let batch = std::thread::spawn(move || {
            let first = std::sync::atomic::AtomicBool::new(true);
            persist_with(&updates, |path, bytes| {
                if first.swap(false, std::sync::atomic::Ordering::SeqCst) {
                    entered_tx.send(()).unwrap();
                    allow_rx.lock().unwrap().recv().unwrap();
                }
                write_file_atomic_unmerged(path, bytes)
            })
            .unwrap()
        });
        entered_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap();
        let reset_path = sidecar.clone();
        let (reset_started_tx, reset_started_rx) = std::sync::mpsc::channel();
        let reset = std::thread::spawn(move || {
            reset_started_tx.send(()).unwrap();
            update_sidecar(&reset_path, |m| m.adjustments = serde_json::json!({})).unwrap()
        });
        reset_started_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap();
        allow_tx.send(()).unwrap();
        batch.join().unwrap();
        reset.join().unwrap();
        let saved = metadata(&sidecar).unwrap();
        assert!(saved.stack.is_some());
        assert_eq!(saved.adjustments, serde_json::json!({}));
        // Reverse order: a reset already committed before a new stack mutation
        // must never be replaced by a previously loaded adjustment snapshot.
        let _snapshot = saved.clone();
        update_sidecar(&sidecar, |m| {
            m.adjustments = serde_json::json!({"exposure":0.3})
        })
        .unwrap();
        edit_photo_stack_on_disk(vec![a.to_string_lossy().into_owned()], StackAction::Cover)
            .unwrap();
        assert_eq!(
            metadata(&sidecar).unwrap().adjustments,
            serde_json::json!({"exposure":0.3})
        );
    }
}

#[cfg(test)]
mod capture_zone_tests {
    use super::*;

    #[test]
    fn auto_stack_uses_recorded_instants_across_camera_zones() {
        let time = |date: &str, zone: &str| {
            capture_time(&HashMap::from([
                ("DateTimeOriginal".into(), date.into()),
                ("OffsetTimeOriginal".into(), zone.into()),
                ("SubSecTimeOriginal".into(), "1".into()),
            ]))
            .unwrap()
        };
        let groups = time_groups(
            vec![
                (
                    PathBuf::from("/trip/hawaii.jpg"),
                    time("2026:10:19 23:30:00", "-10:00"),
                    chrono::Duration::zero(),
                ),
                (
                    PathBuf::from("/trip/japan.jpg"),
                    time("2026:10:20 18:30:00", "+09:00"),
                    chrono::Duration::zero(),
                ),
                (
                    PathBuf::from("/trip/other.jpg"),
                    time("2026:10:20 12:00:00", "+09:00"),
                    chrono::Duration::zero(),
                ),
            ],
            1.0,
        )
        .unwrap();
        assert_eq!(groups, vec![vec!["/trip/hawaii.jpg", "/trip/japan.jpg"]]);
        let legacy = capture_time(&HashMap::from([(
            "DateTimeOriginal".into(),
            "2026:10:19 23:30:00".into(),
        )]))
        .unwrap();
        assert_eq!(
            legacy,
            NaiveDateTime::parse_from_str("2026:10:19 23:30:00", "%Y:%m:%d %H:%M:%S").unwrap()
        );
    }
}

#[cfg(test)]
mod undo_tests {
    use super::*;
    use crate::library::file_ops::card_mode_test_support::{CardMode, folders};

    fn step_back(updates: &[StackUpdate]) -> Vec<StackRestore> {
        let back = |update: &StackUpdate| StackRestore {
            path: update.path.clone(),
            from: update.stack.clone(),
            to: update.before.clone(),
        };
        updates.iter().map(back).collect()
    }

    fn step_again(updates: &[StackUpdate]) -> Vec<StackRestore> {
        let again = |update: &StackUpdate| StackRestore {
            path: update.path.clone(),
            from: update.before.clone(),
            to: update.stack.clone(),
        };
        updates.iter().map(again).collect()
    }

    fn stacks(paths: &[String]) -> Vec<Option<StackMember>> {
        let stack = |path: &String| metadata(&parse_virtual_path(path).1).unwrap().stack;
        paths.iter().map(stack).collect()
    }

    fn photos(folder: &Path, names: &[&str]) -> Vec<String> {
        let photo = |name: &&str| {
            let path = folder.join(name);
            std::fs::write(&path, b"fixture").unwrap();
            path.to_string_lossy().into_owned()
        };
        names.iter().map(photo).collect()
    }

    #[test]
    fn every_stack_action_comes_back_with_its_order_and_cover() {
        let _mode = CardMode::off();
        let f = folders();
        let p = photos(&f.library, &["a.jpg", "b.jpg", "c.raw", "d.jpg", "e.jpg"]);
        let copy = format!("{}?vc=abcdef", p[0]);
        let copy_sidecar = parse_virtual_path(&copy).1;
        std::fs::write(
            &copy_sidecar,
            br#"{"version":1,"rating":4,"adjustments":{}}"#,
        )
        .unwrap();
        // Two stacks, whose order is not that of the names.
        edit_photo_stack_on_disk(vec![p[1].clone(), p[0].clone()], StackAction::Stack).unwrap();
        edit_photo_stack_on_disk(vec![p[3].clone(), p[2].clone()], StackAction::Stack).unwrap();

        let actions = [
            // Takes both stacks and a single photo.
            (vec![4, 0, 2], StackAction::Stack),
            (vec![0, 2], StackAction::Unstack),
            (vec![0], StackAction::Cover),
        ];
        for (chosen, action) in actions {
            let before = stacks(&p);
            let chosen = chosen.iter().map(|i: &usize| p[*i].clone()).collect();
            let updates = edit_photo_stack_on_disk(chosen, action).unwrap();
            let after = stacks(&p);
            assert_ne!(before, after);

            let undone = restore_photo_stacks_on_disk(vec![step_back(&updates)]);
            assert_eq!(undone.updates.len(), updates.len());
            assert_eq!(stacks(&p), before);
            let redone = restore_photo_stacks_on_disk(vec![step_again(&updates)]);
            assert_eq!(redone.updates.len(), updates.len());
            assert_eq!(stacks(&p), after);
            restore_photo_stacks_on_disk(vec![step_back(&updates)]);
            assert_eq!(stacks(&p), before);
        }
        let copy = metadata(&copy_sidecar).unwrap();
        assert_eq!((copy.rating, copy.stack), (4, None));
    }

    #[test]
    fn a_stack_that_changed_or_cant_be_read_stays_whole_and_the_others_come_back() {
        let _mode = CardMode::off();
        let f = folders();
        let names = [
            "a.jpg", "b.jpg", "c.jpg", "d.jpg", "e.jpg", "f.jpg", "g.jpg", "h.jpg", "new.jpg",
        ];
        let p = photos(&f.library, &names);
        let pair = |i: usize| vec![p[i].clone(), p[i + 1].clone()];
        let updates = apply_photo_stacks_on_disk(vec![pair(0), pair(2), pair(4), pair(6)]).unwrap();
        let groups = || updates.chunks(2).map(step_back).collect::<Vec<_>>();
        let after = stacks(&p);

        // One got a further photo since, one can't be read, and one lost a photo.
        edit_photo_stack_on_disk(vec![p[8].clone(), p[0].clone()], StackAction::Stack).unwrap();
        let joined = stacks(&p[..2]);
        let unreadable = parse_virtual_path(&p[3]).1;
        let bytes = std::fs::read(&unreadable).unwrap();
        std::fs::write(&unreadable, b"{ not json").unwrap();
        std::fs::remove_file(&p[5]).unwrap();

        let undone = restore_photo_stacks_on_disk(groups());
        let paths: Vec<_> = undone.updates.iter().map(|u| u.path.clone()).collect();
        assert_eq!(paths, [&p[4], &p[6], &p[7]].map(String::clone));
        assert_eq!(undone.changed, pair(0));
        assert_eq!(undone.gone, [p[5].clone()]);
        let unsaved: Vec<_> = undone.unsaved.iter().map(|u| u.path.clone()).collect();
        assert_eq!(unsaved, pair(2));
        assert!(undone.unsaved[0].reason.contains("d.jpg"));
        assert_eq!(stacks(&p[..2]), joined);
        assert_eq!(stacks(&p[2..3]), after[2..3]);
        assert_eq!(stacks(&p[6..8]), [None, None]);

        // Redo leaves alone what undo could not change, and the next undo takes that too.
        std::fs::write(&unreadable, bytes).unwrap();
        let again = restore_photo_stacks_on_disk(updates.chunks(2).map(step_again).collect());
        assert!(again.unsaved.is_empty());
        assert_eq!(stacks(&p[2..4]), after[2..4]);
        assert_eq!(stacks(&p[6..8]), after[6..8]);
        restore_photo_stacks_on_disk(groups());
        assert_eq!(stacks(&p[2..4]), [None, None]);
    }
}
