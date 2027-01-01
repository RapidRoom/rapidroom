//! "Make a Second Copy To" of the card import (issue #1230): every imported photo is also written to a
//! folder on another drive, under the same name and in the same date folder, and checked there.
//!
//! A thread of its own makes the second copies, so the first ones never wait for a slow drive and never
//! fail with it. It reads the photo from its checked first copy, which the system mostly still has in
//! memory, and compares what it wrote with the checksum of the file on the card. The card is read
//! again only when that does not fit.

use std::collections::{HashMap, HashSet, VecDeque};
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
    CopiedFile, TransferOutcome, TransferSummary, hash_file, hash_file_until, identical_hash,
    is_second_copy, remove_import_sources, transfer_second,
};
use crate::library::import_index::{
    ImportIndex, archive_files_by_size, file_size, head_hash, imported_into, is_check_stopped,
};
use crate::library::linux_mounts::{
    MountEntry, find_mount_for, is_unmounted_mountpoint, read_mount_table, resolve_existing,
};
use crate::library::rapidroom_file_actions::begin_photo;
use crate::library::rapidroom_file_ops::stamp_and_record;
use crate::library::rapidroom_import_batch::{
    ImportStep, PULL_NOTICED_WITHIN, WatchedFolder, folder_device, is_full, run_import_batch,
    wait_for,
};
use crate::library::rapidroom_import_bytes::BytesCopied;

