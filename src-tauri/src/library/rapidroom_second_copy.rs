//! "Make a Second Copy To" of the card import (issue #1230): every imported photo is also written to a
//! folder on another drive, under the same name and in the same date folder, and checked there.
//!
//! A thread of its own makes the second copies, so the first ones never wait for a slow drive and never
//! fail with it. It reads the photo from its checked first copy, which the system mostly still has in
//! memory, and compares what it wrote with the checksum of the file on the card. The card is read
//! again only when that does not fit.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::io;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::Duration;

use chrono::{DateTime, FixedOffset};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::library::file_ops::ImportSettings;
use crate::library::file_transfer::{
    Bundle, BundleFit, CopiedFile, FolderFiles, TransferOutcome, TransferSummary, both_copies,
    drop_cached_pages, hash_file, hash_file_until, identical_hash, identical_hash_until,
    numbered_name, remove_import_sources, second_copy_fit, transfer_second,
};
use crate::library::import_index::{
    HEAD_BYTES, ImportCheck, ImportIndex, archive_files_by_size, copies_below, file_size,
    head_hash, is_check_stopped, looks_like,
};
use crate::library::import_plan::MAX_SUFFIX;
use crate::library::linux_mounts::{
    MountEntry, find_mount_for, is_unmounted_mountpoint, lacks_its_mount, read_mount_table,
    resolve_existing,
};
use crate::library::rapidroom_file_actions::begin_photo;
use crate::library::rapidroom_file_ops::stamp_and_record;
use crate::library::rapidroom_import_batch::{
    BatchPlan, ImportStep, PULL_NOTICED_WITHIN, WatchedFolder, folder_device, is_full,
    run_import_batch, wait_for,
};
use crate::library::rapidroom_import_bytes::BytesCopied;
use crate::library::rapidroom_two_places::{TwoPlaces, check_files, is_within, real_path};

const TOLD_EVERY: Duration = Duration::from_millis(250);
/// How long an import waits at its start for a word about the second folder.
const ANSWERS_WITHIN: Duration = Duration::from_secs(3);

const NOT_MADE: &str = "The second copy was not made";

/// What the dialog asked for.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SecondCopyRequest {
    pub folder: String,
    /// Photos that are in the library already and lack only the second copy, with where they are.
    #[serde(default)]
    pub only_second: HashMap<String, String>,
}

/// Why no more second copies were made. The first ones go on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum SecondStop {
    Full,
    /// The folder was not there at the start, or its drive went away.
    Missing,
    NotWritable,
}

#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SecondCopyReport {
    pub folder: String,
    /// Photos of this import that are checked on the second drive too.
    pub checked: usize,
    /// Photos of this import that are in the library.
    pub total: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<SecondStop>,
    /// Those on one drive only, as source paths.
    pub missing: Vec<String>,
    pub errors: Vec<String>,
    /// Originals that were to be deleted and stay, because they have no second copy.
    pub originals_kept: usize,
}

/// A photo that is in the library.
pub(crate) struct FirstCopy {
    /// As the dialog named it.
    pub original: String,
    pub source: PathBuf,
    /// Where the first copy is.
    pub at: PathBuf,
    /// Its place below the destination, or the one it would get there: the second copy's place.
    pub place: PathBuf,
    pub capture: Option<DateTime<FixedOffset>>,
    /// Empty for a photo that was in the library before.
    pub files: Vec<CopiedFile>,
}

impl FirstCopy {
    fn size(&self) -> u64 {
        file_size(&self.source).unwrap_or(0)
    }
}

enum Checked {
    New,
    WasThere,
}

struct Done {
    photo: FirstCopy,
    result: Result<Checked, (Option<SecondStop>, Option<String>)>,
}

/// Copies a file and says how many bytes it has written.
pub(crate) type CopyCounted<'a> =
    dyn Fn(&Path, &Path, &mut dyn FnMut(u64)) -> io::Result<()> + Sync + 'a;

pub(crate) struct SecondCopy<'a> {
    pub request: SecondCopyRequest,
    /// Knows the second copies only: one on the backup drive must not count as "imported".
    pub index: Option<ImportIndex>,
    pub copy: &'a CopyCounted<'a>,
}

