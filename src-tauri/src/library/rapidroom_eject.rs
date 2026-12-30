//! Eject the card after an import. Only the removable drive the photos came from, only when
//! every one of them is in the destination, never a drive the import wrote to, and not while
//! another import runs. Talks to udisks2 over D-Bus as the current user: no root, no commands.
//!
//! The idea is laurensiusadi/RapidRAW@fb86b8b823 (AGPL-3.0, Laurensius Adi), which adds the same
//! switch with `gio mount -e`; no code is taken from it.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use serde::Serialize;

use crate::library::file_transfer::TransferSummary;
use crate::library::linux_mounts::{MountEntry, find_mount_for};

/// One file system udisks knows, and the drive behind it.
#[derive(Debug, Clone, Default)]
pub(crate) struct Volume {
    pub object: String,
    pub device: PathBuf,
    pub mount_points: Vec<PathBuf>,
    pub drive: String,
    pub removable: bool,
    pub ejectable: bool,
    /// udisks' "this belongs to the system" hint: never offered.
    pub system: bool,
}

/// What an import came from, when that is one removable drive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Source {
    pub object: String,
    pub device: PathBuf,
    pub mount_point: PathBuf,
    pub drive: String,
}

impl Source {
    pub fn name(&self) -> String {
        self.mount_point
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.mount_point.display().to_string())
    }
}

/// The volume a path is on: by the mount's device, else by where udisks says it is mounted.
fn volume_at<'a>(
    volumes: &'a [Volume],
    mounts: &[MountEntry],
    path: &Path,
) -> Option<(&'a Volume, PathBuf)> {
    let mount = find_mount_for(mounts, path)?;
    let volume = volumes
        .iter()
        .find(|v| v.device == Path::new(&mount.source))
        .or_else(|| {
            volumes
                .iter()
                .find(|v| v.mount_points.contains(&mount.mount_point))
        })?;
    Some((volume, mount.mount_point.clone()))
}

/// The removable drive that holds all of `sources`, or nothing to eject.
pub(crate) fn removable_source(
    volumes: &[Volume],
    mounts: &[MountEntry],
    sources: &[PathBuf],
) -> Option<Source> {
    let mut found: Option<Source> = None;
    for path in sources {
        let (volume, mount_point) = volume_at(volumes, mounts, path)?;
        if !volume.removable || volume.system || mount_point == Path::new("/") {
            return None;
        }
        let source = Source {
            object: volume.object.clone(),
            device: volume.device.clone(),
            mount_point,
            drive: volume.drive.clone(),
        };
        if found.as_ref().is_some_and(|found| *found != source) {
            return None;
        }
        found = Some(source);
    }
    found
}

/// Why the drive stays mounted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Kept {
    /// A photo failed or the import stopped early.
    NotAllImported,
    /// The import wrote to the drive it read from.
    WroteToIt,
    OtherImport,
    /// The drive is not there any more, or another one took its place.
    Changed,
}

/// `now` is the source found again after the copying; `written` are the folders written to.
#[allow(clippy::too_many_arguments)]
pub(crate) fn check(
    source: &Source,
    now: Option<&Source>,
    volumes: &[Volume],
    mounts: &[MountEntry],
    written: &[PathBuf],
    summary: &TransferSummary,
    total: usize,
    running_imports: usize,
) -> Result<(), Kept> {
    if summary.failed > 0
        || summary.stopped.is_some()
        || summary.completed + summary.identical_skipped != total
    {
        return Err(Kept::NotAllImported);
    }
    if running_imports > 1 {
        return Err(Kept::OtherImport);
    }
    if now != Some(source) {
        return Err(Kept::Changed);
    }
    for path in written {
        // A folder whose mount can't be told apart from the card's counts as on it.
        let Some(mount) = find_mount_for(mounts, path) else {
            return Err(Kept::WroteToIt);
        };
        if mount.mount_point == source.mount_point
            || volume_at(volumes, mounts, path)
                .is_some_and(|(volume, _)| volume.drive == source.drive)
        {
            return Err(Kept::WroteToIt);
        }
    }
    Ok(())
}

static RUNNING: AtomicUsize = AtomicUsize::new(0);

/// Held by every import while it copies, so that none ejects under another one.
pub(crate) struct RunningImport;

impl RunningImport {
    pub fn start() -> Self {
        RUNNING.fetch_add(1, Ordering::SeqCst);
        Self
    }

    pub fn count() -> usize {
        RUNNING.load(Ordering::SeqCst)
    }
}

impl Drop for RunningImport {
    fn drop(&mut self) {
        RUNNING.fetch_sub(1, Ordering::SeqCst);
    }
}

/// What the import dialog asked for, taken before the copying starts.
pub(crate) struct EjectRequest {
    source: Source,
    sources: Vec<PathBuf>,
}

