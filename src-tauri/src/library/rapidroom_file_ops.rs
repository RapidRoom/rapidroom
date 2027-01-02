//! RapidRoom-only file-operation helpers: the Card mode read-only write guard,
//! resilient import copying, batch rename command wrappers, and the
//! associated-file deletion plans.
//!
//! Extracted from `library/file_ops.rs` (glue plan #512, item 6) so upstream's
//! hot file module only keeps calls and re-exports. Behaviour is unchanged.
use crate::decode::formats::is_video_project_file;
use crate::library::albums::finalize_rename_albums;
use crate::library::batch_rename::{
    RenameOptions, RenameOutcome, RenamePreview, UndoInfo, apply_plan_with_intent,
    finalize_undo_record, load_journal, plan_rename, undo_from_journal_with_intent, undo_info,
};
use crate::library::file_ops::ImportSettings;
#[cfg(test)]
use crate::library::file_ops::write_file_atomic;
use crate::library::file_transfer as transfer;
use crate::library::rapidroom_file_actions;
use crate::library::rapidroom_folder_listing::{FolderListing, TakenNames};
use crate::library::rapidroom_history::{history_image_name, history_path};
use crate::library::rapidroom_import_batch::{ImportStep, trash_original};
use crate::library::rapidroom_rename_lock;
use crate::library::sidecars::{parse_sidecar_name, parse_virtual_path};
use crate::library::two_phase_rename::{RenameFinalization, unfinished};
use crate::metadata::exif_processing;
use crate::metadata::sidecar::lock_sidecars;
#[cfg(target_os = "android")]
use crate::platform::android::*;
use anyhow::Result;
use chrono::{DateTime, FixedOffset};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex, RwLock};
use tauri::{AppHandle, Emitter, Manager};

pub const CARD_READ_ONLY_ERROR: &str =
    "Card mode is read-only: RapidRoom never writes to the card. Import the photos to keep edits.";

struct CardBrowseRoot {
    path: PathBuf,
    canonical: Option<PathBuf>,
}

static CARD_BROWSE_ROOT: LazyLock<RwLock<Option<CardBrowseRoot>>> =
    LazyLock::new(|| RwLock::new(None));

/// Resolves symlinks and `..` through the deepest ancestor that exists, so a
/// file that hasn't been created yet still maps onto its real folder.
fn resolve_existing_ancestor(path: &Path) -> Option<PathBuf> {
    let mut missing = Vec::new();
    let mut current = path;
    loop {
        if let Ok(canonical) = fs::canonicalize(current) {
            return Some(
                missing
                    .iter()
                    .rev()
                    .fold(canonical, |acc, part| acc.join(part)),
            );
        }
        missing.push(current.file_name()?.to_os_string());
        current = current.parent()?;
    }
}

fn with_card_root<T>(f: impl FnOnce(&CardBrowseRoot) -> T) -> Option<T> {
    CARD_BROWSE_ROOT.read().ok()?.as_ref().map(f)
}

pub fn is_card_read_only_path(path: &Path) -> bool {
    with_card_root(|root| {
        path.starts_with(&root.path)
            || root.canonical.as_ref().is_some_and(|canonical_root| {
                resolve_existing_ancestor(path).is_some_and(|p| p.starts_with(canonical_root))
            })
    })
    .unwrap_or(false)
}

/// True if `path` is on the card or contains it, e.g. deleting a parent folder.
pub fn touches_card_tree(path: &Path) -> bool {
    is_card_read_only_path(path)
        || with_card_root(|root| {
            root.path.starts_with(path)
                || root.canonical.as_ref().is_some_and(|canonical_root| {
                    resolve_existing_ancestor(path).is_some_and(|p| canonical_root.starts_with(p))
                })
        })
        .unwrap_or(false)
}

pub fn ensure_card_writable(path: &Path) -> Result<(), String> {
    if is_card_read_only_path(path) {
        Err(CARD_READ_ONLY_ERROR.to_string())
    } else {
        Ok(())
    }
}

/// Checks image paths (virtual copies included) and so the folders next to them.
pub fn ensure_card_writable_for_paths<S: AsRef<str>>(paths: &[S]) -> Result<(), String> {
    for path in paths {
        ensure_card_writable(&parse_virtual_path(path.as_ref()).0)?;
    }
    Ok(())
}

pub fn ensure_card_tree_writable(path: &Path) -> Result<(), String> {
    if touches_card_tree(path) {
        Err(CARD_READ_ONLY_ERROR.to_string())
    } else {
        Ok(())
    }
}

pub(crate) fn card_read_only_io_error() -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::PermissionDenied, CARD_READ_ONLY_ERROR)
}

pub fn set_card_browse_root(path: Option<String>) -> Result<(), String> {
    let root = path.filter(|p| !p.is_empty()).map(|p| {
        let path = PathBuf::from(p);
        let canonical = fs::canonicalize(&path).ok();
        CardBrowseRoot { path, canonical }
    });
    let mut guard = CARD_BROWSE_ROOT
        .write()
        .map_err(|_| "Failed to update Card mode".to_string())?;
    *guard = root;
    Ok(())
}

/// The edits and the History of a photo for its duplicate.
fn duplicate_edits(source_sidecar: &Path, duplicate: &Path) -> Result<(), String> {
    let sidecar = crate::metadata::sidecar::get_primary_sidecar_path(duplicate);
    if !source_sidecar.exists() {
        return crate::metadata::sidecar::copy_xmp_only_values(source_sidecar, &sidecar)
            .map_err(|e| e.to_string());
    }
    let _guard = lock_sidecars(&[source_sidecar.to_path_buf(), sidecar.clone()])
        .map_err(|e| e.to_string())?;
    let bytes = copied_sidecar_without_stack(source_sidecar).map_err(|e| e.to_string())?;
    write_file_atomic_unmerged(&sidecar, &bytes).map_err(|e| e.to_string())?;
    // The duplicate starts with the source's History and then evolves independently.
    let source_history = history_path(source_sidecar);
    if source_history.exists() {
        fs::copy(&source_history, history_path(&sidecar)).map_err(|e| e.to_string())?;
    }
    Ok(())
}

pub(crate) fn duplicate_file_on_disk_with(
    path: &str,
    app_handle: Option<&AppHandle>,
) -> Result<String, String> {
    duplicate_file_with_copy(path, app_handle, transfer::copy_bytes)
}

fn duplicate_file_with_copy(
    path: &str,
    app_handle: Option<&AppHandle>,
    mut copy_fn: impl FnMut(&Path, &Path) -> std::io::Result<()>,
) -> Result<String, String> {
    let _action = rapidroom_file_actions::begin(&[path])?;
    let (source_path, source_sidecar_path) = parse_virtual_path(path);
    ensure_card_writable(&source_path)?;
    if !source_path.is_file() {
        return Err("Source path is not a file.".to_string());
    }

    let parent = source_path
        .parent()
        .ok_or("Could not get parent directory")?;
    let stem = source_path
        .file_stem()
        .and_then(|s| s.to_str())
        .ok_or("Could not get file stem")?;
    let extension = source_path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("");

    let mut counter = 1;
    let mut dest_path;
    loop {
        let new_stem = if counter == 1 {
            format!("{}_copy", stem)
        } else {
            format!("{}_copy_{}", stem, counter - 1)
        };
        dest_path = parent.join(format!("{}.{}", new_stem, extension));
        if !crate::library::file_ops::find_all_associated_files(&dest_path)?
            .iter()
            .any(|path| path.exists())
        {
            break;
        }
        counter += 1;
    }

    if is_video_project_file(&source_path) {
        let app = app_handle
            .ok_or_else(|| "Duplicating a video project needs the application".to_string())?;
        copy_entry(app, &source_path, &dest_path)?;
        return Ok(dest_path.to_string_lossy().into_owned());
    }

    // A full disk must not leave half a photo under that name.
    verified_copy(&source_path, &dest_path, &mut copy_fn)
        .and_then(|copy| copy.persist_noclobber(&dest_path).map_err(|e| e.error))
        .map_err(|e| e.to_string())?;

    if let Err(error) = duplicate_edits(&source_sidecar_path, &dest_path) {
        // Without its edits the duplicate would be a wrong one. All these names were free.
        let sidecar = crate::metadata::sidecar::get_primary_sidecar_path(&dest_path);
        for file in [&history_path(&sidecar), &sidecar, &dest_path] {
            let _ = fs::remove_file(file);
        }
        return Err(error);
    }

    let mut source_rrexif_name = source_path.file_name().unwrap().to_os_string();
    source_rrexif_name.push(".rrexif");
    let source_rrexif = source_path.with_file_name(source_rrexif_name);

    if source_rrexif.exists() {
        let mut dest_rrexif_name = dest_path.file_name().unwrap().to_os_string();
        dest_rrexif_name.push(".rrexif");
        let dest_rrexif = dest_path.with_file_name(dest_rrexif_name);
        let _ = fs::copy(&source_rrexif, &dest_rrexif);
    }

    Ok(dest_path.to_string_lossy().into_owned())
}

pub(crate) use transfer::copied_sidecar_without_stack;

fn copy_entry(app_handle: &AppHandle, source: &Path, dest: &Path) -> Result<(), String> {
    if is_video_project_file(source) {
        return crate::video::project_files::copy_project(app_handle, source, dest);
    }
    transfer::copy_bytes(source, dest).map_err(|e| e.to_string())
}

pub(crate) fn copy_files_with_app(
    source_paths: Vec<String>,
    destination_folder: String,
    app_handle: Option<&AppHandle>,
) -> Result<transfer::TransferSummary, String> {
    let dest_path = Path::new(&destination_folder);
    ensure_card_writable(dest_path)?;
    if !dest_path.is_dir() {
        return Err(format!(
            "Destination is not a folder: {}",
            destination_folder
        ));
    }
    crate::metadata::xmp::settle_writes(&source_paths)?;
    let mut seen = HashSet::new();
    let mut summary = transfer::TransferSummary::default();
    for source in source_paths.iter().map(|p| parse_virtual_path(p).0) {
        if !seen.insert(source.clone()) {
            continue;
        }
        let result = (|| {
            let filename = source.file_name().ok_or("Source has no filename")?;
            let _action = rapidroom_file_actions::begin_photo(&source, &dest_path.join(filename))?;
            if is_video_project_file(&source) {
                let app = app_handle
                    .ok_or_else(|| "Copying a video project needs the application".to_string())?;
                let mut target = dest_path.join(filename);
                if target.exists() {
                    let name = source.file_stem().unwrap_or_default().to_string_lossy();
                    target =
                        crate::video::project_files::free_project_path(dest_path, &name, None)?;
                }
                copy_entry(app, &source, &target)?;
                return Ok(transfer::copied_plain(&source, &target));
            }
            let in_place = source.parent().and_then(|p| p.canonicalize().ok())
                == dest_path.canonicalize().ok();
            transfer::transfer(&source, &dest_path.join(filename), in_place)
        })();
        if let Ok(outcome) = &result
            && let Some(created) = outcome.copy_of(&source)
        {
            crate::library::rapidroom_copy_undo::note_copy(created, outcome);
            summary.created.push(created.to_string_lossy().into_owned());
        }
        summary.record(result);
    }
    Ok(summary)
}

#[cfg(test)]
pub(crate) fn move_files_on_disk(
    source_paths: &[String],
    destination_folder: &str,
) -> Result<HashMap<String, String>, String> {
    let (renames, result) = move_files_on_disk_with_partial(source_paths, destination_folder);
    result.map(|()| renames)
}

#[derive(Eq, PartialEq, Hash)]
enum DestinationKey {
    Folded(String),
    Exact(std::ffi::OsString),
}

fn destination_key(file_name: &std::ffi::OsStr) -> DestinationKey {
    match file_name.to_str() {
        Some(name) => DestinationKey::Folded(name.to_lowercase()),
        None => DestinationKey::Exact(file_name.to_os_string()),
    }
}

struct PlannedMove {
    source: PathBuf,
    dest: PathBuf,
    retain_source: bool,
    is_image: bool,
    /// The target file as this move wrote it, or found it with the same content.
    published: Option<MoveFileStamp>,
}

#[derive(Default)]
struct MoveBundle {
    members: Vec<PlannedMove>,
    /// Every file in the target folder is a hard link that this move just made.
    is_linked: bool,
}

#[derive(PartialEq, Eq)]
struct MoveFileStamp {
    len: u64,
    modified: std::time::SystemTime,
    identity: (u64, u64),
    #[cfg(unix)]
    changed: (i64, i64),
    /// How many names the file has.
    #[cfg(unix)]
    links: u64,
    #[cfg(not(unix))]
    created: Option<std::time::SystemTime>,
}

#[derive(serde::Serialize, serde::Deserialize, PartialEq, Eq)]
struct MoveReceipt {
    file_id: (u64, u64),
    len: u64,
    modified: (i64, u32),
    /// Only for a copy. A hard link is known by its number, and reading the whole photo again over
    /// a network takes far longer than moving it.
    digest: Option<String>,
}

#[cfg(windows)]
pub(crate) fn receipt_file_id(file: &fs::File) -> std::io::Result<(u64, u64)> {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::{
        Foundation::HANDLE,
        Storage::FileSystem::{BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle},
    };

    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // The borrowed Windows handle remains open throughout the call.
    unsafe { GetFileInformationByHandle(HANDLE(file.as_raw_handle()), &mut info) }
        .map_err(std::io::Error::other)?;
    Ok((
        info.dwVolumeSerialNumber.into(),
        (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow),
    ))
}

fn receipt_identity(
    path: &Path,
    expected: &MoveFileStamp,
    has_digest: bool,
) -> std::io::Result<MoveReceipt> {
    let changed = || std::io::Error::other("Move destination changed while recording its receipt");
    if &move_file_stamp(path)? != expected {
        return Err(changed());
    }
    let receipt = |digest| MoveReceipt {
        file_id: expected.identity,
        len: expected.len,
        modified: crate::library::two_phase_rename::system_time_parts(expected.modified),
        digest,
    };
    if !has_digest {
        return Ok(receipt(None));
    }
    let file = fs::File::open(path)?;
    if &open_move_file_stamp(&file)? != expected {
        return Err(changed());
    }
    let mut digest = blake3::Hasher::new();
    digest.update_reader(&file)?;
    if &open_move_file_stamp(&file)? != expected || &move_file_stamp(path)? != expected {
        return Err(changed());
    }
    Ok(receipt(Some(digest.finalize().to_string())))
}

fn receipt_path(dir: &Path, source: &Path, dest: &Path) -> PathBuf {
    let mut key = blake3::Hasher::new();
    for path in [source, dest] {
        let bytes = path.as_os_str().as_encoded_bytes();
        key.update(&(bytes.len() as u64).to_le_bytes());
        key.update(bytes);
    }
    dir.join(format!("{}.json", key.finalize()))
}

fn record_move_receipt(
    dir: &Path,
    source: &Path,
    dest: &Path,
    expected: &MoveFileStamp,
) -> std::io::Result<()> {
    fs::create_dir_all(dir)?;
    let path = receipt_path(dir, source, dest);
    // Only a file with one name can be a copy.
    #[cfg(unix)]
    let is_copy = expected.links < 2;
    #[cfg(not(unix))]
    let is_copy = true;
    let bytes = serde_json::to_vec(&receipt_identity(dest, expected, is_copy)?)?;
    write_file_atomic_unmerged(&path, &bytes)?;
    #[cfg(unix)]
    {
        fs::File::open(dir)?.sync_all()?;
        if let Some(parent) = dir.parent() {
            fs::File::open(parent)?.sync_all()?;
        }
    }
    Ok(())
}

fn matches_move_receipt(dir: &Path, source: &Path, dest: &Path) -> bool {
    fs::read(receipt_path(dir, source, dest))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<MoveReceipt>(&bytes).ok())
        .is_some_and(|receipt| {
            move_file_stamp(dest)
                .and_then(|stamp| receipt_identity(dest, &stamp, receipt.digest.is_some()))
                .is_ok_and(|current| current == receipt)
        })
}

// Serialize disk moves and their reference updates in the same order.
static MOVES: Mutex<()> = Mutex::new(());

fn with_move_lock<T>(operation: impl FnOnce() -> T) -> Result<T, String> {
    let _move = MOVES
        .lock()
        .map_err(|_| "Could not lock file moves".to_string())?;
    Ok(operation())
}

fn move_file_stamp(path: &Path) -> std::io::Result<MoveFileStamp> {
    let meta = fs::symlink_metadata(path)?;
    if !meta.is_file() {
        return Err(std::io::Error::other("Expected a regular file"));
    }
    #[cfg(unix)]
    {
        stamp_from_metadata(&meta)
    }
    #[cfg(windows)]
    {
        open_move_file_stamp(&fs::File::open(path)?)
    }
}

fn open_move_file_stamp(file: &fs::File) -> std::io::Result<MoveFileStamp> {
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(std::io::Error::other("Expected a regular file"));
    }
    #[cfg(unix)]
    {
        stamp_from_metadata(&meta)
    }
    #[cfg(windows)]
    {
        Ok(MoveFileStamp {
            len: meta.len(),
            modified: meta.modified()?,
            identity: receipt_file_id(file)?,
            created: meta.created().ok(),
        })
    }
}

#[cfg(unix)]
fn stamp_from_metadata(meta: &fs::Metadata) -> std::io::Result<MoveFileStamp> {
    use std::os::unix::fs::MetadataExt;
    Ok(MoveFileStamp {
        len: meta.len(),
        modified: meta.modified()?,
        identity: (meta.dev(), meta.ino()),
        changed: (meta.ctime(), meta.ctime_nsec()),
        links: meta.nlink(),
    })
}

#[cfg(test)]
thread_local! {
    /// As if each path had its own drive number, like two mounts of one share.
    static MOUNTED_TWICE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn same_move_directory(source: &Path, destination: &Path) -> std::io::Result<bool> {
    #[cfg(test)]
    if MOUNTED_TWICE.get() {
        return Ok(false);
    }
    let source = if source.as_os_str().is_empty() {
        Path::new(".")
    } else {
        source
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let a = fs::metadata(source)?;
        let b = fs::metadata(destination)?;
        Ok(a.dev() == b.dev() && a.ino() == b.ino())
    }
    #[cfg(not(unix))]
    Ok(source.canonicalize()? == destination.canonicalize()?)
}

/// Whether a new file in `destination` also shows up in `source`. One share can be mounted twice,
/// by the system and by the file manager, and then only this tells that both are one folder.
fn shows_in_both(source: &Path, destination: &Path) -> std::io::Result<bool> {
    // Closed: some drives send a file on only then.
    let probe = tempfile::NamedTempFile::new_in(destination)?.into_temp_path();
    let name = probe.file_name().unwrap_or_default();
    match fs::symlink_metadata(source.join(name)) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

/// Whether both names lead to one file, so that there is nothing to compare.
#[cfg(unix)]
fn is_linked(member: &PlannedMove, source: &MoveFileStamp, dest: &MoveFileStamp) -> bool {
    let is_same = |a: &MoveFileStamp, b: &MoveFileStamp| (a.len, a.modified) == (b.len, b.modified);
    // Some network drives number each name on its own. A link that this move made was noted with
    // the number of the source, and both names still count more than one.
    source.identity == dest.identity
        || (source.links > 1 && dest.links > 1 && is_same(source, dest))
            && member
                .published
                .as_ref()
                .is_some_and(|then| then.identity == source.identity && is_same(then, source))
}

#[cfg(not(unix))]
fn is_linked(_: &PlannedMove, _: &MoveFileStamp, _: &MoveFileStamp) -> bool {
    false
}

/// Whether nothing happened to the source and the target since they were compared. Asks for
/// both, also when they are two names of one file: a FUSE drive can repeat the old link count and
/// change time of the source for a second after the target is gone.
fn is_unchanged(member: &PlannedMove, source: &MoveFileStamp, dest: &MoveFileStamp) -> bool {
    let is_still =
        |path: &Path, stamp: &MoveFileStamp| move_file_stamp(path).is_ok_and(|now| &now == stamp);
    is_still(&member.dest, dest) && is_still(&member.source, source)
}

fn verify_published_move(member: &PlannedMove) -> std::io::Result<(MoveFileStamp, MoveFileStamp)> {
    let source = move_file_stamp(&member.source)?;
    let dest = move_file_stamp(&member.dest)?;
    if is_linked(member, &source, &dest) {
        return Ok((source, dest));
    }
    if !transfer::identical(&member.source, &member.dest)?
        || move_file_stamp(&member.source)? != source
        || move_file_stamp(&member.dest)? != dest
    {
        return Err(std::io::Error::other(
            "Source or destination changed; originals retained",
        ));
    }
    Ok((source, dest))
}

fn finish_move_bundle(
    bundle: MoveBundle,
    dest_dir: &Path,
    receipts: Option<&Path>,
    moved: &mut Vec<(PathBuf, PathBuf)>,
) -> Result<(), String> {
    // A retry may adopt an existing identical file. Check all members before
    // deleting anything, including those carried over from an earlier attempt.
    // Photos can take long, so the app's sidecar writers do not wait for them.
    let cannot_verify = |member: &PlannedMove, e| {
        let dest = member.dest.display();
        format!("Cannot verify {dest}: {e}")
    };
    let mut verified = Vec::with_capacity(bundle.members.len());
    for member in &bundle.members {
        let photo = member.is_image.then(|| verify_published_move(member));
        verified.push(photo.transpose().map_err(|e| cannot_verify(member, e))?);
    }

    // A new link to a file is an entry in the folder: the file itself has nothing to write.
    let is_linked = cfg!(unix) && bundle.is_linked;
    let unsynced = if is_linked { &[] } else { &bundle.members[..] };
    sync_move_publication(unsynced, dest_dir)?;
    // Journal the verified images before unlinking any companion in this bundle.
    if let Some(receipts) = receipts {
        for (member, stamps) in bundle.members.iter().zip(&verified) {
            let Some((source_stamp, dest_stamp)) = stamps else {
                continue;
            };
            if member.retain_source || crate::integrations::immich::is_remote(&member.source) {
                continue;
            }
            if !is_unchanged(member, source_stamp, dest_stamp) {
                return Err(format!(
                    "Source or destination changed; {} retained",
                    member.source.display()
                ));
            }
            record_move_receipt(receipts, &member.source, &member.dest, dest_stamp)
                .map_err(|e| format!("Cannot record move of {}: {e}", member.source.display()))?;
        }
    }
    let _writers = move_sidecars::hold_writers(&bundle.members);
    for (member, stamps) in bundle.members.iter().zip(&mut verified) {
        if stamps.is_none() {
            let settled = move_sidecars::settle(member, dest_dir);
            *stamps = Some(settled.map_err(|e| cannot_verify(member, e))?);
        }
    }
    let verified = verified.into_iter().flatten();
    let mut checked_dir = None;
    for (member, (source_stamp, dest_stamp)) in bundle.members.into_iter().zip(verified) {
        if member.retain_source {
            continue;
        }
        // Source and destination can become aliases of a single directory
        // entry after publication. Comparing bytes or inode stamps alone
        // cannot distinguish that from two hard links to one file.
        // Once per photo: after a swap the files are still in the folder that was the source.
        let source_dir = member.source.parent().expect("move sources have a parent");
        if checked_dir.as_deref() != Some(source_dir) {
            match same_move_directory(source_dir, dest_dir) {
                Ok(false) => checked_dir = Some(source_dir.to_path_buf()),
                _ => {
                    return Err(format!(
                        "Cannot confirm source and destination folders differ; {} retained",
                        member.source.display()
                    ));
                }
            }
        }
        if !is_unchanged(&member, &source_stamp, &dest_stamp) {
            return Err(format!(
                "Source or destination changed before removing {}; source retained",
                member.source.display()
            ));
        }
        fs::remove_file(&member.source).map_err(|e| {
            format!(
                "Copy published but could not remove {}: {e}",
                member.source.display()
            )
        })?;
        moved.push((member.source, member.dest));
    }
    Ok(())
}

fn sync_move_publication(members: &[PlannedMove], dest_dir: &Path) -> Result<(), String> {
    for member in members {
        #[cfg(windows)]
        {
            // Windows needs write access to flush a file. Read-only ("protected") photos can't be
            // opened that way, so the flush is best effort there, like the directory flush below.
            match fs::OpenOptions::new()
                .write(true)
                .open(&member.dest)
                .and_then(|file| file.sync_all())
            {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
                    log::warn!(
                        "Could not flush read-only {} after the move: {e}",
                        member.dest.display()
                    );
                }
                Err(e) => return Err(format!("Cannot sync {}: {e}", member.dest.display())),
            }
        }
        #[cfg(not(windows))]
        fs::File::open(&member.dest)
            .and_then(|file| file.sync_all())
            .map_err(|e| format!("Cannot sync {}: {e}", member.dest.display()))?;
    }
    #[cfg(unix)]
    fs::File::open(dest_dir)
        .and_then(|dir| dir.sync_all())
        .map_err(|e| format!("Cannot sync {}: {e}", dest_dir.display()))?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
        if let Err(e) = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(dest_dir)
            .and_then(|dir| dir.sync_all())
        {
            log::warn!(
                "Could not flush destination directory {}: {e}",
                dest_dir.display()
            );
        }
    }
    #[cfg(not(any(unix, windows)))]
    let _ = dest_dir;
    Ok(())
}

