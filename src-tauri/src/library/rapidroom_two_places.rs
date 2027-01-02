//! Whether the two copies of a photo are two files, on the two places that were chosen (issue #1402).
//! An original on the card may go because of them, so a doubt counts as "no second copy".
//!
//! Two paths can be one file through a link, a bind mount or the same share mounted twice. Links are
//! followed, and device and inode tell a hard link or a folder with two paths. The mount table knows
//! a folder *inside* the library that has another path, as long as both mounts name their drive or
//! share alike. A share with two names (`nas` and its address, SMB and NFS, a share inside another
//! one) is told only by looking: what is made in one folder must not show up in the other one.

use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::library::linux_mounts::{
    MountEntry, find_mount_for, read_mount_table, resolve_existing,
};
use crate::library::rapidroom_import_batch::is_on_drive;
use crate::library::rapidroom_unfinished_copies::new_copy_in;

/// The path without links. Folders at its end that are not made yet stay as they are.
pub(crate) fn real_path(path: &Path) -> PathBuf {
    let there = path.ancestors().find(|folder| folder.exists());
    let rest = there.and_then(|there| path.strip_prefix(there).ok());
    resolve_existing(path).join(rest.unwrap_or(Path::new("")))
}

/// Where a folder is on its drive or share: the same for each mount of it.
fn place_on_drive(mounts: &[MountEntry], path: &Path) -> Option<PathBuf> {
    let mount = find_mount_for(mounts, path)?;
    // `tmpfs`, `overlay` and the like name no drive, and `/dev/fuse` is not one.
    if !mount.source.contains('/') || mount.source == "/dev/fuse" {
        return None;
    }
    let inside = path.strip_prefix(&mount.mount_point).ok()?;
    let root = mount.root.trim_start_matches('/');
    Some(Path::new(&mount.source).join(root).join(inside))
}

/// Whether `outer` is `folder` or around it, also when it has another path there (a bind mount, or a
/// share that is mounted twice). Both without links.
pub(crate) fn is_within(folder: &Path, outer: &Path) -> bool {
    #[cfg(unix)]
    {
        let outer = folder_id(outer);
        if outer.is_some() && folder.ancestors().any(|folder| folder_id(folder) == outer) {
            return true;
        }
    }
    folder.starts_with(outer) || is_within_on_drive(&read_mount_table(), folder, outer)
}

fn is_within_on_drive(mounts: &[MountEntry], folder: &Path, outer: &Path) -> bool {
    let places = (
        place_on_drive(mounts, folder),
        place_on_drive(mounts, outer),
    );
    matches!(places, (Some(folder), Some(outer)) if folder.starts_with(&outer))
}

#[cfg(unix)]
fn folder_id(path: &Path) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    fs::metadata(path).ok().map(|meta| (meta.dev(), meta.ino()))
}

pub(crate) struct TwoPlaces {
    destination: PathBuf,
    second: PathBuf,
    /// Pairs of folders → whether they are one place.
    asked: HashMap<(PathBuf, PathBuf), bool>,
}

impl TwoPlaces {
    pub(crate) fn new(destination: &Path, second: &Path) -> Self {
        Self {
            destination: destination.to_path_buf(),
            second: second.to_path_buf(),
            asked: HashMap::new(),
        }
    }

    /// Whether this folder is really in the one for the second copies, and not in the library.
    pub(crate) fn check_second_folder(&self, folder: &Path) -> Result<(), String> {
        let real = fs::canonicalize(folder).map_err(|error| told(folder, &error))?;
        if !real.starts_with(real_path(&self.second)) {
            return Err(format!(
                "{} leads out of the folder for the second copies, to {}",
                folder.display(),
                real.display()
            ));
        }
        if is_within(&real, &real_path(&self.destination)) {
            return Err(one_place(&self.destination, folder));
        }
        Ok(())
    }

    /// Whether the folders of both copies are two places. Where only that can tell, an empty file is
    /// made in the second one for a moment.
    pub(crate) fn check_folders(&mut self, first: &Path, second: &Path) -> Result<(), String> {
        let pair = (first.to_path_buf(), second.to_path_buf());
        match self.asked.get(&pair) {
            Some(true) => return Err(one_place(first, second)),
            Some(false) => return Ok(()),
            None => {}
        }
        self.check_second_folder(second)?;
        // A first copy that is gone fails `check_files`, after the second one is safe.
        let Ok(real_first) = fs::canonicalize(first) else {
            return Ok(());
        };
        let real_second = fs::canonicalize(second).map_err(|error| told(second, &error))?;
        let is_one = is_within(&real_first, &real_path(&self.second))
            || is_within(&real_first, &real_second)
            || !(is_on_drive(&real_first) && is_on_drive(&real_second))
                && shows_up(&real_first, &real_second).map_err(|error| told(second, &error))?;
        self.asked.insert(pair, is_one);
        if is_one {
            return Err(one_place(first, second));
        }
        Ok(())
    }
}

fn told(path: &Path, error: &io::Error) -> String {
    format!("{}: {error}", path.display())
}

fn one_place(first: &Path, second: &Path) -> String {
    format!(
        "{} and {} are the same place, so this is no second copy",
        first.display(),
        second.display()
    )
}

