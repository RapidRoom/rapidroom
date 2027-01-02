//! The copy loop behind `import_files`. A card import (issue #646) also stops as a whole when the
//! card is pulled or the destination is gone or full, and says what did not get in. One
//! unreadable photo only fails itself.
//!
//! Starting the import again is the way to go on: what was copied and verified is found in the
//! import index, or is identical in the destination, and is not copied twice.

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use chrono::{DateTime, FixedOffset, Local};
use serde::Serialize;
use serde_json::{Value, json};

use crate::library::file_ops::ImportSettings;
use crate::library::file_transfer::{TransferOutcome, TransferSummary};
use crate::library::import_index::{ImportIndex, imported_into};
use crate::library::import_plan::{ImportPlanner, pair_key};
use crate::library::rapidroom_file_ops::{
    date_subfolder, import_source, import_to, resolve_import_destination,
};
use crate::library::rapidroom_second_copy::{FirstCopy, SecondCopies};

#[cfg(unix)]
pub(crate) fn folder_device(path: &Path) -> Option<u64> {
    use std::os::unix::fs::MetadataExt;
    // With `.` an idle automount is mounted first, so its device doesn't change later.
    let meta = std::fs::metadata(path.join(".")).ok()?;
    meta.is_dir().then(|| meta.dev())
}

#[cfg(not(unix))]
pub(crate) fn folder_device(path: &Path) -> Option<u64> {
    path.is_dir().then_some(0)
}

/// Whether the kernel still has the drive behind a file system. Btrfs, tmpfs and network shares
/// have no drive of their own here.
#[cfg(target_os = "linux")]
fn has_drive(device: u64) -> bool {
    let (major, minor) = (libc::major(device), libc::minor(device));
    Path::new(&format!("/sys/dev/block/{major}:{minor}")).exists()
}

#[cfg(not(target_os = "linux"))]
fn has_drive(_device: u64) -> bool {
    false
}

/// Whether a folder is on a drive of its own, so that device and inode tell its files for sure.
pub(crate) fn is_on_drive(folder: &Path) -> bool {
    folder_device(folder).is_some_and(has_drive)
}

/// A folder an import or check depends on, as it was when that began.
pub(crate) struct WatchedFolder {
    path: PathBuf,
    device: Option<u64>,
    drive: bool,
}

impl WatchedFolder {
    pub(crate) fn watch(path: &Path) -> Self {
        let device = folder_device(path);
        Self {
            path: path.to_path_buf(),
            device,
            drive: device.is_some_and(has_drive),
        }
    }