/// The message for the window.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct EjectReport {
    pub card: String,
    /// `ejected`, `unmounted`, `kept`, `busy` or `failed`.
    pub outcome: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kept: Option<Kept>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl EjectRequest {
    pub fn prepare(source_paths: &[String]) -> Option<Self> {
        let sources: Vec<PathBuf> = source_paths.iter().map(|p| resolve(p)).collect();
        let source = find_source(&sources)?;
        Some(Self { source, sources })
    }

    /// Blocking. Call when the copy loop is done, with its `RunningImport` still held.
    pub fn finish(
        self,
        destination_folder: &str,
        summary: &TransferSummary,
        total: usize,
    ) -> EjectReport {
        let mut written: Vec<PathBuf> = vec![resolve(destination_folder)];
        written.extend(summary.created.iter().map(|p| resolve(p)));
        written.sort();
        written.dedup();
        let mut report = EjectReport {
            card: self.source.name(),
            outcome: "failed",
            kept: None,
            error: None,
        };
        let snapshot = match system::volumes() {
            Ok(volumes) => volumes,
            Err(error) => {
                report.error = Some(error);
                return report;
            }
        };
        let mounts = crate::library::linux_mounts::read_mount_table();
        // Deleting the originals empties the card: the paths are gone, their folders are not.
        let still_there: Vec<PathBuf> = self
            .sources
            .iter()
            .map(|p| crate::library::linux_mounts::resolve_existing(p))
            .collect();
        let now = removable_source(&snapshot, &mounts, &still_there);
        if let Err(kept) = check(
            &self.source,
            now.as_ref(),
            &snapshot,
            &mounts,
            &written,
            summary,
            total,
            RunningImport::count(),
        ) {
            report.outcome = "kept";
            report.kept = Some(kept);
            return report;
        }
        match system::eject(&self.source, &snapshot) {
            Ok(true) => report.outcome = "ejected",
            Ok(false) => report.outcome = "unmounted",
            Err(system::EjectError::Busy) => report.outcome = "busy",
            Err(system::EjectError::Other(error)) => report.error = Some(error),
        }
        log::info!("Eject {}: {}", report.card, report.outcome);
        report
    }
}

/// Where the path really is; also for a folder that is not there (yet).
fn resolve(path: &str) -> PathBuf {
    crate::library::linux_mounts::resolve_existing(Path::new(path))
}

fn find_source(sources: &[PathBuf]) -> Option<Source> {
    let volumes = system::volumes()
        .inspect_err(|e| log::warn!("No udisks, so nothing can be ejected: {e}"))
        .ok()?;
    let mounts = crate::library::linux_mounts::read_mount_table();
    removable_source(&volumes, &mounts, sources)
}

/// The name of the card all these paths are on, when it can be ejected: the dialog shows its
/// switch only then.
#[tauri::command]
pub async fn removable_import_source(paths: Vec<String>) -> Option<String> {
    tauri::async_runtime::spawn_blocking(move || {
        let sources: Vec<PathBuf> = paths.iter().map(|p| resolve(p)).collect();
        find_source(&sources).map(|source| source.name())
    })
    .await
    .ok()
    .flatten()
}

#[cfg(not(target_os = "linux"))]
mod system {
    use super::{Source, Volume};

    pub enum EjectError {
        Busy,
        Other(String),
    }

    pub fn volumes() -> Result<Vec<Volume>, String> {
        Err("Ejecting is only available on Linux.".to_string())
    }

    pub fn eject(_source: &Source, _volumes: &[Volume]) -> Result<bool, EjectError> {
        Err(EjectError::Other(
            "Ejecting is only available on Linux.".to_string(),
        ))
    }
}

#[cfg(target_os = "linux")]
mod system {
    use super::{Source, Volume};
    use std::collections::HashMap;
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    use std::path::PathBuf;
    use std::time::Duration;
    use zbus::{Connection, OwnedObjectPath, OwnedVariant, Proxy};

    const SERVICE: &str = "org.freedesktop.UDisks2";
    const BLOCK: &str = "org.freedesktop.UDisks2.Block";
    const FILESYSTEM: &str = "org.freedesktop.UDisks2.Filesystem";
    const ENCRYPTED_BACKING: &str = "CryptoBackingDevice";
    const DRIVE: &str = "org.freedesktop.UDisks2.Drive";
    const BUSY: &str = "org.freedesktop.UDisks2.Error.DeviceBusy";

    type Properties = HashMap<String, OwnedVariant>;
    type Objects = HashMap<OwnedObjectPath, HashMap<String, Properties>>;

    pub enum EjectError {
        Busy,
        Other(String),
    }

    fn get<T: TryFrom<OwnedVariant>>(properties: &Properties, name: &str) -> Option<T> {
        properties.get(name)?.try_clone().ok()?.try_into().ok()
    }

