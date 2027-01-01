//! Memory card detection for "Import from card".
//!
//! The idea follows RapidReady's `drives.rs` by Ole N
//! (from on370/rapidready@013c5bfcb19d210d413a531bd241aac64afdafbf, MIT): a card is a mount under
//! the desktop's removable-media folders (`/run/media/<user>`, `/media/<user>`, `/media`) with a
//! camera folder (`DCIM`, or one for clips) at its root. RapidRoom changes: mounts come from `/proc/self/mountinfo` (no disk
//! enumeration), `/mnt` is left out because it usually holds fixed disks and NAS shares, and the
//! watcher sleeps in `poll()` on the mount table, so it costs nothing until something is mounted.
//! Linux only; other platforms report no cards.

use serde::Serialize;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

const MEDIA_ROOTS: &[&str] = &["/run/media", "/media"];

static ENABLED: AtomicBool = AtomicBool::new(false);
static WATCHER_STARTED: AtomicBool = AtomicBool::new(false);

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CardInfo {
    pub path: String,
    pub name: String,
}

/// A mount point under a removable-media root, not the root (or a per-user folder) itself.
fn is_user_media_mount(mount_point: &Path) -> bool {
    MEDIA_ROOTS.iter().any(|root| {
        mount_point
            .strip_prefix(root)
            .is_ok_and(|rest| rest.components().count() >= 1)
    })
}

fn has_camera_folder(mount_point: &Path) -> bool {
    !crate::library::rapidroom_card_clips::camera_folders(mount_point).is_empty()
}

/// Cards in a mount table, in mount order, without duplicates.
pub(crate) fn cards_in(
    mounts: &[crate::library::linux_mounts::MountEntry],
    has_dcim: impl Fn(&Path) -> bool,
) -> Vec<CardInfo> {
    let mut cards: Vec<CardInfo> = Vec::new();
    for mount in mounts {
        let path = &mount.mount_point;
        if !is_user_media_mount(path) || !has_dcim(path) {
            continue;
        }
        let path_str = path.to_string_lossy().into_owned();
        if cards.iter().any(|c| c.path == path_str) {
            continue;
        }
        cards.push(CardInfo {
            name: path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| path_str.clone()),
            path: path_str,
        });
    }
    cards
}

#[cfg(target_os = "linux")]
fn current_cards() -> Vec<CardInfo> {
    let Ok(content) = std::fs::read_to_string("/proc/self/mountinfo") else {
        return Vec::new();
    };
    cards_in(
        &crate::library::linux_mounts::parse_mountinfo(&content),
        has_camera_folder,
    )
}

#[cfg(not(target_os = "linux"))]
fn current_cards() -> Vec<CardInfo> {
    Vec::new()
}

/// Cards that are mounted right now.
#[tauri::command]
pub fn list_cards() -> Vec<CardInfo> {
    current_cards()
}

/// Turns the watcher's events on or off. The first `true` starts the watcher thread.
#[tauri::command]
pub fn set_card_detection(enabled: bool, app_handle: tauri::AppHandle) {
    ENABLED.store(enabled, Ordering::Relaxed);
    if enabled && !WATCHER_STARTED.swap(true, Ordering::AcqRel) {
        start_watcher(app_handle);
    }
}

/// Blocks forever, calling `inserted` for every card that appears after the call starts.
#[cfg(target_os = "linux")]
fn watch_cards(mut inserted: impl FnMut(&CardInfo)) {
    use std::os::fd::AsRawFd;

    let Ok(mountinfo) = std::fs::File::open("/proc/self/mountinfo") else {
        log::warn!("Card detection is off: /proc/self/mountinfo is not readable");
        return;
    };
    // Cards already in when watching starts are not "inserted".
    let mut known: Vec<PathBuf> = current_cards()
        .into_iter()
        .map(|c| PathBuf::from(c.path))
        .collect();
    loop {
        // The kernel flags the mount table with POLLPRI when a mount changes. The timeout
        // catches a card whose DCIM folder only became readable after the mount.
        let mut fds = libc::pollfd {
            fd: mountinfo.as_raw_fd(),
            events: libc::POLLPRI,
            revents: 0,
        };
        // SAFETY: one valid pollfd for an open file that outlives the call. Each poll
        // re-arms the flag for this file.
        unsafe { libc::poll(&mut fds, 1, 10_000) };
        let cards = current_cards();
        for card in cards
            .iter()
            .filter(|c| !known.iter().any(|k| *k == Path::new(&c.path)))
        {
            inserted(card);
        }
        known = cards.into_iter().map(|c| PathBuf::from(c.path)).collect();
    }
}

