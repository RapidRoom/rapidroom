//! Renames a set of files as one unit: every source goes to a unique temporary
//! name first, then each temporary goes to its final name. If any step fails,
//! the completed steps are undone in reverse order when it is safe to do so. Swaps (A -> B, B -> A) and case-only renames work because no
//! final name is taken while a source still holds it.

use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet, hash_map::Entry};
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileMove {
    pub from: PathBuf,
    pub to: PathBuf,
}

impl FileMove {
    pub fn new(from: impl Into<PathBuf>, to: impl Into<PathBuf>) -> Self {
        FileMove {
            from: from.into(),
            to: to.into(),
        }
    }
}

/// The file system operations the executor needs, so tests can inject failures.
pub trait Renamer {
    fn rename(&mut self, from: &Path, to: &Path) -> io::Result<()>;
    fn exists(&self, path: &Path) -> bool;
}

pub struct DiskRenamer;

#[cfg(test)]
pub(crate) mod crash {
    thread_local! {
        /// After so many steps this thread stops like in a crash.
        pub(crate) static AFTER: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
    }

    pub(crate) fn step() {
        if let Some(left) = AFTER.get() {
            if left == 0 {
                AFTER.set(None);
                std::panic::resume_unwind(Box::new("crash"));
            }
            AFTER.set(Some(left - 1));
        }
    }
}

impl Renamer for DiskRenamer {
    fn rename(&mut self, from: &Path, to: &Path) -> io::Result<()> {
        #[cfg(test)]
        crash::step();
        rename_noreplace(from, to)
    }

    fn exists(&self, path: &Path) -> bool {
        fs::symlink_metadata(path).is_ok()
    }
}

#[cfg(any(target_os = "linux", target_os = "android", target_vendor = "apple"))]
fn rename_noreplace(from_path: &Path, to_path: &Path) -> io::Result<()> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    let from = CString::new(from_path.as_os_str().as_bytes())?;
    let to = CString::new(to_path.as_os_str().as_bytes())?;
    // Both paths are live, NUL-terminated strings. The flags make a collision
    // an error even if the destination appears immediately before the syscall.
    #[cfg(any(target_os = "linux", target_os = "android"))]
    let result = unsafe {
        libc::syscall(
            libc::SYS_renameat2,
            libc::AT_FDCWD,
            from.as_ptr(),
            libc::AT_FDCWD,
            to.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    #[cfg(target_vendor = "apple")]
    let result = unsafe { libc::renamex_np(from.as_ptr(), to.as_ptr(), libc::RENAME_EXCL) };
    if result == 0 {
        return Ok(());
    }
    let error = io::Error::last_os_error();
    if can_not_refuse(&error) {
        return rename_when_free(from_path, to_path);
    }
    Err(error)
}

/// NFS, sshfs and a few other drives have no rename that refuses an occupied name.
#[cfg(any(target_os = "linux", target_os = "android", target_vendor = "apple"))]
fn can_not_refuse(error: &io::Error) -> bool {
    matches!(
        error.raw_os_error(),
        Some(libc::EINVAL | libc::ENOSYS | libc::ENOTSUP)
    )
}

/// The next best there: looks first. Another program could only get in between the two calls.
#[cfg(any(target_os = "linux", target_os = "android", target_vendor = "apple"))]
fn rename_when_free(from: &Path, to: &Path) -> io::Result<()> {
    match fs::symlink_metadata(to) {
        Ok(_) => Err(io::ErrorKind::AlreadyExists.into()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => fs::rename(from, to),
        Err(error) => Err(error),
    }
}

#[cfg(windows)]
fn rename_noreplace(from: &Path, to: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows::{
        Win32::Storage::FileSystem::{MOVEFILE_WRITE_THROUGH, MoveFileExW},
        core::PCWSTR,
    };

    let encode = |path: &Path| -> io::Result<Vec<u16>> {
        let mut wide: Vec<_> = path.as_os_str().encode_wide().collect();
        if wide.contains(&0) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Path contains NUL",
            ));
        }
        wide.push(0);
        Ok(wide)
    };
    let from = encode(from)?;
    let to = encode(to)?;
    // Both arguments are NUL-terminated UTF-16 paths. Neither replacement
    // nor cross-volume copying is enabled.
    unsafe {
        MoveFileExW(
            PCWSTR(from.as_ptr()),
            PCWSTR(to.as_ptr()),
            MOVEFILE_WRITE_THROUGH,
        )
    }
    .map_err(io::Error::other)
}

#[cfg(not(any(
    windows,
    target_os = "linux",
    target_os = "android",
    target_vendor = "apple"
)))]
fn rename_noreplace(_from: &Path, _to: &Path) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "No atomic no-clobber rename",
    ))
}

#[derive(Debug)]
pub struct RenameError {
    pub message: String,
    /// Steps that could not be undone. Empty when the rollback was complete.
    pub stranded: Vec<FileMove>,
}

impl fmt::Display for RenameError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.message)?;
        if self.stranded.is_empty() {
            write!(f, " Nothing was renamed.")
        } else {
            write!(f, " Rollback failed for {} file(s):", self.stranded.len())?;
            for step in &self.stranded {
                write!(f, " {} is at {};", step.from.display(), step.to.display())?;
            }
            Ok(())
        }
    }
}