/// Whether the target is now a new hard link to the source.
fn publish_move(
    member: &mut PlannedMove,
    link_fn: &mut impl FnMut(&Path, &Path) -> std::io::Result<()>,
    copy_fn: &mut impl FnMut(&Path, &Path) -> std::io::Result<()>,
) -> std::io::Result<bool> {
    if member.published.is_some() {
        return Ok(false);
    }
    if !member.retain_source {
        let stamp = move_file_stamp(&member.source)?;
        if link_fn(&member.source, &member.dest).is_ok() {
            member.published = Some(stamp);
            return Ok(true);
        }
    }
    let temp = verified_copy(&member.source, &member.dest, copy_fn)?;
    let file = temp.persist_noclobber(&member.dest).map_err(|e| e.error)?;
    member.published = Some(open_move_file_stamp(&file)?);
    Ok(false)
}

/// A checked copy of `source` next to `dest`, not yet under that name.
fn verified_copy(
    source: &Path,
    dest: &Path,
    copy_fn: &mut impl FnMut(&Path, &Path) -> std::io::Result<()>,
) -> std::io::Result<tempfile::NamedTempFile> {
    let dest_parent = dest
        .parent()
        .ok_or_else(|| std::io::Error::other("Destination has no parent"))?;
    let mut temp = tempfile::NamedTempFile::new_in(dest_parent)?;
    copy_fn(source, temp.path())?;
    temp.as_file_mut().sync_all()?;
    transfer::drop_cached_pages(temp.as_file());
    if !transfer::identical(source, temp.path())? {
        return Err(transfer::copy_mismatch(source));
    }
    Ok(temp)
}

#[cfg(test)]
pub(crate) fn move_files_on_disk_with_partial(
    source_paths: &[String],
    destination_folder: &str,
) -> (HashMap<String, String>, Result<(), String>) {
    move_files_on_disk_with_ops(
        source_paths,
        destination_folder,
        |from, to| fs::hard_link(from, to),
        |from, to| fs::copy(from, to).map(|_| ()),
    )
}

#[derive(serde::Serialize)]
pub struct MoveOutcome {
    pub(crate) moved: HashMap<String, String>,
    pub(crate) error: Option<String>,
}

pub(crate) fn move_files_and_update_references(
    source_paths: &[String],
    destination_folder: &str,
    receipts: &Path,
    update: impl FnOnce(&HashMap<String, String>) -> Result<(), String>,
) -> Result<MoveOutcome, String> {
    with_move_lock(|| {
        let _action =
            rapidroom_file_actions::begin_photo_move(source_paths, Path::new(destination_folder))?;
        let (renames, mut result) = move_files_locked(
            source_paths,
            destination_folder,
            Some(receipts),
            |from, to| fs::hard_link(from, to),
            transfer::copy_bytes,
        );
        if !renames.is_empty() {
            match update(&renames) {
                Ok(()) => {
                    for (source, dest) in &renames {
                        let _ = fs::remove_file(receipt_path(
                            receipts,
                            Path::new(source),
                            Path::new(dest),
                        ));
                    }
                }
                Err(error) => {
                    result = result.and(Err(format!(
                        "Files moved, but references could not be saved: {error}"
                    )));
                }
            }
        }
        Ok(MoveOutcome {
            moved: renames,
            error: result.err(),
        })
    })?
}

#[cfg(test)]
fn move_files_on_disk_with_ops(
    source_paths: &[String],
    destination_folder: &str,
    link_fn: impl FnMut(&Path, &Path) -> std::io::Result<()>,
    copy_fn: impl FnMut(&Path, &Path) -> std::io::Result<()>,
) -> (HashMap<String, String>, Result<(), String>) {
    with_move_lock(|| move_files_locked(source_paths, destination_folder, None, link_fn, copy_fn))
        .unwrap_or_else(|e| (HashMap::new(), Err(e)))
}

fn move_files_locked(
    source_paths: &[String],
    destination_folder: &str,
    receipts: Option<&Path>,
    mut link_fn: impl FnMut(&Path, &Path) -> std::io::Result<()>,
    mut copy_fn: impl FnMut(&Path, &Path) -> std::io::Result<()>,
) -> (HashMap<String, String>, Result<(), String>) {
    let dest_path = Path::new(destination_folder);
    if let Err(e) = ensure_card_writable(dest_path) {
        return (HashMap::new(), Err(e));
    }
    for path in source_paths {
        if let Err(e) = ensure_card_tree_writable(&parse_virtual_path(path).0) {
            return (HashMap::new(), Err(e));
        }
    }
    if !dest_path.is_dir() {
        return (
            HashMap::new(),
            Err(format!(
                "Destination is not a folder: {}",
                destination_folder
            )),
        );
    }

    let mut unique_source_images: HashSet<PathBuf> = HashSet::new();
    let mut ordered_source_images: Vec<PathBuf> = Vec::new();
    for path in source_paths {
        let parsed = parse_virtual_path(path).0;
        if unique_source_images.insert(parsed.clone()) {
            ordered_source_images.push(parsed);
        }
    }

    let mut bundles: Vec<MoveBundle> = Vec::new();
    let mut planned_destinations: HashMap<DestinationKey, (PathBuf, PathBuf, usize)> =
        HashMap::new();
    let mut renames = HashMap::new();

    let mut completed = HashMap::new();
    let mut folders: HashMap<PathBuf, FolderListing> = HashMap::new();
    let mut other_folders: HashSet<PathBuf> = HashSet::new();
    let taken = TakenNames::read(dest_path, ordered_source_images.len());
    let mut destination_counts = HashMap::new();
    for name in ordered_source_images
        .iter()
        .filter_map(|path| path.file_name())
    {
        *destination_counts.entry(destination_key(name)).or_insert(0) += 1;
    }
    for source_image_path in &ordered_source_images {
        let Some(source_parent) = source_image_path.parent() else {
            return (completed, Err("Could not get parent directory".into()));
        };

        if !folders.contains_key(source_parent) {
            if source_parent == dest_path
                || same_move_directory(source_parent, dest_path).unwrap_or(false)
            {
                return (
                    completed,
                    Err("Cannot move files into the same folder they are already in.".to_string()),
                );
            }
            match FolderListing::read(source_parent) {
                Ok(listing) => folders.insert(source_parent.to_path_buf(), listing),
                Err(e) => {
                    let folder = source_parent.display();
                    return (completed, Err(format!("Could not read {folder}: {e}")));
                }
            };
        }
        let listing = &folders[source_parent];

        // A retry may encounter a photo completed by an earlier invocation.
        // Leave the existing destination untouched and continue the selection.
        if !listing.has_file(source_image_path)
            && fs::symlink_metadata(source_image_path)
                .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
            && let Some(name) = source_image_path.file_name()
            && fs::symlink_metadata(dest_path.join(name)).is_ok_and(|meta| meta.is_file())
        {
            log::info!(
                "Skipping move of {} because the source is gone and a destination file is present",
                source_image_path.display()
            );
            if destination_counts[&destination_key(name)] == 1
                && !crate::integrations::immich::is_remote(source_image_path)
                && let Some(receipts) = receipts
                && matches_move_receipt(receipts, source_image_path, &dest_path.join(name))
            {
                completed.insert(
                    source_image_path.to_string_lossy().into_owned(),
                    dest_path.join(name).to_string_lossy().into_owned(),
                );
            }
            continue;
        }

        let all_files_to_move = match listing.owned_by(source_image_path) {
            Ok(files) => files,
            Err(e) => return (completed, Err(e)),
        };
        let is_remote = crate::integrations::immich::is_remote(source_image_path);

        let tentative_bundle_idx = bundles.len();
        let mut connected_bundles = vec![tentative_bundle_idx];
        let mut photo_members = Vec::new();

        for file_to_move in &all_files_to_move {
            if let Some(file_name) = file_to_move.file_name() {
                let dest_file_path = dest_path.join(file_name);
                let dest_key = destination_key(file_name);

                // Moving a RAW+JPEG pair together surfaces their shared `.xmp` twice;
                // merge both into one bundle instead of flagging a collision or splitting
                // the pair on error. Distinct sources whose destinations match or differ
                // only by case collide on case-insensitive volumes (exFAT, APFS, NTFS),
                // so abort before touching any file.
                if let Some((existing_src, existing_dest, existing_bundle_idx)) =
                    planned_destinations.get(&dest_key)
                {
                    if existing_src == file_to_move && *existing_dest == dest_file_path {
                        connected_bundles.push(*existing_bundle_idx);
                        continue;
                    }
                    let detail = if *existing_dest != dest_file_path {
                        let existing_name = existing_dest
                            .file_name()
                            .unwrap_or_default()
                            .to_string_lossy();
                        format!(" (conflicts with {} ignoring case)", existing_name)
                    } else {
                        String::new()
                    };
                    return (
                        completed,
                        Err(format!(
                            "Move aborted: File already exists at destination: {}{}",
                            dest_file_path.display(),
                            detail
                        )),
                    );
                }

                let is_xmp = crate::metadata::xmp::is_xmp_sidecar_path(file_to_move);
                let retain_source = is_remote
                    || (is_xmp && listing.has_remaining_owner(file_to_move, &unique_source_images));

                let found = if taken.is_free(file_name) {
                    Err(std::io::ErrorKind::NotFound.into())
                } else {
                    fs::symlink_metadata(&dest_file_path)
                };
                let published = match found {
                    Ok(meta)
                        if meta.is_file()
                            && let Ok(stamp) = move_file_stamp(&dest_file_path)
                            && transfer::identical(file_to_move, &dest_file_path)
                                .unwrap_or(false) =>
                    {
                        // The photo itself, seen over another path, must not count as its copy.
                        if !other_folders.contains(source_parent) {
                            if !matches!(shows_in_both(source_parent, dest_path), Ok(false)) {
                                return (
                                    completed,
                                    Err(format!(
                                        "Cannot confirm source and destination folders differ; {} retained",
                                        file_to_move.display()
                                    )),
                                );
                            }
                            other_folders.insert(source_parent.to_path_buf());
                        }
                        Some(stamp)
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
                    _ => {
                        let detail = if is_xmp {
                            " (XMP sidecar contents differ)"
                        } else {
                            ""
                        };
                        return (
                            completed,
                            Err(format!(
                                "Move aborted: File already exists at destination: {}{}",
                                dest_file_path.display(),
                                detail
                            )),
                        );
                    }
                };
                if !listing.has_regular_file(file_to_move)
                    && let Err(e) = move_file_stamp(file_to_move)
                {
                    return (
                        completed,
                        Err(format!("Cannot move {}: {e}", file_to_move.display())),
                    );
                }

                planned_destinations.insert(
                    dest_key,
                    (
                        file_to_move.clone(),
                        dest_file_path.clone(),
                        tentative_bundle_idx,
                    ),
                );
                photo_members.push(PlannedMove {
                    source: file_to_move.clone(),
                    dest: dest_file_path,
                    retain_source,
                    is_image: file_to_move == source_image_path,
                    published,
                });
            }
        }

        bundles.push(MoveBundle {
            members: photo_members,
            is_linked: true,
        });
        connected_bundles.sort_unstable();
        connected_bundles.dedup();
        if connected_bundles.len() > 1 {
            let first = connected_bundles[0];
            for &other in &connected_bundles[1..] {
                let members = std::mem::take(&mut bundles[other].members);
                bundles[first].members.extend(members);
            }
            for (_, _, index) in planned_destinations.values_mut() {
                if connected_bundles.binary_search(index).is_ok() {
                    *index = first;
                }
            }
        }

        if is_remote {
            continue;
        }
        let dest_image_path = dest_path.join(source_image_path.file_name().unwrap());
        renames.insert(
            source_image_path.to_string_lossy().into_owned(),
            dest_image_path.to_string_lossy().into_owned(),
        );
    }

    let mut moved = Vec::new();
    let mut result = Ok(());
    for mut bundle in bundles
        .into_iter()
        .filter(|bundle| !bundle.members.is_empty())
    {
        // Publish sidecars before images. Leave completed publications available
        // for retry if a later member fails. Removing one could lose the only
        // remaining copy if the source disappeared during the move.
        bundle.members.sort_by_key(|member| member.is_image);
        result = (|| {
            for member in &mut bundle.members {
                bundle.is_linked &=
                    publish_move(member, &mut link_fn, &mut copy_fn).map_err(|e| {
                        format!(
                            "Move failed during copy for {}: {e}",
                            member.source.display()
                        )
                    })?;
            }
            finish_move_bundle(bundle, dest_path, receipts, &mut moved)
        })();
        if result.is_err() {
            break;
        }
    }

    renames.retain(|source, _| moved.iter().any(|(old, _)| old == Path::new(source)));
    crate::catalog::index::note_paths_moved(&moved);
    crate::library::rapidroom_batch_undo::follow_moves(&moved);
    completed.extend(renames);
    (completed, result)
}

#[path = "rapidroom_move_undo.rs"]
pub mod move_undo;

#[path = "rapidroom_rename_undo.rs"]
pub mod rename_undo;

#[path = "rapidroom_move_sidecars.rs"]
mod move_sidecars;

pub(crate) type DeletionPlan = (Vec<PathBuf>, HashSet<String>);

/// A virtual copy owns only its own sidecar and history file.
fn insert_virtual_copy_files(files_to_trash: &mut HashSet<PathBuf>, sidecar_path: PathBuf) {
    let history = history_path(&sidecar_path);
    if history.exists() {
        files_to_trash.insert(history);
    }
    if sidecar_path.exists() {
        files_to_trash.insert(sidecar_path);
    }
}

pub(crate) fn plan_file_deletions(paths: Vec<String>) -> Result<DeletionPlan, String> {
    ensure_card_writable_for_paths(&paths)?;
    let mut files_to_trash = HashSet::new();
    let mut deletions = HashSet::new();
    let deleted_images: HashSet<PathBuf> = paths
        .iter()
        .filter(|path_str| !path_str.contains("?vc="))
        .map(|path_str| parse_virtual_path(path_str).0)
        .collect();

    for path_str in paths {
        let (source_path, sidecar_path) = parse_virtual_path(&path_str);
        deletions.insert(path_str.clone());

        if path_str.contains("?vc=") {
            insert_virtual_copy_files(&mut files_to_trash, sidecar_path);
        } else if source_path.exists() {
            match crate::library::file_ops::find_files_owned_by_photo(&source_path) {
                Ok(associated_files) => {
                    for file in associated_files {
                        if crate::metadata::xmp::is_xmp_sidecar_path(&file)
                            && transfer::has_remaining_sidecar_owner(&file, &deleted_images)
                        {
                            continue;
                        }
                        files_to_trash.insert(file);
                    }
                }
                Err(e) => {
                    log::warn!(
                        "Could not find associated files for {}: {}",
                        source_path.display(),
                        e
                    );
                }
            }
        }
    }

    Ok((files_to_trash.into_iter().collect(), deletions))
}

fn deletion_stem_for(filename: &str) -> Option<&str> {
    let image_filename = if let Some((image_name, _)) = parse_sidecar_name(filename) {
        image_name
    } else if let Some(image_name) = history_image_name(filename) {
        image_name
    } else if filename.ends_with(".rrexif") {
        filename.trim_end_matches(".rrexif")
    } else if crate::metadata::xmp::is_xmp_sidecar_path(Path::new(filename)) {
        let without_xmp = Path::new(filename).file_stem().and_then(|s| s.to_str())?;
        return if crate::decode::formats::is_supported_image_file(without_xmp)
            || crate::decode::formats::is_video_file(without_xmp)
        {
            Path::new(without_xmp).file_stem().and_then(|s| s.to_str())
        } else {
            Some(without_xmp)
        };
    } else if crate::decode::formats::is_supported_image_file(filename)
        || crate::decode::formats::is_video_file(filename)
    {
        filename
    } else {
        return None;
    };
    Path::new(image_filename)
        .file_stem()
        .and_then(|s| s.to_str())
}

pub(crate) fn plan_associated_deletions(paths: &[String]) -> Result<DeletionPlan, String> {
    ensure_card_writable_for_paths(paths)?;

    // Stems are matched per folder: deleting /a/IMG_1 and /b/IMG_2 must not
    // also trash /a/IMG_2 or /b/IMG_1.
    let mut stems_by_dir: HashMap<PathBuf, HashSet<String>> = HashMap::new();
    let mut videos_by_dir: HashMap<PathBuf, Vec<PathBuf>> = HashMap::new();
    let mut deletions = HashSet::new();
    let mut files_to_trash = HashSet::new();

    for path_str in paths {
        deletions.insert(path_str.clone());
        let (source_path, sidecar_path) = parse_virtual_path(path_str);
        if path_str.contains("?vc=") {
            // A selected virtual copy never reaches the physical photo or its
            // other versions; only a selected original deletes the family.
            insert_virtual_copy_files(&mut files_to_trash, sidecar_path);
            continue;
        }
        if is_video_project_file(&source_path) {
            if source_path.is_file() {
                files_to_trash.insert(source_path);
            }
            continue;
        }
        if let (Some(stem), Some(parent)) = (
            source_path.file_stem().and_then(|s| s.to_str()),
            source_path.parent(),
        ) {
            stems_by_dir
                .entry(parent.to_path_buf())
                .or_default()
                .insert(stem.to_string());
            if crate::decode::formats::is_video_file(&source_path) {
                videos_by_dir
                    .entry(parent.to_path_buf())
                    .or_default()
                    .push(source_path);
            }
        }
    }

    if stems_by_dir.is_empty() {
        return Ok((files_to_trash.into_iter().collect(), deletions));
    }

    for (parent_dir, stems_to_delete) in stems_by_dir {
        if let Ok(entries) = fs::read_dir(&parent_dir) {
            for entry in entries.filter_map(Result::ok) {
                let entry_path = entry.path();
                if !entry_path.is_file() {
                    continue;
                }

                let entry_filename = entry.file_name();
                let entry_filename_str = entry_filename.to_string_lossy();
                let is_video_companion = videos_by_dir.get(&parent_dir).is_some_and(|videos| {
                    videos.iter().any(|video| {
                        crate::library::file_ops::is_video_companion_of(video, &entry_filename_str)
                    })
                });

                if is_video_companion
                    || deletion_stem_for(&entry_filename_str)
                        .is_some_and(|stem| stems_to_delete.contains(stem))
                {
                    files_to_trash.insert(entry_path);
                }
            }
        }
    }

    for path in &files_to_trash {
        if crate::decode::formats::is_supported_image_file(path)
            || crate::decode::formats::is_video_file(path)
        {
            deletions.insert(path.to_string_lossy().into_owned());
        }
    }

    Ok((files_to_trash.into_iter().collect(), deletions))
}

pub(crate) fn ensure_import_writable(
    source_paths: &[String],
    destination_folder: &str,
    delete_after_import: bool,
) -> Result<(), String> {
    ensure_card_writable(Path::new(destination_folder))?;
    if delete_after_import {
        ensure_card_writable_for_paths(source_paths)?;
    }
    Ok(())
}

/// Renders the import "date folder format" (`YYYY`, `MM`, `DD`, plus chrono
/// specifiers) into a relative path below the destination. A format chrono
/// rejects (a stray `%`) or one that would leave the destination (`..`, an
/// absolute path) is an error for that file instead of a panic or an escape.
pub(crate) fn date_subfolder<Tz: chrono::TimeZone>(
    format: &str,
    date: &DateTime<Tz>,
) -> Result<PathBuf, String>
where
    Tz::Offset: std::fmt::Display,
{
    use chrono::format::{Item, StrftimeItems};
    use std::fmt::Write;
    use std::path::Component;

    let pattern = format
        .replace("YYYY", "%Y")
        .replace("MM", "%m")
        .replace("DD", "%d");
    let items: Vec<Item> = StrftimeItems::new(&pattern).collect();
    if items.iter().any(|item| matches!(item, Item::Error)) {
        return Err(format!("Invalid date folder format: {format:?}"));
    }
    let mut text = String::new();
    write!(text, "{}", date.format_with_items(items.into_iter()))
        .map_err(|_| format!("Invalid date folder format: {format:?}"))?;
    let subfolder = PathBuf::from(&text);
    if subfolder
        .components()
        .any(|component| !matches!(component, Component::Normal(_)))
    {
        return Err(format!(
            "Date folder format must stay inside the destination: {format:?}"
        ));
    }
    // Same component cleanup as export folders, so names stay valid on Windows and SMB shares.
    Ok(crate::library::file_naming::portable_relative_dir(&text))
}

/// Imports one source into the destination folder: resolves the date-based
/// subfolder, applies the filename template, transfers the bytes and trashes
/// the source when asked. Per-source failures are returned, never thrown, so
/// one bad file cannot abort the batch.
pub fn import_source(
    source_path_str: &str,
    index: usize,
    total_files: usize,
    destination_folder: &str,
    settings: &ImportSettings,
) -> Result<transfer::TransferOutcome, String> {
    #[cfg(target_os = "android")]
    if is_android_content_uri(source_path_str) {
        let resolved_name = resolve_android_content_uri_name(source_path_str)?;
        let source_bytes = read_android_content_uri(source_path_str)?;
        let source_name_path = Path::new(&resolved_name);
        let file_date =
            exif_processing::get_creation_date_from_bytes(&resolved_name, &source_bytes);

        let mut final_dest_folder = PathBuf::from(destination_folder);
        if settings.organize_by_date {
            final_dest_folder.push(date_subfolder(&settings.date_folder_format, &file_date)?);
        }

        fs::create_dir_all(&final_dest_folder)
            .map_err(|e| format!("Failed to create destination folder: {}", e))?;

        let new_stem = resolve_import_stem(
            &settings.filename_template,
            source_name_path,
            index + 1,
            total_files,
            &file_date,
        )?;
        let extension = source_name_path
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or("");
        let new_filename = if extension.is_empty() {
            new_stem
        } else {
            format!("{new_stem}.{extension}")
        };
        let dest_file_path = final_dest_folder.join(new_filename);

        let outcome = transfer::transfer_bytes(&source_bytes, &dest_file_path)?;

        if settings.delete_after_import {
            log::info!(
                "Skipping delete_after_import for Android content URI source: {}",
                source_path_str
            );
        }

        return Ok(outcome);
    }

    let (source_path, wanted, capture) = resolve_import_destination(
        source_path_str,
        index,
        total_files,
        destination_folder,
        settings,
    )?;
    import_to(
        &source_path,
        &wanted,
        capture,
        settings,
        &mut ImportStep {
            index: None,
            copy: &mut transfer::copy_bytes,
            trash: &mut trash_original,
            in_library: false,
        },
    )
}

/// Where one source would go before collision planning: the date folder and templated name, plus
/// the capture time when the photo has one.
pub(crate) fn resolve_import_destination(
    source_path_str: &str,
    index: usize,
    total_files: usize,
    destination_folder: &str,
    settings: &ImportSettings,
) -> Result<(PathBuf, PathBuf, Option<DateTime<FixedOffset>>), String> {
    let (source_path, _source_sidecar) = parse_virtual_path(source_path_str);
    if !source_path.exists() {
        return Err(format!("Source file not found: {}", source_path_str));
    }

    let capture = if crate::decode::formats::is_video_file(&source_path) {
        crate::library::rapidroom_card_clips::clip_capture_time(&source_path)
    } else {
        exif_processing::try_get_exif_capture(&source_path)
    };
    let file_date =
        capture.unwrap_or_else(|| exif_processing::get_creation_date_from_path(&source_path));

    let mut final_dest_folder = PathBuf::from(destination_folder);
    if settings.organize_by_date {
        final_dest_folder.push(date_subfolder(&settings.date_folder_format, &file_date)?);
    }

    let new_stem = resolve_import_stem(
        &settings.filename_template,
        &source_path,
        index + 1,
        total_files,
        &file_date,
    )?;
    let extension = source_path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("");
    let new_filename = if extension.is_empty() {
        new_stem
    } else {
        format!("{new_stem}.{extension}")
    };
    let dest_file_path = final_dest_folder.join(new_filename);
    Ok((source_path, dest_file_path, capture))
}

/// Copies one planned source (verified, never overwriting), records it in the import index, sets
/// the copy's modification time to the capture time, and trashes the source when asked.
pub(crate) fn import_to(
    source_path: &Path,
    dest_file_path: &Path,
    capture: Option<DateTime<FixedOffset>>,
    settings: &ImportSettings,
    step: &mut ImportStep,
) -> Result<transfer::TransferOutcome, String> {
    let _action = rapidroom_file_actions::begin_photo(source_path, dest_file_path)?;
    if let Some(folder) = dest_file_path.parent() {
        fs::create_dir_all(folder)
            .map_err(|e| format!("Failed to create destination folder: {}", e))?;
    }

    let outcome = transfer::transfer_with(source_path, dest_file_path, false, &mut *step.copy)?;
    step.in_library = true;
    if let transfer::TransferOutcome::Copied { files, .. } = &outcome
        && let Some(image) = files.last()
    {
        stamp_and_record(image, source_path, capture, step.index);
    }
    if settings.delete_after_import
        && let transfer::TransferOutcome::Copied { files, .. } = &outcome
    {
        transfer::remove_import_sources(files, &mut *step.trash)?;
    }

    Ok(outcome)
}

/// Gives a verified copy the capture time of its photo and adds it to the index of copies.
/// `same_bytes` is the card file or another verified copy of it, whichever is quick to read.
pub(crate) fn stamp_and_record(
    image: &transfer::CopiedFile,
    same_bytes: &Path,
    capture: Option<DateTime<FixedOffset>>,
    index: Option<&crate::library::import_index::ImportIndex>,
) {
    if let Some(capture) = capture {
        let stamped = fs::File::options()
            .write(true)
            .open(image.destination())
            .and_then(|file| file.set_times(fs::FileTimes::new().set_modified(capture.into())));
        if let Err(error) = stamped {
            log::warn!(
                "Could not set the capture time on {}: {error}",
                image.destination().display()
            );
        }
    }
    if let (Some(index), Some(full)) = (index, image.hash()) {
        let recorded = fs::metadata(same_bytes)
            .map_err(|e| e.to_string())
            .and_then(|meta| {
                let head = crate::library::import_index::head_hash(same_bytes)
                    .map_err(|e| e.to_string())?;
                let name = image
                    .source()
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy();
                index.record(meta.len(), &head, &full, &name, image.destination())
            });
        if let Err(error) = recorded {
            log::warn!(
                "Could not add {} to the import index: {error}",
                image.source().display()
            );
        }
    }
}

fn resolve_import_stem(
    template: &str,
    source_path: &Path,
    sequence: usize,
    total: usize,
    file_date: &DateTime<FixedOffset>,
) -> Result<String, String> {
    let rendered =
        generate_filename_from_template(template, source_path, sequence, total, file_date);
    if crate::library::file_naming::validate_stem(&rendered).is_ok() && !rendered.starts_with('.') {
        return Ok(rendered);
    }

    let fallback = source_path
        .file_stem()
        .and_then(|s| s.to_str())
        .map(|s| crate::library::file_naming::portable_stem(s, '_'))
        .unwrap_or_default();
    if !fallback.is_empty() {
        return Ok(fallback);
    }

    Err(format!(
        "Could not determine a valid filename for {}",
        source_path.display()
    ))
}

pub fn generate_filename_from_template(
    template: &str,
    original_path: &std::path::Path,
    sequence: usize,
    total: usize,
    file_date: &DateTime<FixedOffset>,
) -> String {
    let sidecar_path = crate::metadata::sidecar::get_primary_sidecar_path(original_path);
    generate_filename_for_sidecar(
        template,
        original_path,
        &sidecar_path,
        sequence,
        total,
        file_date,
    )
}

/// Like `generate_filename_from_template`, for the virtual copy whose `.rrdata` is `sidecar_path`.
pub fn generate_filename_for_sidecar(
    template: &str,
    original_path: &std::path::Path,
    sidecar_path: &std::path::Path,
    sequence: usize,
    total: usize,
    file_date: &DateTime<FixedOffset>,
) -> String {
    let facts = crate::library::file_naming::PhotoFacts::of_sidecar(original_path, sidecar_path);
    crate::library::file_naming::render_lenient(
        template,
        &crate::library::file_naming::NamingContext {
            source_path: original_path,
            sequence,
            total,
            date: *file_date,
            group: None,
            group_count: 0,
            member_count: 0,
            facts: &facts,
        },
    )
}

pub fn preview_rename_files(
    paths: Vec<String>,
    name_template: String,
    options: Option<RenameOptions>,
) -> Result<RenamePreview, String> {
    Ok(plan_rename(&paths, &name_template, &options.unwrap_or_default())?.preview)
}

pub fn rename_files(
    paths: Vec<String>,
    name_template: String,
    options: Option<RenameOptions>,
    app_handle: AppHandle,
) -> Result<RenameOutcome, String> {
    let _rename = rapidroom_rename_lock::lock(&app_handle)?;
    let _action = rapidroom_file_actions::begin_rename(&paths)?;
    let intent_path = rename_intent_path(&app_handle)?;
    recover_renames_in(&app_handle, &intent_path, &paths)?;
    let outcome = rename_files_on_disk_with_intent(
        &paths,
        &name_template,
        &options.unwrap_or_default(),
        Some(&intent_path),
    )?;
    finish_rename(&app_handle, &intent_path, &outcome);
    Ok(outcome)
}

pub fn get_last_rename(app_handle: AppHandle) -> Option<UndoInfo> {
    undo_info(&rename_journal_path(&app_handle).ok()?)
}

#[cfg(test)]
mod undo_rename_tests {
    use super::*;

    #[test]
    fn an_undo_waits_for_the_files_under_their_current_names() {
        let dir = tempfile::tempdir().unwrap();
        let journal = dir.path().join("last_rename.json");
        assert!(renamed_files(&journal).is_empty());
        let content = serde_json::json!({
            "renamedAt": "1",
            "outcome": { "images": [], "files": [{ "from": "/p/old.rrvideo", "to": "/p/new.rrvideo" }] },
        });
        fs::write(&journal, content.to_string()).unwrap();
        assert_eq!(renamed_files(&journal), ["/p/new.rrvideo"]);
    }
}

/// The files an undo moves back, where they are now.
fn renamed_files(journal_path: &Path) -> Vec<String> {
    load_journal(journal_path)
        .map(|journal| journal.outcome.files.into_iter().map(|f| f.to).collect())
        .unwrap_or_default()
}

pub fn undo_last_rename(app_handle: AppHandle) -> Result<RenameOutcome, String> {
    let _rename = rapidroom_rename_lock::lock(&app_handle)?;
    // A pending project save would write the project back under the name it is moved away from.
    let files = renamed_files(&rename_journal_path(&app_handle)?);
    let _action = rapidroom_file_actions::begin_rename(&files)?;
    let intent_path = rename_intent_path(&app_handle)?;
    recover_renames_in(&app_handle, &intent_path, &files)?;
    let outcome =
        undo_from_journal_with_intent(&rename_journal_path(&app_handle)?, Some(&intent_path))?;
    finish_rename(&app_handle, &intent_path, &outcome);
    Ok(outcome)
}

/// At the start of the app: first the last rename, whose photos the library is about to list. What
/// earlier ones left can be on a share that doesn't answer, so that waits for no one.
pub fn recover_interrupted_rename(app_handle: &AppHandle) {
    let Some(_rename) = rapidroom_rename_lock::lock_at_start(app_handle) else {
        log::info!("Another RapidRoom is renaming photos, so nothing is recovered");
        return;
    };
    let Ok(intent_path) = rename_intent_path(app_handle) else {
        return;
    };
    match recover_renames(app_handle, &intent_path, |_| false) {
        Ok(restored) if restored > 0 => {
            log::warn!("Recovered {restored} file(s) from an interrupted batch rename");
        }
        Ok(_) => {}
        Err(e) => log::error!("Failed to recover interrupted batch rename: {e}"),
    }
    if unfinished::waiting_folders(&intent_path).is_empty() {
        return;
    }
    let app_handle = app_handle.clone();
    std::thread::spawn(move || {
        for folders in unfinished::waiting_folders(&intent_path) {
            let answers =
                |folder: &PathBuf| crate::library::path_probe::answers(folder, |f| f.is_dir());
            if !folders.iter().all(answers) {
                continue;
            }
            let work = || {
                let _rename = rapidroom_rename_lock::lock(&app_handle)?;
                let _action = rapidroom_file_actions::begin_in(&folders)?;
                recover_renames(&app_handle, &intent_path, |waiting| *waiting == folders)
            };
            if let Err(error) = work() {
                log::error!("An interrupted rename still waits: {error}");
            }
        }
    });
}

fn rename_journal_path(app_handle: &AppHandle) -> Result<PathBuf, String> {
    Ok(app_handle
        .path()
        .app_data_dir()
        .map_err(|e| e.to_string())?
        .join("last_rename.json"))
}

fn rename_intent_path(app_handle: &AppHandle) -> Result<PathBuf, String> {
    Ok(app_handle
        .path()
        .app_data_dir()
        .map_err(|e| e.to_string())?
        .join("rename_intent.json"))
}

fn note_rename_paths_moved(outcome: &RenameOutcome) {
    let moves: Vec<(PathBuf, PathBuf)> = outcome
        .files
        .iter()
        .map(|change| (PathBuf::from(&change.from), PathBuf::from(&change.to)))
        .collect();
    crate::catalog::index::note_paths_moved(&moves);
}

/// The files have their new names now, so nothing in here makes the rename fail: the window would
/// keep the old names, which can be those of other photos.
fn finish_rename(app_handle: &AppHandle, intent_path: &Path, outcome: &RenameOutcome) {
    note_rename_paths_moved(outcome);
    crate::library::rapidroom_batch_undo::follow_rename(&outcome.image_map());
    let folders = folders_of_files(outcome.files.iter().map(|file| &file.to));
    let is_first = unfinished::waiting_folders(intent_path)
        .iter()
        .all(|waiting| waiting.is_disjoint(&folders));
    if is_first {
        let follow = |record: &_| update_rename_references(app_handle, record, true).map(|_| ());
        match crate::library::two_phase_rename::recover_and_finalize(intent_path, follow) {
            Ok(_) => return,
            Err(error) => log::error!("Albums could not follow a rename: {error}"),
        }
    }
    if let Err(error) = recover_renames(app_handle, intent_path, |waiting| {
        !waiting.is_disjoint(&folders)
    }) {
        log::error!("Albums could not follow a rename: {error}");
    }
}

fn folders_of_files<P: AsRef<Path>>(files: impl Iterator<Item = P>) -> HashSet<PathBuf> {
    files
        .filter_map(|file| Some(file.as_ref().parent()?.to_path_buf()))
        .collect()
}

/// Before a rename of `files`: what an earlier one left in their folders.
fn recover_renames_in(
    app_handle: &AppHandle,
    intent_path: &Path,
    files: &[impl AsRef<Path>],
) -> Result<(), String> {
    let folders = folders_of_files(files.iter());
    let is_near = |waiting: &HashSet<PathBuf>| !waiting.is_disjoint(&folders);
    recover_renames(app_handle, intent_path, is_near).map(|_| ())
}

struct RenameReferences<'a> {
    app_handle: &'a AppHandle,
    /// Before the first of these renames changes them.
    albums_changed: Option<std::time::SystemTime>,
}