    /// True once a folder that was there is not any more: removed, unmounted (the empty mount
    /// point may stay), or its drive pulled while the file system is still mounted.
    pub(crate) fn gone(&self) -> bool {
        self.device.is_some_and(|device| {
            folder_device(&self.path) != Some(device) || (self.drive && !has_drive(device))
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum StopReason {
    CardRemoved,
    DestinationFull,
    DestinationMissing,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportStop {
    pub reason: StopReason,
    /// Photos that are verified in the destination.
    pub imported: usize,
    pub total: usize,
    /// The others, as source paths.
    pub missing: Vec<String>,
}

/// ENOSPC and EDQUOT, as `io::Error` prints them.
pub(crate) fn is_full(error: &str) -> bool {
    error.contains("(os error 28)") || error.contains("(os error 122)")
}

pub(crate) struct ImportStep<'a> {
    pub index: Option<&'a ImportIndex>,
    pub copy: &'a mut dyn FnMut(&Path, &Path) -> io::Result<()>,
    pub trash: &'a mut dyn FnMut(&Path) -> Result<(), String>,
    /// Set once the verified copy is in the destination, also when removing the original fails.
    pub in_library: bool,
}

/// How long the system may take to notice that a card in a USB reader is gone: it asks the reader
/// every two seconds, and reads fail at once until then.
pub(crate) const PULL_NOTICED_WITHIN: Duration = Duration::from_secs(3);

/// Asks `check` until it gives something or the time is up.
pub(crate) fn wait_for<T>(limit: Duration, mut check: impl FnMut() -> Option<T>) -> Option<T> {
    let end = Instant::now() + limit;
    loop {
        let found = check();
        if found.is_some() || Instant::now() >= end {
            return found;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

pub(crate) fn trash_original(source: &Path) -> Result<(), String> {
    crate::library::rapidroom_delete::trash_import_source(
        source,
        &crate::library::rapidroom_delete::system_trash,
    )
}

struct PlannedPhoto {
    source: PathBuf,
    wanted: PathBuf,
    dest: PathBuf,
    capture: Option<DateTime<FixedOffset>>,
}

/// Finds the destinations while the batch runs, so that the first copy doesn't wait until the dates
/// of thousands of photos are read. A RAW+JPEG pair is still planned as one and keeps one suffix,
/// and two card folders never fight over a name.
pub(crate) struct BatchPlan<'a> {
    source_paths: &'a [String],
    destination_folder: &'a str,
    settings: &'a ImportSettings,
    pairs: HashMap<(PathBuf, String), Vec<usize>>,
    /// Which shot each file belongs to, counted from 0: `{sequence}` is the same for a RAW+JPEG pair.
    shots: Vec<usize>,
    shot_count: usize,
    planner: ImportPlanner,
    ready: HashMap<usize, Result<PlannedPhoto, String>>,
}

impl<'a> BatchPlan<'a> {
    fn new(
        source_paths: &'a [String],
        destination_folder: &'a str,
        settings: &'a ImportSettings,
    ) -> Self {
        let mut pairs: HashMap<_, Vec<usize>> = HashMap::new();
        let mut shots = Vec::with_capacity(source_paths.len());
        for (i, path) in source_paths.iter().enumerate() {
            let next_shot = pairs.len();
            let pair = pairs.entry(Self::pair_of(path)).or_default();
            let shot = pair.first().map_or(next_shot, |&first| shots[first]);
            shots.push(shot);
            pair.push(i);
        }
        Self {
            shot_count: pairs.len(),
            shots,
            source_paths,
            destination_folder,
            settings,
            pairs,
            planner: ImportPlanner::default(),
            ready: HashMap::new(),
        }
    }

    /// The same for the files of one shot: RAW and JPEG.
    pub(crate) fn pair_of(path: &str) -> (PathBuf, String) {
        pair_key(&crate::library::sidecars::parse_virtual_path(path).0)
    }

    /// The photo with this number, `None` for one that Android hands over without a path.
    fn take(&mut self, index: usize) -> Option<Result<PlannedPhoto, String>> {
        #[cfg(target_os = "android")]
        if crate::platform::android::is_android_content_uri(&self.source_paths[index]) {
            return None;
        }
        if !self.ready.contains_key(&index) {
            let pair = self.pairs.remove(&Self::pair_of(&self.source_paths[index]));
            self.prepare(&pair.unwrap_or_default());
        }
        self.ready.remove(&index)
    }

    fn prepare(&mut self, pair: &[usize]) {
        let mut found = Vec::new();
        let mut items = Vec::new();
        for &i in pair {
            let resolved = resolve_import_destination(
                &self.source_paths[i],
                self.shots[i],
                self.shot_count,
                self.destination_folder,
                self.settings,
            );
            match resolved {
                Ok((source, wanted, capture)) => {
                    items.push((source, wanted));
                    found.push((i, capture));
                }
                Err(error) => {
                    self.ready.insert(i, Err(error));
                }
            }
        }
        let planned = self.planner.plan(&items).unwrap_or_else(|e| {
            log::warn!("Import planning failed, falling back to per-file names: {e}");
            items.iter().map(|(_, wanted)| wanted.clone()).collect()
        });
        for (((i, capture), (source, wanted)), dest) in found.into_iter().zip(items).zip(planned) {
            let photo = PlannedPhoto {
                source,
                wanted,
                dest,
                capture,
            };
            self.ready.insert(i, Ok(photo));
        }
    }
}

/// Where the photo is when it is in the date folder that an earlier version chose: the day on the
/// clock of this computer, not of the camera (issue #1132), and for a clip the time in its container
/// taken as UTC (issue #1157). Importing it again must not make another copy.
pub(crate) fn find_in_folder_of_local_day(
    source: &Path,
    capture: Option<DateTime<FixedOffset>>,
    destination_folder: &str,
    settings: &ImportSettings,
    index: Option<&ImportIndex>,
) -> Option<PathBuf> {
    let (Some(capture), Some(index), true) = (capture, index, settings.organize_by_date) else {
        return None;
    };
    let day =
        |date: DateTime<FixedOffset>| date_subfolder(&settings.date_folder_format, &date).ok();
    let container = crate::decode::formats::is_video_file(source)
        .then(|| crate::library::rapidroom_card_clips::container_time(source))
        .flatten();
    // Both: the container of an exported phone clip has the day of the export, beside Apple's own date.
    let local = capture.with_timezone(&Local).fixed_offset();
    let today = day(capture);
    [Some(local), container]
        .into_iter()
        .flatten()
        .filter_map(day)
        .filter(|before| Some(before) != today.as_ref())
        .find_map(|before| {
            imported_into(index, source, &Path::new(destination_folder).join(before))
        })
}

/// Imports the batch. `card_folder` is set by the card import; only then can the batch stop early.
/// `skip_imported` is for an import that didn't wait for the "imported before?" check: each photo
/// is looked up just before its copy, so one that is in the destination under another name stays one.
/// `second` makes the second copies (issue #1230): it only takes notes here, and never holds a photo up.
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_import_batch(
    source_paths: &[String],
    destination_folder: &str,
    settings: &ImportSettings,
    card_folder: Option<&Path>,
    skip_imported: bool,
    step: &mut ImportStep,
    emit: &mut dyn FnMut(&str, Value),
    mut second: Option<&mut SecondCopies>,
) -> TransferSummary {
    let total_files = source_paths.len();
    let watched = card_folder.map(|card| {
        // A destination that doesn't exist yet has nothing to watch.
        let _ = std::fs::create_dir_all(destination_folder);
        (
            WatchedFolder::watch(card),
            WatchedFolder::watch(Path::new(destination_folder)),
        )
    });
    let stop_reason = |error: &str| {
        let (card, destination) = watched.as_ref()?;
        if card.device.is_none() || card.gone() {
            Some(StopReason::CardRemoved)
        } else if destination.gone() {
            Some(StopReason::DestinationMissing)
        } else {
            is_full(error).then_some(StopReason::DestinationFull)
        }
    };

    // With a second copy, an original may go only when both copies are checked.
    let import_settings = ImportSettings {
        delete_after_import: settings.delete_after_import && second.is_none(),
        ..settings.clone()
    };
    let mut plan = BatchPlan::new(source_paths, destination_folder, settings);
    let mut summary = TransferSummary::default();
    let mut imported = 0;
    let mut missing = Vec::new();
    let mut stopped = None;
    let mut failed_in_a_row = 0;
    for (i, source_path_str) in source_paths.iter().enumerate() {
        // Before anything is created: an unmounted share leaves a folder on this computer.
        if let Some(reason) = stop_reason("") {
            stopped = Some((reason, i));
            break;
        }
        emit(
            "import-progress",
            json!({ "current": i, "total": total_files, "path": source_path_str }),
        );

        if let Some(second) = second.as_deref_mut() {
            second.settle_finished(&mut summary, step.trash);
        }
        step.in_library = false;
        let mut for_second = None;
        let result = match plan.take(i) {
            None => import_source(
                source_path_str,
                i,
                total_files,
                destination_folder,
                settings,
            ),
            Some(Err(e)) => Err(e),
            Some(Ok(PlannedPhoto {
                source,
                wanted,
                dest,
                capture,
            })) => {
                let known = second
                    .as_deref()
                    .and_then(|second| second.in_library(source_path_str))
                    .or_else(|| {
                        let index = step.index.filter(|_| skip_imported)?;
                        imported_into(index, &source, Path::new(destination_folder))
                    })
                    .or_else(|| {
                        find_in_folder_of_local_day(
                            &source,
                            capture,
                            destination_folder,
                            settings,
                            step.index,
                        )
                    });
                let result = if known.is_some() {
                    Ok(TransferOutcome::Identical)
                } else {
                    import_to(&source, &dest, capture, &import_settings, step).map(|mut outcome| {
                        // The plan already numbered the name, so the copy itself saw no collision.
                        if let TransferOutcome::Copied { renamed, .. } = &mut outcome {
                            *renamed |= dest != wanted;
                        }
                        outcome
                    })
                };
                if let (Some(_), Ok(outcome)) = (&second, &result) {
                    let files = match outcome {
                        TransferOutcome::Copied { files, .. } => files.clone(),
                        TransferOutcome::Identical => Vec::new(),
                    };
                    let at = known
                        .or_else(|| Some(files.last()?.destination().to_path_buf()))
                        .unwrap_or_else(|| dest.clone());
                    let inside = |path: &Path| {
                        let place = path.strip_prefix(destination_folder).ok()?;
                        Some(place.to_path_buf())
                    };
                    for_second = Some(FirstCopy {
                        original: source_path_str.clone(),
                        place: inside(&at)
                            .or_else(|| inside(&dest))
                            .or_else(|| Some(dest.file_name()?.into()))
                            .unwrap_or_default(),
                        at,
                        source,
                        capture,
                        files,
                    });
                }
                result
            }
        };

        if let Some(second) = second.as_deref_mut() {
            second.is_through(source_path_str, for_second);
        }
        if result.is_ok() || step.in_library {
            imported += 1;
        } else {
            missing.push(source_path_str.clone());
        }
        match result {
            Ok(outcome) => {
                failed_in_a_row = 0;
                summary.record(Ok(outcome));
            }
            Err(mut error) => {
                if !error.contains(source_path_str.as_str()) {
                    error = format!("{source_path_str}: {error}");
                }
                log::warn!("Failed to import {error}");
                emit("import-error", json!(error));
                failed_in_a_row += 1;
                let reason = if failed_in_a_row == 2 && watched.is_some() {
                    wait_for(PULL_NOTICED_WITHIN, || stop_reason(&error))
                } else {
                    stop_reason(&error)
                };
                summary.record(Err(error));
                if let Some(reason) = reason {
                    stopped = Some((reason, i + 1));
                    break;
                }
            }
        }
    }

    if let Some((reason, next)) = stopped {
        missing.extend_from_slice(&source_paths[next..]);
        summary.failed = missing.len();
        summary.stopped = Some(ImportStop {
            reason,
            imported,
            total: total_files,
            missing,
        });
    }
    summary
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::file_transfer::copy_bytes;
    use std::fs;

    struct Card {
        root: tempfile::TempDir,
        card: PathBuf,
        library: PathBuf,
        photos: Vec<String>,
    }

    impl Card {
        fn pulled_to(&self) -> PathBuf {
            self.root.path().join("pulled")
        }
        fn pull(&self) {
            fs::rename(&self.card, self.pulled_to()).unwrap();
        }
        fn reinsert(&self) {
            fs::rename(self.pulled_to(), &self.card).unwrap();
        }
        fn library_files(&self) -> Vec<String> {
            let mut names: Vec<_> = fs::read_dir(&self.library)
                .unwrap()
                .map(|e| e.unwrap().file_name().into_string().unwrap())
                .collect();
            names.sort();
            names
        }
    }

    fn card() -> Card {
        let root = tempfile::tempdir().unwrap();
        let card = root.path().join("card");
        let folder = card.join("DCIM/100MSDCF");
        let library = root.path().join("library");
        fs::create_dir_all(&folder).unwrap();
        fs::create_dir_all(&library).unwrap();
        let photos = (1..=4)
            .map(|n| {
                let path = folder.join(format!("DSC0000{n}.ARW"));
                fs::write(&path, vec![n; 100_000]).unwrap();
                path.to_string_lossy().into_owned()
            })
            .collect();
        Card {
            root,
            card,
            library,
            photos,
        }
    }

    /// A card import with a fake copy. The originals are never removed unless `delete` is set,
    /// and then they are recorded instead of going to the system trash.
    fn import(
        c: &Card,
        index: Option<&ImportIndex>,
        delete: bool,
        mut copy: impl FnMut(&Path, &Path) -> io::Result<()>,
    ) -> (TransferSummary, Vec<PathBuf>) {
        let settings = ImportSettings {
            filename_template: "{original_filename}".into(),
            organize_by_date: false,
            date_folder_format: String::new(),
            delete_after_import: delete,
        };
        let mut removed = Vec::new();
        let summary = run_import_batch(
            &c.photos,
            &c.library.to_string_lossy(),
            &settings,
            Some(&c.card),
            false,
            &mut ImportStep {
                index,
                copy: &mut copy,
                trash: &mut |path| {
                    removed.push(path.to_path_buf());
                    Ok(())
                },
                in_library: false,
            },
            &mut |_, _| {},
            None,
        );
        (summary, removed)
    }

    fn half_written(from: &Path, to: &Path, errno: i32) -> io::Result<()> {
        let bytes = fs::read(from)?;
        fs::write(to, &bytes[..bytes.len() / 2])?;
        Err(io::Error::from_raw_os_error(errno))
    }

    fn number(path: &Path) -> u8 {
        fs::read(path).unwrap()[0]
    }

    #[test]
    fn a_pulled_card_stops_the_batch_and_keeps_only_verified_copies() {
        let c = card();
        let mut copies = 0;
        let (summary, removed) = import(&c, None, true, |from, to| {
            copies += 1;
            if number(from) < 3 {
                return copy_bytes(from, to);
            }
            let result = half_written(from, to, libc::EIO);
            c.pull();
            result
        });

        let stop = summary.stopped.unwrap();
        assert_eq!(stop.reason, StopReason::CardRemoved);
        assert_eq!((stop.imported, stop.total), (2, 4));
        assert_eq!(stop.missing, c.photos[2..]);
        assert_eq!((summary.completed, summary.failed), (2, 2));
        assert_eq!(copies, 3, "the fourth photo is not tried");
        assert_eq!(c.library_files(), ["DSC00001.ARW", "DSC00002.ARW"]);
        assert_eq!(removed, [Path::new(&c.photos[0]), Path::new(&c.photos[1])]);
    }

    #[test]
    fn starting_again_after_the_card_is_back_copies_only_the_rest() {
        let c = card();
        let index = ImportIndex::open(&c.root.path().join("app/import_index.db")).unwrap();
        import(&c, Some(&index), false, |from, to| {
            if number(from) < 3 {
                return copy_bytes(from, to);
            }
            c.pull();
            Err(io::Error::from_raw_os_error(libc::EIO))
        });
        c.reinsert();

        let sources: Vec<PathBuf> = c.photos.iter().map(PathBuf::from).collect();
        let known: Vec<bool> =
            crate::library::import_index::check_already_imported_in(&index, &sources, None)
                .iter()
                .map(|check| check.archived_as.is_some())
                .collect();
        assert_eq!(known, [true, true, false, false]);

        let (summary, _) = import(&c, Some(&index), false, copy_bytes);
        assert!(summary.stopped.is_none());
        assert_eq!(
            (summary.identical_skipped, summary.completed, summary.failed),
            (2, 2, 0)
        );
        assert_eq!(
            c.library_files(),
            [
                "DSC00001.ARW",
                "DSC00002.ARW",
                "DSC00003.ARW",
                "DSC00004.ARW"
            ]
        );
    }

    #[test]
    fn one_unreadable_photo_is_named_and_the_batch_goes_on() {
        let c = card();
        let (summary, _) = import(&c, None, false, |from, to| {
            if number(from) == 2 {
                return half_written(from, to, libc::EIO);
            }
            copy_bytes(from, to)
        });
        assert!(summary.stopped.is_none());
        assert_eq!((summary.completed, summary.failed), (3, 1));
        assert!(summary.errors[0].contains("DSC00002.ARW"));
        assert_eq!(
            c.library_files(),
            ["DSC00001.ARW", "DSC00003.ARW", "DSC00004.ARW"]
        );
    }

    #[test]
    fn a_full_destination_stops_the_batch_without_half_files() {
        let c = card();
        let (summary, removed) = import(&c, None, true, |from, to| {
            if number(from) == 1 {
                return copy_bytes(from, to);
            }
            half_written(from, to, libc::ENOSPC)
        });
        let stop = summary.stopped.unwrap();
        assert_eq!(stop.reason, StopReason::DestinationFull);
        assert_eq!((stop.imported, stop.missing.len()), (1, 3));
        assert_eq!(c.library_files(), ["DSC00001.ARW"]);
        assert_eq!(removed, [Path::new(&c.photos[0])]);
    }

    #[test]
    fn the_first_copy_does_not_wait_for_the_rest_of_the_card() {
        let c = card();
        let last = Path::new(&c.photos[3]);
        fs::remove_file(last).unwrap();
        let (summary, _) = import(&c, None, false, |from, to| {
            // A photo that is looked at now was not looked at before.
            fs::write(last, b"last").unwrap();
            copy_bytes(from, to)
        });
        assert_eq!((summary.completed, summary.failed), (4, 0));
    }

    #[test]
    fn a_vanished_destination_stops_the_batch_and_is_not_recreated() {
        let c = card();
        let (summary, removed) = import(&c, None, false, |from, to| {
            let result = copy_bytes(from, to);
            fs::remove_dir_all(&c.library).unwrap();
            result
        });
        let stop = summary.stopped.unwrap();
        assert_eq!(stop.reason, StopReason::DestinationMissing);
        assert_eq!((stop.imported, stop.missing.len()), (0, 4));
        assert!(!c.library.exists());
        assert!(removed.is_empty());
    }

    /// The temporary copy is reachable only through the folder's new name, which may also hold
    /// files of others, even one that took the temporary name.
    #[cfg(unix)]
    #[test]
    fn a_destination_renamed_while_copying_keeps_no_temporary_file() {
        for taken_over in [false, true] {
            let c = card();
            let away = c.root.path().join("away");
            fs::write(c.library.join(".tmpOther1"), b"not ours").unwrap();
            let mut temporary = PathBuf::new();
            let (summary, _) = import(&c, None, false, |from, to| {
                copy_bytes(from, to)?;
                fs::rename(&c.library, &away)?;
                temporary = away.join(to.file_name().unwrap());
                assert!(temporary.exists());
                if taken_over {
                    fs::write(away.join("new"), b"someone else's")?;
                    fs::rename(away.join("new"), &temporary)?;
                }
                Ok(())
            });
            assert_eq!(
                summary.stopped.unwrap().reason,
                StopReason::DestinationMissing
            );
            assert_eq!(temporary.exists(), taken_over);
            assert_eq!(fs::read(away.join(".tmpOther1")).unwrap(), b"not ours");
            assert_eq!(
                fs::read_dir(&away).unwrap().count(),
                1 + usize::from(taken_over)
            );
        }
    }

    #[test]
    fn photos_that_got_a_numbered_name_are_counted() {
        let c = card();
        fs::write(c.library.join("DSC00002.ARW"), b"another photo").unwrap();
        let (summary, _) = import(&c, None, false, copy_bytes);
        assert_eq!((summary.completed, summary.renamed), (4, 1));
        assert_eq!(number(&c.library.join("DSC00002-2.ARW")), 2);
    }

    #[test]
    fn a_card_pulled_while_removing_originals_counts_the_verified_copy() {
        let c = card();
        let settings = ImportSettings {
            filename_template: "{original_filename}".into(),
            organize_by_date: false,
            date_folder_format: String::new(),
            delete_after_import: true,
        };
        let summary = run_import_batch(
            &c.photos,
            &c.library.to_string_lossy(),
            &settings,
            Some(&c.card),
            false,
            &mut ImportStep {
                index: None,
                copy: &mut copy_bytes,
                trash: &mut |_| {
                    c.pull();
                    Err("card is gone".into())
                },
                in_library: false,
            },
            &mut |_, _| {},
            None,
        );
        let stop = summary.stopped.unwrap();
        assert_eq!(stop.reason, StopReason::CardRemoved);
        assert_eq!((stop.imported, stop.missing.len()), (1, 3));
        assert_eq!(c.library_files(), ["DSC00001.ARW"]);
    }

    #[test]
    fn a_folder_import_never_stops_early() {
        let c = card();
        let settings = ImportSettings {
            filename_template: "{original_filename}".into(),
            organize_by_date: false,
            date_folder_format: String::new(),
            delete_after_import: false,
        };
        let summary = run_import_batch(
            &c.photos,
            &c.library.to_string_lossy(),
            &settings,
            None,
            false,
            &mut ImportStep {
                index: None,
                copy: &mut |_, _| Err(io::Error::from_raw_os_error(libc::ENOSPC)),
                trash: &mut |_| Ok(()),
                in_library: false,
            },
            &mut |_, _| {},
            None,
        );
        assert!(summary.stopped.is_none());
        assert_eq!(summary.failed, 4);
    }

    #[test]
    fn importing_without_the_check_does_not_copy_a_renamed_photo_again() {
        let c = card();
        let index = ImportIndex::open(&c.root.path().join("app/import_index.db")).unwrap();
        let run = |template: &str, library: &Path, skip_imported: bool| {
            run_import_batch(
                &c.photos,
                &library.to_string_lossy(),
                &ImportSettings {
                    filename_template: template.into(),
                    organize_by_date: false,
                    date_folder_format: String::new(),
                    delete_after_import: false,
                },
                Some(&c.card),
                skip_imported,
                &mut ImportStep {
                    index: Some(&index),
                    copy: &mut copy_bytes,
                    trash: &mut |_| panic!("nothing is removed"),
                    in_library: false,
                },
                &mut |_, _| {},
                None,
            )
        };
        run("first_{sequence}", &c.library, false);
        fs::remove_file(c.library.join("first_04.ARW"))
            .or_else(|_| fs::remove_file(c.library.join("first_4.ARW")))
            .unwrap();

        let again = run("second_{sequence}", &c.library, true);
        assert_eq!((again.identical_skipped, again.completed), (3, 1));
        assert_eq!(c.library_files().len(), 4);

        let backup = c.root.path().join("backup");
        let second_drive = run("second_{sequence}", &backup, true);
        assert_eq!(
            second_drive.completed, 4,
            "another destination gets its copies"
        );
    }

    #[test]
    fn both_files_of_a_pair_get_the_same_number() {
        let mut c = card();
        for n in [1, 3] {
            let jpeg = c.photos[n - 1].replace(".ARW", ".JPG");
            fs::write(&jpeg, vec![n as u8 + 10; 1000]).unwrap();
            c.photos.push(jpeg);
        }
        c.photos.sort();
        run_import_batch(
            &c.photos,
            &c.library.to_string_lossy(),
            &ImportSettings {
                filename_template: "trip-{sequence}".into(),
                organize_by_date: false,
                date_folder_format: String::new(),
                delete_after_import: false,
            },
            Some(&c.card),
            false,
            &mut ImportStep {
                index: None,
                copy: &mut copy_bytes,
                trash: &mut |_| panic!("nothing is removed"),
                in_library: false,
            },
            &mut |_, _| {},
            None,
        );
        let names = [
            "trip-1.ARW",
            "trip-1.JPG",
            "trip-2.ARW",
            "trip-3.ARW",
            "trip-3.JPG",
            "trip-4.ARW",
        ];
        assert_eq!(c.library_files(), names);
        let content = names.map(|name| number(&c.library.join(name)));
        assert_eq!(content, [1, 11, 2, 3, 13, 4]);
    }

    #[test]
    fn a_pull_the_system_notices_late_stops_the_batch() {
        let c = card();
        let (from, to) = (c.card.clone(), c.pulled_to());
        let mut failures = 0;
        let (summary, _) = import(&c, None, false, |source, dest| {
            if source.ends_with("DSC00001.ARW") {
                return copy_bytes(source, dest);
            }
            failures += 1;
            if failures == 1 {
                let (from, to) = (from.clone(), to.clone());
                std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_millis(500));
                    fs::rename(from, to).unwrap();
                });
            }
            Err(io::Error::from_raw_os_error(libc::EIO))
        });
        let stop = summary.stopped.unwrap();
        assert_eq!(stop.reason, StopReason::CardRemoved);
        assert_eq!((stop.imported, stop.missing.len()), (1, 3));
        assert_eq!(failures, 2, "the rest is not tried");
    }

    #[test]
    fn a_card_that_is_already_gone_stops_the_batch() {
        let c = card();
        c.pull();
        let (summary, _) = import(&c, None, false, copy_bytes);
        let stop = summary.stopped.unwrap();
        assert_eq!(stop.reason, StopReason::CardRemoved);
        assert_eq!((stop.imported, stop.missing.len()), (0, 4));
    }
}