    /// udisks gives paths as NUL-terminated bytes.
    fn path_from(mut bytes: Vec<u8>) -> PathBuf {
        if bytes.last() == Some(&0) {
            bytes.pop();
        }
        PathBuf::from(OsStr::from_bytes(&bytes))
    }

    fn flag(properties: Option<&Properties>, name: &str) -> bool {
        properties.and_then(|p| get::<bool>(p, name)) == Some(true)
    }

    fn parse(objects: &Objects) -> Vec<Volume> {
        let by_path: HashMap<&str, &HashMap<String, Properties>> = objects
            .iter()
            .map(|(path, interfaces)| (path.as_str(), interfaces))
            .collect();
        objects
            .iter()
            .filter_map(|(path, interfaces)| {
                let block = interfaces.get(BLOCK)?;
                let mounted = interfaces.get(FILESYSTEM)?;
                let drive_of = |block: &Properties| {
                    get::<OwnedObjectPath>(block, "Drive")
                        .map(|p| p.as_str().to_string())
                        .filter(|p| p != "/")
                };
                // An unlocked encrypted card: the drive is behind the locked partition.
                let drive = drive_of(block).or_else(|| {
                    let backing = get::<OwnedObjectPath>(block, ENCRYPTED_BACKING)?;
                    drive_of(by_path.get(backing.as_str())?.get(BLOCK)?)
                })?;
                let properties = by_path.get(drive.as_str()).and_then(|i| i.get(DRIVE));
                Some(Volume {
                    object: path.as_str().to_string(),
                    device: path_from(get(block, "Device")?),
                    mount_points: get::<Vec<Vec<u8>>>(mounted, "MountPoints")?
                        .into_iter()
                        .map(path_from)
                        .collect(),
                    removable: flag(properties, "Removable") || flag(properties, "MediaRemovable"),
                    ejectable: flag(properties, "Ejectable"),
                    system: flag(Some(block), "HintSystem"),
                    drive,
                })
            })
            .collect()
    }

    pub fn volumes() -> Result<Vec<Volume>, String> {
        zbus::block_on(async {
            let connection = Connection::system().await?;
            let manager = Proxy::new(
                &connection,
                SERVICE,
                "/org/freedesktop/UDisks2",
                "org.freedesktop.DBus.ObjectManager",
            )
            .await?;
            let objects: Objects = manager.call("GetManagedObjects", &()).await?;
            Ok::<_, zbus::Error>(parse(&objects))
        })
        .map_err(|e| e.to_string())
    }

    fn explain(error: zbus::Error) -> EjectError {
        match &error {
            zbus::Error::MethodError(name, detail, _) if name.as_str() == BUSY => {
                log::info!("The card is busy: {detail:?}");
                EjectError::Busy
            }
            zbus::Error::MethodError(_, Some(detail), _) => EjectError::Other(detail.clone()),
            _ => EjectError::Other(error.to_string()),
        }
    }

    /// Unmounts the card's file system, then ejects the drive unless something else on it is
    /// still mounted. `Ok(true)` when the drive was ejected.
    pub fn eject(source: &Source, volumes: &[Volume]) -> Result<bool, EjectError> {
        // Never ask for a password: a drive this user may not eject stays.
        let options: HashMap<&str, zbus::Variant> =
            HashMap::from([("auth.no_user_interaction", true.into())]);
        zbus::block_on(async {
            let connection = Connection::system().await.map_err(explain)?;
            let filesystem = Proxy::new(&connection, SERVICE, source.object.as_str(), FILESYSTEM)
                .await
                .map_err(explain)?;
            // A thumbnail still being read lets go within a moment.
            let mut tries = 0;
            loop {
                match filesystem.call::<_, _, ()>("Unmount", &(&options,)).await {
                    Ok(()) => break,
                    Err(error) => match explain(error) {
                        EjectError::Busy if tries < 5 => {
                            tries += 1;
                            std::thread::sleep(Duration::from_millis(600));
                        }
                        other => return Err(other),
                    },
                }
            }
            let others_mounted = volumes.iter().any(|v| {
                v.drive == source.drive && v.object != source.object && !v.mount_points.is_empty()
            });
            let ejectable = volumes
                .iter()
                .any(|v| v.object == source.object && v.ejectable);
            if others_mounted || !ejectable {
                return Ok(false);
            }
            let drive = Proxy::new(&connection, SERVICE, source.drive.as_str(), DRIVE)
                .await
                .map_err(explain)?;
            match drive.call::<_, _, ()>("Eject", &(&options,)).await {
                Ok(()) => Ok(true),
                // Already unmounted, so it can be pulled even if the eject is refused.
                Err(error) => {
                    log::warn!("Unmounted, but the drive did not eject: {error}");
                    Ok(false)
                }
            }
        })
    }
}

#[cfg(test)]
#[path = "rapidroom_eject_tests.rs"]
mod tests;