impl unfinished::References for RenameReferences<'_> {
    fn moved(&mut self, outcome: &RenameOutcome) {
        note_rename_paths_moved(outcome);
        crate::library::rapidroom_batch_undo::follow_rename(&outcome.image_map());
    }

    fn follow(
        &mut self,
        record: &RenameFinalization,
        since: std::time::SystemTime,
    ) -> Result<bool, String> {
        let is_current = self.albums_changed.is_none_or(|changed| changed <= since);
        update_rename_references(self.app_handle, record, is_current)
    }
}

static RENAME_NOTICES: Mutex<Vec<unfinished::Notice>> = Mutex::new(Vec::new());

/// What the window has not shown yet. It asks when it is ready, and after each `rename-unfinished`.
#[tauri::command]
pub fn take_rename_notices() -> Vec<unfinished::Notice> {
    let mut notices = RENAME_NOTICES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    std::mem::take(&mut *notices)
}

fn recover_renames(
    app_handle: &AppHandle,
    intent_path: &Path,
    is_wanted: impl Fn(&HashSet<PathBuf>) -> bool,
) -> Result<usize, String> {
    let mut references = RenameReferences {
        app_handle,
        albums_changed: crate::library::albums::albums_changed_at(app_handle),
    };
    let recovered = unfinished::recover(intent_path, is_wanted, &mut references);
    let (result, notices) = match recovered {
        Ok(recovered) => (Ok(recovered.restored), recovered.notices),
        Err(error) => (Err(error), unfinished::blocked(intent_path)),
    };
    if !notices.is_empty() {
        RENAME_NOTICES
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .extend(notices);
        let _ = app_handle.emit("rename-unfinished", ());
    }
    result
}

/// False when albums keep some old names, see `follow_late_rename_locked`.
fn update_rename_references(
    app_handle: &AppHandle,
    record: &RenameFinalization,
    is_current: bool,
) -> Result<bool, String> {
    // These are derived caches. Invalidate rather than replay a path move,
    // which could swap a cached entry back after a crash.
    for change in &record.outcome.files {
        crate::metadata::exif_cache::invalidate_cached_exif(Path::new(&change.from));
        crate::metadata::exif_cache::invalidate_cached_exif(Path::new(&change.to));
    }
    crate::metadata::exif_cache::flush_all_dirty_caches();
    if let Ok(dir) = crate::library::thumbnails::resolve_thumbnail_cache_dir(app_handle) {
        let settings = crate::app::settings::load_settings(app_handle.clone()).unwrap_or_default();
        crate::library::thumbnails::invalidate_renamed_thumbnails(
            &dir,
            &record.outcome.images,
            &settings,
        );
    }
    let is_followed = finalize_rename_albums(app_handle, record, is_current)?;
    finalize_undo_record(&rename_journal_path(app_handle)?, record)?;
    Ok(is_followed)
}

/// The single entry point for renaming images on disk: plans the rename (pairs,
/// sidecars, tokens, collisions) and carries it out in two phases.
#[cfg(test)]
pub(crate) fn rename_files_on_disk(
    paths: &[String],
    name_template: &str,
    options: &RenameOptions,
) -> Result<RenameOutcome, String> {
    rename_files_on_disk_with_intent(paths, name_template, options, None)
}

fn rename_files_on_disk_with_intent(
    paths: &[String],
    name_template: &str,
    options: &RenameOptions,
    intent_path: Option<&Path>,
) -> Result<RenameOutcome, String> {
    ensure_card_writable_for_paths(paths)?;
    if paths.is_empty() {
        return Ok(RenameOutcome::default());
    }
    apply_plan_with_intent(&plan_rename(paths, name_template, options)?, intent_path)
}
#[cfg(test)]
pub(crate) mod card_mode_test_support {
    use std::collections::BTreeMap;
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::{Mutex, MutexGuard};

    use super::set_card_browse_root;

    static CARD_MODE_LOCK: Mutex<()> = Mutex::new(());

    /// Holds the global Card mode root for one test and clears it on drop.
    pub struct CardMode {
        _lock: MutexGuard<'static, ()>,
    }

    impl CardMode {
        pub fn on(root: &Path) -> Self {
            let lock = CARD_MODE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            set_card_browse_root(Some(root.to_string_lossy().into_owned())).unwrap();
            CardMode { _lock: lock }
        }

        pub fn off() -> Self {
            let lock = CARD_MODE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            set_card_browse_root(None).unwrap();
            CardMode { _lock: lock }
        }
    }

    impl Drop for CardMode {
        fn drop(&mut self) {
            let _ = set_card_browse_root(None);
        }
    }

    /// A temp folder with a `card` (DCIM layout) and a `library` next to it.
    pub struct Folders {
        _dir: tempfile::TempDir,
        pub card: PathBuf,
        pub dcim: PathBuf,
        pub library: PathBuf,
    }

    impl Folders {
        pub fn rate_library_photo(&self, rating: u8) -> crate::metadata::sidecar::ImageMetadata {
            use crate::metadata::sidecar::{apply_user_rating, update_sidecar_file};
            update_sidecar_file(&self.library.join("IMG_0001.jpg.rrdata"), |m| {
                apply_user_rating(m, rating);
            })
            .unwrap()
        }
    }

    pub fn folders() -> Folders {
        let dir = tempfile::tempdir().unwrap();
        let card = dir.path().join("card");
        let dcim = card.join("DCIM").join("100CANON");
        let library = dir.path().join("library");
        fs::create_dir_all(&dcim).unwrap();
        fs::create_dir_all(&library).unwrap();
        for folder in [&dcim, &library] {
            fs::write(folder.join("IMG_0001.jpg"), b"jpeg bytes").unwrap();
            fs::write(
                folder.join("IMG_0001.jpg.rrdata"),
                r#"{"version":1,"rating":2,"adjustments":{},"tags":["ai:dog","user:keep","color:red"]}"#,
            )
            .unwrap();
            fs::write(
                folder.join("IMG_0001.xmp"),
                r#"<x:xmpmeta><rdf:RDF><rdf:Description xmp:Rating="2"></rdf:Description></rdf:RDF></x:xmpmeta>"#,
            )
            .unwrap();
        }
        Folders {
            _dir: dir,
            card,
            dcim,
            library,
        }
    }

    /// Every file and folder under `root` with its contents, to prove nothing changed.
    pub fn snapshot(root: &Path) -> BTreeMap<PathBuf, Option<Vec<u8>>> {
        walkdir::WalkDir::new(root)
            .into_iter()
            .filter_map(Result::ok)
            .map(|entry| {
                let contents = entry
                    .file_type()
                    .is_file()
                    .then(|| fs::read(entry.path()).unwrap());
                (entry.path().to_path_buf(), contents)
            })
            .collect()
    }

    pub fn path_str(path: &Path) -> String {
        path.to_string_lossy().into_owned()
    }
}

#[cfg(test)]
#[cfg(test)]
mod card_mode_tests {
    use super::card_mode_test_support::{CardMode, folders, path_str, snapshot};
    use super::*;
    use crate::library::folders::{create_folder, delete_folder_on_disk, rename_folder_on_disk};
    use crate::library::listing::update_exif_fields;
    use crate::library::presets::handle_export_presets_to_file;
    #[cfg(feature = "mcp")]
    use crate::library::sidecars::create_virtual_copy_from_draft;
    use crate::library::sidecars::{clear_all_sidecars_blocking, create_virtual_copy_on_disk};
    use crate::metadata::sidecar::ImageMetadata;
    use crate::metadata::xmp::{extract_xmp_rating, sync_metadata_to_xmp};
    #[cfg(feature = "mcp")]
    use serde_json::Value;

    fn assert_read_only<T: std::fmt::Debug>(result: Result<T, String>) {
        assert_eq!(result.unwrap_err(), CARD_READ_ONLY_ERROR);
    }

    #[test]
    fn guard_covers_the_card_and_nothing_else() {
        let f = folders();
        let _mode = CardMode::on(&f.card);

        assert!(is_card_read_only_path(&f.card));
        assert!(is_card_read_only_path(&f.dcim.join("IMG_0001.jpg")));
        assert!(is_card_read_only_path(&f.dcim.join("new.jpg.rrdata")));
        assert!(is_card_read_only_path(
            &f.library.join("..").join("card").join("x.jpg")
        ));
        assert!(!is_card_read_only_path(&f.library.join("IMG_0001.jpg")));
        let sibling = f.card.with_file_name("card2");
        fs::create_dir_all(&sibling).unwrap();
        assert!(!is_card_read_only_path(&sibling.join("x.jpg")));

        let virtual_copy = format!("{}?vc=abc123", path_str(&f.dcim.join("IMG_0001.jpg")));
        assert_read_only(ensure_card_writable_for_paths(&[virtual_copy]));
        assert!(
            ensure_card_writable_for_paths(&[path_str(&f.library.join("IMG_0001.jpg"))]).is_ok()
        );

        let parent = f.card.parent().unwrap();
        assert!(touches_card_tree(parent));
        assert!(!is_card_read_only_path(parent));
        assert!(!touches_card_tree(&f.library));
    }

    #[cfg(unix)]
    #[test]
    fn guard_follows_symlinks_into_the_card() {
        let f = folders();
        let link = f.library.join("card-link");
        std::os::unix::fs::symlink(&f.dcim, &link).unwrap();
        let _mode = CardMode::on(&f.card);
        let before = snapshot(&f.card);

        assert!(is_card_read_only_path(&link.join("IMG_0001.jpg.rrdata")));
        assert!(write_file_atomic(&link.join("IMG_0001.jpg.rrdata"), b"{}").is_err());
        assert!(write_file_atomic(&link.join("new.jpg.rrdata"), b"{}").is_err());
        assert_eq!(snapshot(&f.card), before);
    }

    #[test]
    fn clearing_card_mode_makes_the_card_writable_again() {
        let f = folders();
        {
            let _mode = CardMode::on(&f.card);
            assert!(is_card_read_only_path(&f.dcim));
        }
        let _mode = CardMode::off();
        assert!(!is_card_read_only_path(&f.dcim));
    }

    #[test]
    fn sidecar_writes_refuse_the_card() {
        let f = folders();
        let _mode = CardMode::on(&f.card);
        let before = snapshot(&f.card);

        let existing = write_file_atomic(&f.dcim.join("IMG_0001.jpg.rrdata"), b"{}");
        assert_eq!(
            existing.unwrap_err().kind(),
            std::io::ErrorKind::PermissionDenied
        );
        assert!(write_file_atomic(&f.dcim.join("IMG_0002.jpg.rrdata"), b"{}").is_err());
        assert_eq!(snapshot(&f.card), before);

        write_file_atomic(&f.library.join("IMG_0001.jpg.rrdata"), b"{}").unwrap();
        assert_eq!(
            fs::read_to_string(f.library.join("IMG_0001.jpg.rrdata")).unwrap(),
            "{}"
        );
    }