/// `run_import_batch`, with the second copies beside it when `second` is set.
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_import(
    source_paths: &[String],
    destination_folder: &str,
    settings: &ImportSettings,
    card_folder: Option<&Path>,
    skip_imported: bool,
    step: &mut ImportStep,
    emit: &mut dyn FnMut(&str, Value),
    second: Option<SecondCopy>,
) -> TransferSummary {
    let batch = |step: &mut ImportStep,
                 emit: &mut dyn FnMut(&str, Value),
                 copies: Option<&mut SecondCopies>| {
        run_import_batch(
            source_paths,
            destination_folder,
            settings,
            card_folder,
            skip_imported,
            step,
            emit,
            copies,
        )
    };
    let Some(second) = second else {
        return batch(step, emit, None);
    };
    std::thread::scope(|scope| {
        let (to_copy, photos) = channel();
        let (finished, done) = channel();
        let written = Arc::new(AtomicU64::new(0));
        let mut shots: BTreeMap<_, Shot> = BTreeMap::new();
        for path in source_paths {
            shots.entry(BatchPlan::pair_of(path)).or_default().open += 1;
        }
        let mut copies = SecondCopies {
            to_copy: Some(to_copy),
            shots,
            done,
            waiting: VecDeque::new(),
            written: written.clone(),
            bytes: BytesCopied {
                current: 0,
                total: 0,
            },
            delete_originals: settings.delete_after_import,
            only_second: second.request.only_second,
            report: SecondCopyReport {
                folder: second.request.folder.clone(),
                ..Default::default()
            },
        };
        let folder = PathBuf::from(second.request.folder);
        let destination = PathBuf::from(destination_folder);
        let card = card_folder.unwrap_or(Path::new(NO_CARD));
        scope.spawn(move || {
            // Without this the whole import would end without a word.
            let worked = catch_unwind(AssertUnwindSafe(|| {
                let mut worker = Worker {
                    // This mounts an automount, before the table is read.
                    watched: WatchedFolder::watch(&folder),
                    stopped: is_missing(&folder, &read_mount_table())
                        .then_some(SecondStop::Missing),
                    refused: refusal(&folder, &destination, card),
                    places: TwoPlaces::new(&destination, &folder),
                    folder,
                    index: second.index,
                    copy: second.copy,
                    written: &written,
                    visited: HashSet::new(),
                    failed_in_a_row: 0,
                    read: RefCell::default(),
                };
                for shot in photos {
                    if !worker.take_shot(shot, &finished) {
                        break;
                    }
                }
            }));
            if worked.is_err() {
                log::error!("The second copies ended with a fault");
            }
        });
        let mut summary = batch(step, emit, Some(&mut copies));
        summary.second_copy = Some(copies.finish(&mut summary, step.trash, emit));
        summary
    })
}

/// The files of one shot, RAW and JPEG: they get one name, so they are copied one after the other.
#[derive(Default)]
struct Shot {
    /// How many are not through yet.
    open: usize,
    copied: Vec<FirstCopy>,
}

/// The side of the second copies that the import loop sees.
pub(crate) struct SecondCopies {
    to_copy: Option<Sender<Vec<FirstCopy>>>,
    shots: BTreeMap<(PathBuf, String), Shot>,
    done: Receiver<Done>,
    /// With their sizes: a card that was pulled can't be asked again.
    waiting: VecDeque<(String, u64)>,
    /// Of the photo that is being copied now.
    written: Arc<AtomicU64>,
    /// Of the photos that are through, and of all.
    bytes: BytesCopied,
    delete_originals: bool,
    only_second: HashMap<String, String>,
    report: SecondCopyReport,
}

type Trash<'a> = dyn FnMut(&Path) -> Result<(), String> + 'a;

impl SecondCopies {
    /// Where a photo is that lacks only its second copy.
    pub(crate) fn in_library(&self, source_path: &str) -> Option<PathBuf> {
        let at = PathBuf::from(self.only_second.get(source_path)?);
        at.is_file().then_some(at)
    }

    /// This file of the card was looked at; `photo` is set when it is in the library.
    pub(crate) fn is_through(&mut self, source_path: &str, photo: Option<FirstCopy>) {
        let key = BatchPlan::pair_of(source_path);
        let Some(shot) = self.shots.get_mut(&key) else {
            return;
        };
        shot.copied.extend(photo);
        shot.open -= 1;
        if shot.open == 0
            && let Some(shot) = self.shots.remove(&key)
        {
            self.send(shot.copied);
        }
    }

    fn send(&mut self, shot: Vec<FirstCopy>) {
        for photo in &shot {
            self.report.total += 1;
            let size = photo.size();
            self.bytes.total += size;
            self.waiting.push_back((photo.original.clone(), size));
        }
        if let Some(to_copy) = &self.to_copy {
            // Fails only when the other thread is gone; `finish` counts what is left.
            let _ = to_copy.send(shot);
        }
    }

    /// Takes note of the second copies that were finished since the last call. Never waits.
    pub(crate) fn settle_finished(&mut self, summary: &mut TransferSummary, trash: &mut Trash) {
        while let Ok(done) = self.done.try_recv() {
            self.settle(done, summary, trash);
        }
    }

    fn settle(
        &mut self,
        Done { photo, result }: Done,
        summary: &mut TransferSummary,
        trash: &mut Trash,
    ) {
        let size = self.waiting.pop_front().map_or(0, |(_, size)| size);
        let delete = self.delete_originals && !photo.files.is_empty();
        match result {
            Ok(checked) => {
                self.report.checked += 1;
                match checked {
                    Checked::New => self.bytes.current += size,
                    // Not copied, so it says nothing about the speed.
                    Checked::WasThere => self.bytes.total -= size.min(self.bytes.total),
                }
                if delete && let Err(error) = remove_import_sources(&photo.files, &mut *trash) {
                    log::warn!("Original {} stays: {error}", photo.original);
                    summary.completed = summary.completed.saturating_sub(1);
                    summary.failed += 1;
                    summary.errors.push(format!("{}: {error}", photo.original));
                }
            }
            Err((reason, error)) => {
                self.bytes.total -= size.min(self.bytes.total);
                self.report.reason = self.report.reason.or(reason);
                self.report.errors.extend(error);
                self.report.originals_kept += usize::from(delete);
                self.report.missing.push(photo.original);
            }
        }
    }