const TOLD_EVERY: Duration = Duration::from_millis(250);
/// How long an import waits at its start for a word about the second folder.
const ANSWERS_WITHIN: Duration = Duration::from_secs(3);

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
    /// Where the first copy is; the second one gets the same place in its own folder.
    pub at: PathBuf,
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
        let mut copies = SecondCopies {
            to_copy: Some(to_copy),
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
                    folder,
                    destination,
                    index: second.index,
                    copy: second.copy,
                    written: &written,
                    visited: HashSet::new(),
                    failed_in_a_row: 0,
                };
                for photo in photos {
                    let result = worker.take(&photo);
                    if finished.send(Done { photo, result }).is_err() {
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

/// The side of the second copies that the import loop sees.
pub(crate) struct SecondCopies {
    to_copy: Option<Sender<FirstCopy>>,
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

    pub(crate) fn add(&mut self, photo: FirstCopy) {
        self.report.total += 1;
        let size = photo.size();
        self.bytes.total += size;
        self.waiting.push_back((photo.original.clone(), size));
        if let Some(to_copy) = &self.to_copy {
            // Fails only when the other thread is gone; `finish` counts what is left.
            let _ = to_copy.send(photo);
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
    destination: PathBuf,
    watched: WatchedFolder,
    index: Option<ImportIndex>,
    copy: &'a CopyCounted<'a>,
    written: &'a AtomicU64,
    stopped: Option<SecondStop>,
    /// The folder is no second place. Known before, except when the folder didn't answer then.
    refused: Option<String>,
    visited: HashSet<PathBuf>,
    failed_in_a_row: usize,
}

impl Worker<'_> {
    fn take(&mut self, photo: &FirstCopy) -> Result<Checked, (Option<SecondStop>, Option<String>)> {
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
        let error = match self.make(photo) {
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

    fn make(&mut self, photo: &FirstCopy) -> Result<Checked, String> {
        let place = photo
            .at
            .strip_prefix(&self.destination)
            .ok()
            .or_else(|| photo.at.file_name().map(Path::new))
            .ok_or("The photo has no name")?;
        let first = photo.files.last().map(CopiedFile::destination);
        let readable = first
            .filter(|first| first.is_file())
            .unwrap_or(&photo.source);
        // By its bytes, whatever its name is there. The index knows that it was good once: an original
        // may go because of it, so it is read now, with its sidecars.
        if let Some(index) = &self.index
            && let Some(there) = imported_into(index, readable, &self.folder)
            && is_second_copy(
                &photo.source,
                &photo.files,
                &there,
                &mut compare_with(&known_files(photo)),
            )?
        {
            return Ok(Checked::WasThere);
        }

        let target = self.folder.join(place);
        self.make_folders(place.parent().unwrap_or(Path::new("")))?;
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
        match &outcome {
            TransferOutcome::Copied { files, .. } => {
                if let Some(image) = files.last() {
                    let written = image.destination();
                    stamp_and_record(image, written, photo.capture, self.index.as_ref());
                }
                Ok(Checked::New)
            }
            TransferOutcome::Identical => Ok(Checked::WasThere),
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
    fn make_folders(&mut self, place: &Path) -> Result<(), String> {
        let mut folder = self.folder.clone();
        for part in place {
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

/// Compares a card file with a second copy of it, by the checksum when that is known.
fn compare_with<'a>(
    known: &'a KnownFiles<'a>,
) -> impl FnMut(&Path, &Path) -> io::Result<Option<blake3::Hash>> + 'a {
    move |source, written| {
        let Some((_, hash)) = known.get(source) else {
            return identical_hash(source, written);
        };
        match std::fs::symlink_metadata(written) {
            Ok(meta) if meta.is_file() => Ok((hash_file(written)? == *hash).then_some(*hash)),
            Ok(_) => Ok(None),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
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
    !folder.is_dir() || is_unmounted_mountpoint(folder, mounts)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum FolderProblem {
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

/// The path without links. Folders at its end that are not made yet stay as they are.
fn real_path(path: &Path) -> PathBuf {
    let there = path.ancestors().find(|folder| folder.exists());
    let rest = there.and_then(|there| path.strip_prefix(there).ok());
    resolve_existing(path).join(rest.unwrap_or(Path::new("")))
}

/// Whether `outer` is `folder` or around it, also when it has another path there (a bind mount).
fn is_within(folder: &Path, outer: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let id = |path: &Path| std::fs::metadata(path).ok().map(|m| (m.dev(), m.ino()));
        if let Some(outer) = id(outer)
            && folder.ancestors().any(|folder| id(folder) == Some(outer))
        {
            return true;
        }
    }
    folder.starts_with(outer)
}

fn look_at(folder: &Path, destination: &Path, card: &Path) -> SecondFolder {
    let device = folder_device(folder);
    let mounts = read_mount_table();
    let real = real_path(folder);
    let first = real_path(destination);
    let missing = is_missing(folder, &mounts);
    let problem = if is_within(&real, &real_path(card)) {
        Some(FolderProblem::OnCard)
    } else if folder.starts_with(destination)
        || destination.starts_with(folder)
        || !missing && (is_within(&real, &first) || is_within(&first, &real))
    {
        Some(FolderProblem::InDestination)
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
    ImportIndex::open(&folder.join("second_copy_index.db"))
}

/// Which of these photos have no second copy below `folder`. Found by their bytes, under any name.
/// Does not read the card: the library's index knows the checksums.
pub(crate) fn without_second_copy(
    library: &ImportIndex,
    second: &ImportIndex,
    photos: &[ImportedPhoto],
    folder: &Path,
    stopped: &dyn Fn() -> bool,
) -> Result<Vec<String>, String> {
    let on_going = || {
        if stopped() {
            Err("The check was stopped".to_string())
        } else {
            Ok(())
        }
    };
    struct Wanted<'a> {
        photo: &'a ImportedPhoto,
        size: u64,
        head: blake3::Hash,
        full: blake3::Hash,
    }
    let mut missing = Vec::new();
    let mut wanted = Vec::new();
    for photo in photos {
        on_going()?;
        let first = Path::new(&photo.archived_as);
        let known = (|| {
            let size = file_size(first)?;
            let head = head_hash(first).ok()?;
            let full = blake3::Hash::from_hex(library.hash_of(first)?).ok()?;
            Some(Wanted {
                photo,
                size,
                head,
                full,
            })
        })();
        let Some(known) = known else {
            missing.push(photo.path.clone());
            continue;
        };
        let has_copy = second
            .candidates(known.size, &known.head)
            .unwrap_or_default()
            .into_iter()
            .any(|(full, target)| {
                full == known.full.to_hex().as_str()
                    && target.starts_with(folder)
                    && file_size(&target) == Some(known.size)
                    && head_hash(&target).ok() == Some(known.head)
            });
        if !has_copy {
            wanted.push(known);
        }
    }
    if wanted.is_empty() {
        return Ok(missing);
    }

    // Copied there by hand, or before the index was made.
    let sizes: HashSet<u64> = wanted.iter().map(|photo| photo.size).collect();
    let there = archive_files_by_size(folder, &sizes, stopped);
    // Many cameras write raws of one size: each file's start is read once, not once per photo.
    let mut heads: HashMap<&Path, Option<blake3::Hash>> = HashMap::new();
    for known in wanted {
        let mut found = false;
        for candidate in there.get(&known.size).into_iter().flatten() {
            on_going()?;
            let head = *heads
                .entry(candidate.as_path())
                .or_insert_with(|| head_hash(candidate).ok());
            if head != Some(known.head)
                || hash_file_until(candidate, stopped).ok() != Some(known.full)
            {
                continue;
            }
            let name = Path::new(&known.photo.path).file_name().unwrap_or_default();
            let name = name.to_string_lossy();
            let noted = second.record(known.size, &known.head, &known.full, &name, candidate);
            if let Err(error) = noted {
                log::warn!("Could not note {}: {error}", candidate.display());
            }
            found = true;
            break;
        }
        if !found {
            missing.push(known.photo.path.clone());
        }
    }
    on_going()?;
    Ok(missing)
}

/// For the card import list: photos that are "on 1 of 2 drives".
#[tauri::command]
pub async fn check_second_copies(
    photos: Vec<ImportedPhoto>,
    folder: String,
    check_id: u64,
    app_handle: tauri::AppHandle,
) -> Result<Vec<String>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        without_second_copy(
            &ImportIndex::for_app(&app_handle)?,
            &index_for_app(&app_handle)?,
            &photos,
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