    fn rated(rating: u8) -> ImageMetadata {
        ImageMetadata {
            meta: crate::metadata::sidecar::Meta {
                rating,
                ..Default::default()
            },
            ..Default::default()
        }
    }

    #[test]
    fn xmp_write_back_refuses_the_card() {
        let f = folders();
        {
            let _mode = CardMode::on(&f.card);
            let before = snapshot(&f.card);
            sync_metadata_to_xmp(
                &f.dcim.join("IMG_0001.jpg"),
                &f.dcim.join("IMG_0001.jpg.rrdata"),
                &rated(5),
                true,
            );
            assert_eq!(snapshot(&f.card), before);
        }
        let _mode = CardMode::off();
        sync_metadata_to_xmp(
            &f.library.join("IMG_0001.jpg"),
            &f.library.join("IMG_0001.jpg.rrdata"),
            &f.rate_library_photo(5),
            true,
        );
        let xmp = fs::read_to_string(f.library.join("IMG_0001.xmp")).unwrap();
        assert!(xmp.contains("xmp:Rating=\"5\""));
    }

    #[test]
    fn creating_a_missing_xmp_refuses_the_card() {
        let f = folders();
        fs::remove_file(f.dcim.join("IMG_0001.xmp")).unwrap();
        fs::remove_file(f.library.join("IMG_0001.xmp")).unwrap();
        {
            let _mode = CardMode::on(&f.card);
            let before = snapshot(&f.card);
            sync_metadata_to_xmp(
                &f.dcim.join("IMG_0001.jpg"),
                &f.dcim.join("IMG_0001.jpg.rrdata"),
                &rated(4),
                true,
            );
            assert_eq!(snapshot(&f.card), before);
        }
        let _mode = CardMode::off();
        sync_metadata_to_xmp(
            &f.library.join("IMG_0001.jpg"),
            &f.library.join("IMG_0001.jpg.rrdata"),
            &f.rate_library_photo(4),
            true,
        );
        assert_eq!(
            extract_xmp_rating(&fs::read_to_string(f.library.join("IMG_0001.xmp")).unwrap()),
            Some(4)
        );
    }

    #[test]
    fn exif_refresh_refuses_the_card() {
        let f = folders();
        let updates = HashMap::from([("Artist".to_string(), "Tomas".to_string())]);
        {
            let _mode = CardMode::on(&f.card);
            let before = snapshot(&f.card);
            let result = tauri::async_runtime::block_on(update_exif_fields(
                vec![path_str(&f.dcim.join("IMG_0001.jpg"))],
                updates.clone(),
            ));
            assert_read_only(result);
            assert_eq!(snapshot(&f.card), before);
        }
        let _mode = CardMode::off();
        tauri::async_runtime::block_on(update_exif_fields(
            vec![path_str(&f.library.join("IMG_0001.jpg"))],
            updates,
        ))
        .unwrap();
        let sidecar = fs::read_to_string(f.library.join("IMG_0001.jpg.rrdata")).unwrap();
        assert!(sidecar.contains("\"Artist\": \"Tomas\""));
    }

    #[test]
    fn create_folder_refuses_the_card() {
        let f = folders();
        {
            let _mode = CardMode::on(&f.card);
            let before = snapshot(&f.card);
            assert_read_only(create_folder(path_str(&f.dcim.join("Picks"))));
            assert_eq!(snapshot(&f.card), before);
        }
        let _mode = CardMode::off();
        create_folder(path_str(&f.library.join("Picks"))).unwrap();
        assert!(f.library.join("Picks").is_dir());
    }

    #[test]
    fn rename_folder_refuses_the_card_and_its_parents() {
        let f = folders();
        {
            let _mode = CardMode::on(&f.card);
            let before = snapshot(&f.card);
            assert_read_only(rename_folder_on_disk(&path_str(&f.dcim), "renamed"));
            let parent = f.card.parent().unwrap();
            assert_read_only(rename_folder_on_disk(&path_str(parent), "renamed"));
            assert_eq!(snapshot(&f.card), before);
        }
        let _mode = CardMode::off();
        let renamed = rename_folder_on_disk(&path_str(&f.library), "renamed").unwrap();
        assert!(Path::new(&renamed).join("IMG_0001.jpg").is_file());
    }

    #[test]
    fn delete_folder_refuses_the_card_and_its_parents() {
        let f = folders();
        let _mode = CardMode::on(&f.card);
        let before = snapshot(&f.card);
        assert_read_only(delete_folder_on_disk(&path_str(&f.dcim)));
        assert_read_only(delete_folder_on_disk(&path_str(&f.card)));
        assert_read_only(delete_folder_on_disk(&path_str(f.card.parent().unwrap())));
        assert_eq!(snapshot(&f.card), before);
    }

    #[test]
    fn copy_into_the_card_is_refused_and_copy_out_works() {
        let f = folders();
        let _mode = CardMode::on(&f.card);
        let before = snapshot(&f.card);

        assert_read_only(copy_files_blocking(
            vec![path_str(&f.library.join("IMG_0001.jpg"))],
            path_str(&f.dcim),
        ));
        assert_eq!(snapshot(&f.card), before);

        let out = f.library.join("from-card");
        fs::create_dir(&out).unwrap();
        copy_files_blocking(vec![path_str(&f.dcim.join("IMG_0001.jpg"))], path_str(&out)).unwrap();
        assert!(out.join("IMG_0001.jpg").is_file());
        assert!(out.join("IMG_0001.jpg.rrdata").is_file());
        assert_eq!(snapshot(&f.card), before);
    }

    #[test]
    fn move_refuses_the_card_both_ways() {
        let f = folders();
        let elsewhere = f.library.join("elsewhere");
        fs::create_dir(&elsewhere).unwrap();
        {
            let _mode = CardMode::on(&f.card);
            let before = snapshot(&f.card);
            assert_read_only(move_files_on_disk(
                &[path_str(&f.dcim.join("IMG_0001.jpg"))],
                &path_str(&elsewhere),
            ));
            assert_read_only(move_files_on_disk(
                &[path_str(&f.library.join("IMG_0001.jpg"))],
                &path_str(&f.dcim),
            ));
            assert_eq!(snapshot(&f.card), before);
        }
        let _mode = CardMode::off();
        let renames = move_files_on_disk(
            &[path_str(&f.library.join("IMG_0001.jpg"))],
            &path_str(&elsewhere),
        )
        .unwrap();
        assert_eq!(renames.len(), 1);
        assert!(elsewhere.join("IMG_0001.jpg").is_file());
        assert!(elsewhere.join("IMG_0001.jpg.rrdata").is_file());
    }

    #[test]
    fn moving_keeps_virtual_copies_with_their_image_only() {
        let dir = tempfile::tempdir().unwrap();
        let (src, dest) = (dir.path().join("src"), dir.path().join("dest"));
        fs::create_dir_all(&src).unwrap();
        fs::create_dir_all(&dest).unwrap();
        let lightroom = "IMG.CR2.0f8fad5b-d9cb-469f-a165-70867728950e.rrdata";
        for name in [
            "IMG.CR2",
            "IMG.CR2.rrdata",
            "IMG.CR2.a1b2c3.rrdata",
            lightroom,
            "IMG.CR2.jpg",
            "IMG.CR2.jpg.rrdata",
        ] {
            fs::write(src.join(name), name).unwrap();
        }
        move_files_on_disk(&[path_str(&src.join("IMG.CR2"))], &path_str(&dest)).unwrap();
        let names = |dir: &Path| {
            let mut names: Vec<String> = fs::read_dir(dir)
                .unwrap()
                .map(|e| e.unwrap().file_name().into_string().unwrap())
                .collect();
            names.sort();
            names
        };
        assert_eq!(
            names(&dest),
            [
                "IMG.CR2",
                lightroom,
                "IMG.CR2.a1b2c3.rrdata",
                "IMG.CR2.rrdata"
            ]
        );
        assert_eq!(names(&src), ["IMG.CR2.jpg", "IMG.CR2.jpg.rrdata"]);
    }

    #[test]
    fn duplicate_and_virtual_copy_refuse_the_card() {
        let f = folders();
        {
            let _mode = CardMode::on(&f.card);
            let before = snapshot(&f.card);
            let photo = path_str(&f.dcim.join("IMG_0001.jpg"));
            assert_read_only(duplicate_file_on_disk(&photo));
            assert_read_only(create_virtual_copy_on_disk(&photo));
            assert_eq!(snapshot(&f.card), before);
        }
        let _mode = CardMode::off();
        let photo = path_str(&f.library.join("IMG_0001.jpg"));
        assert!(Path::new(&duplicate_file_on_disk(&photo).unwrap()).is_file());
        let copy = create_virtual_copy_on_disk(&photo).unwrap();
        assert!(parse_virtual_path(&copy).1.is_file());
    }

    #[cfg(feature = "mcp")]
    #[test]
    fn assistant_copy_snapshots_unsaved_draft_and_preserves_source_and_other_metadata() {
        let f = folders();
        {
            let _mode = CardMode::on(&f.card);
            let before = snapshot(&f.card);
            assert_read_only(create_virtual_copy_from_draft(
                &path_str(&f.dcim.join("IMG_0001.jpg")),
                serde_json::json!({"exposure":1.25}),
            ));
            assert_eq!(snapshot(&f.card), before);
        }
        let _mode = CardMode::off();
        let photo = path_str(&f.library.join("IMG_0001.jpg"));
        let (_, source_sidecar) = parse_virtual_path(&photo);
        let raw_before = fs::read(&photo).unwrap();
        let metadata = serde_json::json!({"version":1,"rating":4,"tags":["keep"],"adjustments":{"exposure":0.2},"futureField":{"retained":true}});
        fs::write(
            &source_sidecar,
            serde_json::to_vec_pretty(&metadata).unwrap(),
        )
        .unwrap();
        let source_before = fs::read(&source_sidecar).unwrap();
        let draft = serde_json::json!({"exposure":1.25,"masks":[]});
        let copy = create_virtual_copy_from_draft(&photo, draft.clone()).unwrap();
        let copied: Value =
            serde_json::from_slice(&fs::read(parse_virtual_path(&copy).1).unwrap()).unwrap();
        assert_eq!(copied["adjustments"], draft);
        assert_eq!(copied["rating"], 4);
        assert_eq!(copied["futureField"]["retained"], true);
        assert_eq!(fs::read(&source_sidecar).unwrap(), source_before);
        assert_eq!(fs::read(&photo).unwrap(), raw_before);
        assert_ne!(create_virtual_copy_from_draft(&photo, draft).unwrap(), copy);
        fs::write(&source_sidecar, b"malformed").unwrap();
        let before = snapshot(&f.library);
        assert!(create_virtual_copy_from_draft(&photo, serde_json::json!({})).is_err());
        assert_eq!(snapshot(&f.library), before);
    }

    #[test]
    fn rename_files_refuses_the_card() {
        let f = folders();
        {
            let _mode = CardMode::on(&f.card);
            let before = snapshot(&f.card);
            assert_read_only(rename_files_on_disk(
                &[path_str(&f.dcim.join("IMG_0001.jpg"))],
                "trip_{sequence}",
                &RenameOptions::default(),
            ));
            assert_eq!(snapshot(&f.card), before);
        }
        let _mode = CardMode::off();
        let outcome = rename_files_on_disk(
            &[path_str(&f.library.join("IMG_0001.jpg"))],
            "trip",
            &RenameOptions::default(),
        )
        .unwrap();
        assert_eq!(outcome.images[0].to, path_str(&f.library.join("trip.jpg")));
        assert!(f.library.join("trip.jpg.rrdata").is_file());
    }

    #[test]
    fn deleting_files_refuses_the_card() {
        let f = folders();
        {
            let _mode = CardMode::on(&f.card);
            let photo = path_str(&f.dcim.join("IMG_0001.jpg"));
            assert_read_only(plan_file_deletions(vec![photo.clone()]));
            assert_read_only(plan_associated_deletions(&[photo]));
        }
        let _mode = CardMode::off();
        let photo = path_str(&f.library.join("IMG_0001.jpg"));
        let (files, _) = plan_file_deletions(vec![photo.clone()]).unwrap();
        assert!(files.contains(&f.library.join("IMG_0001.jpg.rrdata")));
        let (files, _) = plan_associated_deletions(&[photo]).unwrap();
        assert!(files.contains(&f.library.join("IMG_0001.jpg")));
    }

    #[test]
    fn deleting_from_two_folders_matches_stems_per_folder() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (dir.path().join("a"), dir.path().join("b"));
        for folder in [&a, &b] {
            fs::create_dir_all(folder).unwrap();
            for name in [
                "IMG_1.jpg",
                "IMG_2.jpg",
                "IMG_1.jpg.rrdata",
                "IMG_2.jpg.rrdata",
            ] {
                fs::write(folder.join(name), "x").unwrap();
            }
        }
        let (files, _) = plan_associated_deletions(&[
            path_str(&a.join("IMG_1.jpg")),
            path_str(&b.join("IMG_2.jpg")),
        ])
        .unwrap();
        let mut files: Vec<_> = files.into_iter().collect();
        files.sort();
        assert_eq!(
            files,
            vec![
                a.join("IMG_1.jpg"),
                a.join("IMG_1.jpg.rrdata"),
                b.join("IMG_2.jpg"),
                b.join("IMG_2.jpg.rrdata"),
            ]
        );
    }

    #[test]
    fn clearing_sidecars_never_touches_the_card() {
        let f = folders();
        let _mode = CardMode::on(&f.card);
        let before = snapshot(&f.card);

        assert_read_only(clear_all_sidecars_blocking(path_str(&f.dcim)));
        let parent = f.card.parent().unwrap();
        assert_eq!(clear_all_sidecars_blocking(path_str(parent)).unwrap(), 1);
        assert!(!f.library.join("IMG_0001.jpg.rrdata").exists());
        assert_eq!(snapshot(&f.card), before);
    }

    #[test]
    fn import_refuses_writing_to_or_deleting_from_the_card() {
        let f = folders();
        let _mode = CardMode::on(&f.card);
        let from_card = vec![path_str(&f.dcim.join("IMG_0001.jpg"))];
        let from_library = vec![path_str(&f.library.join("IMG_0001.jpg"))];

        assert_read_only(ensure_import_writable(
            &from_library,
            &path_str(&f.dcim),
            false,
        ));
        assert_read_only(ensure_import_writable(
            &from_card,
            &path_str(&f.library),
            true,
        ));
        assert!(ensure_import_writable(&from_card, &path_str(&f.library), false).is_ok());
    }

    #[test]
    fn preset_export_refuses_the_card() {
        let f = folders();
        {
            let _mode = CardMode::on(&f.card);
            let before = snapshot(&f.card);
            assert_read_only(handle_export_presets_to_file(
                Vec::new(),
                path_str(&f.dcim.join("presets.rrpreset")),
            ));
            assert_eq!(snapshot(&f.card), before);
        }
        let _mode = CardMode::off();
        let target = f.library.join("presets.rrpreset");
        handle_export_presets_to_file(Vec::new(), path_str(&target)).unwrap();
        assert!(target.is_file());
    }
}

#[cfg(test)]
mod export_framing_sidecar_transactions {
    use super::*;
    use crate::metadata::sidecar::update_export_framing;
    use serde_json::Value;
    use serde_json::json;

    #[test]
    fn framing_and_stale_edit_saves_preserve_each_others_owned_fields() {
        let dir = tempfile::tempdir().unwrap();
        let raw = dir.path().join("photo.jpg");
        let (_, primary) = parse_virtual_path(raw.to_str().unwrap());
        let (_, copy) = parse_virtual_path(&format!("{}?vc=1", raw.display()));
        let original = json!({"version":1,"adjustments":{"exposure":0,"crop":{"x":12,"y":8,"width":400,"height":300}},"rating":4,"flag":"pick","tags":["trip"],"unknown":{"preserve":true}});
        write_file_atomic(&primary, &serde_json::to_vec(&original).unwrap()).unwrap();
        write_file_atomic(&copy, &serde_json::to_vec(&original).unwrap()).unwrap();
        let mut old_editor_snapshot = original.clone();
        update_export_framing(&primary, |_| {
            Ok(json!({"instagram":{"version":1,"frame":{"x":0.2}}}))
        })
        .unwrap();
        let after_frame: Value = serde_json::from_slice(&fs::read(&primary).unwrap()).unwrap();
        let mut without_frame = after_frame.clone();
        without_frame
            .as_object_mut()
            .unwrap()
            .remove("exportFraming");
        let mut upgraded = original.clone();
        upgraded["version"] = json!(crate::metadata::sidecar::SIDECAR_VERSION);
        assert_eq!(without_frame, upgraded);
        old_editor_snapshot["adjustments"]["exposure"] = json!(1.2);
        // This save began before the framing transaction and finishes afterward.
        write_file_atomic(&primary, &serde_json::to_vec(&old_editor_snapshot).unwrap()).unwrap();
        let saved: Value = serde_json::from_slice(&fs::read(&primary).unwrap()).unwrap();
        assert_eq!(saved["adjustments"], old_editor_snapshot["adjustments"]);
        assert_eq!(saved["exportFraming"], after_frame["exportFraming"]);
        assert_eq!(
            serde_json::from_slice::<Value>(&fs::read(&copy).unwrap()).unwrap(),
            original
        );
        update_export_framing(&primary, |_| {
            Ok(json!({"instagram":{"version":1,"frame":{"x":0.3}}}))
        })
        .unwrap();
        let saved: Value = serde_json::from_slice(&fs::read(&primary).unwrap()).unwrap();
        assert_eq!(saved["adjustments"], old_editor_snapshot["adjustments"]);
        assert_eq!(saved["rating"], original["rating"]);
        assert_eq!(saved["unknown"], original["unknown"]);
    }

    #[test]
    fn framing_refuses_to_replace_unreadable_metadata() {
        let dir = tempfile::tempdir().unwrap();
        let sidecar = dir.path().join("photo.jpg.rrdata");
        fs::write(&sidecar, b"{ broken sidecar").unwrap();
        assert!(update_export_framing(&sidecar, |_| Ok(json!({"instagram":null}))).is_err());
        assert_eq!(fs::read(sidecar).unwrap(), b"{ broken sidecar");
    }
}

#[cfg(test)]
mod history_companion_reference_checks {
    use super::*;
    use crate::library::rapidroom_history::{Actor, read_history, update_recorded};

    #[test]
    fn history_pairs_survive_duplicate_virtual_copy_rename_move_and_deletion_plans() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("photo.jpg");
        let path = source.to_string_lossy().into_owned();
        fs::write(
            &source,
            include_bytes!("../../tests/fixtures/jpeg-metadata/progressive.jpg"),
        )
        .unwrap();
        let (_, sidecar) = parse_virtual_path(&path);
        fs::write(
            &sidecar,
            include_bytes!("../../tests/fixtures/history/develop.rrdata"),
        )
        .unwrap();
        let (saved, warning) = update_recorded(&sidecar, "Exposure", Actor::User, |metadata| {
            metadata.adjustments["exposure"] = serde_json::json!(0.8)
        });
        assert!(warning.is_none());
        let history = history_path(&sidecar);
        let bytes = fs::read(&history).unwrap();

        let duplicate = crate::library::file_ops::duplicate_file_on_disk(&path).unwrap();
        let duplicate_sidecar = parse_virtual_path(&duplicate).1;
        assert_eq!(fs::read(history_path(&duplicate_sidecar)).unwrap(), bytes);

        let copy = crate::library::sidecars::create_virtual_copy_on_disk(&path).unwrap();
        let copy_sidecar = parse_virtual_path(&copy).1;
        assert!(!history_path(&copy_sidecar).exists());
        update_recorded(&copy_sidecar, "Copy contrast", Actor::User, |metadata| {
            metadata.adjustments["contrast"] = serde_json::json!(10)
        });
        let copy_history = history_path(&copy_sidecar);
        let copy_bytes = fs::read(&copy_history).unwrap();
        let (delete, _) = plan_file_deletions(vec![copy]).unwrap();
        assert!(delete.contains(&copy_sidecar) && delete.contains(&copy_history));
        assert!(!delete.contains(&source) && !delete.contains(&history));

        let renamed = rename_files_on_disk(&[path], "renamed", &RenameOptions::default()).unwrap();
        let new_path = renamed.images[0].to.clone();
        let new_sidecar = parse_virtual_path(&new_path).1;
        assert_eq!(fs::read(history_path(&new_sidecar)).unwrap(), bytes);
        assert_eq!(
            read_history(&new_sidecar)
                .history
                .unwrap()
                .current()
                .adjustments,
            saved.adjustments
        );
        let copy_id = copy_sidecar.file_stem().unwrap().to_string_lossy();
        let copy_id = copy_id.rsplit('.').next().unwrap();
        assert_eq!(
            fs::read(dir.path().join(format!("renamed.jpg.{copy_id}.rrhistory"))).unwrap(),
            copy_bytes
        );

        let destination = dir.path().join("moved");
        fs::create_dir(&destination).unwrap();
        move_files_on_disk(
            std::slice::from_ref(&new_path),
            destination.to_str().unwrap(),
        )
        .unwrap();
        let moved = destination.join("renamed.jpg");
        let (delete, _) = plan_file_deletions(vec![moved.to_string_lossy().into_owned()]).unwrap();
        assert!(delete.contains(&destination.join("renamed.jpg.rrhistory")));
        assert!(delete.contains(&destination.join(format!("renamed.jpg.{copy_id}.rrhistory"))));
        assert_eq!(
            deletion_stem_for(&format!("renamed.jpg.{copy_id}.rrhistory")),
            Some("renamed")
        );
        assert_eq!(
            crate::library::sidecars::clear_all_sidecars_blocking(
                destination.to_string_lossy().into_owned()
            )
            .unwrap(),
            4
        );
        assert!(moved.exists());
        assert!(!destination.join("renamed.jpg.rrhistory").exists());
    }
}

#[cfg(test)]
mod associated_xmp_sidecar_tests {
    use super::*;

    fn p(path: &Path) -> String {
        path.to_string_lossy().into_owned()
    }

    use crate::catalog::index::rapidroom_tests::catalog_guard;

    fn record_xmp_state(path: &Path) {
        crate::catalog::index::set_xmp_state(
            path,
            &crate::catalog::index::XmpState {
                hash: "before-move".into(),
                size: 1,
                mtime: 1,
                base: serde_json::json!({}),
            },
        );
        crate::catalog::index::flush();
    }

    #[test]
    fn moving_a_photo_moves_its_xmp_catalog_state() {
        let _catalog = catalog_guard();
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("source");
        let destination = directory.path().join("destination");
        fs::create_dir(&source).unwrap();
        fs::create_dir(&destination).unwrap();
        let photo = source.join("IMG.ARW");
        let old_xmp = source.join("IMG.xmp");
        let new_xmp = destination.join("IMG.xmp");
        fs::write(&photo, b"photo").unwrap();
        fs::write(&old_xmp, b"xmp").unwrap();
        record_xmp_state(&old_xmp);

        let outcome = move_files_and_update_references(
            &[p(&photo)],
            &p(&destination),
            &directory.path().join("receipts"),
            |_| Ok(()),
        )
        .unwrap();
        assert!(outcome.error.is_none());
        crate::catalog::index::drain();
        assert!(crate::catalog::index::xmp_state(&old_xmp).is_none());
        assert_eq!(
            crate::catalog::index::xmp_state(&new_xmp).unwrap().hash,
            "before-move"
        );
    }