    /// The first copies are all there: waits for the rest of the second ones.
    fn finish(
        mut self,
        summary: &mut TransferSummary,
        trash: &mut Trash,
        emit: &mut dyn FnMut(&str, Value),
    ) -> SecondCopyReport {
        // The import stopped between a RAW and its JPEG.
        for shot in std::mem::take(&mut self.shots).into_values() {
            self.send(shot.copied);
        }
        self.to_copy = None;
        self.settle_finished(summary, trash);
        if !self.waiting.is_empty() {
            // A pulled card is told now, not after the second copies.
            emit("import-copied", json!({ "stopped": summary.stopped }));
        }
        while let Some((path, _)) = self.waiting.front().cloned() {
            emit(
                "import-progress",
                json!({
                    "current": self.report.total - self.waiting.len(),
                    "total": self.report.total,
                    "path": path,
                    "secondCopy": true,
                }),
            );
            loop {
                match self.done.recv_timeout(TOLD_EVERY) {
                    Ok(done) => {
                        self.settle(done, summary, trash);
                        break;
                    }
                    Err(RecvTimeoutError::Timeout) => {
                        let current = self.bytes.current + self.written.load(Ordering::Relaxed);
                        let total = self.bytes.total;
                        emit(
                            "import-bytes",
                            json!(BytesCopied {
                                current: current.min(total),
                                total
                            }),
                        );
                    }
                    Err(RecvTimeoutError::Disconnected) => {
                        let left = self.waiting.drain(..).map(|(path, _)| path);
                        self.report.missing.extend(left);
                        break;
                    }
                }
            }
        }
        self.report
    }
}

struct Worker<'a> {
    folder: PathBuf,
    watched: WatchedFolder,
    index: Option<ImportIndex>,
    copy: &'a CopyCounted<'a>,
    written: &'a AtomicU64,
    stopped: Option<SecondStop>,
    /// The folder is no second place. Known before, except when the folder didn't answer then.
    refused: Option<String>,
    visited: HashSet<PathBuf>,
    places: TwoPlaces,
    failed_in_a_row: usize,
    /// The checksums of the files of this shot that were read on the second place.
    read: RefCell<HashMap<PathBuf, blake3::Hash>>,
}

/// What is to be done for a second copy.
#[derive(Clone)]
enum Spot {
    /// It is here, and was read.
    There(PathBuf),
    CopyTo(PathBuf),
}