/// Whether a file that is made in `second` is in `first` too. Its name is new, so no system answers
/// from what it remembers.
fn shows_up(first: &Path, second: &Path) -> io::Result<bool> {
    let (file, _unfinished) = new_copy_in(second)?;
    let name = file.path().file_name().unwrap_or_default();
    match fs::symlink_metadata(first.join(name)) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

/// Whether both are there as two files. Their folders are known to be two places.
pub(crate) fn check_files(first: &Path, second: &Path) -> Result<(), String> {
    let one = fs::metadata(first).map_err(|error| told(first, &error))?;
    let other = fs::symlink_metadata(second).map_err(|error| told(second, &error))?;
    if !one.is_file() || !other.is_file() {
        return Err(format!("{} is no file", second.display()));
    }
    if fs::canonicalize(first).ok() == fs::canonicalize(second).ok()
        || may_be_hard_link((first, &one), (second, &other))
    {
        return Err(format!(
            "{} and {} are one file, so this is no second copy",
            first.display(),
            second.display()
        ));
    }
    Ok(())
}

#[cfg(unix)]
fn may_be_hard_link(first: (&Path, &fs::Metadata), second: (&Path, &fs::Metadata)) -> bool {
    use std::os::unix::fs::MetadataExt;
    let is_sure = |path: &Path| path.parent().is_some_and(is_on_drive);
    if (first.1.dev(), first.1.ino()) == (second.1.dev(), second.1.ino()) {
        return true;
    }
    // Two mounts of one share number a file differently, and some shares number each name of a file.
    // But all say that it has more than one name.
    first.1.nlink() > 1 && second.1.nlink() > 1 && !(is_sure(first.0) && is_sure(second.0))
}

#[cfg(not(unix))]
fn may_be_hard_link(_first: (&Path, &fs::Metadata), _second: (&Path, &fs::Metadata)) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::linux_mounts::parse_mountinfo;

    /// Nobody can mount in a test, so the table is made up.
    #[test]
    fn a_folder_of_the_library_is_known_under_its_other_mounts() {
        let mounts = parse_mountinfo(
            "1 0 8:1 / / rw - ext4 /dev/sda1 rw
             2 1 8:17 / /data rw - ext4 /dev/sdb1 rw
             3 1 8:17 /library/2025 /backup/2026 rw - ext4 /dev/sdb1 rw
             4 1 0:50 / /home/a/nas rw - cifs //nas/photos rw
             5 1 0:51 / /mnt/again rw - cifs //nas/photos rw
             6 1 0:52 / /mnt/year rw - nfs4 nas:/photos/2026 rw
             7 1 0:53 / /mnt/export rw - nfs4 nas:/photos rw
             8 1 0:54 / /tmp/a rw - tmpfs tmpfs rw
             9 1 0:55 / /tmp/b rw - tmpfs tmpfs rw"
                .lines()
                .map(|line| format!("{}\n", line.trim_start()))
                .collect::<String>()
                .as_str(),
        );
        let within = |folder: &str, outer: &str| {
            is_within_on_drive(&mounts, Path::new(folder), Path::new(outer))
        };
        assert!(within("/backup/2026", "/data/library"));
        assert!(!within("/backup/2027", "/data/library"));
        assert!(within("/mnt/again/2026/01-02", "/home/a/nas/2026"));
        assert!(!within("/mnt/again/backup", "/home/a/nas/library"));
        assert!(within("/mnt/year", "/mnt/export/2026"));
        assert!(!within("/tmp/a/x", "/tmp/b/x"), "two tmpfs are two places");
    }

    #[cfg(unix)]
    #[test]
    fn links_to_one_folder_or_file_are_no_second_place() {
        use std::os::unix::fs::symlink;
        let root = tempfile::tempdir().unwrap();
        let at = |name: &str| root.path().join(name);
        for name in ["library/1", "library/2", "second/1", "elsewhere"] {
            fs::create_dir_all(at(name)).unwrap();
        }
        symlink(at("library/1"), at("second/to-library")).unwrap();
        symlink(at("elsewhere"), at("second/out")).unwrap();
        symlink(at("second/1"), at("library/to-second")).unwrap();
        let mut places = TwoPlaces::new(&at("library"), &at("second"));
        let mut is_apart = |a: &str, b: &str| places.check_folders(&at(a), &at(b)).is_ok();
        assert!(is_apart("library/1", "second/1"));
        assert!(!is_apart("library/1", "second/to-library"));
        assert!(!is_apart("library/2", "second/to-library"));
        assert!(!is_apart("library/1", "second/out"));
        assert!(!is_apart("library/to-second", "second/1"));
        assert!(shows_up(&at("library/to-second"), &at("second/1")).unwrap());
        assert!(!shows_up(&at("library/1"), &at("second/1")).unwrap());
        assert_eq!(fs::read_dir(at("second/1")).unwrap().count(), 0);

        fs::write(at("library/1/A"), b"a").unwrap();
        fs::copy(at("library/1/A"), at("second/1/copy")).unwrap();
        fs::hard_link(at("library/1/A"), at("second/1/hard")).unwrap();
        symlink(at("library/1/A"), at("second/1/soft")).unwrap();
        let are_two = |name: &str| check_files(&at("library/1/A"), &at(name)).is_ok();
        assert!(are_two("second/1/copy"));
        for name in ["hard", "soft", "missing"] {
            assert!(!are_two(&format!("second/1/{name}")), "{name}");
        }
    }

    /// Without the numbers of the server a share gives each name of a file its own. `/dev/shm` has no
    /// drive either.
    #[cfg(target_os = "linux")]
    #[test]
    fn files_with_more_names_are_in_doubt_where_numbers_say_little() {
        let root = tempfile::tempdir_in("/dev/shm").unwrap();
        let at = |name: &str| root.path().join(name);
        for name in ["A", "B"] {
            fs::write(at(name), b"a").unwrap();
        }
        assert!(check_files(&at("A"), &at("B")).is_ok());
        fs::hard_link(at("A"), at("A2")).unwrap();
        assert!(check_files(&at("A"), &at("B")).is_ok());
        fs::hard_link(at("B"), at("B2")).unwrap();
        assert!(check_files(&at("A"), &at("B")).is_err());
    }
}
