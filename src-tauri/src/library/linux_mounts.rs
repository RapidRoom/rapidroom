//! Network filesystem detection from `/proc/self/mountinfo`.
//!
//! Adapted from RapidReady's `linux_mounts.rs` by sebastian-xyz
//! (from on370/rapidready@013c5bfcb19d210d413a531bd241aac64afdafbf, MIT).
//! RapidRoom changes: the mount table is read after the path is resolved (so a systemd
//! automount is triggered first), `is_network_path` gives a yes/no answer for file operations,
//! and other platforms always answer `false`. Storage pruning also reads a mount-table snapshot.
//!
//! `statfs` magic numbers alone are not enough on Linux:
//! - SMB2/3 mounts (today's default for NAS shares) report `SMB2_SUPER_MAGIC`,
//!   not the legacy `CIFS_SUPER_MAGIC`.
//! - Desktop-mounted shares (GNOME/Nautilus via gvfs, KDE/Dolphin via kio-fuse),
//!   sshfs and rclone are all FUSE mounts, and FUSE is also used for *local*
//!   filesystems such as ntfs-3g, so the FUSE magic number cannot be treated as
//!   "remote" on its own.
//!
//! The mount table carries the real filesystem type (`cifs`, `nfs4`,
//! `fuse.gvfsd-fuse`, `fuse.sshfs`, ...) and the mount source, which lets us
//! classify mounts precisely.
//!
//! The parsing helpers are platform independent so they are unit-tested on every OS;
//! only `is_remote_mount` touches `/proc` and is used on Linux only.

#![cfg_attr(any(target_os = "macos", target_os = "windows"), allow(dead_code))]

use std::path::{Component, Path, PathBuf};

/// Kernel filesystem types that are always network filesystems.
const REMOTE_FS_TYPES: &[&str] = &[
    "cifs",
    "smb3",
    "smbfs",
    "nfs",
    "nfs4",
    "ceph",
    "afs",
    "glusterfs",
    "lustre",
    "gpfs",
    "beegfs",
    "davfs",
    "ncpfs",
    "coda",
];