impl Worker<'_> {
    /// False when nobody listens any more.
    fn take_shot(&mut self, shot: Vec<FirstCopy>, finished: &Sender<Done>) -> bool {
        self.read.borrow_mut().clear();
        let goes_on = self.refused.is_none() && self.stopped.is_none() && !self.watched.gone();
        let spots = if goes_on {
            self.spots(&shot)
        } else {
            vec![Err(NOT_MADE.to_string()); shot.len()]
        };
        shot.into_iter().zip(spots).all(|(photo, spot)| {
            let result = self.take(&photo, spot);
            finished.send(Done { photo, result }).is_ok()
        })
    }

    fn take(
        &mut self,
        photo: &FirstCopy,
        spot: Result<Spot, String>,
    ) -> Result<Checked, (Option<SecondStop>, Option<String>)> {
        self.written.store(0, Ordering::Relaxed);
        if self.refused.is_some() {
            return Err((None, self.refused.clone()));
        }
        if self.stopped.is_none() && self.watched.gone() {
            self.stopped = Some(SecondStop::Missing);
        }
        if self.stopped.is_some() {
            return Err((self.stopped, None));
        }
        let error = match spot.and_then(|spot| self.make(photo, spot)) {
            Ok(checked) => {
                self.failed_in_a_row = 0;
                return Ok(checked);
            }
            Err(error) => error,
        };
        log::warn!("No second copy of {}: {error}", photo.original);
        self.failed_in_a_row += 1;
        self.stopped = if self.failed_in_a_row == 2 {
            wait_for(PULL_NOTICED_WITHIN, || self.stop_reason(&error))
        } else {
            self.stop_reason(&error)
        };
        Err((self.stopped, Some(format!("{}: {error}", photo.original))))
    }

    fn stop_reason(&self, error: &str) -> Option<SecondStop> {
        if self.watched.gone() {
            Some(SecondStop::Missing)
        } else if is_full(error) {
            Some(SecondStop::Full)
        } else {
            (!is_writable(&self.folder)).then_some(SecondStop::NotWritable)
        }
    }

    /// Files that share their name in the library share it here too: a JPEG must not end up beside
    /// another RAW.
    fn spots(&mut self, shot: &[FirstCopy]) -> Vec<Result<Spot, String>> {
        let name = |place: &Path| place.with_extension("").to_string_lossy().to_lowercase();
        let mut names: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        for (i, photo) in shot.iter().enumerate() {
            names.entry(name(&photo.place)).or_default().push(i);
        }
        let mut spots = vec![Err(NOT_MADE.to_string()); shot.len()];
        for same_name in names.into_values() {
            let photos: Vec<_> = same_name.iter().map(|&i| &shot[i]).collect();
            match self.spots_of_one_name(&photos) {
                Ok(found) => {
                    for (i, spot) in same_name.into_iter().zip(found) {
                        spots[i] = Ok(spot);
                    }
                }
                Err(error) => {
                    for i in same_name {
                        spots[i] = Err(error.clone());
                    }
                }
            }
        }
        spots
    }

    fn spots_of_one_name(&mut self, photos: &[&FirstCopy]) -> Result<Vec<Spot>, String> {
        let there: Vec<Option<PathBuf>> =
            photos.iter().map(|photo| self.find_copy(photo)).collect();
        if let Some(all) = there.iter().cloned().collect::<Option<Vec<_>>>() {
            return Ok(all.into_iter().map(Spot::There).collect());
        }
        let wanted: Vec<PathBuf> = photos
            .iter()
            .map(|photo| self.folder.join(&photo.place))
            .collect();
        // First beside those that are there, whatever their name is.
        let beside = there.iter().flatten().map(|there| {
            let named = |path: &PathBuf| {
                let mut name = there.file_stem().unwrap_or_default().to_os_string();
                if let Some(extension) = path.extension() {
                    name.push(".");
                    name.push(extension);
                }
                there.with_file_name(name)
            };
            wanted.iter().map(named).collect::<Vec<_>>()
        });
        let numbered =
            (2..=MAX_SUFFIX).map(|n| wanted.iter().map(|path| numbered_name(path, n)).collect());
        'names: for names in beside
            .chain(std::iter::once(wanted.clone()))
            .chain(numbered)
        {
            let mut spots = Vec::with_capacity(names.len());
            for (i, name) in names.into_iter().enumerate() {
                let is_there = there[i].as_ref() == Some(&name);
                spots.push(if is_there {
                    Spot::There(name)
                } else {
                    match self.fit(photos[i], &name)? {
                        BundleFit::Taken => continue 'names,
                        BundleFit::Identical => Spot::There(name),
                        BundleFit::Free | BundleFit::LacksCompanions => Spot::CopyTo(name),
                    }
                });
            }
            return Ok(spots);
        }
        Err("No free file name in the folder for the second copies".to_string())
    }

    /// A second copy of this photo under any name. The index knows that it was good once: an original
    /// may go because of it, so it is read now, with its sidecars.
    fn find_copy(&mut self, photo: &FirstCopy) -> Option<PathBuf> {
        let index = self.index.as_ref()?;
        let image = photo.files.last();
        let readable = image
            .map(CopiedFile::destination)
            .filter(|first| first.is_file())
            .unwrap_or(&photo.source);
        let full = image.and_then(CopiedFile::hash);
        copies_below(index, readable, full, &self.folder)
            .into_iter()
            .find(|there| {
                self.check_two_copies(photo, there).is_ok()
                    && self.fit(photo, there) == Ok(BundleFit::Identical)
            })
    }

    fn fit(&self, photo: &FirstCopy, image: &Path) -> Result<BundleFit, String> {
        let known = known_files(photo);
        let mut compare = compare_with(&known);
        second_copy_fit(
            &photo.source,
            &photo.files,
            image,
            &mut |source, written| {
                let same = compare(source, written)?;
                if let Some(hash) = same {
                    self.read.borrow_mut().insert(written.to_path_buf(), hash);
                }
                Ok(same)
            },
        )
    }

    /// Both copies with all that belongs to them are two files each, on the two places.
    fn check_two_copies(&mut self, photo: &FirstCopy, second: &Path) -> Result<(), String> {
        let folder = |path: &Path| path.parent().unwrap_or(Path::new("")).to_path_buf();
        self.places
            .check_folders(&folder(&photo.at), &folder(second))?;
        check_files(&photo.at, second)?;
        for (first, second) in both_copies(&photo.files, second) {
            check_files(first, &second)?;
        }
        Ok(())
    }

    fn make(&mut self, photo: &FirstCopy, spot: Spot) -> Result<Checked, String> {
        let target = match spot {
            Spot::There(image) => {
                self.ensure_safe(photo, &image)?;
                return Ok(Checked::WasThere);
            }
            Spot::CopyTo(target) => target,
        };
        let folder = target.parent().unwrap_or(&self.folder).to_path_buf();
        self.make_folders(&folder)?;
        let first_folder = photo.at.parent().unwrap_or(Path::new(""));
        self.places.check_folders(first_folder, &folder)?;
        let _action = begin_photo(&target, &target)?;
        let outcome = match self.copy_from(photo, &target, true) {
            // The first copy was changed or moved since, or its drive has a fault.
            Err(error)
                if !photo.files.is_empty()
                    && self.stop_reason(&error).is_none()
                    && !is_too_big(&error)
                    && photo.source.is_file() =>
            {
                log::warn!("Second copy from the card itself: {error}");
                self.written.store(0, Ordering::Relaxed);
                self.copy_from(photo, &target, false)?
            }
            outcome => outcome?,
        };
        let (image, checked) = match &outcome {
            TransferOutcome::Copied { files, .. } => {
                for file in files {
                    let read = file
                        .hash()
                        .map(|hash| (file.destination().to_path_buf(), hash));
                    self.read.borrow_mut().extend(read);
                }
                let image = files.last().ok_or("The photo has no file")?;
                let written = image.destination();
                stamp_and_record(image, written, photo.capture, self.index.as_ref());
                (written.to_path_buf(), Checked::New)
            }
            TransferOutcome::Identical => (target, Checked::WasThere),
        };
        self.ensure_safe(photo, &image)?;
        Ok(checked)
    }

    /// The last look at a second copy whose bytes were compared: the original may go after this.
    fn ensure_safe(&mut self, photo: &FirstCopy, image: &Path) -> Result<(), String> {
        self.check_two_copies(photo, image)?;
        // FAT writes the name of a new folder only when the folder around it is synced.
        #[cfg(unix)]
        for folder in image.ancestors().skip(1) {
            if !folder.starts_with(&self.folder) {
                break;
            }
            std::fs::File::open(folder)
                .and_then(|folder| folder.sync_all())
                .map_err(|error| format!("{}: {error}", folder.display()))?;
        }
        self.note_read(photo, image);
        Ok(())
    }

    /// For the next look at the card: these files were read just now.
    fn note_read(&self, photo: &FirstCopy, image: &Path) {
        let Some(index) = &self.index else {
            return;
        };
        let sidecars = both_copies(&photo.files, image).into_iter();
        for path in sidecars
            .map(|(_, second)| second)
            .chain([image.to_path_buf()])
        {
            if let Some(hash) = self.read.borrow().get(&path) {
                index.note_read(&path, hash);
            }
        }
    }

    fn copy_from(
        &self,
        photo: &FirstCopy,
        target: &Path,
        first_copy: bool,
    ) -> Result<TransferOutcome, String> {
        let known = if first_copy {
            known_files(photo)
        } else {
            HashMap::new()
        };
        transfer_second(
            &photo.source,
            &photo.files,
            target,
            |from, to| {
                let from = known.get(from).map_or(from, |(first, _)| first);
                (self.copy)(from, to, &mut |count| {
                    self.written.fetch_add(count, Ordering::Relaxed);
                })
            },
            &mut compare_with(&known),
        )
    }

    /// Makes the date folders, never the chosen folder itself: without its drive it would end up on
    /// this computer.
    fn make_folders(&mut self, wanted: &Path) -> Result<(), String> {
        // Nothing is made where a link leads out.
        if let Some(there) = wanted.ancestors().find(|folder| folder.exists()) {
            self.places.check_second_folder(there)?;
        }
        let mut folder = self.folder.clone();
        for part in wanted.strip_prefix(&self.folder).unwrap_or(Path::new("")) {
            folder.push(part);
            match std::fs::create_dir(&folder) {
                Err(error) if error.kind() != io::ErrorKind::AlreadyExists => {
                    return Err(format!("{}: {error}", folder.display()));
                }
                _ => {}
            }
        }
        // What a crash left here. The library removes it only from folders that it opens.
        if self.visited.insert(folder.clone()) {
            let left: Vec<PathBuf> = std::fs::read_dir(&folder)
                .map_err(|error| format!("{}: {error}", folder.display()))?
                .flatten()
                .filter(|entry| {
                    crate::metadata::sidecar::is_temporary_name(
                        &entry.file_name().to_string_lossy(),
                    )
                })
                .map(|entry| entry.path())
                .collect();
            crate::metadata::sidecar::remove_stale_lock_files(&left);
        }
        Ok(())
    }
}