    #[test]
    fn renaming_a_photo_moves_its_xmp_catalog_state() {
        let _catalog = catalog_guard();
        let directory = tempfile::tempdir().unwrap();
        let photo = directory.path().join("IMG.ARW");
        let old_xmp = directory.path().join("IMG.xmp");
        let new_xmp = directory.path().join("renamed.xmp");
        fs::write(&photo, b"photo").unwrap();
        fs::write(&old_xmp, b"xmp").unwrap();
        record_xmp_state(&old_xmp);

        let outcome =
            rename_files_on_disk(&[p(&photo)], "renamed", &RenameOptions::default()).unwrap();
        note_rename_paths_moved(&outcome);
        crate::catalog::index::drain();
        assert!(new_xmp.is_file());
        assert!(crate::catalog::index::xmp_state(&old_xmp).is_none());
        assert_eq!(
            crate::catalog::index::xmp_state(&new_xmp).unwrap().hash,
            "before-move"
        );
    }

    #[test]
    fn photos_that_pass_their_names_on_keep_their_own_xmp_catalog_state() {
        let _catalog = catalog_guard();
        let directory = tempfile::tempdir().unwrap();
        let path = |name: &str| directory.path().join(name);
        let state = |name: &str| crate::catalog::index::xmp_state(&path(name)).map(|s| s.base);
        for (name, rating) in [("1.xmp", 1), ("2.xmp", 2)] {
            crate::catalog::index::set_xmp_state(
                &path(name),
                &crate::catalog::index::XmpState {
                    hash: name.into(),
                    size: 1,
                    mtime: 1,
                    base: serde_json::json!({ "rating": rating }),
                },
            );
        }
        let rename = |names: &[(&str, &str)]| {
            let moves: Vec<_> = names.iter().map(|(a, b)| (path(a), path(b))).collect();
            crate::catalog::index::note_paths_moved(&moves);
            crate::catalog::index::drain();
        };

        rename(&[("1.xmp", "2.xmp"), ("2.xmp", "3.xmp")]);
        assert_eq!(state("1.xmp"), None);
        assert_eq!(state("2.xmp"), Some(serde_json::json!({ "rating": 1 })));
        assert_eq!(state("3.xmp"), Some(serde_json::json!({ "rating": 2 })));

        rename(&[("2.xmp", "3.xmp"), ("3.xmp", "2.xmp")]);
        assert_eq!(state("2.xmp"), Some(serde_json::json!({ "rating": 2 })));
        assert_eq!(state("3.xmp"), Some(serde_json::json!({ "rating": 1 })));
    }

    #[test]
    fn lightroom_uuid_sidecars_match_delete_associated_source_stem() {
        assert_eq!(
            deletion_stem_for("trip.v2.ARW.0f8fad5b-d9cb-469f-a165-70867728950e.rrdata"),
            Some("trip.v2")
        );
    }

    #[test]
    fn delete_associated_includes_lower_and_upper_xmp_sidecars() {
        assert_eq!(deletion_stem_for("IMG_1.xmp"), Some("IMG_1"));
        assert_eq!(deletion_stem_for("IMG_1.XMP"), Some("IMG_1"));
        assert_eq!(deletion_stem_for("IMG_1.ARW.xmp"), Some("IMG_1"));
        assert_eq!(deletion_stem_for("IMG_1.ARW.XMP"), Some("IMG_1"));
        assert_eq!(deletion_stem_for("my.shot.xmp"), Some("my.shot"));
        assert_eq!(deletion_stem_for("my.shot.CR3.XMP"), Some("my.shot"));
        assert_eq!(deletion_stem_for("IMG_1.txt"), None);
        assert_eq!(deletion_stem_for(".xmp"), None);

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for name in [
            "IMG_1.ARW",
            "IMG_1.JPG",
            "IMG_1.xmp",
            "IMG_1.ARW.XMP",
            "IMG_1.txt",
            "IMG_2.ARW",
            "IMG_2.XMP",
            "IMG_2.JPG.xmp",
            "IMG_3.ARW",
            "IMG_3.xmp",
        ] {
            fs::write(root.join(name), "data").unwrap();
        }

        let (mut files, _) =
            plan_associated_deletions(&[p(&root.join("IMG_1.ARW")), p(&root.join("IMG_2.ARW"))])
                .unwrap();
        files.sort();
        assert_eq!(
            files,
            vec![
                root.join("IMG_1.ARW"),
                root.join("IMG_1.ARW.XMP"),
                root.join("IMG_1.JPG"),
                root.join("IMG_1.xmp"),
                root.join("IMG_2.ARW"),
                root.join("IMG_2.JPG.xmp"),
                root.join("IMG_2.XMP"),
            ]
        );
    }

    #[test]
    fn plan_file_deletions_handles_xmp_and_keeps_the_raws_xmp_for_a_remaining_raw() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for name in [
            "solo_lo.arw",
            "solo_lo.xmp",
            "solo_hi.arw",
            "solo_hi.XMP",
            "solo_hi.arw.xmp",
            "pair.arw",
            "pair.jpg",
            "pair.xmp",
            "pair.jpg.XMP",
        ] {
            fs::write(root.join(name), "data").unwrap();
        }

        let (mut solo_files, _) = plan_file_deletions(vec![
            p(&root.join("solo_lo.arw")),
            p(&root.join("solo_hi.arw")),
        ])
        .unwrap();
        solo_files.sort();
        assert_eq!(
            solo_files,
            vec![
                root.join("solo_hi.XMP"),
                root.join("solo_hi.arw"),
                root.join("solo_hi.arw.xmp"),
                root.join("solo_lo.arw"),
                root.join("solo_lo.xmp"),
            ]
        );

        // Deleting only the JPEG keeps the shared stem XMP for the remaining RAW,
        // while removing the JPEG-specific XMP.
        let (mut partial_files, _) = plan_file_deletions(vec![p(&root.join("pair.jpg"))]).unwrap();
        partial_files.sort();
        assert_eq!(
            partial_files,
            vec![root.join("pair.jpg"), root.join("pair.jpg.XMP")]
        );

        // Deleting both siblings deletes the shared stem XMP too.
        let (mut both_files, _) =
            plan_file_deletions(vec![p(&root.join("pair.arw")), p(&root.join("pair.jpg"))])
                .unwrap();
        both_files.sort();
        assert_eq!(
            both_files,
            vec![
                root.join("pair.arw"),
                root.join("pair.jpg"),
                root.join("pair.jpg.XMP"),
                root.join("pair.xmp"),
            ]
        );