impl From<RenameError> for String {
    fn from(error: RenameError) -> Self {
        error.to_string()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
enum IntentPhase {
    /// Phase 1 (`from -> temp`) is in progress, or Phase 2 has been fully moved back to `temp`.
    Staging,
    /// All sources are in `temp` and Phase 2 (`temp -> to`) is in progress.
    Committing,
    /// All final names are durable. The caller may have started updating
    /// undo and album data, so recovery must not reverse the file moves.
    Finalizing,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct EntryIdentity {
    #[cfg(unix)]
    device: u64,
    #[cfg(unix)]
    inode: u64,
    #[cfg(not(unix))]
    created: std::time::SystemTime,
}

fn entry_identity(meta: &fs::Metadata) -> io::Result<EntryIdentity> {
    #[cfg(unix)]
    use std::os::unix::fs::MetadataExt;
    Ok(EntryIdentity {
        #[cfg(unix)]
        device: meta.dev(),
        #[cfg(unix)]
        inode: meta.ino(),
        #[cfg(not(unix))]
        created: meta.created()?,
    })
}

/// Whether these numbers alone show that it is the same entry.
fn is_same_entry(path: &Path, now: &EntryIdentity, then: &EntryIdentity) -> bool {
    #[cfg(unix)]
    {
        use crate::library::linux_mounts::{read_mount_table, resolve_existing};
        now == then && keeps_file_numbers(&read_mount_table(), &resolve_existing(path))
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        now == then
    }
}

/// Whether `now` can be the entry that the journal knows as `then`. A drive or share that was
/// connected again has another device number, and some number their files anew: there the numbers
/// tell nothing, and the caller's other checks (place, size and time) decide.
#[cfg(unix)]
fn can_be_same_entry(path: &Path, now: &EntryIdentity, then: &EntryIdentity) -> bool {
    use crate::library::linux_mounts::{read_mount_table, resolve_existing};
    now == then
        || now.device != then.device
        || !keeps_file_numbers(&read_mount_table(), &resolve_existing(path))
}

#[cfg(not(unix))]
fn can_be_same_entry(_: &Path, now: &EntryIdentity, then: &EntryIdentity) -> bool {
    now == then
}

/// FAT and exFAT have no file numbers, so Linux makes them up each time it looks at a file again.
/// Many shares and FUSE drives do the same.
#[cfg(unix)]
fn keeps_file_numbers(mounts: &[crate::library::linux_mounts::MountEntry], path: &Path) -> bool {
    use crate::library::linux_mounts::{find_mount_for, is_remote_mount_entry};
    find_mount_for(mounts, path).is_none_or(|mount| {
        !is_remote_mount_entry(mount)
            && !mount.fs_type.starts_with("fuse")
            && !matches!(mount.fs_type.as_str(), "vfat" | "msdos" | "exfat")
    })
}

pub(crate) fn system_time_parts(time: std::time::SystemTime) -> (i64, u32) {
    match time.duration_since(std::time::UNIX_EPOCH) {
        Ok(elapsed) => (elapsed.as_secs() as i64, elapsed.subsec_nanos()),
        Err(error) => {
            let elapsed = error.duration();
            let seconds = elapsed.as_secs() as i64;
            if elapsed.subsec_nanos() == 0 {
                (-seconds, 0)
            } else {
                (-seconds - 1, 1_000_000_000 - elapsed.subsec_nanos())
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct FileStamp {
    identity: EntryIdentity,
    size: u64,
    modified: (i64, u32),
}

fn file_stamp(path: &Path) -> io::Result<FileStamp> {
    let meta = fs::symlink_metadata(path)?;
    if !meta.is_file() {
        return Err(io::Error::other("expected a regular file"));
    }
    let modified = system_time_parts(meta.modified()?);
    Ok(FileStamp {
        identity: entry_identity(&meta)?,
        size: meta.len(),
        modified,
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct DirectoryStamp {
    canonical: PathBuf,
    identity: EntryIdentity,
}

fn directory_stamp(path: &Path) -> io::Result<DirectoryStamp> {
    let canonical = path.canonicalize()?;
    let meta = fs::metadata(&canonical)?;
    if !meta.is_dir() {
        return Err(io::Error::other("expected a directory"));
    }
    Ok(DirectoryStamp {
        canonical,
        identity: entry_identity(&meta)?,
    })
}

fn parent(path: &Path) -> &Path {
    path.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct PlannedStep {
    from: PathBuf,
    temp: PathBuf,
    to: PathBuf,
    stamp: Option<FileStamp>,
    /// Goes back to `from` although the others go on to `to`: another file has that name now.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    back: bool,
}

/// An edit file beside a photo. RapidRoom and other programs write it at any time, so what is in it
/// proves nothing: it belongs to the photo that it is named after.
fn is_edit_file(path: &Path) -> bool {
    path.extension().is_some_and(|extension| {
        let extension = extension.to_string_lossy().to_lowercase();
        crate::library::file_transfer::SIDECAR_EXTENSIONS.contains(&extension.as_str())
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct RenameFinalization {
    pub operation: uuid::Uuid,
    pub renamed_at: String,
    pub outcome: crate::library::batch_rename::RenameOutcome,
    pub undo: bool,
}

impl RenameFinalization {
    pub fn new(outcome: crate::library::batch_rename::RenameOutcome, undo: bool) -> Self {
        Self {
            operation: uuid::Uuid::new_v4(),
            renamed_at: chrono::Utc::now().to_rfc3339(),
            outcome,
            undo,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct RenameIntent {
    phase: IntentPhase,
    steps: Vec<PlannedStep>,
    directories: HashMap<PathBuf, DirectoryStamp>,
    #[serde(default)]
    finalization: Option<RenameFinalization>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    unfinished: Option<unfinished::Rest>,
}

fn require_identity(path: &Path, expected: Option<&FileStamp>) -> io::Result<()> {
    let now = file_stamp(path)?;
    if expected.is_some_and(|then| {
        (now.size, now.modified) == (then.size, then.modified)
            && can_be_same_entry(path, &now.identity, &then.identity)
    }) {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "{} no longer matches the journal",
            path.display()
        )))
    }
}

/// The file of a step at its place before, during or after the rename.
fn require_file(path: &Path, step: &PlannedStep) -> io::Result<()> {
    if is_edit_file(&step.from) {
        file_stamp(path).map(|_| ())
    } else {
        require_identity(path, step.stamp.as_ref())
    }
}

fn require_directory(path: &Path, expected: &DirectoryStamp) -> io::Result<()> {
    let now = directory_stamp(path)?;
    if now.canonical == expected.canonical
        && can_be_same_entry(&now.canonical, &now.identity, &expected.identity)
    {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "{} is not the directory recorded in the journal",
            path.display()
        )))
    }
}

fn rename_step(
    renamer: &mut impl Renamer,
    intent: &RenameIntent,
    step: &PlannedStep,
    from: &Path,
    to: &Path,
) -> io::Result<()> {
    if step.stamp.is_some() {
        for path in [parent(from), parent(to)] {
            let recorded = intent
                .directories
                .get(path)
                .ok_or_else(|| io::Error::other("journal is missing a directory identity"))?;
            require_directory(path, recorded)?;
        }
        require_file(from, step)?;
    }
    renamer.rename(from, to)
}

fn sync_directory(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    fs::File::open(path)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

fn sync_photo_directories(intent: &RenameIntent) -> Result<(), String> {
    for (path, stamp) in &intent.directories {
        require_directory(path, stamp)
            .and_then(|()| sync_directory(path))
            .map_err(|e| format!("Could not sync {}: {e}", path.display()))?;
    }
    Ok(())
}

fn write_intent(path: &Path, intent: &RenameIntent) -> Result<(), String> {
    let json = serde_json::to_vec_pretty(intent).map_err(|e| e.to_string())?;
    fs::create_dir_all(parent(path)).map_err(|e| e.to_string())?;
    crate::library::file_ops::write_file_atomic(path, &json)
        .and_then(|()| sync_directory(parent(path)))
        .map_err(|e| e.to_string())
}

fn finish_intent(path: &Path) -> Result<(), String> {
    sync_directory(parent(path)).map_err(|e| e.to_string())?;
    fs::remove_file(path).map_err(|e| e.to_string())?;
    sync_directory(parent(path)).map_err(|e| e.to_string())
}

pub fn execute(moves: &[FileMove]) -> Result<(), RenameError> {
    execute_with_optional_journal(moves, &mut DiskRenamer, None, None)
}

pub(crate) fn execute_with_journal(
    moves: &[FileMove],
    intent_path: &Path,
    finalization: RenameFinalization,
) -> Result<(), RenameError> {
    execute_with_optional_journal(
        moves,
        &mut DiskRenamer,
        Some(intent_path),
        Some(finalization),
    )
}

/// For files that nothing else names: a crash in between is repaired by `recover_leftover` alone.
pub(crate) fn execute_recoverable(
    moves: &[FileMove],
    intent_path: &Path,
) -> Result<(), RenameError> {
    execute_with_optional_journal(moves, &mut DiskRenamer, Some(intent_path), None)?;
    if let Err(e) = finish_intent(intent_path) {
        log::warn!("Could not remove {}: {e}", intent_path.display());
    }
    Ok(())
}

/// With `all`, also what could not be recovered before, because its drive was away for example.
pub(crate) fn recover_leftover(intent_path: &Path, all: bool) -> Result<(), String> {
    struct Nothing;
    impl unfinished::References for Nothing {
        fn moved(&mut self, _: &crate::library::batch_rename::RenameOutcome) {}
        fn follow(
            &mut self,
            _: &RenameFinalization,
            _: std::time::SystemTime,
        ) -> Result<bool, String> {
            Ok(true)
        }
    }
    if let Ok(Some(intent)) = read_intent(intent_path)
        && intent.phase == IntentPhase::Finalizing
    {
        // Every file has its new name already.
        return finish_intent(intent_path);
    }
    unfinished::recover(intent_path, |_| all, &mut Nothing).map(|_| ())
}

/// Whether a rename from one to the other can work.
pub(crate) fn is_same_drive(from: &Path, to: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let drive = |path| fs::metadata(parent(path)).map(|meta| meta.dev()).ok();
        drive(from) == drive(to)
    }
    #[cfg(not(unix))]
    {
        from.components().next() == to.components().next()
    }
}

#[cfg(test)]
pub fn execute_with<R: Renamer>(moves: &[FileMove], renamer: &mut R) -> Result<(), RenameError> {
    execute_with_optional_journal(moves, renamer, None, None)
}

#[cfg(test)]
pub fn execute_with_renamer_and_journal<R: Renamer>(
    moves: &[FileMove],
    renamer: &mut R,
    intent_path: &Path,
) -> Result<(), RenameError> {
    execute_with_optional_journal(moves, renamer, Some(intent_path), None)
}

fn execute_with_optional_journal<R: Renamer>(
    moves: &[FileMove],
    renamer: &mut R,
    intent_path: Option<&Path>,
    finalization: Option<RenameFinalization>,
) -> Result<(), RenameError> {
    fn error(message: String) -> RenameError {
        RenameError {
            message,
            stranded: Vec::new(),
        }
    }

    if let Some(path) = intent_path {
        recover_from_intent_with(path, renamer).map_err(|e| {
            error(format!(
                "Cannot start rename while an earlier interrupted rename still needs recovery: {e}"
            ))
        })?;
    }

    let moves: Vec<&FileMove> = moves.iter().filter(|m| m.from != m.to).collect();
    if moves.is_empty() {
        return Ok(());
    }
    validate(&moves).map_err(error)?;
    if let Some(path) = intent_path {
        unfinished::refuse_waiting_names(path, &moves).map_err(error)?;
    }

    let mut reserved: HashSet<PathBuf> = HashSet::new();
    let mut intent = RenameIntent {
        phase: IntentPhase::Staging,
        steps: Vec::with_capacity(moves.len()),
        directories: HashMap::new(),
        finalization,
        unfinished: None,
    };
    for (index, step) in moves.iter().enumerate() {
        let temp = temp_path_for(&step.from, index, &reserved, renamer);
        reserved.insert(temp.clone());
        let stamp = if intent_path.is_some() {
            for path in [parent(&step.from), parent(&step.to)] {
                if let Entry::Vacant(entry) = intent.directories.entry(path.to_path_buf()) {
                    entry.insert(directory_stamp(path).map_err(|e| {
                        error(format!(
                            "Could not record rename directory {}: {e}",
                            path.display()
                        ))
                    })?);
                }
            }
            Some(file_stamp(&step.from).map_err(|e| {
                error(format!(
                    "Could not record rename source {}: {e}",
                    step.from.display()
                ))
            })?)
        } else {
            None
        };
        intent.steps.push(PlannedStep {
            from: step.from.clone(),
            temp,
            to: step.to.clone(),
            stamp,
            back: false,
        });
    }

    if let Some(path) = intent_path {
        write_intent(path, &intent)
            .map_err(|e| error(format!("Could not write rename intent journal: {e}")))?;
    }

    let mut staged = 0;
    let mut committed = 0;
    let result = (|| {
        for step in &intent.steps {
            rename_step(renamer, &intent, step, &step.from, &step.temp)
                .map_err(|e| format!("Could not stage {}: {e}", step.from.display()))?;
            staged += 1;
        }

        if let Some(path) = intent_path {
            sync_photo_directories(&intent)?;
            intent.phase = IntentPhase::Committing;
            write_intent(path, &intent)?;
        }

        for step in &intent.steps {
            if renamer.exists(&step.to) {
                return Err(format!("{} already exists.", step.to.display()));
            }
            rename_step(renamer, &intent, step, &step.temp, &step.to).map_err(|e| {
                format!(
                    "Could not rename {} to {}: {e}",
                    step.from.display(),
                    step.to.display()
                )
            })?;
            committed += 1;
        }
        Ok(())
    })();

    if let Err(message) = result {
        return Err(roll_back_phases(
            renamer,
            &mut intent,
            staged,
            committed,
            intent_path,
            message,
        ));
    }

    if let Some(path) = intent_path {
        // From here on, references may be updated, so the files must not go back any more.
        intent.phase = IntentPhase::Finalizing;
        let recorded = sync_photo_directories(&intent)
            .and_then(|()| write_intent(path, &intent))
            // No space for the record, for example. Set aside, it only ever goes on.
            .or_else(|error| {
                log::warn!("Could not record the end of a rename: {error}");
                unfinished::set_aside(path).map(|_| ())
            });
        recorded.map_err(|e| RenameError {
            message: format!("Could not record rename before updating references: {e}"),
            stranded: stranded_moves(&intent.steps, committed),
        })?;
    }
    Ok(())
}

fn occupied(path: &Path) -> Result<bool, String> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(format!("Could not inspect {}: {e}", path.display())),
    }
}

/// Recovers files from a crash before the reference updates. If anything
/// differs from the journal, leaves the files and journal in place.
#[cfg(test)]
pub fn recover_from_intent(intent_path: &Path) -> Result<usize, String> {
    recover_from_intent_with(intent_path, &mut DiskRenamer)
}

fn read_intent(intent_path: &Path) -> Result<Option<RenameIntent>, String> {
    let content = match fs::read_to_string(intent_path) {
        Ok(content) => content,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("Could not read rename intent journal: {e}")),
    };
    serde_json::from_str(&content)
        .map(Some)
        .map_err(|e| format!("Could not parse rename intent journal: {e}"))
}

pub(crate) fn recover_and_finalize(
    intent_path: &Path,
    finalize: impl FnOnce(&RenameFinalization) -> Result<(), String>,
) -> Result<usize, String> {
    let Some(intent) = read_intent(intent_path)? else {
        return Ok(0);
    };
    if intent.phase != IntentPhase::Finalizing {
        return recover_intent(intent_path, &mut DiskRenamer, intent);
    }

    let record = intent.finalization.as_ref().ok_or_else(|| {
        format!(
            "The completed rename has no reference update record. Review {} before renaming again.",
            intent_path.display()
        )
    })?;
    if record.outcome.files.len() != intent.steps.len()
        || record
            .outcome
            .files
            .iter()
            .zip(&intent.steps)
            .any(|(change, step)| {
                Path::new(&change.from) != step.from || Path::new(&change.to) != step.to
            })
    {
        return Err("Rename reference update does not match the recorded file moves".into());
    }
    // The record says that every file has its final name. What happened to the files after that is no
    // reason to keep albums and undo on the old names: edits are saved into them all the time.
    finalize(record)?;
    finish_intent(intent_path)?;
    Ok(0)
}

pub fn recover_from_intent_with<R: Renamer>(
    intent_path: &Path,
    renamer: &mut R,
) -> Result<usize, String> {
    let Some(intent) = read_intent(intent_path)? else {
        return Ok(0);
    };
    recover_intent(intent_path, renamer, intent)
}

fn check_steps(intent: &RenameIntent) -> Result<(), String> {
    let steps: Vec<_> = intent
        .steps
        .iter()
        .map(|step| FileMove::new(&step.from, &step.to))
        .collect();
    validate(&steps.iter().collect::<Vec<_>>())?;
    let mut temps = HashSet::new();
    let is_ours = |temp: &Path| {
        temp.file_name()
            .is_some_and(|n| n.to_string_lossy().starts_with(".rrrename-"))
    };
    if intent.steps.iter().all(|step| {
        temps.insert(&step.temp) && is_ours(&step.temp) && parent(&step.temp) == parent(&step.from)
    }) {
        Ok(())
    } else {
        Err("Journal has an invalid temporary path".into())
    }
}

fn recover_intent(
    intent_path: &Path,
    renamer: &mut impl Renamer,
    intent: RenameIntent,
) -> Result<usize, String> {
    if intent.phase == IntentPhase::Finalizing {
        return Err(format!(
            "The file renames completed, but undo and album updates may have been interrupted. Review {} before renaming again.",
            intent_path.display()
        ));
    }

    check_steps(&intent)?;
    let mut staged = Vec::new();
    let mut committed = Vec::new();
    let mut checked_dirs = HashSet::new();

    for step in &intent.steps {
        for dir in [parent(&step.from), parent(&step.to), parent(&step.temp)] {
            if checked_dirs.insert(dir) {
                let recorded = intent.directories.get(dir).ok_or_else(|| {
                    format!("Journal is missing the identity of {}", dir.display())
                })?;
                require_directory(dir, recorded)
                    .map_err(|e| format!("Cannot recover in {}: {e}", dir.display()))?;
            }
        }
        let location = if occupied(&step.temp)? {
            staged.push(step);
            if intent.phase == IntentPhase::Staging && occupied(&step.from)? {
                return Err(format!(
                    "Cannot restore {}: original path is occupied",
                    step.from.display()
                ));
            }
            &step.temp
        } else if intent.phase == IntentPhase::Committing {
            if !staged.is_empty() {
                return Err(
                    "Interrupted rename journal does not match the order of published files".into(),
                );
            }
            committed.push(step);
            &step.to
        } else {
            &step.from
        };
        require_file(location, step)
            .map_err(|e| format!("Cannot recover {}: {e}", location.display()))?;
    }

    if intent.phase == IntentPhase::Committing {
        // Original names may overlap published names in a swap or a case-only
        // rename. Refuse unexpected occupants before moving any files.
        let finals: HashMap<_, _> = committed
            .iter()
            .map(|step| (step.to.to_string_lossy().to_lowercase(), *step))
            .collect();
        for step in &intent.steps {
            if occupied(&step.from)? {
                let published = finals.get(&step.from.to_string_lossy().to_lowercase());
                if !published.is_some_and(|final_step| require_file(&step.from, final_step).is_ok())
                {
                    return Err(format!(
                        "Cannot restore {}: original path is occupied",
                        step.from.display()
                    ));
                }
            }
        }
        for step in committed.iter().rev() {
            rename_step(renamer, &intent, step, &step.to, &step.temp).map_err(|e| {
                format!("Could not move {} back to staging: {e}", step.to.display())
            })?;
        }
        staged = intent.steps.iter().collect();
        // Keep the committed prefix invariant until every final is back in staging.
        sync_photo_directories(&intent)?;
        let staging = RenameIntent {
            phase: IntentPhase::Staging,
            ..intent.clone()
        };
        write_intent(intent_path, &staging)?;
    }

    for step in staged.iter().rev() {
        rename_step(renamer, &intent, step, &step.temp, &step.from)
            .map_err(|e| format!("Could not restore {}: {e}", step.from.display()))?;
    }
    sync_photo_directories(&intent)?;
    finish_intent(intent_path)?;
    Ok(staged.len())
}

fn validate(moves: &[&FileMove]) -> Result<(), String> {
    let mut sources = HashSet::new();
    let mut targets = HashSet::new();
    for step in moves {
        if step.from.parent().is_none() || step.to.parent().is_none() {
            return Err(format!("Invalid path: {}.", step.from.display()));
        }
        if !sources.insert(&step.from) {
            return Err(format!("{} is renamed twice.", step.from.display()));
        }
        if !targets.insert(&step.to) {
            return Err(format!(
                "More than one file would be named {}.",
                step.to.display()
            ));
        }
    }
    Ok(())
}

fn temp_path_for<R: Renamer>(
    source: &Path,
    index: usize,
    reserved: &HashSet<PathBuf>,
    renamer: &R,
) -> PathBuf {
    let parent = source.parent().unwrap_or(Path::new(""));
    let pid = std::process::id();
    let mut attempt = 0usize;
    loop {
        let candidate = parent.join(format!(".rrrename-{}-{}-{}.tmp", pid, index, attempt));
        if !reserved.contains(&candidate) && !renamer.exists(&candidate) {
            return candidate;
        }
        attempt += 1;
    }
}

fn stranded_moves(staged: &[PlannedStep], committed: usize) -> Vec<FileMove> {
    staged
        .iter()
        .enumerate()
        .map(|(idx, step)| {
            let location = if idx < committed {
                &step.to
            } else {
                &step.temp
            };
            FileMove::new(&step.from, location)
        })
        .collect()
}

fn roll_back_phases<R: Renamer>(
    renamer: &mut R,
    intent: &mut RenameIntent,
    staged: usize,
    mut committed: usize,
    intent_path: Option<&Path>,
    mut message: String,
) -> RenameError {
    while committed > 0 {
        let step = &intent.steps[committed - 1];
        if let Err(e) = rename_step(renamer, intent, step, &step.to, &step.temp) {
            message.push_str(&format!(
                " Could not move {} back to staging: {e}.",
                step.to.display()
            ));
            return RenameError {
                message,
                stranded: stranded_moves(&intent.steps[..staged], committed),
            };
        }
        committed -= 1;
    }

    if let Some(path) = intent_path {
        intent.phase = IntentPhase::Staging;
        if let Err(e) = sync_photo_directories(intent).and_then(|()| write_intent(path, intent)) {
            message.push_str(&format!(" Could not record rollback: {e}."));
            return RenameError {
                message,
                stranded: stranded_moves(&intent.steps[..staged], 0),
            };
        }
    }

    let mut stranded = Vec::new();
    for step in intent.steps[..staged].iter().rev() {
        if let Err(e) = rename_step(renamer, intent, step, &step.temp, &step.from) {
            log::error!(
                "Could not restore {} from {}: {e}",
                step.from.display(),
                step.temp.display()
            );
            stranded.push(FileMove::new(&step.from, &step.temp));
        }
    }

    if stranded.is_empty()
        && let Some(path) = intent_path
        && let Err(e) = sync_photo_directories(intent).and_then(|()| finish_intent(path))
    {
        message.push_str(&format!(" Could not clear rollback journal: {e}."));
    }

    RenameError { message, stranded }
}

#[path = "rapidroom_unfinished_renames.rs"]
pub(crate) mod unfinished;

#[cfg(test)]
mod tests {
    use super::*;

    struct FailingRenamer {
        calls: usize,
        fail_at: Vec<usize>,
    }

    impl FailingRenamer {
        fn failing_at(fail_at: &[usize]) -> Self {
            FailingRenamer {
                calls: 0,
                fail_at: fail_at.to_vec(),
            }
        }
    }

    impl Renamer for FailingRenamer {
        fn rename(&mut self, from: &Path, to: &Path) -> io::Result<()> {
            let call = self.calls;
            self.calls += 1;
            if self.fail_at.contains(&call) {
                return Err(io::Error::other("injected failure"));
            }
            DiskRenamer.rename(from, to)
        }

        fn exists(&self, path: &Path) -> bool {
            path.exists()
        }
    }

    fn write(dir: &Path, name: &str) -> PathBuf {
        let path = dir.join(name);
        fs::write(&path, name).unwrap();
        path
    }

    fn listing(dir: &Path) -> Vec<(String, String)> {
        let mut entries: Vec<(String, String)> = fs::read_dir(dir)
            .unwrap()
            .map(|e| {
                let e = e.unwrap();
                (
                    e.file_name().to_string_lossy().into_owned(),
                    fs::read_to_string(e.path()).unwrap(),
                )
            })
            .collect();
        entries.sort();
        entries
    }

    #[test]
    fn renames_every_file() {
        let dir = tempfile::tempdir().unwrap();
        let a = write(dir.path(), "a.jpg");
        let b = write(dir.path(), "a.jpg.rrdata");
        execute(&[
            FileMove::new(&a, dir.path().join("x.jpg")),
            FileMove::new(&b, dir.path().join("x.jpg.rrdata")),
        ])
        .unwrap();
        assert_eq!(
            listing(dir.path()),
            vec![
                ("x.jpg".into(), "a.jpg".into()),
                ("x.jpg.rrdata".into(), "a.jpg.rrdata".into())
            ]
        );
    }

    #[test]
    fn swaps_and_chains_work() {
        let dir = tempfile::tempdir().unwrap();
        let a = write(dir.path(), "1.jpg");
        let b = write(dir.path(), "2.jpg");
        let c = write(dir.path(), "3.jpg");
        execute(&[
            FileMove::new(&a, &b),
            FileMove::new(&b, &c),
            FileMove::new(&c, &a),
        ])
        .unwrap();
        assert_eq!(
            listing(dir.path()),
            vec![
                ("1.jpg".into(), "3.jpg".into()),
                ("2.jpg".into(), "1.jpg".into()),
                ("3.jpg".into(), "2.jpg".into())
            ]
        );
    }

    #[test]
    fn case_only_rename_works() {
        let dir = tempfile::tempdir().unwrap();
        let a = write(dir.path(), "img.jpg");
        execute(&[FileMove::new(&a, dir.path().join("IMG.jpg"))]).unwrap();
        assert_eq!(
            listing(dir.path()),
            vec![("IMG.jpg".into(), "img.jpg".into())]
        );
    }

    #[test]
    fn refuses_duplicate_targets_before_touching_anything() {
        let dir = tempfile::tempdir().unwrap();
        let a = write(dir.path(), "a.jpg");
        let b = write(dir.path(), "b.jpg");
        let target = dir.path().join("x.jpg");
        let error = execute(&[FileMove::new(&a, &target), FileMove::new(&b, &target)]).unwrap_err();
        assert!(error.message.contains("More than one file"));
        assert_eq!(
            listing(dir.path()),
            vec![
                ("a.jpg".into(), "a.jpg".into()),
                ("b.jpg".into(), "b.jpg".into())
            ]
        );
    }

    #[test]
    fn never_overwrites_an_existing_file() {
        let dir = tempfile::tempdir().unwrap();
        let a = write(dir.path(), "a.jpg");
        let b = write(dir.path(), "b.jpg");
        write(dir.path(), "taken.jpg");
        let error = execute(&[
            FileMove::new(&a, dir.path().join("free.jpg")),
            FileMove::new(&b, dir.path().join("taken.jpg")),
        ])
        .unwrap_err();
        assert!(error.message.contains("already exists"));
        assert!(error.stranded.is_empty());
        assert_eq!(
            listing(dir.path()),
            vec![
                ("a.jpg".into(), "a.jpg".into()),
                ("b.jpg".into(), "b.jpg".into()),
                ("taken.jpg".into(), "taken.jpg".into())
            ]
        );
    }

    #[test]
    fn rolls_back_after_a_failure_at_any_step() {
        // 3 moves = 3 steps to temporary names + 3 steps to final names.
        for fail_at in 0..6 {
            let dir = tempfile::tempdir().unwrap();
            let files: Vec<PathBuf> = ["a.arw", "a.jpg", "a.arw.rrdata"]
                .iter()
                .map(|n| write(dir.path(), n))
                .collect();
            let before = listing(dir.path());
            let moves: Vec<FileMove> = files
                .iter()
                .map(|f| {
                    let name = f
                        .file_name()
                        .unwrap()
                        .to_string_lossy()
                        .replacen('a', "b", 1);
                    FileMove::new(f, dir.path().join(name))
                })
                .collect();
            let error = execute_with(&moves, &mut FailingRenamer::failing_at(&[fail_at]))
                .expect_err("injected failure must surface");
            assert!(error.message.contains("injected failure"), "{}", error);
            assert!(error.stranded.is_empty());
            assert_eq!(listing(dir.path()), before, "failure at step {}", fail_at);
        }
    }

    #[test]
    fn reports_files_a_failed_rollback_left_behind() {
        let dir = tempfile::tempdir().unwrap();
        let a = write(dir.path(), "a.jpg");
        let b = write(dir.path(), "b.jpg");
        // Steps: 0 a->tmp, 1 b->tmp, 2 tmp->x (fails), rollback: 3 tmp->b (fails), 4 tmp->a.
        let error = execute_with(
            &[
                FileMove::new(&a, dir.path().join("x.jpg")),
                FileMove::new(&b, dir.path().join("y.jpg")),
            ],
            &mut FailingRenamer::failing_at(&[2, 3]),
        )
        .unwrap_err();
        assert_eq!(error.stranded.len(), 1);
        assert_eq!(error.stranded[0].from, b);
        assert!(error.to_string().contains("Rollback failed"));
        assert!(a.exists());
    }

    #[test]
    fn skips_no_op_moves() {
        let dir = tempfile::tempdir().unwrap();
        let a = write(dir.path(), "a.jpg");
        execute_with(
            &[FileMove::new(&a, &a)],
            &mut FailingRenamer::failing_at(&[0]),
        )
        .unwrap();
        assert!(a.exists());
    }

    struct CrashingRenamer {
        calls: usize,
        crash_at: usize,
    }

    impl CrashingRenamer {
        fn crash_at(crash_at: usize) -> Self {
            CrashingRenamer { calls: 0, crash_at }
        }
    }

    impl Renamer for CrashingRenamer {
        fn rename(&mut self, from: &Path, to: &Path) -> io::Result<()> {
            let call = self.calls;
            self.calls += 1;
            if call == self.crash_at {
                panic!("simulated crash");
            }
            DiskRenamer.rename(from, to)
        }

        fn exists(&self, path: &Path) -> bool {
            fs::symlink_metadata(path).is_ok()
        }
    }

    #[test]
    fn recovers_after_simulated_crash_at_every_step_for_normal_batch() {
        for crash_at in 0..=6 {
            let dir = tempfile::tempdir().unwrap();
            let photos = dir.path().join("photos");
            fs::create_dir(&photos).unwrap();
            let intent = dir.path().join("data").join("rename_intent.json");

            let files: Vec<PathBuf> = ["a.arw", "a.jpg", "a.arw.rrdata"]
                .iter()
                .map(|n| write(&photos, n))
                .collect();
            let before = listing(&photos);
            let moves: Vec<FileMove> = files
                .iter()
                .map(|f| {
                    let name = f
                        .file_name()
                        .unwrap()
                        .to_string_lossy()
                        .replacen('a', "b", 1);
                    FileMove::new(f, photos.join(name))
                })
                .collect();
            let expected_after = vec![
                ("b.arw".into(), "a.arw".into()),
                ("b.arw.rrdata".into(), "a.arw.rrdata".into()),
                ("b.jpg".into(), "a.jpg".into()),
            ];

            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                execute_with_renamer_and_journal(
                    &moves,
                    &mut CrashingRenamer::crash_at(crash_at),
                    &intent,
                )
            }));

            if crash_at < 6 {
                assert!(outcome.is_err(), "crash_at={crash_at} should panic");
                assert!(
                    intent.exists(),
                    "intent journal must exist at crash_at={crash_at}"
                );
            } else {
                outcome.unwrap().unwrap();
                assert!(recover_from_intent(&intent).is_err());
                finish_intent(&intent).unwrap();
            }

            recover_from_intent(&intent).unwrap();
            assert!(
                !intent.exists(),
                "intent journal should be removed after recovery"
            );
            let after = listing(&photos);
            assert!(
                after
                    .iter()
                    .all(|(name, _)| !name.starts_with(".rrrename-")),
                "stranded temp files remain at crash_at={crash_at}: {after:?}"
            );
            if crash_at < 6 {
                assert_eq!(
                    after, before,
                    "crash_at={crash_at} should restore original files"
                );
            } else {
                assert_eq!(after, expected_after);
            }
        }
    }

    #[test]
    fn recovers_after_simulated_crash_at_every_step_for_swap_cycle() {
        for crash_at in 0..=6 {
            let dir = tempfile::tempdir().unwrap();
            let photos = dir.path().join("photos");
            fs::create_dir(&photos).unwrap();
            let intent = dir.path().join("data").join("rename_intent.json");

            let a = write(&photos, "1.jpg");
            let b = write(&photos, "2.jpg");
            let c = write(&photos, "3.jpg");
            let before = listing(&photos);
            let expected_after = vec![
                ("1.jpg".into(), "3.jpg".into()),
                ("2.jpg".into(), "1.jpg".into()),
                ("3.jpg".into(), "2.jpg".into()),
            ];
            let moves = vec![
                FileMove::new(&a, &b),
                FileMove::new(&b, &c),
                FileMove::new(&c, &a),
            ];

            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                execute_with_renamer_and_journal(
                    &moves,
                    &mut CrashingRenamer::crash_at(crash_at),
                    &intent,
                )
            }));
            if crash_at < 6 {
                assert!(outcome.is_err());
                assert!(intent.exists());
            } else {
                outcome.unwrap().unwrap();
                assert!(recover_from_intent(&intent).is_err());
                finish_intent(&intent).unwrap();
            }

            recover_from_intent(&intent).unwrap();
            assert!(!intent.exists());
            let after = listing(&photos);
            assert!(
                after == before || after == expected_after,
                "crash_at={crash_at} produced inconsistent state: {after:?}"
            );
            if crash_at < 6 {
                assert_eq!(after, before, "crash_at={crash_at} should restore cycle");
            } else {
                assert_eq!(after, expected_after);
            }
        }
    }

    #[test]
    fn recovers_stranded_files_left_by_failed_rollback_and_crash_during_recovery() {
        let dir = tempfile::tempdir().unwrap();
        let photos = dir.path().join("photos");
        fs::create_dir(&photos).unwrap();
        let intent = dir.path().join("data").join("rename_intent.json");

        let a = write(&photos, "a.jpg");
        let b = write(&photos, "b.jpg");
        let before = listing(&photos);

        // Steps: 0 a->tmp, 1 b->tmp, 2 tmp->x (fails), rollback: 3 tmp->b (fails), 4 tmp->a.
        let error = execute_with_renamer_and_journal(
            &[
                FileMove::new(&a, photos.join("x.jpg")),
                FileMove::new(&b, photos.join("y.jpg")),
            ],
            &mut FailingRenamer::failing_at(&[2, 3]),
            &intent,
        )
        .unwrap_err();
        assert_eq!(error.stranded.len(), 1);
        assert!(
            intent.exists(),
            "intent must remain when rollback strands files"
        );

        // Recovery restores the stranded file and deletes the intent journal.
        let restored = recover_from_intent(&intent).unwrap();
        assert_eq!(restored, 1);
        assert!(!intent.exists());
        assert_eq!(listing(&photos), before);

        // Also verify recovery is idempotent if a crash happens mid-recovery of a phase-2 swap.
        let p1 = write(&photos, "1.jpg");
        let p2 = write(&photos, "2.jpg");
        let p3 = write(&photos, "3.jpg");
        let before_cycle = listing(&photos);
        let moves = vec![
            FileMove::new(&p1, &p2),
            FileMove::new(&p2, &p3),
            FileMove::new(&p3, &p1),
        ];
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            execute_with_renamer_and_journal(&moves, &mut CrashingRenamer::crash_at(5), &intent)
        }));
        assert!(intent.exists());