/// Card file → its first copy, and the checksum both had when that was checked.
type KnownFiles<'a> = HashMap<&'a Path, (&'a Path, blake3::Hash)>;

fn known_files(photo: &FirstCopy) -> KnownFiles<'_> {
    photo
        .files
        .iter()
        .filter_map(|file| Some((file.source(), (file.destination(), file.hash()?))))
        .collect()
}

/// Compares a card file with a second copy of it, by the checksum when that is known. Reads the copy
/// from its drive: one that another program has just made may be only in memory.
fn compare_with<'a>(
    known: &'a KnownFiles<'a>,
) -> impl FnMut(&Path, &Path) -> io::Result<Option<blake3::Hash>> + 'a {
    move |source, written| {
        match std::fs::symlink_metadata(written) {
            Ok(meta) if meta.is_file() => {}
            Ok(_) => return Ok(None),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        }
        let file = std::fs::File::open(written)?;
        #[cfg(unix)]
        file.sync_all()?;
        drop_cached_pages(&file);
        match known.get(source) {
            Some((_, hash)) => Ok((hash_file(written)? == *hash).then_some(*hash)),
            None => identical_hash(source, written),
        }
    }
}

/// EFBIG, a film over 4 GB on FAT32: the card can't help there.
fn is_too_big(error: &str) -> bool {
    error.contains("(os error 27)")
}

/// Asks the system, without writing anything. A network share may say yes and still refuse.
#[cfg(unix)]
fn is_writable(folder: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    std::ffi::CString::new(folder.as_os_str().as_bytes())
        // SAFETY: a NUL-terminated path; the call only reads it.
        .is_ok_and(|path| unsafe { libc::access(path.as_ptr(), libc::W_OK | libc::X_OK) } == 0)
}

#[cfg(not(unix))]
fn is_writable(folder: &Path) -> bool {
    std::fs::metadata(folder).is_ok_and(|meta| !meta.permissions().readonly())
}