        // Deleting a virtual copy never deletes the original's XMP sidecar.
        let vc_path = format!("{}?vc=abc123", root.join("solo_lo.arw").display());
        let (_, vc_sidecar) = parse_virtual_path(&vc_path);
        fs::write(&vc_sidecar, "{}").unwrap();
        let (vc_files, _) = plan_file_deletions(vec![vc_path]).unwrap();
        assert_eq!(vc_files, vec![vc_sidecar]);
    }

    #[test]
    fn move_files_moves_xmp_and_the_raw_takes_the_stem_xmp_from_its_jpeg() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src");
        let dst = dir.path().join("dst");
        fs::create_dir_all(&src).unwrap();
        fs::create_dir_all(&dst).unwrap();

        for (name, body) in [
            ("solo_lo.arw", "raw-lo"),
            ("solo_lo.xmp", "xmp-lo"),
            ("solo_hi.arw", "raw-hi"),
            ("solo_hi.XMP", "xmp-hi"),
            ("solo_hi.arw.XMP", "img-xmp-hi"),
            ("split.arw", "raw-split"),
            ("split.jpg", "jpg-split"),
            ("split.xmp", "xmp-split"),
            ("split.arw.xmp", "img-xmp-split"),
            ("both.arw", "raw-both"),
            ("both.jpg", "jpg-both"),
            ("both.XMP", "xmp-both"),
        ] {
            fs::write(src.join(name), body).unwrap();
        }

        move_files_on_disk(
            &[
                p(&src.join("solo_lo.arw")),
                p(&src.join("solo_hi.arw")),
                p(&src.join("split.arw")),
                p(&src.join("both.arw")),
                p(&src.join("both.jpg")),
            ],
            &p(&dst),
        )
        .unwrap();

        // Solo photos move their `.xmp` and `.XMP` sidecars cleanly.
        for name in [
            "solo_lo.arw",
            "solo_lo.xmp",
            "solo_hi.arw",
            "solo_hi.XMP",
            "solo_hi.arw.XMP",
        ] {
            assert!(!src.join(name).exists(), "{name} should leave src");
            assert!(dst.join(name).exists(), "{name} should arrive in dst");
        }
        assert_eq!(
            fs::read_to_string(dst.join("solo_lo.xmp")).unwrap(),
            "xmp-lo"
        );
        assert_eq!(
            fs::read_to_string(dst.join("solo_hi.XMP")).unwrap(),
            "xmp-hi"
        );

        // Moving only the RAW from a RAW+JPEG pair moves both of its XMP files:
        // the stem XMP belongs to the raw, so the remaining JPEG doesn't keep it.
        assert!(!src.join("split.arw").exists());
        assert!(!src.join("split.arw.xmp").exists());
        assert!(dst.join("split.arw").exists());
        assert!(dst.join("split.arw.xmp").exists());
        assert!(src.join("split.jpg").exists());
        assert!(!src.join("split.xmp").exists());
        assert_eq!(
            fs::read_to_string(dst.join("split.xmp")).unwrap(),
            "xmp-split"
        );

        // Moving both siblings moves their shared `.XMP` once without collision.
        for name in ["both.arw", "both.jpg", "both.XMP"] {
            assert!(!src.join(name).exists(), "{name} should leave src");
            assert!(dst.join(name).exists(), "{name} should arrive in dst");
        }
        assert_eq!(
            fs::read_to_string(dst.join("both.XMP")).unwrap(),
            "xmp-both"
        );
    }

    #[test]
    fn copy_files_copies_lower_and_upper_xmp_sidecars() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src");
        let dst = dir.path().join("dst");
        fs::create_dir_all(&src).unwrap();
        fs::create_dir_all(&dst).unwrap();

        for (name, body) in [
            ("lo.arw", "raw-lo"),
            ("lo.xmp", "xmp-lo"),
            ("lo.arw.xmp", "img-xmp-lo"),
            ("hi.arw", "raw-hi"),
            ("hi.XMP", "xmp-hi"),
            ("hi.arw.XMP", "img-xmp-hi"),
        ] {
            fs::write(src.join(name), body).unwrap();
        }

        let summary = crate::library::file_ops::copy_files_blocking(
            vec![p(&src.join("lo.arw")), p(&src.join("hi.arw"))],
            p(&dst),
        )
        .unwrap();
        assert_eq!(summary.completed, 2);
        assert_eq!(summary.failed, 0);

        for (name, body) in [
            ("lo.arw", "raw-lo"),
            ("lo.xmp", "xmp-lo"),
            ("lo.arw.xmp", "img-xmp-lo"),
            ("hi.arw", "raw-hi"),
            ("hi.XMP", "xmp-hi"),
            ("hi.arw.XMP", "img-xmp-hi"),
        ] {
            assert_eq!(fs::read_to_string(src.join(name)).unwrap(), body);
            assert_eq!(fs::read_to_string(dst.join(name)).unwrap(), body);
        }
    }

    #[test]
    fn copy_files_reports_only_the_photos_it_created() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src");
        let dst = dir.path().join("dst");
        fs::create_dir_all(&src).unwrap();
        fs::create_dir_all(&dst).unwrap();
        for name in ["clash.ARW", "clash.ARW.rrdata", "same.ARW", "new.ARW"] {
            fs::write(src.join(name), name).unwrap();
        }
        fs::write(dst.join("clash.ARW"), "older photo").unwrap();
        fs::write(dst.join("same.ARW"), "same.ARW").unwrap();

        let sources = ["clash.ARW", "same.ARW", "new.ARW", "missing.ARW"];
        let summary = crate::library::file_ops::copy_files_blocking(
            sources.map(|name| p(&src.join(name))).to_vec(),
            p(&dst),
        )
        .unwrap();
        assert_eq!(
            summary.created,
            [p(&dst.join("clash-2.ARW")), p(&dst.join("new.ARW"))]
        );
        assert_eq!((summary.identical_skipped, summary.failed), (1, 1));
    }

    #[test]
    fn dotted_export_name_preserves_raw_xmp_on_delete_and_move() {
        // Probes P1, P1b, P2 (plus mirror case when deleting/moving the RAW while the export stays).
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src");
        let dst = dir.path().join("dst");
        fs::create_dir_all(&src).unwrap();
        fs::create_dir_all(&dst).unwrap();

        for (name, body) in [
            ("IMG.CR2", "raw"),
            ("IMG.CR2.xmp", "raw-xmp"),
            ("IMG.CR2.jpg", "export-jpg"),
        ] {
            fs::write(src.join(name), body).unwrap();
        }

        // P1: plain Delete of IMG.CR2.jpg keeps IMG.CR2.xmp because IMG.CR2 stays.
        let (delete_jpg, _) = plan_file_deletions(vec![p(&src.join("IMG.CR2.jpg"))]).unwrap();
        assert_eq!(delete_jpg, vec![src.join("IMG.CR2.jpg")]);

        // Mirror of P1: plain Delete of IMG.CR2 keeps IMG.CR2.xmp while IMG.CR2.jpg stays.
        let (delete_raw, _) = plan_file_deletions(vec![p(&src.join("IMG.CR2"))]).unwrap();
        assert_eq!(delete_raw, vec![src.join("IMG.CR2")]);

        // Plain Delete of both removes the shared IMG.CR2.xmp too.
        let (mut delete_both, _) =
            plan_file_deletions(vec![p(&src.join("IMG.CR2")), p(&src.join("IMG.CR2.jpg"))])
                .unwrap();
        delete_both.sort();
        assert_eq!(
            delete_both,
            vec![
                src.join("IMG.CR2"),
                src.join("IMG.CR2.jpg"),
                src.join("IMG.CR2.xmp"),
            ]
        );

        // P1b: Delete + Associated of IMG.CR2.jpg does not touch IMG.CR2 or IMG.CR2.xmp.
        let (assoc_jpg, _) = plan_associated_deletions(&[p(&src.join("IMG.CR2.jpg"))]).unwrap();
        assert_eq!(assoc_jpg, vec![src.join("IMG.CR2.jpg")]);

        // P2: Move of IMG.CR2.jpg keeps IMG.CR2 and IMG.CR2.xmp in src, copying IMG.CR2.xmp to dst.
        move_files_on_disk(&[p(&src.join("IMG.CR2.jpg"))], &p(&dst)).unwrap();
        assert!(src.join("IMG.CR2").exists());
        assert_eq!(
            fs::read_to_string(src.join("IMG.CR2.xmp")).unwrap(),
            "raw-xmp"
        );
        assert!(!src.join("IMG.CR2.jpg").exists());
        assert!(dst.join("IMG.CR2.jpg").exists());
        assert_eq!(
            fs::read_to_string(dst.join("IMG.CR2.xmp")).unwrap(),
            "raw-xmp"
        );
    }

    #[test]
    fn sibling_guard_handles_case_mismatch_and_unknown_companion_formats() {
        // Probes P3 (case-insensitive stem match) and P4 (unknown/non-image companion).
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src");
        let dst = dir.path().join("dst");
        fs::create_dir_all(&src).unwrap();
        fs::create_dir_all(&dst).unwrap();

        for (name, body) in [
            ("IMG_1.ARW", "raw1"),
            ("img_1.jpg", "jpg1"),
            ("IMG_1.xmp", "xmp1"),
            ("IMG_2.ARW", "raw2"),
            ("IMG_2.foo", "companion2"),
            ("IMG_2.xmp", "xmp2"),
        ] {
            fs::write(src.join(name), body).unwrap();
        }

        // P3: case-mismatched sibling img_1.jpg keeps IMG_1.xmp on Delete and Move.
        let (delete_p3, _) = plan_file_deletions(vec![p(&src.join("IMG_1.ARW"))]).unwrap();
        assert_eq!(delete_p3, vec![src.join("IMG_1.ARW")]);

        // P4: unknown non-sidecar companion IMG_2.foo keeps IMG_2.xmp on Delete.
        let (delete_p4, _) = plan_file_deletions(vec![p(&src.join("IMG_2.ARW"))]).unwrap();
        assert_eq!(delete_p4, vec![src.join("IMG_2.ARW")]);

        // Move also copies and retains both shared XMPs.
        move_files_on_disk(
            &[p(&src.join("IMG_1.ARW")), p(&src.join("IMG_2.ARW"))],
            &p(&dst),
        )
        .unwrap();
        assert_eq!(fs::read_to_string(src.join("IMG_1.xmp")).unwrap(), "xmp1");
        assert_eq!(fs::read_to_string(dst.join("IMG_1.xmp")).unwrap(), "xmp1");
        assert_eq!(fs::read_to_string(src.join("IMG_2.xmp")).unwrap(), "xmp2");
        assert_eq!(fs::read_to_string(dst.join("IMG_2.xmp")).unwrap(), "xmp2");
    }

    #[test]
    fn split_move_allows_rejoining_sibling_and_moving_back_while_rejecting_differing_xmp() {
        // Probes P5, P5b, and P7.
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src");
        let dst = dir.path().join("dst");
        fs::create_dir_all(&src).unwrap();
        fs::create_dir_all(&dst).unwrap();

        for (name, body) in [("s.arw", "raw"), ("s.jpg", "jpg"), ("s.xmp", "xmp-same")] {
            fs::write(src.join(name), body).unwrap();
        }

        // Split move: the raw takes the pair's stem XMP, the JPEG stays without it.
        move_files_on_disk(&[p(&src.join("s.arw"))], &p(&dst)).unwrap();
        assert!(!src.join("s.xmp").exists() && dst.join("s.xmp").exists());
        assert!(src.join("s.jpg").exists());

        // P5b: moving s.arw back to src brings its XMP back and leaves dst empty.
        move_files_on_disk(&[p(&dst.join("s.arw"))], &p(&src)).unwrap();
        assert!(src.join("s.arw").exists() && src.join("s.jpg").exists());
        assert_eq!(fs::read_to_string(src.join("s.xmp")).unwrap(), "xmp-same");
        assert!(!dst.join("s.arw").exists() && !dst.join("s.xmp").exists());

        // P5: split move again, then move s.jpg to rejoin s.arw in dst.
        move_files_on_disk(&[p(&src.join("s.arw"))], &p(&dst)).unwrap();
        move_files_on_disk(&[p(&src.join("s.jpg"))], &p(&dst)).unwrap();
        assert!(!src.join("s.jpg").exists() && !src.join("s.xmp").exists());
        assert!(dst.join("s.arw").exists() && dst.join("s.jpg").exists());
        assert_eq!(fs::read_to_string(dst.join("s.xmp")).unwrap(), "xmp-same");

        // P7: differing XMP at destination aborts before moving anything.
        let src2 = dir.path().join("src2");
        let dst2 = dir.path().join("dst2");
        fs::create_dir_all(&src2).unwrap();
        fs::create_dir_all(&dst2).unwrap();
        for (name, body) in [
            ("m.arw", "raw-m"),
            ("m.jpg", "jpg-m"),
            ("m.xmp", "xmp-m"),
            ("m.arw.xmp", "xmp-m-arw"),
        ] {
            fs::write(src2.join(name), body).unwrap();
        }
        fs::write(dst2.join("m.arw.xmp"), "different-xmp").unwrap();

        let err = move_files_on_disk(&[p(&src2.join("m.arw"))], &p(&dst2)).unwrap_err();
        assert!(
            err.contains("XMP sidecar contents differ"),
            "err was: {err}"
        );
        assert!(src2.join("m.arw").exists() && src2.join("m.arw.xmp").exists());
        assert!(!dst2.join("m.arw").exists() && !dst2.join("m.xmp").exists());
        assert_eq!(
            fs::read_to_string(dst2.join("m.arw.xmp")).unwrap(),
            "different-xmp"
        );
    }

    #[test]
    fn virtual_copy_delete_and_delete_associated_stay_inside_the_copy() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let uuid = "0f8fad5b-d9cb-469f-a165-70867728950e";
        for (name, body) in [
            ("v.arw", "raw"),
            ("v.xmp", "xmp"),
            ("v.arw.rrdata", "{}"),
            ("v.arw.abc123.rrdata", "{}"),
            (&format!("v.arw.{uuid}.rrdata"), "{}"),
        ] {
            fs::write(root.join(name), body).unwrap();
        }
        let vc = format!("{}?vc=abc123", root.join("v.arw").display());
        let uuid_vc = format!("{}?vc={uuid}", root.join("v.arw").display());
        let original = p(&root.join("v.arw"));

        // Plain Delete of a copy trashes only that copy's sidecar.
        let (vc_plain, _) = plan_file_deletions(vec![vc.clone()]).unwrap();
        assert_eq!(vc_plain, vec![root.join("v.arw.abc123.rrdata")]);

        // Delete + Associated on virtual-only selections must do the same:
        // never the raw, its XMP, or a sibling copy.
        for selection in [
            vec![vc.clone()],
            vec![uuid_vc.clone()],
            vec![vc.clone(), uuid_vc.clone()],
        ] {
            let (mut files, deletions) = plan_associated_deletions(&selection).unwrap();
            files.sort();
            let mut expected: Vec<PathBuf> = selection
                .iter()
                .map(|path| parse_virtual_path(path).1)
                .collect();
            expected.sort();
            assert_eq!(files, expected, "selection {selection:?}");
            assert_eq!(deletions, selection.iter().cloned().collect());
        }

        // A deliberately selected original keeps whole-family handling.
        let (mut family, _) = plan_associated_deletions(std::slice::from_ref(&original)).unwrap();
        family.sort();
        assert_eq!(
            family,
            vec![
                root.join("v.arw"),
                root.join("v.arw.0f8fad5b-d9cb-469f-a165-70867728950e.rrdata"),
                root.join("v.arw.abc123.rrdata"),
                root.join("v.arw.rrdata"),
                root.join("v.xmp"),
            ]
        );

        // Original plus a copy: still the whole family.
        let (mut mixed, _) = plan_associated_deletions(&[original, vc]).unwrap();
        mixed.sort();
        assert_eq!(mixed, family);
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    #[test]
    fn move_aborts_before_touching_files_on_same_folder_case_folded_xmp_collision() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src");
        let dst = dir.path().join("dst");
        fs::create_dir_all(&src).unwrap();
        fs::create_dir_all(&dst).unwrap();

        let files = [
            ("clean.arw", "clean-raw"),
            ("photo.arw", "photo-raw"),
            ("photo.xmp", "xmp-lower"),
            ("photo.XMP", "xmp-upper"),
        ];
        for (name, body) in files {
            fs::write(src.join(name), body).unwrap();
        }

        let (renames, result) = move_files_on_disk_with_partial(
            &[p(&src.join("clean.arw")), p(&src.join("photo.arw"))],
            &p(&dst),
        );
        let err = result.unwrap_err();
        assert!(renames.is_empty(), "expected no renames, got: {renames:?}");
        assert!(
            err.starts_with("Move aborted: File already exists at destination:"),
            "unexpected error: {err}"
        );
        assert!(
            err.contains("ignoring case"),
            "expected case-collision detail, got: {err}"
        );

        for (name, body) in files {
            assert_eq!(
                fs::read_to_string(src.join(name)).unwrap(),
                body,
                "source file {name} should be untouched"
            );
        }
        assert_eq!(
            fs::read_dir(&dst).unwrap().count(),
            0,
            "destination folder should remain untouched"
        );
    }

    #[test]
    fn move_aborts_before_touching_files_on_cross_folder_case_folded_xmp_collision() {
        let dir = tempfile::tempdir().unwrap();
        let src1 = dir.path().join("src1");
        let src2 = dir.path().join("src2");
        let dst = dir.path().join("dst");
        fs::create_dir_all(&src1).unwrap();
        fs::create_dir_all(&src2).unwrap();
        fs::create_dir_all(&dst).unwrap();

        let src1_files = [
            ("clean.arw", "clean-raw"),
            ("photo.arw", "photo-raw"),
            ("photo.xmp", "xmp-lower"),
        ];
        let src2_files = [("photo.jpg", "photo-jpg"), ("photo.XMP", "xmp-upper")];
        for (name, body) in src1_files {
            fs::write(src1.join(name), body).unwrap();
        }
        for (name, body) in src2_files {
            fs::write(src2.join(name), body).unwrap();
        }
        fs::write(dst.join("keep.txt"), "keep").unwrap();

        let (renames, result) = move_files_on_disk_with_partial(
            &[
                p(&src1.join("clean.arw")),
                p(&src1.join("photo.arw")),
                p(&src2.join("photo.jpg")),
            ],
            &p(&dst),
        );
        let err = result.unwrap_err();
        assert!(renames.is_empty());
        assert!(
            err.starts_with("Move aborted: File already exists at destination:")
                && err.contains("ignoring case"),
            "unexpected error: {err}"
        );
        for (name, body) in src1_files {
            assert_eq!(fs::read_to_string(src1.join(name)).unwrap(), body);
        }
        for (name, body) in src2_files {
            assert_eq!(fs::read_to_string(src2.join(name)).unwrap(), body);
        }
        let dst_entries: Vec<_> = fs::read_dir(&dst)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(dst_entries, vec![std::ffi::OsString::from("keep.txt")]);
        assert_eq!(fs::read_to_string(dst.join("keep.txt")).unwrap(), "keep");
    }

    #[test]
    fn move_aborts_before_touching_files_on_unicode_case_folded_collisions() {
        let dir = tempfile::tempdir().unwrap();
        let u_src1 = dir.path().join("u_src1");
        let u_src2 = dir.path().join("u_src2");
        let u_dst = dir.path().join("u_dst");
        fs::create_dir_all(&u_src1).unwrap();
        fs::create_dir_all(&u_src2).unwrap();
        fs::create_dir_all(&u_dst).unwrap();

        fs::write(u_src1.join("Über.jpg"), "ueber-upper").unwrap();
        fs::write(u_src1.join("Café.arw"), "cafe-raw").unwrap();
        fs::write(u_src1.join("Café.xmp"), "cafe-xmp-upper").unwrap();
        fs::write(u_src2.join("über.jpg"), "ueber-lower").unwrap();
        fs::write(u_src2.join("café.jpg"), "cafe-jpg").unwrap();
        fs::write(u_src2.join("café.xmp"), "cafe-xmp-lower").unwrap();

        // Image-level Unicode case collision: Über.jpg vs über.jpg.
        let (renames, result) = move_files_on_disk_with_partial(
            &[p(&u_src1.join("Über.jpg")), p(&u_src2.join("über.jpg"))],
            &p(&u_dst),
        );
        let err = result.unwrap_err();
        assert!(renames.is_empty());
        assert!(
            err.starts_with("Move aborted: File already exists at destination:")
                && err.contains("ignoring case"),
            "unexpected error: {err}"
        );
        assert_eq!(
            fs::read_to_string(u_src1.join("Über.jpg")).unwrap(),
            "ueber-upper"
        );
        assert_eq!(
            fs::read_to_string(u_src2.join("über.jpg")).unwrap(),
            "ueber-lower"
        );
        assert_eq!(fs::read_dir(&u_dst).unwrap().count(), 0);

        // Sidecar-level Unicode case collision: Café.xmp vs café.xmp.
        let (renames, result) = move_files_on_disk_with_partial(
            &[
                p(&u_src1.join("Über.jpg")),
                p(&u_src1.join("Café.arw")),
                p(&u_src2.join("café.jpg")),
            ],
            &p(&u_dst),
        );
        let err = result.unwrap_err();
        assert!(renames.is_empty());
        assert!(
            err.starts_with("Move aborted: File already exists at destination:")
                && err.contains("ignoring case"),
            "unexpected error: {err}"
        );
        assert_eq!(
            fs::read_to_string(u_src1.join("Über.jpg")).unwrap(),
            "ueber-upper"
        );
        assert_eq!(
            fs::read_to_string(u_src1.join("Café.arw")).unwrap(),
            "cafe-raw"
        );
        assert_eq!(
            fs::read_to_string(u_src1.join("Café.xmp")).unwrap(),
            "cafe-xmp-upper"
        );
        assert_eq!(
            fs::read_to_string(u_src2.join("café.jpg")).unwrap(),
            "cafe-jpg"
        );
        assert_eq!(
            fs::read_to_string(u_src2.join("café.xmp")).unwrap(),
            "cafe-xmp-lower"
        );
        assert_eq!(fs::read_dir(&u_dst).unwrap().count(), 0);
    }

    #[test]
    fn move_aborts_before_touching_files_on_existing_identical_xmp_with_case_variant() {
        let dir = tempfile::tempdir().unwrap();
        let e_src1 = dir.path().join("e_src1");
        let e_src2 = dir.path().join("e_src2");
        let e_dst = dir.path().join("e_dst");
        fs::create_dir_all(&e_src1).unwrap();
        fs::create_dir_all(&e_src2).unwrap();
        fs::create_dir_all(&e_dst).unwrap();

        fs::write(e_src1.join("mix.arw"), "mix-raw").unwrap();
        fs::write(e_src1.join("mix.xmp"), "same-xmp").unwrap();
        fs::write(e_src2.join("mix.jpg"), "mix-jpg").unwrap();
        fs::write(e_src2.join("mix.XMP"), "same-xmp").unwrap();
        fs::write(e_dst.join("mix.xmp"), "same-xmp").unwrap();

        let (renames, result) = move_files_on_disk_with_partial(
            &[p(&e_src1.join("mix.arw")), p(&e_src2.join("mix.jpg"))],
            &p(&e_dst),
        );
        let err = result.unwrap_err();
        assert!(renames.is_empty());
        assert!(
            err.starts_with("Move aborted: File already exists at destination:")
                && err.contains("ignoring case"),
            "unexpected error: {err}"
        );
        assert_eq!(
            fs::read_to_string(e_src1.join("mix.arw")).unwrap(),
            "mix-raw"
        );
        assert_eq!(
            fs::read_to_string(e_src1.join("mix.xmp")).unwrap(),
            "same-xmp"
        );
        assert_eq!(
            fs::read_to_string(e_src2.join("mix.jpg")).unwrap(),
            "mix-jpg"
        );
        assert_eq!(
            fs::read_to_string(e_src2.join("mix.XMP")).unwrap(),
            "same-xmp"
        );
        assert_eq!(
            fs::read_to_string(e_dst.join("mix.xmp")).unwrap(),
            "same-xmp"
        );
        assert!(!e_dst.join("mix.arw").exists() && !e_dst.join("mix.jpg").exists());
    }

    fn import_settings(template: &str) -> ImportSettings {
        ImportSettings {
            filename_template: template.to_string(),
            organize_by_date: false,
            date_folder_format: "YYYY/MM-DD".to_string(),
            delete_after_import: false,
        }
    }

    #[test]
    fn import_date_folder_format_errors_instead_of_panicking_or_escaping() {
        for format in ["YYYY%", "100%", "YYYY-%Q", "../x", "YYYY/../../x", "/abs"] {
            let dir = tempfile::tempdir().unwrap();
            let src = dir.path().join("src");
            let dst = dir.path().join("dst");
            fs::create_dir_all(&src).unwrap();
            fs::create_dir_all(&dst).unwrap();
            let photo = src.join("IMG_0001.ARW");
            fs::write(&photo, b"raw-bytes").unwrap();

            let mut settings = import_settings("");
            settings.organize_by_date = true;
            settings.date_folder_format = format.to_string();
            let result = import_source(&p(&photo), 0, 1, &p(&dst), &settings);

            assert!(result.is_err(), "format {format:?} should be refused");
            assert!(
                dir_entries(&dst).is_empty() && !dir.path().join("x").exists(),
                "format {format:?} must not create anything"
            );
        }
    }

    #[test]
    fn import_date_folder_format_still_builds_nested_date_folders() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src");
        let dst = dir.path().join("dst");
        fs::create_dir_all(&src).unwrap();
        fs::create_dir_all(&dst).unwrap();
        let photo = src.join("IMG_0001.ARW");
        fs::write(&photo, b"raw-bytes").unwrap();

        let mut settings = import_settings("");
        settings.organize_by_date = true;
        import_source(&p(&photo), 0, 1, &p(&dst), &settings).unwrap();

        let year = dir_entries(&dst);
        assert_eq!(year.len(), 1);
        assert_eq!(year[0].len(), 4);
        let day = dir_entries(&dst.join(&year[0]));
        assert_eq!(day.len(), 1);
        assert_eq!(day[0].len(), 5);
        assert_eq!(
            dir_entries(&dst.join(&year[0]).join(&day[0])),
            vec!["IMG_0001.ARW"]
        );
    }

    #[test]
    fn import_empty_or_invalid_template_falls_back_to_source_stem() {
        for template in ["", "   ", "{title}", "../escape", "sub/dir", ".hidden"] {
            let dir = tempfile::tempdir().unwrap();
            let src = dir.path().join("src");
            let dst = dir.path().join("dst");
            fs::create_dir_all(&src).unwrap();
            fs::create_dir_all(&dst).unwrap();

            let photo = src.join("IMG_0001.ARW");
            fs::write(&photo, b"raw-bytes").unwrap();

            let outcome = import_source(&p(&photo), 0, 1, &p(&dst), &import_settings(template))
                .expect("import should succeed using fallback stem");
            assert!(
                matches!(outcome, transfer::TransferOutcome::Copied { .. }),
                "template {template:?} should copy"
            );
            assert_eq!(
                dir_entries(&dst),
                vec!["IMG_0001.ARW"],
                "template {template:?} should preserve source name and never create dot-files"
            );
            assert!(
                !dir.path().join("escape.ARW").exists(),
                "template {template:?} must not escape destination folder"
            );
        }
    }

    #[test]
    fn verified_import_is_dated_by_capture_time_and_found_again_on_the_next_check() {
        let dir = tempfile::tempdir().unwrap();
        let card = dir.path().join("card/DCIM/100MSDCF");
        fs::create_dir_all(&card).unwrap();
        let photo = card.join("DSC00001.ARW");
        fs::write(&photo, vec![5u8; 100_000]).unwrap();
        let index = crate::library::import_index::ImportIndex::open(
            &dir.path().join("app/import_index.db"),
        )
        .unwrap();
        // Camera clock in UTC+2: the file time must be the same instant, not 10:00 UTC.
        let capture = DateTime::parse_from_rfc3339("2026-05-01T10:00:00+02:00").unwrap();
        let dest = dir.path().join("archive/2026/05-01/DSC00001.ARW");

        let outcome = import_to(
            &photo,
            &dest,
            Some(capture),
            &import_settings(""),
            &mut ImportStep {
                index: Some(&index),
                copy: &mut transfer::copy_bytes,
                trash: &mut trash_original,
                in_library: false,
            },
        )
        .unwrap();

        assert!(matches!(outcome, transfer::TransferOutcome::Copied { .. }));
        let mtime: DateTime<chrono::Utc> = fs::metadata(&dest).unwrap().modified().unwrap().into();
        assert_eq!(mtime, capture);
        assert_eq!(fs::read(&photo).unwrap().len(), 100_000, "source kept");
        let checks = crate::library::import_index::check_already_imported_in(
            &index,
            std::slice::from_ref(&photo),
            None,
        );
        assert_eq!(checks[0].archived_as.as_deref(), Some(p(&dest).as_str()));
    }

    #[test]
    fn import_two_sources_with_empty_or_missing_metadata_template_creates_no_dot_files() {
        for template in ["", "{title}"] {
            let dir = tempfile::tempdir().unwrap();
            let src = dir.path().join("src");
            let dst = dir.path().join("dst");
            fs::create_dir_all(&src).unwrap();
            fs::create_dir_all(&dst).unwrap();

            let first = src.join("IMG_0001.ARW");
            let second = src.join("IMG_0002.ARW");
            fs::write(&first, b"raw-one").unwrap();
            fs::write(&second, b"raw-two").unwrap();

            import_source(&p(&first), 0, 2, &p(&dst), &import_settings(template)).unwrap();
            import_source(&p(&second), 1, 2, &p(&dst), &import_settings(template)).unwrap();

            let names = dir_entries(&dst);
            assert_eq!(names, vec!["IMG_0001.ARW", "IMG_0002.ARW"]);
            assert!(
                names.iter().all(|name| !name.starts_with('.')),
                "dot-files created for template {template:?}: {names:?}"
            );
        }
    }
    fn dir_entries(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn a_copy_on_another_drive_keeps_the_date_of_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let [src, moved, copied] = ["src", "moved", "copied"].map(|name| dir.path().join(name));
        for folder in [&src, &moved, &copied] {
            fs::create_dir(folder).unwrap();
        }
        let photo = src.join("scan.png");
        let date = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_100_000_000);
        fs::write(&photo, b"a scan without a date of its own").unwrap();
        fs::set_times(&photo, fs::FileTimes::new().set_modified(date)).unwrap();
        let date_of = |path: &Path| fs::metadata(path).unwrap().modified().unwrap();

        let duplicate = duplicate_file_on_disk(&p(&photo)).unwrap();
        assert_eq!(date_of(Path::new(&duplicate)), date);
        copy_files_with_app(vec![p(&photo)], p(&copied), None).unwrap();
        assert_eq!(date_of(&copied.join("scan.png")), date);

        let (renames, result) = move_files_on_disk_with_ops(
            &[p(&photo)],
            &p(&moved),
            |_, _| Err(std::io::Error::other("EXDEV")),
            transfer::copy_bytes,
        );
        result.unwrap();
        assert_eq!(renames.len(), 1);
        assert!(!photo.exists());
        assert_eq!(date_of(&moved.join("scan.png")), date);
    }

    #[cfg(unix)]
    #[test]
    fn one_folder_under_two_paths_is_recognised() {
        let dir = tempfile::tempdir().unwrap();
        let [photos, other, link] = ["photos", "other", "link"].map(|name| dir.path().join(name));
        fs::create_dir(&photos).unwrap();
        fs::create_dir(&other).unwrap();
        std::os::unix::fs::symlink(&photos, &link).unwrap();

        assert!(shows_in_both(&link, &photos).unwrap());
        assert!(!shows_in_both(&other, &photos).unwrap());
        assert!(shows_in_both(&photos, &dir.path().join("gone")).is_err());
        assert!(dir_entries(&photos).is_empty() && dir_entries(&other).is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn a_photo_moved_to_its_own_folder_under_another_path_stays() {
        let dir = tempfile::tempdir().unwrap();
        let [photos, link, other] = ["photos", "link", "other"].map(|name| dir.path().join(name));
        fs::create_dir(&photos).unwrap();
        fs::create_dir(&other).unwrap();
        std::os::unix::fs::symlink(&photos, &link).unwrap();
        for name in ["IMG.ARW", "IMG.ARW.rrdata"] {
            fs::write(photos.join(name), name).unwrap();
        }
        MOUNTED_TWICE.set(true);
        let same = move_files_on_disk(&[p(&link.join("IMG.ARW"))], &p(&photos));
        fs::copy(photos.join("IMG.ARW"), other.join("IMG.ARW")).unwrap();
        let retry = move_files_on_disk(&[p(&other.join("IMG.ARW"))], &p(&photos));
        MOUNTED_TWICE.set(false);

        assert!(same.unwrap_err().contains("folders differ"));
        assert_eq!(dir_entries(&photos), ["IMG.ARW", "IMG.ARW.rrdata"]);
        // A real second folder: the copy that is already there still counts.
        assert_eq!(retry.unwrap().len(), 1);
        assert!(dir_entries(&other).is_empty());
    }

    #[test]
    fn a_duplicate_that_fails_leaves_no_part_of_the_photo() {
        let dir = tempfile::tempdir().unwrap();
        let photo = dir.path().join("IMG.ARW");
        fs::write(&photo, b"the whole photo").unwrap();

        let full_disk = |_: &Path, to: &Path| {
            fs::write(to, b"the wh")?;
            Err(std::io::Error::other("No space left on device"))
        };
        assert!(duplicate_file_with_copy(&p(&photo), None, full_disk).is_err());
        assert_eq!(dir_entries(dir.path()), ["IMG.ARW"]);

        let duplicate = duplicate_file_on_disk(&p(&photo)).unwrap();
        assert_eq!(fs::read(duplicate).unwrap(), b"the whole photo");
    }

    #[test]
    fn cross_fs_move_partial_copy_failure_leaves_no_partial_file_and_retry_succeeds() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src");
        let dst = dir.path().join("dst");
        fs::create_dir_all(&src).unwrap();
        fs::create_dir_all(&dst).unwrap();

        fs::write(src.join("IMG_1.ARW"), b"raw-1").unwrap();
        fs::write(src.join("IMG_1.ARW.rrdata"), b"edit-1").unwrap();
        fs::write(src.join("IMG_2.ARW"), b"raw-2-full-content").unwrap();
        fs::write(src.join("IMG_2.ARW.rrdata"), b"edit-2").unwrap();
        fs::write(src.join("IMG_2.xmp"), b"xmp-2").unwrap();

        // Simulate cross-filesystem rename failure; fail on the 4th copy (inside IMG_2's bundle)
        // after writing truncated bytes to the staging temp file.
        let mut copy_calls = 0usize;
        let mut copy_order = Vec::new();
        let (renames, result) = move_files_on_disk_with_ops(
            &[p(&src.join("IMG_1.ARW")), p(&src.join("IMG_2.ARW"))],
            &p(&dst),
            |_, _| Err(std::io::Error::other("EXDEV")),
            |from, to| {
                copy_calls += 1;
                copy_order.push(from.file_name().unwrap().to_string_lossy().into_owned());
                if copy_calls == 4 {
                    fs::write(to, b"truncated")?;
                    return Err(std::io::Error::other("No space left on device"));
                }
                fs::copy(from, to).map(|_| ())
            },
        );

        let err = result.unwrap_err();
        assert!(
            err.contains("Move failed during copy"),
            "unexpected error: {err}"
        );
        // IMG_1's sidecar was copied before IMG_1.ARW.
        assert_eq!(copy_order[0], "IMG_1.ARW.rrdata");
        assert_eq!(copy_order[1], "IMG_1.ARW");

        // IMG_1 completed. Only verified copies may remain from IMG_2.
        assert_eq!(renames.len(), 1);
        assert!(renames.contains_key(&p(&src.join("IMG_1.ARW"))));
        let published = dir_entries(&dst);
        assert!(published.contains(&"IMG_1.ARW".to_string()));
        assert!(published.contains(&"IMG_1.ARW.rrdata".to_string()));
        assert_eq!(published.len(), 3);
        let sidecar = published
            .iter()
            .find(|name| name.starts_with("IMG_2"))
            .unwrap();
        assert_eq!(
            fs::read(dst.join(sidecar)).unwrap(),
            fs::read(src.join(sidecar)).unwrap()
        );
        assert_eq!(
            dir_entries(&src),
            vec!["IMG_2.ARW", "IMG_2.ARW.rrdata", "IMG_2.xmp"]
        );
        assert_eq!(
            fs::read(src.join("IMG_2.ARW")).unwrap(),
            b"raw-2-full-content"
        );

        fs::write(dst.join("IMG_1.ARW"), b"edited after publication").unwrap();
        // Retry with the original selection, including the completed photo.
        let (retry_renames, retry_result) = move_files_on_disk_with_ops(
            &[p(&src.join("IMG_1.ARW")), p(&src.join("IMG_2.ARW"))],
            &p(&dst),
            |_, _| Err(std::io::Error::other("EXDEV")),
            |from, to| fs::copy(from, to).map(|_| ()),
        );
        retry_result.unwrap();
        assert_eq!(
            retry_renames,
            HashMap::from([(p(&src.join("IMG_2.ARW")), p(&dst.join("IMG_2.ARW")))])
        );
        assert_eq!(
            fs::read(dst.join("IMG_1.ARW")).unwrap(),
            b"edited after publication"
        );
        assert!(dir_entries(&src).is_empty());
        assert_eq!(
            dir_entries(&dst),
            vec![
                "IMG_1.ARW",
                "IMG_1.ARW.rrdata",
                "IMG_2.ARW",
                "IMG_2.ARW.rrdata",
                "IMG_2.xmp",
            ]
        );
        assert_eq!(
            fs::read(dst.join("IMG_2.ARW")).unwrap(),
            b"raw-2-full-content"
        );
    }

    #[test]
    fn cross_fs_move_failure_on_image_preserves_verified_sidecars_for_retry() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src");
        let dst = dir.path().join("dst");
        fs::create_dir_all(&src).unwrap();
        fs::create_dir_all(&dst).unwrap();

        fs::write(src.join("IMG.ARW"), b"raw-bytes").unwrap();
        fs::write(src.join("IMG.ARW.rrdata"), b"edit-bytes").unwrap();
        fs::write(src.join("IMG.ARW.a1b2c3.rrdata"), b"vc-bytes").unwrap();
        fs::write(src.join("IMG.xmp"), b"xmp-bytes").unwrap();

        let (renames, result) = move_files_on_disk_with_ops(
            &[p(&src.join("IMG.ARW"))],
            &p(&dst),
            |_, _| Err(std::io::Error::other("EXDEV")),
            |from, to| {
                if from.file_name().and_then(|n| n.to_str()) == Some("IMG.ARW") {
                    fs::write(to, b"part")?;
                    return Err(std::io::Error::other("disk full"));
                }
                fs::copy(from, to).map(|_| ())
            },
        );

        assert!(result.is_err());
        assert!(renames.is_empty());
        assert_eq!(
            dir_entries(&dst),
            vec!["IMG.ARW.a1b2c3.rrdata", "IMG.ARW.rrdata", "IMG.xmp"]
        );
        assert_eq!(
            dir_entries(&src),
            vec![
                "IMG.ARW",
                "IMG.ARW.a1b2c3.rrdata",
                "IMG.ARW.rrdata",
                "IMG.xmp",
            ]
        );

        // Retry succeeds cleanly.
        let (retry_renames, retry_result) = move_files_on_disk_with_ops(
            &[p(&src.join("IMG.ARW"))],
            &p(&dst),
            |_, _| Err(std::io::Error::other("EXDEV")),
            |from, to| fs::copy(from, to).map(|_| ()),
        );
        retry_result.unwrap();
        assert_eq!(retry_renames.len(), 1);
        assert!(dir_entries(&src).is_empty());
        assert_eq!(
            dir_entries(&dst),
            vec![
                "IMG.ARW",
                "IMG.ARW.a1b2c3.rrdata",
                "IMG.ARW.rrdata",
                "IMG.xmp",
            ]
        );
    }

    #[test]
    fn cross_fs_move_keeps_a_sidecar_changed_during_image_copy() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src");
        let dst = dir.path().join("dst");
        fs::create_dir(&src).unwrap();
        fs::create_dir(&dst).unwrap();
        let image = src.join("IMG.ARW");
        let sidecar = src.join("IMG.ARW.rrdata");
        fs::write(&image, b"raw").unwrap();
        fs::write(&sidecar, b"old edit").unwrap();

        let (renames, result) = move_files_on_disk_with_ops(
            &[p(&image)],
            &p(&dst),
            |_, _| Err(std::io::Error::other("EXDEV")),
            |from, to| {
                if from == image {
                    fs::write(&sidecar, b"new edit")?;
                }
                fs::copy(from, to).map(|_| ())
            },
        );

        assert_eq!(result, Ok(()));
        assert_eq!(renames.len(), 1);
        assert!(!sidecar.exists() && !image.exists());
        assert_eq!(fs::read(dst.join("IMG.ARW.rrdata")).unwrap(), b"new edit");
        assert_eq!(fs::read(dst.join("IMG.ARW")).unwrap(), b"raw");
    }

    #[test]
    fn cross_fs_move_failure_keeps_the_only_remaining_sidecar() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src");
        let dst = dir.path().join("dst");
        fs::create_dir(&src).unwrap();
        fs::create_dir(&dst).unwrap();
        let image = src.join("IMG.ARW");
        let sidecar = src.join("IMG.ARW.rrdata");
        fs::write(&image, b"raw").unwrap();
        fs::write(&sidecar, b"edit").unwrap();

        let (renames, result) = move_files_on_disk_with_ops(
            &[p(&image)],
            &p(&dst),
            |_, _| Err(std::io::Error::other("EXDEV")),
            |from, to| {
                if from == image {
                    fs::remove_file(&sidecar)?;
                    return Err(std::io::Error::other("disk full"));
                }
                fs::copy(from, to).map(|_| ())
            },
        );

        assert!(result.is_err());
        assert!(renames.is_empty());
        assert_eq!(fs::read(dst.join("IMG.ARW.rrdata")).unwrap(), b"edit");
    }

    #[test]
    fn cross_fs_move_plans_transitively_shared_xmps_in_one_bundle() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src");
        let dst = dir.path().join("dst");
        fs::create_dir(&src).unwrap();
        fs::create_dir(&dst).unwrap();
        let images = ["IMG.CR2", "IMG.CR2.jpg.jpg", "IMG.CR2.jpg"];
        let sidecars = ["IMG.CR2.xmp", "IMG.CR2.jpg.xmp"];
        for name in images.into_iter().chain(sidecars) {
            fs::write(src.join(name), name).unwrap();
        }

        let (renames, result) = move_files_on_disk_with_ops(
            &images.map(|name| p(&src.join(name))),
            &p(&dst),
            |_, _| Err(std::io::Error::other("EXDEV")),
            |from, to| {
                if from == src.join(images[1]) {
                    return Err(std::io::Error::other("disk full"));
                }
                fs::copy(from, to).map(|_| ())
            },
        );

        assert!(result.is_err());
        assert!(renames.is_empty());
        for name in images.into_iter().chain(sidecars) {
            assert_eq!(fs::read_to_string(src.join(name)).unwrap(), name);
        }
    }

    #[test]
    fn cross_fs_move_resumes_after_sidecar_publication_was_interrupted() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src");
        let dst = dir.path().join("dst");
        fs::create_dir(&src).unwrap();
        fs::create_dir(&dst).unwrap();
        let image = src.join("IMG.ARW");
        fs::write(&image, b"raw").unwrap();
        fs::write(src.join("IMG.ARW.rrdata"), b"edit").unwrap();
        fs::write(dst.join("IMG.ARW.rrdata"), b"edit").unwrap();
        fs::write(dst.join(".tmp_staging"), b"incomplete copy").unwrap();

        let (renames, result) = move_files_on_disk_with_ops(
            &[p(&image)],
            &p(&dst),
            |_, _| Err(std::io::Error::other("EXDEV")),
            |from, to| fs::copy(from, to).map(|_| ()),
        );

        result.unwrap();
        assert_eq!(renames.len(), 1);
        assert!(dir_entries(&src).is_empty());
        assert_eq!(fs::read(dst.join("IMG.ARW.rrdata")).unwrap(), b"edit");
        assert_eq!(fs::read(dst.join("IMG.ARW")).unwrap(), b"raw");
    }

    #[cfg(unix)]
    #[test]
    fn move_refuses_to_overwrite_a_dangling_destination_symlink() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src");
        let dst = dir.path().join("dst");
        fs::create_dir(&src).unwrap();
        fs::create_dir(&dst).unwrap();
        let image = src.join("IMG.ARW");
        let occupied = dst.join("IMG.ARW");
        fs::write(&image, b"raw").unwrap();
        std::os::unix::fs::symlink("missing", &occupied).unwrap();

        assert!(move_files_on_disk(&[p(&image)], &p(&dst)).is_err());
        assert_eq!(fs::read(&image).unwrap(), b"raw");
        assert_eq!(fs::read_link(&occupied).unwrap(), Path::new("missing"));
    }

    #[cfg(unix)]
    #[test]
    fn move_preserves_the_only_file_when_the_source_folder_becomes_a_destination_alias() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src");
        let dst = dir.path().join("dst");
        fs::create_dir(&src).unwrap();
        fs::create_dir(&dst).unwrap();
        let image = src.join("IMG.ARW");
        fs::write(&image, b"raw").unwrap();

        let (renames, result) = move_files_on_disk_with_ops(
            &[p(&image)],
            &p(&dst),
            |from, to| {
                fs::hard_link(from, to)?;
                // Simulate another process replacing the source directory
                // with a symlink after publication.
                fs::remove_file(from)?;
                fs::remove_dir(&src)?;
                std::os::unix::fs::symlink(&dst, &src)
            },
            |_, _| panic!("file was published by hard link"),
        );

        assert!(result.is_err());
        assert!(renames.is_empty());
        assert_eq!(fs::read(dst.join("IMG.ARW")).unwrap(), b"raw");
    }

    #[test]
    fn overlapping_moves_wait_for_the_source_cleanup_to_finish() {
        use std::{sync::mpsc, thread, time::Duration};
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src");
        let dst = dir.path().join("dst");
        let other = dir.path().join("other");
        for folder in [&src, &dst, &other] {
            fs::create_dir(folder).unwrap();
        }
        let image = src.join("IMG.ARW");
        fs::write(&image, b"original").unwrap();
        let (copying, started) = mpsc::channel();
        let (resume, release) = mpsc::channel();
        let (enter, entering) = mpsc::channel();
        let (done, finished) = mpsc::channel();

        thread::scope(|scope| {
            let first = scope.spawn(|| {
                move_files_on_disk_with_ops(
                    &[p(&image)],
                    &p(&dst),
                    |_, _| Err(std::io::Error::other("EXDEV")),
                    move |from, to| {
                        copying.send(()).unwrap();
                        release.recv().unwrap();
                        fs::copy(from, to).map(|_| ())
                    },
                )
            });
            started.recv().unwrap();
            let image = &image;
            let other = &other;
            scope.spawn(move || {
                enter.send(()).unwrap();
                let result = move_files_on_disk(&[p(image)], &p(other));
                done.send(result).unwrap();
            });
            entering.recv().unwrap();
            let early = finished.recv_timeout(Duration::from_millis(150));
            resume.send(()).unwrap();
            let (_, first_result) = first.join().unwrap();
            assert!(matches!(early, Err(mpsc::RecvTimeoutError::Timeout)));
            first_result.unwrap();
            assert!(finished.recv().unwrap().is_err());
            assert_eq!(fs::read(dst.join("IMG.ARW")).unwrap(), b"original");
            assert!(!other.join("IMG.ARW").exists());
        });
    }

    #[test]
    fn move_receipt_refuses_replacement_after_destination_verification() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source.ARW");
        let dest = dir.path().join("dest.ARW");
        let receipts = dir.path().join("receipts");
        fs::write(&source, b"photo").unwrap();
        fs::hard_link(&source, &dest).unwrap();
        let member = PlannedMove {
            source: source.clone(),
            dest: dest.clone(),
            retain_source: false,
            is_image: true,
            published: Some(move_file_stamp(&dest).unwrap()),
        };
        let (_, verified) = verify_published_move(&member).unwrap();
        fs::rename(&dest, dir.path().join("published.ARW")).unwrap();
        fs::write(&dest, b"replacement").unwrap();

        assert!(record_move_receipt(&receipts, &source, &dest, &verified).is_err());
        assert!(!receipt_path(&receipts, &source, &dest).exists());
        assert!(!matches_move_receipt(&receipts, &source, &dest));
        assert_eq!(fs::read(&source).unwrap(), b"photo");
    }

    #[cfg(unix)]
    #[test]
    fn same_volume_move_journals_pre_epoch_timestamps() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src");
        let dst = dir.path().join("dst");
        let receipts = dir.path().join("receipts");
        fs::create_dir(&src).unwrap();
        fs::create_dir(&dst).unwrap();
        let source = src.join("old.ARW");
        let dest = dst.join("old.ARW");
        let modified = std::time::UNIX_EPOCH - std::time::Duration::new(86_399, 876_543_211);
        fs::write(&source, b"old photo").unwrap();
        fs::set_times(&source, fs::FileTimes::new().set_modified(modified)).unwrap();
        assert!(fs::metadata(&source).unwrap().modified().unwrap() < std::time::UNIX_EPOCH);

        let (moved, result) = with_move_lock(|| {
            move_files_locked(
                &[p(&source)],
                &p(&dst),
                Some(&receipts),
                |a, b| fs::hard_link(a, b),
                |_, _| panic!("same-volume move should use a hard link"),
            )
        })
        .unwrap();
        result.unwrap();
        assert_eq!(moved, HashMap::from([(p(&source), p(&dest))]));
        assert!(matches_move_receipt(&receipts, &source, &dest));
        assert_eq!(fs::read(dest).unwrap(), b"old photo");
    }

    #[test]
    fn move_retries_require_a_receipt_for_the_same_destination_file() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src");
        let dst = dir.path().join("dst");
        let receipts = dir.path().join("receipts");
        fs::create_dir(&src).unwrap();
        fs::create_dir(&dst).unwrap();
        let completed = src.join("already.ARW");
        let stale = src.join("unrelated.rrproj");
        let replaced = src.join("replaced.ARW");

        for path in [&completed, &replaced] {
            fs::write(path, b"original photo").unwrap();
            let (_, result) = with_move_lock(|| {
                move_files_locked(
                    &[p(path)],
                    &p(&dst),
                    Some(&receipts),
                    |from, to| fs::hard_link(from, to),
                    |from, to| fs::copy(from, to).map(|_| ()),
                )
            })
            .unwrap();
            result.unwrap();
        }
        let replaced_dest = dst.join("replaced.ARW");
        fs::rename(&replaced_dest, dst.join("saved-original.ARW")).unwrap();
        fs::write(&replaced_dest, b"original photo").unwrap();
        fs::write(dst.join("unrelated.rrproj"), b"unrelated project").unwrap();

        let mut album = p(&completed);
        let outcome = move_files_and_update_references(
            &[p(&completed), p(&stale), p(&replaced)],
            &p(&dst),
            &receipts,
            |moved| {
                if let Some(new_path) = moved.get(&album) {
                    album = new_path.clone();
                }
                Ok(())
            },
        )
        .unwrap();
        assert!(outcome.error.is_none());
        assert_eq!(
            outcome.moved,
            HashMap::from([(p(&completed), p(&dst.join("already.ARW")))])
        );
        assert_eq!(album, p(&dst.join("already.ARW")));
        assert_eq!(
            fs::read(dst.join("unrelated.rrproj")).unwrap(),
            b"unrelated project"
        );
    }

    #[test]
    fn move_retains_source_bundle_when_a_receipt_cannot_be_saved() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src");
        let dst = dir.path().join("dst");
        let receipts = dir.path().join("receipts");
        fs::create_dir(&src).unwrap();
        fs::create_dir(&dst).unwrap();
        fs::write(&receipts, b"not a directory").unwrap();
        let source = src.join("photo.ARW");
        let sidecar = src.join("photo.ARW.rrdata");
        fs::write(&source, b"photo").unwrap();
        fs::write(&sidecar, b"edits").unwrap();

        let outcome = move_files_and_update_references(&[p(&source)], &p(&dst), &receipts, |_| {
            panic!("no completed move to reconcile")
        })
        .unwrap();
        assert!(outcome.error.unwrap().contains("Cannot record move"));
        assert!(outcome.moved.is_empty());
        assert_eq!(fs::read(source).unwrap(), b"photo");
        assert_eq!(fs::read(sidecar).unwrap(), b"edits");
    }

    #[test]
    fn opposing_moves_apply_path_updates_in_disk_order() {
        use std::{sync::mpsc, thread, time::Duration};
        let dir = tempfile::tempdir().unwrap();
        let original = dir.path().join("src/IMG.ARW");
        let published = dir.path().join("dst/IMG.ARW");
        let src = original.parent().unwrap();
        let dst = published.parent().unwrap();
        fs::create_dir(src).unwrap();
        fs::create_dir(dst).unwrap();
        fs::write(&original, b"photo").unwrap();

        let album_path = Mutex::new(p(&original));
        let receipts = dir.path().join("receipts");
        let receipts = &receipts;
        let update = |renames: &HashMap<String, String>| {
            let mut path = album_path.lock().unwrap();
            if let Some(moved_to) = renames.get(&*path) {
                *path = moved_to.clone();
            }
            Ok(())
        };
        let (entered, first_update) = mpsc::channel();
        let (resume, release) = mpsc::channel();
        let (attempted, second_move) = mpsc::channel();
        let (done, second_update) = mpsc::channel();

        thread::scope(|scope| {
            let first = scope.spawn(|| {
                move_files_and_update_references(
                    &[p(&original)],
                    &p(dst),
                    receipts,
                    move |renames| {
                        entered.send(()).unwrap();
                        release.recv().unwrap();
                        update(renames)
                    },
                )
            });
            first_update.recv().unwrap();
            let published = &published;
            scope.spawn(move || {
                attempted.send(()).unwrap();
                let result =
                    move_files_and_update_references(&[p(published)], &p(src), receipts, update);
                done.send(result).unwrap();
            });
            second_move.recv().unwrap();
            let early = second_update.recv_timeout(Duration::from_millis(150));
            resume.send(()).unwrap();
            assert!(first.join().unwrap().unwrap().error.is_none());
            assert!(matches!(early, Err(mpsc::RecvTimeoutError::Timeout)));
            assert!(second_update.recv().unwrap().unwrap().error.is_none());
        });

        assert_eq!(*album_path.lock().unwrap(), p(&original));
        assert!(original.is_file());
        assert!(!published.exists());
    }
}