/// FUSE subtypes (`fuse.<subtype>`) that are network or remote-protocol filesystems.
/// `gvfsd-fuse` (GNOME) and `kio-fuse` (KDE) expose smb://, sftp://, dav://, mtp:// etc.
/// None of these support a local trash or fast random access.
const REMOTE_FUSE_SUBTYPES: &[&str] = &[
    "gvfsd-fuse",
    "kio-fuse",
    "sshfs",
    "rclone",
    "s3fs",
    "goofys",
    "gcsfuse",
    "davfs2",
    "glusterfs",
    "ceph-fuse",
    "curlftpfs",
    "smbnetfs",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MountEntry {
    pub mount_point: PathBuf,
    /// The folder of the filesystem that is mounted: `/`, or a bind mount's or subvolume's path.
    pub root: String,
    pub fs_type: String,
    pub source: String,
}

/// Decodes the octal escapes the kernel uses in mountinfo paths
/// (`\040` = space, `\011` = tab, `\012` = newline, `\134` = backslash).
fn unescape_mount_path(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\'
            && i + 3 < bytes.len()
            && bytes[i + 1..=i + 3]
                .iter()
                .all(|b| (b'0'..=b'7').contains(b))
        {
            let v = (bytes[i + 1] - b'0') as u32 * 64
                + (bytes[i + 2] - b'0') as u32 * 8
                + (bytes[i + 3] - b'0') as u32;
            if v <= 0xFF {
                out.push(v as u8);
                i += 4;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Parses the contents of `/proc/<pid>/mountinfo`.
///
/// Line format (see `man 5 proc`):
/// `36 35 98:0 /mnt1 /mnt2 rw,noatime master:1 - ext3 /dev/root rw,errors=continue`
/// The optional fields before the ` - ` separator vary in number.
pub(crate) fn parse_mountinfo(content: &str) -> Vec<MountEntry> {
    content
        .lines()
        .filter_map(|line| {
            let (pre, post) = line.split_once(" - ")?;
            let mut pre_fields = pre.split(' ').skip(3);
            let root = pre_fields.next()?;
            let mount_point = pre_fields.next()?;
            let mut post_fields = post.split(' ');
            let fs_type = post_fields.next()?;
            let source = post_fields.next().unwrap_or("");
            Some(MountEntry {
                mount_point: PathBuf::from(unescape_mount_path(mount_point)),
                root: unescape_mount_path(root),
                fs_type: fs_type.to_string(),
                source: unescape_mount_path(source),
            })
        })
        .collect()
}

/// Returns the mount that contains `path`: the longest matching mount point.
/// On ties the later entry wins, because a later mount on the same mount point shadows earlier ones.
pub(crate) fn find_mount_for<'a>(mounts: &'a [MountEntry], path: &Path) -> Option<&'a MountEntry> {
    let mut best: Option<&MountEntry> = None;
    for m in mounts {
        if path.starts_with(&m.mount_point) {
            let better = match best {
                None => true,
                Some(b) => m.mount_point.components().count() >= b.mount_point.components().count(),
            };
            if better {
                best = Some(m);
            }
        }
    }
    best
}

/// Classifies a mount as remote/network based on its filesystem type and source.
pub(crate) fn is_remote_mount_entry(entry: &MountEntry) -> bool {
    let fs_type = entry.fs_type.as_str();
    if REMOTE_FS_TYPES.contains(&fs_type) {
        return true;
    }
    if let Some(subtype) = fs_type
        .strip_prefix("fuse.")
        .or_else(|| fs_type.strip_prefix("fuseblk."))
        && REMOTE_FUSE_SUBTYPES.contains(&subtype)
    {
        return true;
    }
    if fs_type == "fuse" || fs_type.starts_with("fuse.") {
        // Unknown FUSE filesystem: a URL-like source (davfs2: "https://...") means remote.
        // Local FUSE filesystems (ntfs-3g, exfat-fuse, AppImage) use a device or name as source.
        return entry.source.contains("://");
    }
    false
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub(crate) fn current_mounts() -> Option<Vec<MountEntry>> {
    let content = std::fs::read_to_string("/proc/self/mountinfo").ok()?;
    Some(parse_mountinfo(&content))
}

/// Linux: determines whether `path` lives on a remote mount using `/proc/self/mountinfo`.
/// Returns `None` if the mount table cannot be read or no mount matches,
/// so the caller can fall back to `statfs`.
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub(crate) fn is_remote_mount(path: &Path) -> Option<bool> {
    // Resolve symlinks (e.g. ~/Pictures/NAS -> /mnt/nas) on the deepest existing ancestor.
    // This also triggers a systemd automount, so the mount table is read afterwards.
    let existing = path.ancestors().find(|a| a.exists()).unwrap_or(path);
    let resolved = std::fs::canonicalize(existing).unwrap_or_else(|_| existing.to_path_buf());

    find_mount_for(&current_mounts()?, &resolved).map(is_remote_mount_entry)
}

/// True when `path` lives on a network share (SMB, NFS, sshfs, gvfs, ...). A mount that can't be
/// classified counts as local. Only Linux reads the mount table; other platforms answer `false`.
pub fn is_network_path(path: &Path) -> bool {
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        is_remote_mount(path).unwrap_or(false)
    }
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    {
        let _ = path;
        false
    }
}

/// The current mount table. Empty when it can't be read, and always empty off Linux.
pub(crate) fn read_mount_table() -> Vec<MountEntry> {
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        std::fs::read_to_string("/proc/self/mountinfo")
            .map(|content| parse_mountinfo(&content))
            .unwrap_or_default()
    }
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    {
        Vec::new()
    }
}

/// The deepest existing ancestor of `path`, with symlinks resolved.
pub(crate) fn resolve_existing(path: &Path) -> PathBuf {
    let existing = path.ancestors().find(|a| a.exists()).unwrap_or(path);
    std::fs::canonicalize(existing).unwrap_or_else(|_| existing.to_path_buf())
}

/// `path` with its symlinks resolved, without looking into an automount or a network share:
/// that could start a mount or hang. What lies inside one is kept as written.
pub(crate) fn resolve_outside_shares(path: &Path, mounts: &[MountEntry]) -> PathBuf {
    const MAX_LINKS: usize = 40;
    if mounts.is_empty() || !path.is_absolute() {
        return path.to_path_buf();
    }
    let mut left: Vec<PathBuf> = steps(path);
    let mut resolved = PathBuf::from("/");
    let mut links = 0;
    while let Some(step) = left.pop() {
        if step == Path::new("..") {
            resolved.pop();
            continue;
        }
        let next = resolved.join(step);
        let share = find_mount_for(mounts, &next)
            .is_some_and(|mount| mount.fs_type == "autofs" || is_remote_mount_entry(mount));
        if share {
            return left.iter().rev().fold(next, |path, step| path.join(step));
        }
        match std::fs::read_link(&next) {
            Ok(target) if links < MAX_LINKS => {
                links += 1;
                if target.is_absolute() {
                    resolved = PathBuf::from("/");
                }
                left.extend(steps(&target));
            }
            _ => resolved = next,
        }
    }
    resolved
}

/// The names in `path`, last one first.
fn steps(path: &Path) -> Vec<PathBuf> {
    path.components()
        .rev()
        .filter(|part| matches!(part, Component::Normal(_) | Component::ParentDir))
        .map(|part| PathBuf::from(part.as_os_str()))
        .collect()
}

/// What tells this volume from another one mounted at the same place: the share's address, or
/// the filesystem's UUID. Never the device name, which changes between two connections.
pub(crate) fn volume_id(mount: &MountEntry) -> Option<String> {
    volume_id_in(mount, Path::new("/dev/disk/by-uuid"))
}

fn volume_id_in(mount: &MountEntry, by_uuid: &Path) -> Option<String> {
    if is_remote_mount_entry(mount) {
        let share = mount.source.trim_end_matches('/');
        return (!share.is_empty()).then(|| format!("share:{share}"));
    }
    if !Path::new(&mount.source).is_absolute() {
        return None;
    }
    let device = std::fs::canonicalize(&mount.source).ok()?;
    std::fs::read_dir(by_uuid)
        .ok()?
        .filter_map(Result::ok)
        .find(|entry| std::fs::canonicalize(entry.path()).is_ok_and(|path| path == device))
        .map(|entry| format!("uuid:{}", entry.file_name().to_string_lossy()))
}

/// An empty directory at a conventional mount root is unavailable when its volume is gone.
/// Only the mount root itself counts (`/mnt/<name>`, `/media/<name>`, `/media/<user>/<name>`,
/// `/run/media/<user>/<name>`), so an empty folder deeper on a local disk is still an empty folder.
pub(crate) fn is_unmounted_mountpoint(path: &Path, mounts: &[MountEntry]) -> bool {
    let Some(mount) = find_mount_for(mounts, path) else {
        return false;
    };
    if mount.fs_type == "autofs" {
        return true;
    }

    [("/mnt", 1), ("/media", 1), ("/media", 2), ("/run/media", 2)]
        .iter()
        .any(|(root, depth)| {
            let root = Path::new(root);
            path.strip_prefix(root)
                .is_ok_and(|rest| rest.components().count() == *depth)
                && !mount.mount_point.starts_with(root)
        })
}

/// Whether `/etc/fstab` has a drive for this folder that is not mounted: the empty folder in its place
/// is on another drive. `path` without links.
pub(crate) fn lacks_its_mount(path: &Path, mounts: &[MountEntry], fstab: &str) -> bool {
    !mounts.is_empty()
        && fstab
            .lines()
            .map(str::trim_start)
            .filter(|line| !line.starts_with('#'))
            .filter_map(|line| line.split_whitespace().nth(1))
            .map(unescape_mount_path)
            .filter(|point| point.starts_with('/') && point != "/")
            .map(PathBuf::from)
            .any(|point| {
                path.starts_with(&point) && !mounts.iter().any(|mount| mount.mount_point == point)
            })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn a_drive_keeps_its_identity_under_another_device_name() {
        let dir = tempfile::tempdir().unwrap();
        let by_uuid = dir.path().join("by-uuid");
        std::fs::create_dir(&by_uuid).unwrap();
        let device = |name: &str| dir.path().join(name);
        for name in ["sda1", "sdb1", "sdc1"] {
            std::fs::write(device(name), b"").unwrap();
        }
        let link = |uuid: &str, name: &str| {
            let _ = std::fs::remove_file(by_uuid.join(uuid));
            std::os::unix::fs::symlink(format!("../{name}"), by_uuid.join(uuid)).unwrap();
        };
        let id = |name: &str| {
            let mount = MountEntry {
                mount_point: "/mnt/usb".into(),
                root: "/".into(),
                fs_type: "ext4".into(),
                source: device(name).to_string_lossy().into_owned(),
            };
            volume_id_in(&mount, &by_uuid)
        };
        link("AAAA-1111", "sda1");
        link("BBBB-2222", "sdc1");
        let before = id("sda1");
        assert_eq!(before.as_deref(), Some("uuid:AAAA-1111"));
        // Plugged in again as sdb1, while another drive took sda1.
        link("AAAA-1111", "sdb1");
        link("BBBB-2222", "sda1");
        assert_eq!(id("sdb1"), before);
        assert_ne!(id("sda1"), before);
        assert_eq!(id("sdc1"), None);
    }

    #[cfg(unix)]
    #[test]
    fn links_are_resolved_up_to_a_share_and_not_inside_it() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let link = |target: &Path, name: &str| {
            std::os::unix::fs::symlink(target, root.join(name)).unwrap();
        };
        std::fs::create_dir(root.join("nas")).unwrap();
        link(&root.join("nas"), "pictures");
        link(Path::new("elsewhere"), "nas/2024");
        for kind in ["autofs systemd-1", "cifs //nas/photos"] {
            let mounts = parse_mountinfo(&format!(
                "22 1 259:2 / / rw shared:1 - btrfs /dev/nvme0n1p3 rw\n\
                 40 22 0:36 / {}/nas rw shared:80 - {kind} rw\n",
                root.display()
            ));
            assert_eq!(
                resolve_outside_shares(&root.join("pictures/2024/may"), &mounts),
                root.join("nas/2024/may"),
            );
        }
    }

    const SAMPLE: &str = "\
22 1 259:2 / / rw,relatime shared:1 - btrfs /dev/nvme0n1p3 rw,seclabel,compress=zstd:1
23 22 259:2 /home /home rw,relatime shared:2 - btrfs /dev/nvme0n1p3 rw,seclabel,compress=zstd:1
40 22 0:36 / /mnt/nas rw,relatime shared:80 - cifs //192.168.1.10/photos rw,vers=3.1.1,cache=strict
41 22 0:37 / /mnt/nfs rw,relatime shared:81 - nfs4 nas.local:/volume1/photos rw,vers=4.2
42 22 0:38 / /run/user/1000/gvfs rw,nosuid,nodev,relatime shared:90 - fuse.gvfsd-fuse gvfsd-fuse rw,user_id=1000,group_id=1000
43 22 8:33 / /run/media/alice/EOS_DIGITAL rw,nosuid,nodev,relatime shared:91 - vfat /dev/sdc1 rw,fmask=0022
44 22 8:17 / /run/media/alice/My\\040Passport rw,nosuid,nodev,relatime shared:92 - fuseblk /dev/sdb1 rw,user_id=0,group_id=0
45 22 0:40 / /home/alice/remote rw,nosuid,nodev,relatime shared:93 - fuse.sshfs alice@server:/data rw,user_id=1000
46 22 0:41 / /mnt/dav rw,nosuid,nodev,relatime shared:94 - fuse https://dav.example.com/photos rw,user_id=0
47 22 0:42 / /run/user/1000/kio-fuse-AbCdEf rw,nosuid,nodev,relatime shared:95 - fuse.kio-fuse kio-fuse rw,user_id=1000
";

    fn remote(path: &str) -> Option<bool> {
        let mounts = parse_mountinfo(SAMPLE);
        find_mount_for(&mounts, Path::new(path)).map(is_remote_mount_entry)
    }

    #[test]
    fn parses_fields_and_escapes() {
        let mounts = parse_mountinfo(SAMPLE);
        assert_eq!(mounts.len(), 10);
        assert_eq!(mounts[2].mount_point, PathBuf::from("/mnt/nas"));
        assert_eq!(mounts[2].fs_type, "cifs");
        assert_eq!(mounts[2].source, "//192.168.1.10/photos");
        assert_eq!(
            mounts[6].mount_point,
            PathBuf::from("/run/media/alice/My Passport")
        );
    }

    #[test]
    fn handles_optional_fields_and_garbage() {
        let line = "50 22 0:50 / /mnt/x rw shared:1 master:2 propagate_from:3 - nfs host:/x rw\nnot a mountinfo line\n";
        let mounts = parse_mountinfo(line);
        assert_eq!(mounts.len(), 1);
        assert_eq!(mounts[0].fs_type, "nfs");
        assert_eq!(mounts[0].mount_point, PathBuf::from("/mnt/x"));
    }

    #[test]
    fn unescapes_octal_sequences() {
        assert_eq!(unescape_mount_path("/a\\040b"), "/a b");
        assert_eq!(unescape_mount_path("/a\\134b"), "/a\\b");
        assert_eq!(unescape_mount_path("/trailing\\04"), "/trailing\\04");
        assert_eq!(unescape_mount_path("/plain"), "/plain");
    }

    #[test]
    fn network_shares_are_remote() {
        assert_eq!(remote("/mnt/nas/2024/IMG_0001.CR3"), Some(true));
        assert_eq!(remote("/mnt/nfs/archive"), Some(true));
        assert_eq!(
            remote("/run/user/1000/gvfs/smb-share:server=nas,share=photos/x.jpg"),
            Some(true)
        );
        assert_eq!(
            remote("/run/user/1000/kio-fuse-AbCdEf/smb/nas/photos"),
            Some(true)
        );
        assert_eq!(remote("/home/alice/remote/pics"), Some(true));
        assert_eq!(remote("/mnt/dav/pics"), Some(true));
    }

    #[test]
    fn local_disks_are_not_remote() {
        assert_eq!(remote("/home/alice/Pictures"), Some(false));
        assert_eq!(remote("/run/media/alice/EOS_DIGITAL/DCIM"), Some(false));
        // ntfs-3g external drive: FUSE, but local
        assert_eq!(remote("/run/media/alice/My Passport/Photos"), Some(false));
        // Prefix match must be component-wise: /mnt/nasbackup is not inside /mnt/nas
        assert_eq!(remote("/mnt/nasbackup"), Some(false));
    }

    #[test]
    fn most_specific_mount_wins() {
        let mounts = parse_mountinfo(SAMPLE);
        let m = find_mount_for(&mounts, Path::new("/home/alice/remote/a")).unwrap();
        assert_eq!(m.fs_type, "fuse.sshfs");
        let m = find_mount_for(&mounts, Path::new("/home/alice/other")).unwrap();
        assert_eq!(m.mount_point, PathBuf::from("/home"));
    }

    #[test]
    fn later_mount_on_same_point_shadows_earlier() {
        let content = "\
22 1 8:1 / / rw - ext4 /dev/sda1 rw
30 22 8:2 / /mnt/data rw - ext4 /dev/sda2 rw
31 22 0:40 / /mnt/data rw - cifs //nas/data rw
";
        let mounts = parse_mountinfo(content);
        let m = find_mount_for(&mounts, Path::new("/mnt/data/x")).unwrap();
        assert_eq!(m.fs_type, "cifs");
    }

    #[test]
    fn systemd_automount_stack_resolves_to_the_share() {
        // Real layout of a `x-systemd.automount` SMB share: the autofs trigger comes first,
        // the cifs mount that it triggers is stacked on top of it.
        let content = "\
60 1 0:50 / / rw - btrfs /dev/mapper/root rw
2029 60 0:133 / /home/user/nas/share rw - autofs systemd-1 rw,fd=444,pgrp=1,timeout=600,direct
178 2029 0:61 / /home/user/nas/share rw - cifs //nas/share rw,vers=3.0
";
        let mounts = parse_mountinfo(content);
        let m = find_mount_for(&mounts, Path::new("/home/user/nas/share/RapidRoom/a.raw")).unwrap();
        assert!(is_remote_mount_entry(m));
        // The automount trigger on its own (share not mounted yet) is not classified as remote.
        let m = find_mount_for(&mounts[..2], Path::new("/home/user/nas/share/a.raw")).unwrap();
        assert!(!is_remote_mount_entry(m));
    }

    #[test]
    fn detects_an_empty_mountpoint_whose_volume_is_not_mounted() {
        let local_only = parse_mountinfo("22 1 8:1 / / rw - ext4 /dev/sda1 rw\n");
        assert!(is_unmounted_mountpoint(Path::new("/mnt/nas"), &local_only));
        assert!(is_unmounted_mountpoint(
            Path::new("/media/nas"),
            &local_only
        ));
        assert!(is_unmounted_mountpoint(
            Path::new("/run/media/user/nas"),
            &local_only
        ));
        assert!(!is_unmounted_mountpoint(
            Path::new("/home/user/empty"),
            &local_only
        ));
        assert!(!is_unmounted_mountpoint(
            Path::new("/mnt/photos/2024"),
            &local_only
        ));
        assert!(!is_unmounted_mountpoint(
            Path::new("/run/media/user/nas/2024"),
            &local_only
        ));

        let mounted = parse_mountinfo(
            "22 1 8:1 / / rw - ext4 /dev/sda1 rw\n30 22 0:40 / /mnt/nas rw - cifs //nas/data rw\n",
        );
        assert!(!is_unmounted_mountpoint(Path::new("/mnt/nas"), &mounted));

        let automount = parse_mountinfo(
            "22 1 8:1 / / rw - ext4 /dev/sda1 rw\n30 22 0:40 / /mnt/nas rw - autofs systemd-1 rw\n",
        );
        assert!(is_unmounted_mountpoint(Path::new("/mnt/nas"), &automount));
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    #[test]
    fn live_mount_table_classifies_temp_dir() {
        // The live table must be readable and the temp dir resolvable; we don't assert the
        // result because CI runners may have unusual layouts, only that detection doesn't fail.
        assert!(is_remote_mount(&std::env::temp_dir()).is_some());
    }

    #[test]
    fn a_drive_of_fstab_that_is_not_mounted_is_missed() {
        let mounts = parse_mountinfo(
            "1 0 8:1 / / rw - ext4 /dev/sda1 rw\n2 1 8:17 / /data rw - ext4 /dev/sdb1 rw\n",
        );
        let fstab = "# comment\n\
                     UUID=1 / ext4 defaults 0 1\n\
                     UUID=2\t/data ext4 nofail 0 2\n\
                     UUID=3 /backup\\040disk ext4 nofail 0 2\n\
                     #UUID=4 /old ext4 nofail 0 2\n\
                     /data/swapfile none swap defaults 0 0\n";
        let lacks = |path: &str| lacks_its_mount(Path::new(path), &mounts, fstab);
        assert!(lacks("/backup disk"));
        assert!(lacks("/backup disk/photos"));
        for there in ["/data/photos", "/home/a", "/backup disk 2", "/old"] {
            assert!(!lacks(there), "{there}");
        }
    }
}