fn is_missing(folder: &Path, mounts: &[MountEntry]) -> bool {
    !folder.is_dir()
        || is_unmounted_mountpoint(folder, mounts)
        || std::fs::read_to_string("/etc/fstab")
            .is_ok_and(|fstab| lacks_its_mount(&real_path(folder), mounts, &fstab))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum FolderProblem {
    /// On the card, or around its folder: an original must not count as the second copy of itself.
    OnCard,
    /// The destination, or a folder in it or around it: the library would show every photo twice.
    InDestination,
    Missing,
    NotWritable,
}

impl FolderProblem {
    /// Another folder has to be chosen. With the other problems the first copies can still be made.
    fn is_wrong_place(self) -> bool {
        matches!(self, Self::OnCard | Self::InDestination)
    }
}

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SecondFolder {
    pub problem: Option<FolderProblem>,
    /// On the same drive as the destination: no help when that drive fails.
    pub same_drive: bool,
}

fn look_at(folder: &Path, destination: &Path, card: &Path) -> SecondFolder {
    let device = folder_device(folder);
    let mounts = read_mount_table();
    let real = real_path(folder);
    let first = real_path(destination);
    let missing = is_missing(folder, &mounts);
    let card = real_path(card);
    let problem = if is_within(&real, &card) {
        Some(FolderProblem::OnCard)
    } else if folder.starts_with(destination)
        || destination.starts_with(folder)
        || !missing && (is_within(&real, &first) || is_within(&first, &real))
    {
        Some(FolderProblem::InDestination)
    } else if is_within(&card, &real) {
        Some(FolderProblem::OnCard)
    } else if missing {
        Some(FolderProblem::Missing)
    } else {
        (!is_writable(folder)).then_some(FolderProblem::NotWritable)
    };
    SecondFolder {
        problem,
        same_drive: !missing
            && (device.is_some() && device == folder_device(&resolve_existing(destination))
                || share_a_drive(&mounts, &real, &first)),
    }
}

/// Whether both are on one disk, also in different partitions, or on one network share.
fn share_a_drive(mounts: &[MountEntry], a: &Path, b: &Path) -> bool {
    let drives = |path| {
        let source = find_mount_for(mounts, path).map(|mount| mount.source.as_str());
        source.map(drives_behind).unwrap_or_default()
    };
    !drives(a).is_disjoint(&drives(b))
}

/// The disks behind a mount's source: a partition's disk, and what an encrypted or joined volume is on.
fn drives_behind(source: &str) -> HashSet<String> {
    let Some(name) = source
        .starts_with("/dev/")
        .then(|| std::fs::canonicalize(source).ok())
        .flatten()
        .and_then(|device| Some(device.file_name()?.to_string_lossy().into_owned()))
    else {
        // `//nas/photos`, `nas:/photos`; `tmpfs` and the like name no drive.
        return HashSet::from_iter(source.contains('/').then(|| source.to_string()));
    };
    let mut drives = HashSet::new();
    let mut open = vec![name];
    while let Some(name) = open.pop() {
        let block = Path::new("/sys/class/block").join(&name);
        let below: Vec<String> = std::fs::read_dir(block.join("slaves"))
            .map(|slaves| {
                let names = slaves.flatten().map(|slave| slave.file_name());
                names.map(|n| n.to_string_lossy().into_owned()).collect()
            })
            .unwrap_or_default();
        if !below.is_empty() {
            open.extend(below);
            continue;
        }
        let disk = block
            .join("partition")
            .exists()
            .then(|| std::fs::canonicalize(&block).ok())
            .flatten()
            .and_then(|real| Some(real.parent()?.file_name()?.to_string_lossy().into_owned()));
        drives.insert(disk.unwrap_or(name));
    }
    drives
}

/// What the dialog has to say about the chosen folder.
#[tauri::command]
pub async fn look_at_second_folder(
    folder: String,
    destination: String,
    card: String,
) -> Result<SecondFolder, String> {
    tauri::async_runtime::spawn_blocking(move || {
        look_at(
            Path::new(&folder),
            Path::new(&destination),
            Path::new(&card),
        )
    })
    .await
    .map_err(|error| error.to_string())
}

/// Without a card folder nothing can be on it.
const NO_CARD: &str = "/nonexistent-card";

/// Why no second copy may go to this folder at all.
fn refusal(folder: &Path, destination: &Path, card: &Path) -> Option<String> {
    let problem = look_at(folder, destination, card).problem?;
    problem.is_wrong_place().then(|| {
        let folder = folder.display();
        format!("The second copy can't go to {folder} ({problem:?})")
    })
}

/// For the start of an import: the dialog refuses these too. A network drive that doesn't answer must
/// not hold up the first copies; the thread of the second ones asks again.
pub(crate) async fn ensure_right_place(
    folder: &str,
    destination: &str,
    card: Option<&str>,
) -> Result<(), String> {
    let [folder, destination, card] =
        [folder, destination, card.unwrap_or(NO_CARD)].map(PathBuf::from);
    let look = move || refusal(&folder, &destination, &card);
    answer_within(ANSWERS_WITHIN, look)
        .await
        .flatten()
        .map_or(Ok(()), Err)
}

async fn answer_within<T: Send + 'static>(
    limit: Duration,
    ask: impl FnOnce() -> T + Send + 'static,
) -> Option<T> {
    let answer = tokio::task::spawn_blocking(ask);
    tokio::time::timeout(limit, answer).await.ok()?.ok()
}