/// In a RAW+JPEG pair the raw owns `IMG.xmp` and the JPEG uses `IMG.JPG.xmp`.
/// Deleting or moving the raw takes `IMG.xmp` with it; the JPEG never does.
#[cfg(test)]
mod pair_xmp_follows_raw_tests {
    use super::*;

    fn p(path: &Path) -> String {
        path.to_string_lossy().into_owned()
    }

    fn folder(names: &[&str]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for name in names {
            fs::write(dir.path().join(name), format!("body-{name}")).unwrap();
        }
        dir
    }

    fn deleted(root: &Path, selected: &[&str]) -> Vec<String> {
        let paths = selected.iter().map(|name| p(&root.join(name))).collect();
        let (files, _) = plan_file_deletions(paths).unwrap();
        let mut names: Vec<String> = files
            .iter()
            .map(|file| file.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    const PAIR: [&str; 5] = [
        "IMG.ARW",
        "IMG.JPG",
        "IMG.xmp",
        "IMG.JPG.xmp",
        "IMG.ARW.xmp",
    ];

    #[test]
    fn deleting_the_raw_trashes_img_xmp_and_keeps_the_jpegs_files() {
        let dir = folder(&PAIR);
        assert_eq!(
            deleted(dir.path(), &["IMG.ARW"]),
            vec!["IMG.ARW", "IMG.ARW.xmp", "IMG.xmp"]
        );
    }

    #[test]
    fn deleting_the_jpeg_keeps_img_xmp_for_the_raw() {
        let dir = folder(&PAIR);
        assert_eq!(
            deleted(dir.path(), &["IMG.JPG"]),
            vec!["IMG.JPG", "IMG.JPG.xmp"]
        );
    }

    #[test]
    fn deleting_both_takes_every_file_once() {
        let dir = folder(&PAIR);
        assert_eq!(
            deleted(dir.path(), &["IMG.ARW", "IMG.JPG"]),
            vec![
                "IMG.ARW",
                "IMG.ARW.xmp",
                "IMG.JPG",
                "IMG.JPG.xmp",
                "IMG.xmp"
            ]
        );
    }

    #[test]
    fn upper_case_xmp_extension_follows_the_raw_too() {
        let dir = folder(&["IMG.NEF", "IMG.png", "IMG.XMP", "IMG.png.XMP"]);
        assert_eq!(
            deleted(dir.path(), &["IMG.NEF"]),
            vec!["IMG.NEF", "IMG.XMP"]
        );
        assert_eq!(
            deleted(dir.path(), &["IMG.png"]),
            vec!["IMG.png", "IMG.png.XMP"]
        );
    }

    #[test]
    fn a_second_raw_of_the_same_stem_keeps_img_xmp() {
        let dir = folder(&["IMG.ARW", "IMG.DNG", "IMG.JPG", "IMG.xmp"]);
        assert_eq!(deleted(dir.path(), &["IMG.ARW"]), vec!["IMG.ARW"]);
        assert_eq!(
            deleted(dir.path(), &["IMG.ARW", "IMG.DNG"]),
            vec!["IMG.ARW", "IMG.DNG", "IMG.xmp"]
        );
    }

    #[test]
    fn a_photo_whose_name_differs_only_in_case_keeps_the_xmp() {
        // On a case-insensitive mount `img.jpg` may still share `IMG.xmp`.
        let dir = folder(&["IMG.ARW", "img.jpg", "IMG.xmp"]);
        assert_eq!(deleted(dir.path(), &["IMG.ARW"]), vec!["IMG.ARW"]);
    }

    #[test]
    fn a_file_in_a_format_this_build_does_not_know_keeps_the_xmp() {
        let dir = folder(&["IMG.ARW", "IMG.zzz", "IMG.xmp"]);
        assert_eq!(deleted(dir.path(), &["IMG.ARW"]), vec!["IMG.ARW"]);
    }

    #[test]
    fn lone_files_and_darktable_names_behave_as_before() {
        let dir = folder(&[
            "A.JPG",
            "A.xmp",
            "B.ARW",
            "B.xmp",
            "C.ARW",
            "C.ARW.xmp",
            "C.JPG",
            "D.JPG",
            "D.JPG.xmp",
            "D.ARW",
        ]);
        assert_eq!(deleted(dir.path(), &["A.JPG"]), vec!["A.JPG", "A.xmp"]);
        assert_eq!(deleted(dir.path(), &["B.ARW"]), vec!["B.ARW", "B.xmp"]);
        assert_eq!(deleted(dir.path(), &["C.ARW"]), vec!["C.ARW", "C.ARW.xmp"]);
        assert_eq!(deleted(dir.path(), &["D.JPG"]), vec!["D.JPG", "D.JPG.xmp"]);
    }

    #[test]
    fn an_unrelated_photos_xmp_is_never_planned() {
        let dir = folder(&["IMG.ARW", "IMG.JPG", "IMG.xmp", "IMG2.ARW", "IMG2.xmp"]);
        assert_eq!(
            deleted(dir.path(), &["IMG.ARW"]),
            vec!["IMG.ARW", "IMG.xmp"]
        );
    }

    fn moved(names: &[&str], selected: &[&str]) -> (tempfile::TempDir, PathBuf, PathBuf) {
        let dir = folder(names);
        let src = dir.path().to_path_buf();
        let dst = dir.path().join("dst");
        fs::create_dir_all(&dst).unwrap();
        let paths: Vec<String> = selected.iter().map(|name| p(&src.join(name))).collect();
        move_files_on_disk(&paths, &p(&dst)).unwrap();
        (dir, src, dst)
    }

    fn names(folder: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(folder)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|entry| entry.path().is_file())
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn moving_the_raw_takes_img_xmp_and_the_jpeg_keeps_its_own() {
        let (_dir, src, dst) = moved(&PAIR, &["IMG.ARW"]);
        assert_eq!(names(&dst), vec!["IMG.ARW", "IMG.ARW.xmp", "IMG.xmp"]);
        assert_eq!(names(&src), vec!["IMG.JPG", "IMG.JPG.xmp"]);
        assert_eq!(
            fs::read_to_string(dst.join("IMG.xmp")).unwrap(),
            "body-IMG.xmp"
        );
    }

    #[test]
    fn moving_only_the_jpeg_never_takes_img_xmp() {
        let (_dir, src, dst) = moved(&PAIR, &["IMG.JPG"]);
        assert_eq!(names(&dst), vec!["IMG.JPG", "IMG.JPG.xmp"]);
        assert_eq!(names(&src), vec!["IMG.ARW", "IMG.ARW.xmp", "IMG.xmp"]);
        assert_eq!(
            fs::read_to_string(src.join("IMG.xmp")).unwrap(),
            "body-IMG.xmp"
        );
    }

    #[test]
    fn moving_both_moves_every_file_once() {
        let (_dir, src, dst) = moved(&PAIR, &["IMG.ARW", "IMG.JPG"]);
        assert!(names(&src).is_empty());
        assert_eq!(
            names(&dst),
            vec![
                "IMG.ARW",
                "IMG.ARW.xmp",
                "IMG.JPG",
                "IMG.JPG.xmp",
                "IMG.xmp"
            ]
        );
    }

    #[test]
    fn moving_the_jpeg_then_the_raw_to_one_folder_does_not_collide() {
        let dir = folder(&PAIR);
        let src = dir.path();
        let dst = src.join("dst");
        fs::create_dir_all(&dst).unwrap();
        move_files_on_disk(&[p(&src.join("IMG.JPG"))], &p(&dst)).unwrap();
        move_files_on_disk(&[p(&src.join("IMG.ARW"))], &p(&dst)).unwrap();
        assert!(names(src).is_empty());
        assert_eq!(names(&dst).len(), 5);
    }

    #[test]
    fn moving_one_of_two_raws_leaves_img_xmp_with_the_other() {
        let (_dir, src, dst) = moved(&["IMG.ARW", "IMG.DNG", "IMG.JPG", "IMG.xmp"], &["IMG.ARW"]);
        assert_eq!(names(&src), vec!["IMG.DNG", "IMG.JPG", "IMG.xmp"]);
        assert_eq!(names(&dst), vec!["IMG.ARW", "IMG.xmp"]);
    }

    #[test]
    fn lone_files_move_their_xmp_as_before() {
        let (_dir, src, dst) = moved(
            &[
                "A.JPG",
                "A.xmp",
                "B.ARW",
                "B.xmp",
                "C.ARW",
                "C.ARW.xmp",
                "C.JPG",
            ],
            &["A.JPG", "B.ARW", "C.ARW"],
        );
        assert_eq!(names(&src), vec!["C.JPG"]);
        assert_eq!(
            names(&dst),
            vec!["A.JPG", "A.xmp", "B.ARW", "B.xmp", "C.ARW", "C.ARW.xmp"]
        );
    }

    #[test]
    fn a_jpeg_beside_an_unrelated_raw_is_still_lone() {
        let (_dir, src, dst) = moved(&["IMG.JPG", "IMG.xmp", "IMG2.ARW"], &["IMG.JPG"]);
        assert_eq!(names(&src), vec!["IMG2.ARW"]);
        assert_eq!(names(&dst), vec!["IMG.JPG", "IMG.xmp"]);
    }
}

// Items moved out of the upstream file (shrink B2b, #512).
use crate::library::albums::sync_album_path_changes;
use crate::library::file_ops::{is_exclusive_rename_unsupported, read_file_mapped, sync_file};
use crate::library::rapidroom_delete::{self, DeleteOutcome};
use crate::library::sidecars::is_virtual_copy_id;
use memmap2::Mmap;
use std::io::Write;
#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
use std::process::Command;

/// Header parsers jump around a file. Without this hint the kernel reads ahead
/// of each small read, and on a network share later reads of other parts of
/// the file trigger read-ahead of megabytes of raw data.
pub fn advise_random_access(file: &fs::File) {
    #[cfg(target_os = "linux")]
    unsafe {
        use std::os::fd::AsRawFd;
        libc::posix_fadvise(file.as_raw_fd(), 0, 0, libc::POSIX_FADV_RANDOM);
    }
    #[cfg(not(target_os = "linux"))]
    let _ = file;
}
/// True when `path`'s folder is on a network share. Remembered per folder,
/// since the check resolves the path and reads the mount table.
pub fn on_network_share(path: &Path) -> bool {
    use std::collections::HashMap;
    use std::sync::{LazyLock, Mutex, PoisonError};
    static FOLDERS: LazyLock<Mutex<HashMap<PathBuf, bool>>> = LazyLock::new(Default::default);
    let Some(folder) = path.parent() else {
        return false;
    };
    let cached = FOLDERS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(folder)
        .copied();
    cached.unwrap_or_else(|| {
        let network = crate::library::linux_mounts::is_network_path(folder);
        let mut folders = FOLDERS.lock().unwrap_or_else(PoisonError::into_inner);
        if folders.len() >= 256 {
            folders.clear();
        }
        folders.insert(folder.to_path_buf(), network);
        network
    })
}
/// A whole file: mapped on a local disk, or read into memory on a network
/// share, where a mapped page the share fails to deliver (a timeout on a soft
/// mount, a file truncated by another client) kills the app with SIGBUS.
pub enum SourceBytes {
    Mapped(Mmap),
    Read(Vec<u8>),
}
impl std::ops::Deref for SourceBytes {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        match self {
            Self::Mapped(mmap) => mmap,
            Self::Read(bytes) => bytes,
        }
    }
}
impl AsRef<[u8]> for SourceBytes {
    fn as_ref(&self) -> &[u8] {
        self
    }
}
/// A file on a network share, read into memory. A video stays empty: a long one does not fit, and
/// nothing looks at its bytes, because ffmpeg opens the file itself.
pub(super) fn read_share_file(path: &Path, mut file: &fs::File) -> std::io::Result<Vec<u8>> {
    if crate::decode::formats::is_video_file(path) {
        return Ok(Vec::new());
    }
    let mut bytes = Vec::with_capacity(usize::try_from(file.metadata()?.len()).unwrap_or(0));
    std::io::Read::read_to_end(&mut file, &mut bytes)?;
    Ok(bytes)
}
#[cfg(test)]
#[test]
fn a_video_on_a_share_is_not_read_into_memory() {
    let dir = tempfile::tempdir().unwrap();
    for (name, read) in [("clip.MP4", &b""[..]), ("photo.JPG", &b"every byte"[..])] {
        let path = dir.path().join(name);
        fs::write(&path, b"every byte").unwrap();
        let file = fs::File::open(&path).unwrap();
        assert_eq!(read_share_file(&path, &file).unwrap(), read, "{name}");
    }
}
/// The whole file, falling back to a plain read when it cannot be mapped.
pub fn read_source_bytes(path: &Path) -> std::io::Result<SourceBytes> {
    match read_file_mapped(path) {
        Ok(bytes) => Ok(bytes),
        Err(e) => {
            log::warn!("Fallback read for {}: {}", path.display(), e);
            fs::read(path).map(SourceBytes::Read)
        }
    }
}
/// A hidden temporary file in `dir` for a new output; the umask decides its final mode.
pub fn new_output_tempfile(
    dir: &Path,
    prefix: &str,
    suffix: &str,
) -> std::io::Result<tempfile::NamedTempFile> {
    // A job queued while the drive was there may finish after it is gone.
    crate::library::offline::refuse_offline_write(dir)?;
    let mut builder = tempfile::Builder::new();
    builder.prefix(prefix).suffix(suffix);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(fs::Permissions::from_mode(0o666));
    }
    builder.tempfile_in(dir)
}
/// The XMP files of a folder, in lower case and without `.xmp`. A new photo must not get a name
/// that one of them fits: it would read that file's values and write its own into it.
#[derive(Default)]
pub struct XmpNames(HashSet<String>);