#[cfg(target_os = "linux")]
fn start_watcher(app_handle: tauri::AppHandle) {
    use tauri::Emitter;

    let spawned = std::thread::Builder::new()
        .name("card-detect".into())
        .spawn(move || {
            watch_cards(|card| {
                if ENABLED.load(Ordering::Relaxed) {
                    let _ = app_handle.emit("card-inserted", card);
                }
            })
        });
    if let Err(error) = spawned {
        log::warn!("Card detection could not start: {error}");
        WATCHER_STARTED.store(false, Ordering::Release);
    }
}

#[cfg(not(target_os = "linux"))]
fn start_watcher(_app_handle: tauri::AppHandle) {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::linux_mounts::parse_mountinfo;

    const TABLE: &str = "\
22 1 259:2 / / rw,relatime shared:1 - btrfs /dev/nvme0n1p2 rw
40 22 8:1 / /mnt/build rw,relatime shared:20 - ext4 /dev/sda1 rw
41 22 0:50 / /home/user/nas rw,relatime shared:21 - cifs //nas/photos rw
90 22 8:33 / /run/media/alice/SONY\\040A7C rw,nosuid,nodev,relatime shared:30 - exfat /dev/sdc1 rw
91 22 8:49 / /run/media/alice/BACKUP rw,nosuid,nodev,relatime shared:31 - ext4 /dev/sdd1 rw
92 22 8:65 / /media/EOS_DIGITAL rw,relatime shared:32 - vfat /dev/sde1 rw
93 22 0:60 / /media rw,relatime shared:33 - tmpfs tmpfs rw
";

    #[test]
    fn finds_cards_under_media_roots_only() {
        // Pretend every mount has a DCIM folder: only removable-media mounts may count.
        let cards = cards_in(&parse_mountinfo(TABLE), |_| true);
        let paths: Vec<_> = cards.iter().map(|c| c.path.as_str()).collect();
        assert_eq!(
            paths,
            [
                "/run/media/alice/SONY A7C",
                "/run/media/alice/BACKUP",
                "/media/EOS_DIGITAL"
            ]
        );
        assert_eq!(cards[0].name, "SONY A7C");
    }

    #[test]
    fn a_media_disk_without_dcim_is_not_a_card() {
        let cards = cards_in(&parse_mountinfo(TABLE), |p| !p.ends_with("BACKUP"));
        assert!(cards.iter().all(|c| c.name != "BACKUP"));
    }

    #[test]
    fn media_roots_themselves_are_not_cards() {
        assert!(!is_user_media_mount(Path::new("/media")));
        assert!(!is_user_media_mount(Path::new("/run/media")));
        assert!(!is_user_media_mount(Path::new("/mediafiles/x")));
        assert!(!is_user_media_mount(Path::new("/mnt/sd")));
        assert!(is_user_media_mount(Path::new("/run/media/alice/CARD")));
    }

    #[test]
    fn dcim_check_reads_the_folder() {
        let card = tempfile::tempdir().unwrap();
        assert!(!has_camera_folder(card.path()));
        std::fs::create_dir(card.path().join("DCIM")).unwrap();
        assert!(has_camera_folder(card.path()));
    }

    /// Live check with a real mount. Run it, then mount a card (or a loop image with a DCIM
    /// folder) under /run/media within 60 s:
    /// `cargo test --lib card_detect::tests::live -- --ignored --nocapture`
    #[cfg(target_os = "linux")]
    #[test]
    #[ignore]
    fn live_watcher_reports_a_newly_mounted_card() {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || watch_cards(|card| tx.send(card.clone()).unwrap()));
        let card = rx
            .recv_timeout(std::time::Duration::from_secs(60))
            .expect("no card mounted within 60 s");
        println!("card-inserted: {card:?}");
    }
}