/// A card photo that is in the library.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportedPhoto {
    pub path: String,
    pub archived_as: String,
}

pub(crate) fn index_for_app(app_handle: &tauri::AppHandle) -> Result<ImportIndex, String> {
    use tauri::Manager;
    let folder = app_handle.path().app_data_dir();
    let folder = folder.map_err(|error| error.to_string())?;
    ImportIndex::open_with_reads(&folder.join("second_copy_index.db"))
}

/// What the library's index knows of a card photo.
struct Known<'a> {
    photo: &'a ImportedPhoto,
    size: u64,
    head: blake3::Hash,
    full: blake3::Hash,
}

/// Looks for the second copies of photos that were imported before. Quick, and so not a full check: a
/// copy counts when its size, its first 64 KiB and its companions fit and it has the date it had when
/// it was last read in full. Any other one is read now. The import reads each of them again.
struct CopySearch<'a> {
    second: &'a ImportIndex,
    destination: &'a Path,
    folder: &'a Path,
    places: TwoPlaces,
    /// The folders of the card, each read once.
    card: HashMap<PathBuf, Option<FolderFiles>>,
    /// Folders of copies → whether they are in the folder for the second ones.
    in_second: HashMap<PathBuf, bool>,
    stopped: &'a dyn Fn() -> bool,
}

impl CopySearch<'_> {
    fn is_in_second(&mut self, copy: &Path) -> bool {
        let parent = copy.parent().unwrap_or(Path::new("")).to_path_buf();
        let second = self.folder;
        *self
            .in_second
            .entry(parent)
            .or_insert_with_key(|parent| is_within(&real_path(parent), &real_path(second)))
    }

    /// Where the library has the photo besides the folder for the second copies. This destination may
    /// have been the folder for the second ones before, so their index is asked too.
    fn first_copy_elsewhere(&mut self, library: &ImportIndex, known: &Known) -> Option<PathBuf> {
        let in_library = library.candidates(known.size, &known.head);
        let in_destination = self.second.candidates(known.size, &known.head);
        let in_destination = in_destination.unwrap_or_default().into_iter();
        let destination = self.destination;
        in_library
            .unwrap_or_default()
            .into_iter()
            .chain(in_destination.filter(|(_, at)| at.starts_with(destination)))
            .filter(|(full, _)| full == known.full.to_hex().as_str())
            .map(|(_, at)| at)
            .find(|at| looks_like(at, known.size, &known.head) && !self.is_in_second(at))
    }

    /// Whether `copy` is another file than `first`, in the folder for the second copies.
    fn is_second_to(&mut self, first: &Path, copy: &Path) -> bool {
        let (Some(a), Some(b)) = (first.parent(), copy.parent()) else {
            return false;
        };
        self.places.check_folders(a, b).is_ok() && check_files(first, copy).is_ok()
    }

    /// Whether `copy` holds the photo with its companions.
    fn holds(&mut self, known: &Known, copy: &Path) -> bool {
        if !looks_like(copy, known.size, &known.head) {
            return false;
        }
        let source = Path::new(&known.photo.path);
        let folder = source.parent().unwrap_or(Path::new(""));
        let files = self
            .card
            .entry(folder.to_path_buf())
            .or_insert_with(|| FolderFiles::read(folder).ok());
        let Some(Ok(bundle)) = files.as_ref().map(|files| Bundle::among(source, files)) else {
            return false;
        };
        let mut companions = bundle.targets(copy);
        companions.pop();
        companions.iter().all(|(from, to)| self.is_same(from, to)) && self.is_read(known, copy)
    }

    fn is_read(&self, known: &Known, copy: &Path) -> bool {
        if self.second.hash_when_read(copy) == Some(known.full) {
            return true;
        }
        let is_good = hash_file_until(copy, self.stopped).ok() == Some(known.full);
        if is_good {
            self.second.note_read(copy, &known.full);
        }
        is_good
    }

    fn is_same(&self, from: &Path, to: &Path) -> bool {
        let Some((size, head)) = file_size(from).zip(head_hash(from).ok()) else {
            return false;
        };
        if !looks_like(to, size, &head) {
            return false;
        }
        if size <= HEAD_BYTES || self.second.hash_when_read(to).is_some() {
            return true;
        }
        let same = identical_hash_until(from, to, self.stopped).ok().flatten();
        if let Some(hash) = &same {
            self.second.note_read(to, hash);
        }
        same.is_some()
    }

    /// Searches a folder for copies the index doesn't know: made by hand, or before there was an index.
    fn search<'k>(
        &mut self,
        folder: &Path,
        wanted: Vec<Known<'k>>,
        fits: &mut dyn FnMut(&mut Self, &Known, &Path) -> bool,
    ) -> Result<Vec<(Known<'k>, Option<PathBuf>)>, String> {
        if wanted.is_empty() {
            return Ok(Vec::new());
        }
        let sizes: HashSet<u64> = wanted.iter().map(|known| known.size).collect();
        let there = archive_files_by_size(folder, &sizes, self.stopped);
        // Many cameras write raws of one size: each file's start is read once, not once per photo.
        let mut heads: HashMap<&Path, Option<blake3::Hash>> = HashMap::new();
        let mut found = Vec::with_capacity(wanted.len());
        for known in wanted {
            let mut copy = None;
            for candidate in there.get(&known.size).into_iter().flatten() {
                go_on(self.stopped)?;
                let head = *heads
                    .entry(candidate.as_path())
                    .or_insert_with(|| head_hash(candidate).ok());
                if head == Some(known.head) && fits(self, &known, candidate) {
                    self.record(&known, candidate);
                    copy = Some(candidate.clone());
                    break;
                }
            }
            found.push((known, copy));
        }
        go_on(self.stopped)?;
        Ok(found)
    }

    fn record(&self, known: &Known, copy: &Path) {
        let name = Path::new(&known.photo.path).file_name().unwrap_or_default();
        let name = name.to_string_lossy();
        let noted = self
            .second
            .record(known.size, &known.head, &known.full, &name, copy);
        if let Err(error) = noted {
            log::warn!("Could not note {}: {error}", copy.display());
        }
    }
}