impl XmpNames {
    pub fn read(folder: &Path) -> std::io::Result<Self> {
        let mut names = Self::default();
        for entry in fs::read_dir(folder)? {
            if let Some(name) = entry?.file_name().to_str() {
                names.add(&name.to_lowercase());
            }
        }
        Ok(names)
    }

    fn add(&mut self, lower_case_name: &str) {
        if let Some(name) = lower_case_name.strip_suffix(".xmp") {
            self.0.insert(name.to_owned());
        }
    }

    /// `<stem>.xmp` or `<stem>.<ext>.xmp` is there.
    pub fn fit(&self, stem: &str, extension: &str) -> bool {
        self.0.contains(&stem.to_lowercase())
            || self
                .0
                .contains(&format!("{stem}.{extension}").to_lowercase())
    }
}

/// Moves `temporary` to the first free `<stem>.<ext>`, `<stem>_1.<ext>`, ... in `dir`. Never
/// replaces a file, and skips a name that already has a `.rrdata`, `.rrexif` or `.xmp` sidecar, so
/// a new file never picks up another photo's edits.
pub fn persist_unique_output(
    mut temporary: tempfile::NamedTempFile,
    dir: &Path,
    stem: &str,
    extension: &str,
) -> std::io::Result<PathBuf> {
    use std::io;

    let mut sidecar_sources = HashSet::new();
    let mut xmp_names = XmpNames::default();
    for entry in fs::read_dir(dir)? {
        let name = entry?.file_name();
        if let Some(name) = name.to_str() {
            let name = name.to_lowercase();
            xmp_names.add(&name);
            let source = parse_sidecar_name(&name)
                .map(|(source, _)| source)
                .or_else(|| name.strip_suffix(".rrexif"));
            if let Some(source) = source {
                sidecar_sources.insert(source.to_owned());
            }
        }
    }

    let mut counter = 0_u64;
    loop {
        let stem = if counter == 0 {
            stem.to_owned()
        } else {
            format!("{stem}_{counter}")
        };
        let name = format!("{stem}.{extension}");
        let path = dir.join(&name);
        let mut has_sidecar =
            sidecar_sources.contains(&name.to_lowercase()) || xmp_names.fit(&stem, extension);
        for suffix in [".rrdata", ".rrexif"] {
            if has_sidecar {
                break;
            }
            let mut sidecar = path.as_os_str().to_owned();
            sidecar.push(suffix);
            has_sidecar = Path::new(&sidecar).try_exists()?;
        }
        if !has_sidecar {
            crate::integrations::edit_in::record_app_output(&path);
            match temporary.persist_noclobber(&path) {
                Ok(_) => return Ok(path),
                Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => {
                    temporary = error.file;
                }
                Err(error) if is_exclusive_rename_unsupported(&error.error) => {
                    temporary = error.file;
                    match fs::OpenOptions::new()
                        .write(true)
                        .create_new(true)
                        .open(&path)
                    {
                        Ok(_) => {
                            if let Err(error) = temporary.persist(&path) {
                                let _ = fs::remove_file(&path);
                                return Err(error.error);
                            }
                            return Ok(path);
                        }
                        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                        Err(error) => return Err(error),
                    }
                }
                Err(error) => return Err(error.error),
            }
        }
        counter = counter
            .checked_add(1)
            .ok_or_else(|| io::Error::other("No available output filename"))?;
    }
}
pub fn write_file_atomic_unmerged(path: &Path, contents: &[u8]) -> std::io::Result<()> {
    if is_card_read_only_path(path) {
        return Err(card_read_only_io_error());
    }
    crate::library::offline::refuse_offline_write(path)?;
    if path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("rrdata"))
    {
        crate::metadata::sidecar::refuse_unreadable_overwrite(path)?;
    }
    let target = match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => fs::canonicalize(path)?,
        _ => path.to_path_buf(),
    };
    if is_card_read_only_path(&target) {
        return Err(card_read_only_io_error());
    }
    crate::library::offline::refuse_offline_write(&target)?;
    let dir = target
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut tmp = tempfile::Builder::new()
        .prefix(".rr-")
        .suffix(".tmp")
        .tempfile_in(dir)?;
    tmp.write_all(contents)?;
    match fs::metadata(&target) {
        Ok(existing) => fs::set_permissions(tmp.path(), existing.permissions())?,
        #[cfg(unix)]
        Err(_) => {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(tmp.path(), fs::Permissions::from_mode(0o644))?;
        }
        #[cfg(not(unix))]
        Err(_) => {}
    }
    sync_file(tmp.as_file())?;

    let mut tmp = tmp.into_temp_path();
    let mut attempt = 0;
    loop {
        match tmp.persist(&target) {
            Ok(()) => return Ok(()),
            Err(e) if attempt < 5 && e.error.kind() == std::io::ErrorKind::PermissionDenied => {
                tmp = e.path;
                attempt += 1;
                std::thread::sleep(std::time::Duration::from_millis(20 << attempt));
            }
            Err(e) => return Err(e.error),
        }
    }
}
#[cfg(test)]
pub(crate) fn duplicate_file_on_disk(path: &str) -> Result<String, String> {
    self::duplicate_file_on_disk_with(path, None)
}
/// The files that move or are deleted with a photo. In a RAW+JPEG pair the
/// raw owns `IMG.xmp` (the JPEG uses `IMG.JPG.xmp`), so the JPEG leaves it
/// behind and only the raw takes it along.
pub(crate) fn find_files_owned_by_photo(source_image_path: &Path) -> Result<Vec<PathBuf>, String> {
    associated_files(source_image_path, true, None)
}
/// Like `find_files_owned_by_photo`, for a caller that already listed the photo's folder with
/// `list_files_in`. Looking up many photos of one folder then costs one directory read, not one each.
pub(crate) fn find_files_owned_by_photo_in(
    source_image_path: &Path,
    folder_files: &[PathBuf],
) -> Result<Vec<PathBuf>, String> {
    associated_files(source_image_path, true, Some(folder_files))
}
/// The regular files directly inside `dir`, including symlinks to files. The entry type comes from
/// the directory listing itself, so only symlinks (and entries whose type the listing lacks) cost a
/// `stat`; on a network share that is one round trip per entry saved.
pub(crate) fn list_files_in(dir: &Path) -> Vec<PathBuf> {
    fs::read_dir(dir)
        .map(|entries| {
            entries
                .filter_map(Result::ok)
                .filter(|entry| match entry.file_type() {
                    Ok(kind) if kind.is_file() => true,
                    Ok(kind) if kind.is_dir() => false,
                    _ => entry.path().is_file(),
                })
                .map(|entry| entry.path())
                .collect()
        })
        .unwrap_or_default()
}
pub(super) fn associated_files(
    source_image_path: &Path,
    raw_owns_pair_xmp: bool,
    folder_files: Option<&[PathBuf]>,
) -> Result<Vec<PathBuf>, String> {
    let mut associated_files = vec![source_image_path.to_path_buf()];
    if is_video_project_file(source_image_path) {
        return Ok(associated_files);
    }

    let mut rrexif_name = source_image_path
        .file_name()
        .unwrap_or_default()
        .to_os_string();
    rrexif_name.push(".rrexif");
    let rrexif_path = source_image_path.with_file_name(rrexif_name);

    let has_rrexif = match folder_files {
        Some(files) => files.contains(&rrexif_path),
        None => rrexif_path.exists(),
    };
    if has_rrexif {
        associated_files.push(rrexif_path);
    }

    let parent_dir = source_image_path
        .parent()
        .ok_or("Could not determine parent directory")?;
    let source_os_filename = source_image_path
        .file_name()
        .ok_or("Could not get source filename")?;
    let source_filename = source_os_filename.to_string_lossy();
    let source_stem = source_image_path.file_stem();

    let mut stem_xmps = Vec::new();
    let mut raw_pair_member = false;
    let listed;
    let folder_files = match folder_files {
        Some(files) => files,
        None => {
            listed = list_files_in(parent_dir);
            &listed
        }
    };
    for entry_path in folder_files.iter().cloned() {
        let entry_os_filename = entry_path.file_name().unwrap_or_default().to_os_string();
        let entry_filename = entry_os_filename.to_string_lossy();

        // `<name>.rrdata` or `<name>.<virtual copy id>.rrdata`, never another
        // image's edits such as `IMG.CR2.jpg.rrdata`.
        let is_sidecar = entry_filename
            .strip_prefix(&*source_filename)
            .and_then(|rest| {
                rest.strip_suffix(".rrdata")
                    .or_else(|| rest.strip_suffix(".rrhistory"))
            })
            .is_some_and(|rest| {
                rest.is_empty() || rest.strip_prefix('.').is_some_and(is_virtual_copy_id)
            });
        // `<stem>.xmp`/`.XMP` or `<name>.xmp`/`.XMP` sidecars.
        let is_xmp = crate::metadata::xmp::is_xmp_sidecar_path(&entry_path)
            && (entry_path.file_stem() == Some(source_os_filename)
                || (source_stem.is_some() && entry_path.file_stem() == source_stem));
        if raw_owns_pair_xmp
            && entry_path != source_image_path
            && source_stem.is_some()
            && entry_path.file_stem() == source_stem
            && crate::decode::formats::is_raw_file(&entry_path)
        {
            raw_pair_member = true;
        }
        if is_xmp && entry_path.file_stem() != Some(source_os_filename) {
            stem_xmps.push(entry_path);
        } else if is_sidecar
            || is_xmp
            || crate::library::file_ops::is_video_companion_of(source_image_path, &entry_filename)
        {
            associated_files.push(entry_path);
        }
    }
    let source_is_pair_jpeg = raw_pair_member
        && source_stem != Some(source_os_filename)
        && !crate::decode::formats::is_raw_file(source_image_path);
    if !source_is_pair_jpeg {
        associated_files.extend(stem_xmps);
    }

    Ok(associated_files)
}
#[cfg(test)]
pub fn copy_files_blocking(
    source_paths: Vec<String>,
    destination_folder: String,
) -> Result<crate::library::file_transfer::TransferSummary, String> {
    self::copy_files_with_app(source_paths, destination_folder, None)
}
#[tauri::command]
pub fn instagram_export_folder(
    folder: Option<String>,
    create: bool,
    app_handle: AppHandle,
) -> Result<String, String> {
    let path = if let Some(folder) = folder.filter(|s| !s.trim().is_empty()) {
        PathBuf::from(folder)
    } else {
        app_handle
            .path()
            .picture_dir()
            .map_err(|e| e.to_string())?
            .join("Instagram")
            .join(chrono::Local::now().format("%Y-%m-%d").to_string())
    };
    if !path.is_absolute() {
        return Err("Export folder must be an absolute path".into());
    }
    if create {
        ensure_card_writable(&path)?;
        fs::create_dir_all(&path).map_err(|e| format!("Could not create export folder: {e}"))?;
    }
    Ok(path.to_string_lossy().into_owned())
}
#[tauri::command]
pub fn open_export_folder(path: String) -> Result<(), String> {
    let path = Path::new(&path);
    if !path.is_dir() {
        return Err("Export folder no longer exists".into());
    }
    #[cfg(target_os = "linux")]
    let mut command = Command::new("xdg-open");
    #[cfg(target_os = "macos")]
    let mut command = Command::new("open");
    #[cfg(target_os = "windows")]
    let mut command = Command::new("explorer");
    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    {
        command.arg(path).spawn().map_err(|e| e.to_string())?;
        Ok(())
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        Err("Opening an export folder is unavailable on this platform".into())
    }
}
/// Trashes the planned files and syncs albums for what actually went. Files the trash refused stay
/// on disk; the frontend asks before calling `delete_files_permanently` for them.
pub(super) fn trash_planned_files(
    app_handle: &AppHandle,
    files: Vec<PathBuf>,
    deletions: HashSet<String>,
) -> Result<DeleteOutcome, String> {
    if files.is_empty() {
        return Ok(DeleteOutcome::default());
    }
    let outcome =
        rapidroom_delete::trash_files(&files, &deletions, &rapidroom_delete::system_trash);
    let unfinished: HashSet<&String> = outcome.unfinished_requests.iter().collect();
    let finished: HashSet<String> = deletions
        .iter()
        .filter(|path| !unfinished.contains(path))
        .cloned()
        .collect();
    let deleted: Vec<PathBuf> = finished.iter().map(PathBuf::from).collect();
    crate::catalog::index::note_paths_deleted(&deleted);
    sync_album_path_changes(app_handle, None, Some(&finished), None);
    Ok(outcome)
}
/// What each delete choice would trash for these paths, for the delete dialog.
#[tauri::command(async)]
pub fn plan_delete_choices(
    paths: Vec<String>,
) -> Result<Vec<crate::library::delete_choices::ChoiceSummary>, String> {
    crate::metadata::xmp::settle_writes(&paths)?;
    let index = crate::export::derivatives::DerivativeIndex::load();
    crate::library::delete_choices::plan_all_choices(&paths, &index)
}
/// Trashes what the chosen delete choice plans, only if that is exactly the list the dialog showed.
#[tauri::command(async)]
pub fn delete_files_by_choice(
    paths: Vec<String>,
    choice: crate::library::delete_choices::DeleteChoice,
    expected_files: Vec<String>,
    app_handle: AppHandle,
) -> Result<DeleteOutcome, String> {
    // Immich photos go through the plain delete, which also trashes the remote asset.
    if paths
        .iter()
        .any(|path| crate::integrations::immich::is_remote(&parse_virtual_path(path).0))
    {
        return Err("Delete choices do not apply to Immich photos. Nothing was deleted.".into());
    }
    crate::library::sidecars::ensure_online(&paths)?;
    let _action = crate::library::rapidroom_file_actions::begin_removal(&expected_files)?;
    let index = crate::export::derivatives::DerivativeIndex::load();
    let plan = crate::library::delete_choices::confirm_delete_choice(
        &paths,
        choice,
        &expected_files,
        &index,
    )?;
    let files: Vec<PathBuf> = plan.files.iter().map(PathBuf::from).collect();
    let outcome = trash_planned_files(&app_handle, files.clone(), plan.deletions)?;
    let trashed: Vec<PathBuf> = files
        .into_iter()
        .filter(|file| {
            !outcome
                .not_trashed
                .contains(&file.to_string_lossy().into_owned())
        })
        .collect();
    crate::export::derivatives::forget(&trashed);
    Ok(outcome)
}
/// Permanent delete for the files the trash refused, after the user said yes.
/// `requests` are the paths from `unfinished_requests`; their albums are synced afterwards.
#[tauri::command(async)]
pub fn delete_files_permanently(
    files: Vec<String>,
    requests: Vec<String>,
    app_handle: AppHandle,
) -> Result<(), String> {
    let files: Vec<PathBuf> = files.into_iter().map(PathBuf::from).collect();
    for file in &files {
        if !rapidroom_delete::is_plain_absolute(file) {
            return Err(format!("Not a file path: {}", file.display()));
        }
        ensure_card_writable(file)?;
    }
    let _action = crate::library::rapidroom_file_actions::begin_removal(&files)?;
    let failed = rapidroom_delete::delete_permanently(&files);
    let failed_paths: Vec<PathBuf> = failed.iter().map(|(path, _)| path.clone()).collect();
    let requests: HashSet<String> = requests.into_iter().collect();
    let unfinished: HashSet<String> =
        rapidroom_delete::unfinished_requests(&requests, &failed_paths)
            .into_iter()
            .collect();
    let finished: HashSet<String> = requests.difference(&unfinished).cloned().collect();
    let deleted: Vec<PathBuf> = finished.iter().map(PathBuf::from).collect();
    crate::catalog::index::note_paths_deleted(&deleted);
    sync_album_path_changes(&app_handle, None, Some(&finished), None);
    match failed.first() {
        None => Ok(()),
        Some((path, error)) => Err(format!(
            "Could not delete {} item(s); first: {}: {error}",
            failed.len(),
            path.display()
        )),
    }
}
/// Which of these paths are on a network share (the delete dialog says so before deleting).
#[tauri::command(async)]
pub fn paths_on_network_share(paths: Vec<String>) -> bool {
    let mut checked = HashSet::new();
    paths.iter().any(|path| {
        let physical = parse_virtual_path(path).0;
        let dir = physical.parent().unwrap_or(&physical).to_path_buf();
        checked.insert(dir.clone()) && crate::library::linux_mounts::is_network_path(&dir)
    })
}

#[cfg(test)]
mod video_companion_tests {
    use super::*;

    #[test]
    fn companions_follow_video_moves_deletions_and_batch_renames() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src");
        let dst = dir.path().join("dst");
        fs::create_dir_all(&src).unwrap();
        fs::create_dir_all(&dst).unwrap();
        let p = |path: &Path| path.to_string_lossy().into_owned();
        let video = src.join("GX123456.MP4");
        assert!(crate::library::file_ops::is_video_companion_of(
            &src.join("gx123456.MP4"),
            "gl123456.LRV"
        ));
        assert!(!crate::library::file_ops::is_video_companion_of(
            &video,
            "GL123457.LRV"
        ));
        assert!(!crate::library::file_ops::is_video_companion_of(
            &src.join("GX123456.JPG"),
            "GL123456.LRV"
        ));
        for name in [
            "GX123456.MP4",
            "GX123456.LRV",
            "GX123456.THM",
            "GL123456.LRV",
        ] {
            fs::write(src.join(name), name).unwrap();
        }
        let owned = find_files_owned_by_photo(&video).unwrap();
        for name in ["GX123456.LRV", "GX123456.THM", "GL123456.LRV"] {
            assert!(owned.contains(&src.join(name)), "missing {name}");
        }

        move_files_on_disk(&[p(&video)], &p(&dst)).unwrap();
        for name in [
            "GX123456.MP4",
            "GX123456.LRV",
            "GX123456.THM",
            "GL123456.LRV",
        ] {
            assert!(dst.join(name).is_file(), "move left {name} behind");
            assert!(!src.join(name).exists());
        }
        let renamed = rename_files_on_disk(
            &[p(&dst.join("GX123456.MP4"))],
            "renamed",
            &RenameOptions::default(),
        )
        .unwrap();
        let destinations: HashSet<String> = renamed
            .files
            .iter()
            .map(|change| {
                Path::new(&change.to)
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        assert_eq!(
            destinations,
            HashSet::from([
                "renamed.MP4".to_string(),
                "renamed.LRV".to_string(),
                "renamed.GL.LRV".to_string(),
                "renamed.THM".to_string(),
            ])
        );
        let (delete, _) = plan_file_deletions(vec![p(&dst.join("renamed.MP4"))]).unwrap();
        for name in ["renamed.LRV", "renamed.THM", "renamed.GL.LRV"] {
            assert!(delete.contains(&dst.join(name)), "delete omitted {name}");
        }

        let clip = src.join("CLIP.MP4");
        for name in ["CLIP.MP4", "CLIP.LRV", "CLIP.THM", "CLIPM01.XML"] {
            fs::write(src.join(name), name).unwrap();
        }
        assert!(crate::library::file_ops::is_video_companion_of(
            &clip,
            "CLIPM01.XML"
        ));
        assert!(
            find_files_owned_by_photo(&clip)
                .unwrap()
                .contains(&src.join("CLIPM01.XML"))
        );
        let renamed =
            rename_files_on_disk(&[p(&clip)], "renamed", &RenameOptions::default()).unwrap();
        let destinations: HashSet<String> = renamed
            .files
            .iter()
            .map(|change| {
                Path::new(&change.to)
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        assert_eq!(
            destinations,
            HashSet::from([
                "renamed.MP4".to_string(),
                "renamed.LRV".to_string(),
                "renamed.THM".to_string(),
                "renamedM01.XML".to_string(),
            ])
        );
        for name in &destinations {
            assert!(src.join(name).is_file());
        }
        for name in ["renamedM02.XML", "OTHERM01.XML", "renamed.GL.LRV.backup"] {
            fs::write(src.join(name), name).unwrap();
        }
        let (associated, deletions) =
            plan_associated_deletions(&[p(&src.join("renamed.MP4"))]).unwrap();
        for name in &destinations {
            assert!(
                associated.contains(&src.join(name)),
                "associated delete omitted {name}"
            );
        }
        assert!(deletions.contains(&p(&src.join("renamed.MP4"))));
        for name in ["renamedM02.XML", "OTHERM01.XML", "renamed.GL.LRV.backup"] {
            assert!(
                !associated.contains(&src.join(name)),
                "false positive: {name}"
            );
        }
    }
}