        // Crash after 1 rename during recovery, then finish recovery on the next run.
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            recover_from_intent_with(&intent, &mut CrashingRenamer::crash_at(1))
        }));
        assert!(intent.exists());

        recover_from_intent(&intent).unwrap();
        assert!(!intent.exists());
        assert_eq!(listing(&photos), before_cycle);
    }

    #[test]
    fn failed_swap_rollback_does_not_restore_over_a_committed_photo() {
        let dir = tempfile::tempdir().unwrap();
        let photos = dir.path().join("photos");
        fs::create_dir(&photos).unwrap();
        let intent = dir.path().join("rename_intent.json");
        let a = write(&photos, "a.jpg");
        let b = write(&photos, "b.jpg");
        let before = listing(&photos);

        // Stage both files, commit A at B, then fail both the next commit
        // and the attempt to get A out of B's original path.
        execute_with_renamer_and_journal(
            &[FileMove::new(&a, &b), FileMove::new(&b, &a)],
            &mut FailingRenamer::failing_at(&[3, 4]),
            &intent,
        )
        .unwrap_err();

        assert_eq!(fs::read_to_string(&b).unwrap(), "a.jpg");
        assert!(
            listing(&photos)
                .iter()
                .any(|(name, bytes)| name.starts_with(".rrrename-") && bytes == "b.jpg")
        );
        recover_from_intent(&intent).unwrap();
        assert_eq!(listing(&photos), before);
    }

    #[test]
    fn recovery_leaves_all_files_untouched_when_any_recorded_file_was_replaced() {
        // Replacements at the original, staging, and final names.
        for (crash_at, replace_at) in [(1, "b.jpg"), (2, ".rrrename-"), (3, "x.jpg")] {
            let dir = tempfile::tempdir().unwrap();
            let photos = dir.path().join("photos");
            fs::create_dir(&photos).unwrap();
            let intent = dir.path().join("rename_intent.json");
            let a = write(&photos, "a.jpg");
            let b = write(&photos, "b.jpg");
            let moves = [
                FileMove::new(a, photos.join("x.jpg")),
                FileMove::new(b, photos.join("y.jpg")),
            ];
            let _ = std::panic::catch_unwind(|| {
                execute_with_renamer_and_journal(
                    &moves,
                    &mut CrashingRenamer::crash_at(crash_at),
                    &intent,
                )
            });

            let replaced = listing(&photos)
                .into_iter()
                .find(|(name, _)| name.starts_with(replace_at))
                .unwrap()
                .0;
            let replaced = photos.join(replaced);
            fs::rename(&replaced, dir.path().join("kept.jpg")).unwrap();
            fs::write(&replaced, b"replacement").unwrap();
            let before = listing(&photos);

            assert!(recover_from_intent(&intent).is_err(), "crash_at={crash_at}");
            assert_eq!(listing(&photos), before);
            assert!(intent.exists());
        }
    }

    #[test]
    fn recovery_refuses_a_different_directory_even_with_the_original_files() {
        let dir = tempfile::tempdir().unwrap();
        let photos = dir.path().join("photos");
        fs::create_dir(&photos).unwrap();
        let intent = dir.path().join("rename_intent.json");
        let a = write(&photos, "a.jpg");
        let moves = [FileMove::new(a, photos.join("x.jpg"))];
        let _ = std::panic::catch_unwind(|| {
            execute_with_renamer_and_journal(&moves, &mut CrashingRenamer::crash_at(1), &intent)
        });

        let original = dir.path().join("original");
        fs::rename(&photos, &original).unwrap();
        fs::create_dir(&photos).unwrap();
        for (name, _) in listing(&original) {
            fs::rename(original.join(&name), photos.join(name)).unwrap();
        }
        let before = listing(&photos);
        assert!(recover_from_intent(&intent).is_err());
        assert_eq!(listing(&photos), before);
        assert!(intent.exists());
    }

    #[test]
    fn recovery_keeps_the_intent_when_the_volume_is_unavailable() {
        let dir = tempfile::tempdir().unwrap();
        let photos = dir.path().join("photos");
        fs::create_dir(&photos).unwrap();
        let intent = dir.path().join("rename_intent.json");
        let a = write(&photos, "a.jpg");
        let moves = [FileMove::new(a, photos.join("x.jpg"))];
        let _ = std::panic::catch_unwind(|| {
            execute_with_renamer_and_journal(&moves, &mut CrashingRenamer::crash_at(1), &intent)
        });

        let offline = dir.path().join("offline");
        fs::rename(&photos, &offline).unwrap();
        assert!(recover_from_intent(&intent).is_err());
        assert!(intent.exists());
        fs::rename(&offline, &photos).unwrap();
        assert_eq!(recover_from_intent(&intent).unwrap(), 1);
        assert_eq!(listing(&photos), vec![("a.jpg".into(), "a.jpg".into())]);
    }

    /// Changes the device number of all files and folders in the journal, as when the drive was
    /// taken out and connected again after the crash.
    #[cfg(unix)]
    fn note_another_device(intent: &Path) {
        let mut journal = read_intent(intent).unwrap().unwrap();
        let files = journal.steps.iter_mut().filter_map(|s| s.stamp.as_mut());
        files.for_each(|stamp| stamp.identity.device += 1);
        let folders = journal.directories.values_mut();
        folders.for_each(|stamp| stamp.identity.device += 1);
        write_intent(intent, &journal).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_rename_is_recovered_after_its_drive_was_connected_again() {
        for crash_at in 0..4 {
            let dir = tempfile::tempdir().unwrap();
            let photos = dir.path().join("photos");
            fs::create_dir(&photos).unwrap();
            let intent = dir.path().join("rename_intent.json");
            let moves = ["a.jpg", "b.jpg"]
                .map(|name| FileMove::new(write(&photos, name), photos.join(format!("x-{name}"))));
            let original = listing(&photos);
            let _ = std::panic::catch_unwind(|| {
                let mut renamer = CrashingRenamer::crash_at(crash_at);
                execute_with_renamer_and_journal(&moves, &mut renamer, &intent)
            });
            note_another_device(&intent);

            recover_from_intent(&intent).unwrap();
            assert_eq!(listing(&photos), original, "crash_at={crash_at}");
            assert!(!intent.exists());
        }
    }

    #[cfg(unix)]
    #[test]
    fn another_photo_on_a_drive_that_was_connected_again_is_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let photos = dir.path().join("photos");
        fs::create_dir(&photos).unwrap();
        let intent = dir.path().join("rename_intent.json");
        let moves = [FileMove::new(write(&photos, "a.jpg"), photos.join("x.jpg"))];
        let _ = std::panic::catch_unwind(|| {
            execute_with_renamer_and_journal(&moves, &mut CrashingRenamer::crash_at(1), &intent)
        });
        note_another_device(&intent);
        let staged = photos.join(&listing(&photos)[0].0);
        fs::write(&staged, b"another photo").unwrap();

        assert!(recover_from_intent(&intent).is_err());
        assert!(staged.exists() && intent.exists());
    }

    #[cfg(unix)]
    #[test]
    fn file_numbers_count_only_where_they_stay_the_same() {
        let mounts = crate::library::linux_mounts::parse_mountinfo(
            "1 0 8:1 / / rw - ext4 /dev/sda1 rw\n\
             2 1 8:17 / /media/usb rw - exfat /dev/sdb1 rw\n\
             3 1 8:33 / /media/stick rw - vfat /dev/sdc1 rw\n\
             4 1 0:50 / /mnt/nas rw - cifs //nas/photos rw\n\
             5 1 0:51 / /run/gvfs rw - fuse.gvfsd-fuse gvfsd-fuse rw\n",
        );
        assert!(keeps_file_numbers(&mounts, Path::new("/home/photos")));
        for folder in ["/media/usb/a", "/media/stick", "/mnt/nas/a", "/run/gvfs/a"] {
            assert!(!keeps_file_numbers(&mounts, Path::new(folder)), "{folder}");
        }
    }

    #[test]
    fn failed_recovery_keeps_the_committed_prefix_intact_for_retry() {
        let dir = tempfile::tempdir().unwrap();
        let photos = dir.path().join("photos");
        fs::create_dir(&photos).unwrap();
        let intent = dir.path().join("rename_intent.json");
        let names = ["a.jpg", "b.jpg", "c.jpg"];
        let moves = names.map(|name| {
            FileMove::new(write(&photos, name), photos.join(format!("renamed-{name}")))
        });
        let original = listing(&photos);
        let _ = std::panic::catch_unwind(|| {
            execute_with_renamer_and_journal(&moves, &mut CrashingRenamer::crash_at(5), &intent)
        });
        let before = listing(&photos);

        assert!(recover_from_intent_with(&intent, &mut FailingRenamer::failing_at(&[0])).is_err());
        assert_eq!(listing(&photos), before);
        recover_from_intent(&intent).unwrap();
        assert_eq!(listing(&photos), original);
    }

    #[test]
    fn crash_after_the_last_file_rename_recovers_before_reference_updates() {
        struct CrashAfterRename;

        impl Renamer for CrashAfterRename {
            fn rename(&mut self, from: &Path, to: &Path) -> io::Result<()> {
                fs::rename(from, to)?;
                if to.file_name().unwrap() == "x.jpg" {
                    panic!("crash after publishing final name");
                }
                Ok(())
            }

            fn exists(&self, path: &Path) -> bool {
                DiskRenamer.exists(path)
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let photos = dir.path().join("photos");
        fs::create_dir(&photos).unwrap();
        let intent = dir.path().join("rename_intent.json");
        let a = write(&photos, "a.jpg");
        let moves = [FileMove::new(&a, photos.join("x.jpg"))];
        let _ = std::panic::catch_unwind(|| {
            execute_with_renamer_and_journal(&moves, &mut CrashAfterRename, &intent)
        });

        assert_eq!(recover_from_intent(&intent).unwrap(), 1);
        assert_eq!(listing(&photos), vec![("a.jpg".into(), "a.jpg".into())]);
    }

    #[test]
    fn disk_renamer_never_overwrites_an_occupied_destination() {
        let dir = tempfile::tempdir().unwrap();
        let a = write(dir.path(), "a.jpg");
        let b = write(dir.path(), "b.jpg");
        assert!(DiskRenamer.rename(&a, &b).is_err());
        assert_eq!(fs::read_to_string(a).unwrap(), "a.jpg");
        assert_eq!(fs::read_to_string(b).unwrap(), "b.jpg");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_drive_without_a_refusing_rename_still_never_overwrites() {
        // What NFS and sshfs answer to RENAME_NOREPLACE.
        assert!(can_not_refuse(&io::Error::from_raw_os_error(libc::EINVAL)));
        assert!(!can_not_refuse(&io::Error::from_raw_os_error(libc::EEXIST)));

        let dir = tempfile::tempdir().unwrap();
        let a = write(dir.path(), "a.jpg");
        let b = write(dir.path(), "b.jpg");
        let error = rename_when_free(&a, &b).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        rename_when_free(&a, &dir.path().join("c.jpg")).unwrap();
        assert_eq!(
            listing(dir.path()),
            vec![
                ("b.jpg".into(), "b.jpg".into()),
                ("c.jpg".into(), "a.jpg".into())
            ]
        );
    }

    #[test]
    fn resumes_after_finalizing_started() {
        use crate::library::albums::{AlbumItem, finalize_rename_albums_locked};
        use crate::library::batch_rename::{
            PathChange, RenameOutcome, finalize_undo_record, load_journal, save_journal,
        };

        for undo in [false, true] {
            for stop_after in 0..=2 {
                let dir = tempfile::tempdir().unwrap();
                let a = write(dir.path(), "a.jpg");
                let b = write(dir.path(), "b.jpg");
                let intent = dir.path().join("rename_intent.json");
                let albums_path = dir.path().join("albums.json");
                let undo_path = dir.path().join("last_rename.json");
                let a = a.to_str().unwrap();
                let b = b.to_str().unwrap();
                let moves = [FileMove::new(a, b), FileMove::new(b, a)];
                let changes: Vec<_> = moves
                    .iter()
                    .map(|step| PathChange {
                        from: step.from.to_str().unwrap().into(),
                        to: step.to.to_str().unwrap().into(),
                    })
                    .collect();
                let outcome = RenameOutcome {
                    files: changes.clone(),
                    images: changes,
                };
                let album = AlbumItem::Album {
                    count: 0,
                    kind: Default::default(),
                    rule: None,
                    id: "best".into(),
                    name: "Best".into(),
                    icon: None,
                    images: vec![a.into()],
                };
                fs::write(&albums_path, serde_json::to_vec(&[album]).unwrap()).unwrap();
                if undo {
                    save_journal(&undo_path, &outcome).unwrap();
                    let reversed = crate::library::batch_rename::undo_from_journal_with_intent(
                        &undo_path,
                        Some(&intent),
                    )
                    .unwrap();
                    assert_eq!(reversed.files[0].from, b);
                    assert!(
                        undo_path.exists(),
                        "undo record must survive until finalization"
                    );
                } else {
                    execute_with_journal(
                        &moves,
                        &intent,
                        RenameFinalization::new(outcome.clone(), false),
                    )
                    .unwrap();
                }

                let crashed = std::panic::catch_unwind(|| {
                    recover_and_finalize(&intent, |record| {
                        assert_eq!(record.undo, undo);
                        if stop_after == 0 {
                            panic!("crash before the album write");
                        }
                        let mut revision = 0;
                        finalize_rename_albums_locked(
                            &albums_path,
                            &mut revision,
                            record.operation,
                            &record.outcome.image_map(),
                        )?;
                        if stop_after == 1 {
                            panic!("crash after the album write");
                        }
                        finalize_undo_record(&undo_path, record)?;
                        panic!("crash after the undo record update");
                    })
                });
                assert!(crashed.is_err());
                assert!(intent.exists());
                let old_undo_record = fs::read(&undo_path).ok();

                let mut revision_after_restart = 0;
                recover_and_finalize(&intent, |record| {
                    finalize_rename_albums_locked(
                        &albums_path,
                        &mut revision_after_restart,
                        record.operation,
                        &record.outcome.image_map(),
                    )?;
                    finalize_undo_record(&undo_path, record)
                })
                .unwrap();

                assert_eq!(revision_after_restart, u64::from(stop_after == 0));
                assert!(!intent.exists());
                let file: serde_json::Value =
                    serde_json::from_slice(&fs::read(&albums_path).unwrap()).unwrap();
                assert_eq!(file[0]["images"], serde_json::json!([b]));
                assert_eq!(fs::read_to_string(a).unwrap(), "b.jpg");
                assert_eq!(fs::read_to_string(b).unwrap(), "a.jpg");
                if undo {
                    assert!(!undo_path.exists());
                } else {
                    assert_eq!(load_journal(&undo_path).unwrap().outcome, outcome);
                    if stop_after == 2 {
                        assert_eq!(fs::read(&undo_path).ok(), old_undo_record);
                    }
                }

                recover_and_finalize(&intent, |_| panic!("completed rename must not replay"))
                    .unwrap();
            }
        }
    }
}
