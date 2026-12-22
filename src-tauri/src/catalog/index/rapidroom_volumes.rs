//! Tells an emptied library folder from the bare folder that an unmounted drive or share leaves
//! behind (#853). While a library folder lists photos, the catalog notes which volume it is on.
//! When the folder turns up empty later, it only counts as emptied if that volume is still
//! mounted there. A folder without a note counts as unmounted, which keeps its rows.
//!
//! Only Linux has a mount table to ask. Other systems behave as they did before.

use super::roots;
use crate::library::linux_mounts::{
    MountEntry, find_mount_for, is_remote_mount_entry, read_mount_table, resolve_outside_shares,
    volume_id,
};
use crate::library::listing::lists_nothing;
use rusqlite::OptionalExtension;
use std::path::Path;

pub const SUPPORTED: bool = cfg!(target_os = "linux");
const AUTOFS: &str = "autofs";

pub fn meta_key(root_id: &str) -> String {
    format!("rapidroom_volume:{root_id}")
}

#[cfg(not(test))]
fn mount_table() -> Vec<MountEntry> {
    read_mount_table()
}

/// Mounts that a test pretends to have, on top of the real ones.
#[cfg(test)]
pub(crate) static TEST_MOUNTS: std::sync::Mutex<Vec<MountEntry>> =
    std::sync::Mutex::new(Vec::new());

#[cfg(test)]
fn mount_table() -> Vec<MountEntry> {
    let mut mounts = read_mount_table();
    mounts.extend(TEST_MOUNTS.lock().unwrap().iter().cloned());
    mounts
}

/// The volume that `folder` is on and where that is mounted, or `None` when nothing identifies
/// it. The mount point counts too: a leftover folder can be on the same disk as a btrfs
/// subvolume or bind mount that belongs there.
fn volume_at(folder: &Path, mounts: &[MountEntry]) -> Option<String> {
    let mount = find_mount_for(mounts, &resolve_outside_shares(folder, mounts))?;
    if mount.fs_type == AUTOFS {
        return None;
    }
    // There is only one of these, and in some setups its device has no usable name.
    if mount.mount_point == Path::new("/") {
        return Some("system".to_string());
    }
    let id = volume_id(mount).or_else(|| {
        // ZFS, overlay and the like have no device. A device name alone identifies nothing.
        (!Path::new(&mount.source).starts_with("/dev"))
            .then(|| format!("{}:{}", mount.fs_type, mount.source))
    })?;
    Some(format!("{id} at {}", mount.mount_point.display()))
}

pub fn current_volume(folder: &Path) -> Option<String> {
    volume_at(folder, &mount_table())
}

/// Whether reading `folder` may hang or start a mount, also when a symlink leads there.
pub fn on_share(folder: &Path) -> bool {
    if roots::on_network_drive(folder) {
        return true;
    }
    let mounts = mount_table();
    find_mount_for(&mounts, &resolve_outside_shares(folder, &mounts))
        .is_some_and(|mount| mount.fs_type == AUTOFS || is_remote_mount_entry(mount))
}

fn noted_volume(root_id: &str) -> Option<String> {
    super::get()?
        .read(|conn| {
            conn.prepare_cached("SELECT value FROM meta WHERE key = ?1")?
                .query_row([meta_key(root_id)], |row| row.get(0))
                .optional()
        })
        .ok()?
}

fn has_rows(root_id: &str) -> bool {
    super::get().is_some_and(|index| {
        index
            .read(|conn| {
                conn.prepare_cached(
                    "SELECT EXISTS (SELECT 1 FROM dirs d WHERE d.root_id = ?1
                       AND (d.rel_path != '' OR EXISTS
                         (SELECT 1 FROM files f WHERE f.dir_id = d.dir_id)))",
                )?
                .query_row([root_id], |row| row.get(0))
            })
            // Unknown, so the folder has to prove itself.
            .unwrap_or(true)
    })
}

/// Notes the volume of a library folder that lists photos or folders.
pub fn note_volume(root_id: &str, volume: Option<String>) {
    if noted_volume(root_id) == volume {
        return;
    }
    let key = meta_key(root_id);
    super::submit(1, move |conn| {
        match volume {
            Some(volume) => conn.execute(
                "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
                [key, volume],
            )?,
            None => conn.execute("DELETE FROM meta WHERE key = ?1", [key])?,
        };
        Ok(())
    });
}

/// A check whether the library folder `root_id` is there, for the thread that may hang on it.
/// The catalog is asked right away and the folder only when the check runs.
pub fn presence_check(root_id: &str) -> impl FnOnce(&Path) -> bool + Send + 'static {
    let rows = SUPPORTED && has_rows(root_id);
    let noted = noted_volume(root_id).filter(|_| rows);
    move |folder| {
        if !folder.is_dir() {
            return false;
        }
        if !rows {
            return true;
        }
        let mounts = mount_table();
        if noted.is_some() && noted == volume_at(folder, &mounts) {
            return true;
        }
        // Reading an idle automount would mount it on every check. If that mount fails, the
        // folder gives an error instead of an empty list.
        let idle_automount = find_mount_for(&mounts, &resolve_outside_shares(folder, &mounts))
            .is_some_and(|mount| mount.fs_type == AUTOFS);
        idle_automount || !lists_nothing(folder, true).unwrap_or(false)
    }
}

/// Whether a library folder that was just listed as empty really is. Looks again between two
/// looks at the mount table, because the volume may have come or gone during that listing.
pub fn really_empty(root_id: &str, folder: &Path, videos_supported: bool) -> bool {
    let nothing = |videos| lists_nothing(folder, videos).unwrap_or(false);
    let noted = noted_volume(root_id);
    let mounted = || noted.is_some() && noted == current_volume(folder);
    if mounted() && nothing(videos_supported) && mounted() {
        return true;
    }
    // Not empty, it only holds videos that can't be shown now.
    !videos_supported && nothing(false) && !nothing(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::linux_mounts::parse_mountinfo;

    #[test]
    fn a_volume_is_known_by_its_identity_and_mount_point() {
        const SYSTEM: &str = "22 1 0:22 / / rw - btrfs /dev/root rw\n";
        let at = |extra: &str| {
            let mounts = parse_mountinfo(&format!("{SYSTEM}{extra}"));
            volume_at(Path::new("/nowhere/photos/japan"), &mounts)
        };
        let share = at("40 22 0:36 / /nowhere/photos rw - cifs //nas/photos rw");
        assert!(share.is_some());
        assert_ne!(share, at(""));
        assert_ne!(
            share,
            at("40 22 0:36 / /nowhere/photos rw - cifs //nas/other rw")
        );
        assert_ne!(share, at("40 22 0:36 / /nowhere rw - cifs //nas/photos rw"));
        assert!(at("").is_some());
        assert!(at("40 22 0:36 / /nowhere/photos rw - zfs tank/photos rw").is_some());
        for unknown in ["ext4 /dev/no-such-device", "autofs systemd-1"] {
            let mount = format!("40 22 0:36 / /nowhere/photos rw - {unknown} rw");
            assert_eq!(at(&mount), None);
        }
    }
}