fn go_on(stopped: &dyn Fn() -> bool) -> Result<(), String> {
    if stopped() {
        Err("The check was stopped".to_string())
    } else {
        Ok(())
    }
}

/// Which of these photos are not on both places yet, with where the first copy is: nowhere for a photo
/// that lies only in the folder for the second ones, because that was the destination before.
/// Found by their bytes, under any name.
pub(crate) fn not_on_both(
    library: &ImportIndex,
    second: &ImportIndex,
    photos: &[ImportedPhoto],
    destination: &Path,
    folder: &Path,
    stopped: &dyn Fn() -> bool,
) -> Result<Vec<ImportCheck>, String> {
    let mut search = CopySearch {
        second,
        destination,
        folder,
        places: TwoPlaces::new(destination, folder),
        card: HashMap::new(),
        in_second: HashMap::new(),
        stopped,
    };
    let to_add = |photo: &ImportedPhoto, first: Option<&Path>| ImportCheck {
        path: photo.path.clone(),
        archived_as: first.map(|first| first.to_string_lossy().into_owned()),
    };
    let mut missing = Vec::new();
    let mut with_first = Vec::new();
    let mut only_second = Vec::new();
    for photo in photos {
        go_on(stopped)?;
        let at = PathBuf::from(&photo.archived_as);
        let known = (|| {
            Some(Known {
                photo,
                size: file_size(&at)?,
                head: head_hash(&at).ok()?,
                full: blake3::Hash::from_hex(library.hash_of(&at)?).ok()?,
            })
        })();
        let Some(known) = known else {
            missing.push(to_add(photo, Some(&at)));
            continue;
        };
        if !search.is_in_second(&at) {
            with_first.push((known, at));
            continue;
        }
        match search.first_copy_elsewhere(library, &known) {
            Some(first) => with_first.push((known, first)),
            None => {
                // For the import, which looks for a second copy in this index.
                search.record(&known, &at);
                only_second.push(known);
            }
        }
    }
    let in_destination = search.search(destination, only_second, &mut |search, known, copy| {
        !search.is_in_second(copy) && search.is_read(known, copy)
    })?;
    for (known, first) in in_destination {
        match first {
            Some(first) => with_first.push((known, first)),
            None => missing.push(to_add(known.photo, None)),
        }
    }

    let mut firsts = HashMap::new();
    let mut wanted = Vec::new();
    for (known, first) in with_first {
        go_on(stopped)?;
        let has_copy = second
            .candidates(known.size, &known.head)
            .unwrap_or_default()
            .into_iter()
            .any(|(full, copy)| {
                full == known.full.to_hex().as_str()
                    && copy.starts_with(folder)
                    && search.is_second_to(&first, &copy)
                    && search.holds(&known, &copy)
            });
        if !has_copy {
            firsts.insert(known.photo.path.as_str(), first);
            wanted.push(known);
        }
    }
    let in_second = search.search(folder, wanted, &mut |search, known, copy| {
        let first = &firsts[known.photo.path.as_str()];
        search.is_second_to(first, copy) && search.holds(known, copy)
    })?;
    for (known, copy) in in_second {
        if copy.is_none() {
            let first = &firsts[known.photo.path.as_str()];
            missing.push(to_add(known.photo, Some(first)));
        }
    }
    go_on(stopped)?;
    Ok(missing)
}

/// For the card import list: photos that are "on 1 of 2 drives".
#[tauri::command]
pub async fn check_second_copies(
    photos: Vec<ImportedPhoto>,
    destination: String,
    folder: String,
    check_id: u64,
    app_handle: tauri::AppHandle,
) -> Result<Vec<ImportCheck>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        not_on_both(
            &ImportIndex::for_app(&app_handle)?,
            &index_for_app(&app_handle)?,
            &photos,
            Path::new(&destination),
            Path::new(&folder),
            &|| is_check_stopped(check_id),
        )
    })
    .await
    .map_err(|error| error.to_string())?
}

#[cfg(test)]
#[path = "rapidroom_second_copy_tests.rs"]
mod tests;
