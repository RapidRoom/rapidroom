//! A library folder whose drive or share is unmounted while its empty mount folder stays (#853).

use super::*;
use crate::catalog::index::rapidroom_tests::catalog_guard;
use crate::catalog::index::roots::{Root, library_root, set_library_roots};
use crate::catalog::index::watcher::availability_changed;
use crate::library::linux_mounts::MountEntry;
use crate::library::offline::{OFFLINE_REASON, offline_refusal};
use std::process::Command;

struct Library {
    _catalog: std::sync::MutexGuard<'static, ()>,
    dir: tempfile::TempDir,
}

impl Drop for Library {
    fn drop(&mut self) {
        set_library_roots(Vec::new());
        volumes::TEST_MOUNTS.lock().unwrap().clear();
    }
}

impl Library {
    /// `photos` is the library folder. What is on the drive waits in `drive`.
    fn new() -> Library {
        let library = Library {
            _catalog: catalog_guard(),
            dir: tempfile::tempdir().unwrap(),
        };
        fs::create_dir(library.photos()).unwrap();
        fs::create_dir_all(library.drive().join("japan")).unwrap();
        for name in ["a.ARW", "japan/b.ARW"] {
            fs::write(library.drive().join(name), b"raw").unwrap();
        }
        let sidecar = r#"{"version":1,"rating":4,"adjustments":null}"#;
        fs::write(library.drive().join("a.ARW.rrdata"), sidecar).unwrap();
        library
    }

    fn photos(&self) -> PathBuf {
        self.dir.path().join("photos")
    }

    fn drive(&self) -> PathBuf {
        self.dir.path().join("drive")
    }

    fn set_mount(&self, fs_type: &str, source: &str) {
        *volumes::TEST_MOUNTS.lock().unwrap() = vec![MountEntry {
            mount_point: self.photos().canonicalize().unwrap(),
            root: "/".into(),
            fs_type: fs_type.into(),
            source: source.into(),
        }];
    }

    fn set_share(&self, share: &str) {
        self.set_mount("cifs", share);
    }

    fn clear(&self) {
        fs::remove_dir_all(self.photos()).unwrap();
        fs::create_dir(self.photos()).unwrap();
    }

    fn mount(&self) {
        fs::remove_dir(self.photos()).unwrap();
        fs::rename(self.drive(), self.photos()).unwrap();
        self.set_share("//nas/photos");
    }

    fn unmount(&self) {
        fs::rename(self.photos(), self.drive()).unwrap();
        fs::create_dir(self.photos()).unwrap();
        volumes::TEST_MOUNTS.lock().unwrap().clear();
    }

    /// What a reload of the library folders does.
    fn reload(&self) -> Arc<Root> {
        index::drain();
        let root = set_library_roots(vec![library_root(&self.photos(), true)]).remove(0);
        assert!(!availability_changed(std::slice::from_ref(&root)));
        root
    }

    fn list(&self, recursive: bool) -> std::io::Result<Vec<ImageFile>> {
        let path = self.photos().to_string_lossy().into_owned();
        list_from_disk_io(&path, recursive, &ListingContext::current())
    }

    fn refresh(&self, folder: &str) -> Option<Refreshed> {
        refresh_dir(&self.photos().join(folder), &ListingContext::current())
    }

    /// Names and ratings in the catalog.
    fn rows(&self) -> Vec<(String, i64)> {
        index::drain();
        let id = roots::root_id(&self.photos());
        index::get()
            .unwrap()
            .read(|conn| {
                conn.prepare(
                    "SELECT f.name, i.rating FROM images i JOIN files f USING (file_id)
                     JOIN dirs d USING (dir_id) WHERE d.root_id = ?1 ORDER BY f.name",
                )?
                .query_map([&id], |row| Ok((row.get(0)?, row.get(1)?)))?
                .collect()
            })
            .unwrap()
    }

    fn refused(&self) -> bool {
        let photos = self.photos();
        let import = serde_json::json!({ "sourcePaths": ["/card/c.arw"],
            "destinationFolder": photos });
        let create = serde_json::json!({ "path": photos.join("new") });
        let refused = offline_refusal("import_files", &import);
        assert_eq!(refused, offline_refusal("create_folder", &create));
        assert!(refused.is_none_or(|reason| reason == OFFLINE_REASON));
        refused.is_some()
    }

    fn assert_offline_with_rows(&self) {
        // The folder is still taken for online here, as right after the unmount.
        for folder in ["", "japan"] {
            assert!(self.refresh(folder).is_none());
        }
        verify_listing(
            &self.photos().to_string_lossy(),
            true,
            VERIFY_GENERATION.load(Ordering::SeqCst),
        );
        assert!(self.list(false).is_err());
        assert!(self.list(true).is_err());
        assert_eq!(self.rows(), both());

        assert!(availability_changed(&roots::library_roots()));
        assert!(!self.reload().is_online());
        assert!(self.refused());
        assert!(self.refresh("").is_none());
        let path = self.photos().to_string_lossy().into_owned();
        let shown = list_unavailable(&path, true, &ListingContext::current()).unwrap();
        assert_eq!(shown.len(), 2);
        assert_eq!(self.rows(), both());
    }

    fn assert_back(&self) {
        assert!(availability_changed(&roots::library_roots()));
        assert!(self.reload().is_online());
        assert!(!self.refused());
        assert_eq!(self.list(true).unwrap().len(), 2);
        assert_eq!(self.rows(), both());
    }
}

fn both() -> Vec<(String, i64)> {
    vec![("a.ARW".to_string(), 4), ("b.ARW".to_string(), 0)]
}

#[test]
fn an_unmounted_library_keeps_its_rows_and_returns_by_itself() {
    let library = Library::new();
    library.mount();
    assert!(library.reload().is_online());
    assert_eq!(library.list(true).unwrap().len(), 2);

    library.unmount();
    library.assert_offline_with_rows();

    library.mount();
    library.assert_back();
}

#[test]
fn other_photos_in_the_same_place_do_not_replace_the_library() {
    let library = Library::new();
    library.mount();
    library.reload();
    library.list(true).unwrap();
    let id = roots::root_id(&library.photos());
    index::drain();
    let noted = volumes::noted_volume(&id);

    // A stray photo in the folder that the unmount left, then another share.
    library.unmount();
    for stray in ["stray.jpg", "other/c.ARW"] {
        let stray = library.photos().join(stray);
        fs::create_dir_all(stray.parent().unwrap()).unwrap();
        fs::write(stray, b"raw").unwrap();
        library.assert_offline_with_rows();
        assert_eq!(volumes::noted_volume(&id), noted);
        roots::set_library_roots(vec![Root {
            state: roots::RootState::Online,
            ..(*roots::library_roots()[0]).clone()
        }]);
        library.set_share("//nas/other");
    }
    library.assert_offline_with_rows();

    // Removed and added again, the folder takes what is there now.
    index::submit_wait(1, {
        let id = id.clone();
        move |conn| index::rows::detach_root(conn, &id)
    })
    .unwrap();
    assert!(library.reload().is_online());
    assert_eq!(library.list(true).unwrap().len(), 2);
    let names: Vec<String> = library.rows().into_iter().map(|(name, _)| name).collect();
    assert_eq!(names, ["c.ARW", "stray.jpg"]);
    index::drain();
    let now = volumes::noted_volume(&id);
    assert!(now.is_some() && now != noted);
}

#[test]
fn the_same_photos_on_a_new_volume_are_the_same_library() {
    let library = Library::new();
    library.mount();
    library.reload();
    library.list(true).unwrap();
    let id = roots::root_id(&library.photos());
    index::drain();
    let noted = volumes::noted_volume(&id);

    library.set_share("//new-nas/photos");
    fs::remove_file(library.photos().join("a.ARW")).unwrap();
    assert!(library.reload().is_online());
    assert!(library.refresh("").is_some());
    assert_eq!(library.rows(), both()[1..]);
    let now = volumes::noted_volume(&id);
    assert!(now.is_some() && now != noted);
}

#[test]
fn a_mounted_share_that_lists_empty_keeps_its_rows() {
    let library = Library::new();
    library.mount();
    library.reload();
    library.list(true).unwrap();
    library.clear();
    // Online, so the check that runs every minute has nothing to reload.
    assert!(library.reload().is_online());
    for _ in 0..2 {
        assert!(library.refresh("").is_none());
        assert!(library.list(true).is_err());
        assert!(!availability_changed(&roots::library_roots()));
    }
    assert_eq!(library.rows(), both());

    // One folder of the share that was emptied does clear.
    fs::create_dir(library.photos().join("japan")).unwrap();
    assert!(library.refresh("japan").is_some());
    assert_eq!(library.rows(), both()[..1]);
}

#[test]
fn an_empty_known_folder_under_the_mount_does_not_clear_its_rows() {
    let library = Library::new();
    library.mount();
    library.reload();
    library.list(true).unwrap();
    library.unmount();
    let japan = library.photos().join("japan");
    fs::create_dir(&japan).unwrap();

    assert!(library.refresh("japan").is_none());
    let path = japan.to_string_lossy().into_owned();
    for recursive in [false, true] {
        assert!(list_from_disk_io(&path, recursive, &ListingContext::current()).is_err());
    }
    library.assert_offline_with_rows();

    fs::remove_dir(japan).unwrap();
    library.mount();
    library.assert_back();
}

#[test]
fn a_library_of_videos_without_a_volume_can_be_scanned_without_ffmpeg() {
    let library = Library::new();
    fs::write(library.photos().join("a.mp4"), b"video").unwrap();
    let context = |videos_supported| ListingContext {
        key: format!("videos {videos_supported}"),
        videos_supported,
        ..ListingContext::current()
    };
    library.reload();
    refresh_dir(&library.photos(), &context(true)).unwrap();
    volumes::note_volume(&roots::root_id(&library.photos()), None);
    assert_eq!(library.rows().len(), 1);

    assert!(library.reload().is_online());
    assert!(refresh_dir(&library.photos(), &context(false)).is_some());
    assert!(library.reload().is_online());
}

#[test]
fn a_library_really_emptied_on_its_mounted_drive_becomes_empty() {
    let library = Library::new();
    library.mount();
    library.set_mount("zfs", "tank/photos");
    library.reload();
    library.list(true).unwrap();

    fs::remove_file(library.photos().join("japan/b.ARW")).unwrap();
    assert!(library.refresh("japan").is_some());
    assert_eq!(library.rows(), both()[..1]);

    fs::remove_dir(library.photos().join("japan")).unwrap();
    fs::remove_file(library.photos().join("a.ARW")).unwrap();
    fs::remove_file(library.photos().join("a.ARW.rrdata")).unwrap();
    assert!(library.reload().is_online());
    assert!(library.refresh("").is_some());
    assert_eq!(library.rows(), []);
    assert!(library.reload().is_online());
    assert!(!library.refused());
    assert!(library.list(true).unwrap().is_empty());
}

#[test]
fn a_new_empty_library_works_and_remembers_only_the_volume_of_its_photos() {
    let library = Library::new();
    assert!(library.reload().is_online());
    assert!(library.list(true).unwrap().is_empty());
    assert!(!library.refused());

    // The empty folder was a mount folder all along.
    library.mount();
    assert_eq!(library.list(true).unwrap().len(), 2);
    library.unmount();
    library.assert_offline_with_rows();
}

#[test]
fn a_library_saved_without_a_volume_counts_as_unmounted_when_empty() {
    let library = Library::new();
    library.mount();
    library.reload();
    library.list(true).unwrap();
    volumes::note_volume(&roots::root_id(&library.photos()), None);
    library.unmount();
    library.assert_offline_with_rows();
    library.mount();
    library.assert_back();
}

/// Needs its own mount namespace. Nothing outside it is mounted or unmounted:
/// `unshare -rm <test binary> --ignored --exact library::listing::unmounted_tests::real_unmount`
#[test]
#[ignore = "run it inside unshare -rm"]
fn real_unmount() {
    let library = Library::new();
    let run = |command: &mut Command| assert!(command.status().unwrap().success());
    let mount = || {
        run(Command::new("mount")
            .arg("--bind")
            .args([library.drive(), library.photos()]))
    };
    let unmount = || run(Command::new("umount").arg(library.photos()));

    mount();
    assert!(library.reload().is_online());
    assert_eq!(library.list(true).unwrap().len(), 2);
    unmount();
    library.assert_offline_with_rows();

    // Another, empty folder of the same disk in its place.
    let other = library.dir.path().join("other");
    fs::create_dir(&other).unwrap();
    run(Command::new("mount")
        .arg("--bind")
        .args([other, library.photos()]));
    assert!(library.refresh("").is_none());
    assert!(!library.reload().is_online());
    unmount();

    // Another, empty volume in its place.
    run(Command::new("mount")
        .args(["-t", "tmpfs", "tmpfs"])
        .arg(library.photos()));
    assert!(library.refresh("").is_none());
    assert!(!library.reload().is_online());
    unmount();

    mount();
    library.assert_back();
    fs::remove_dir_all(library.photos().join("japan")).unwrap();
    for name in ["a.ARW", "a.ARW.rrdata"] {
        fs::remove_file(library.photos().join(name)).unwrap();
    }
    assert!(library.refresh("").is_some());
    assert_eq!(library.rows(), []);
    assert!(library.reload().is_online());
    unmount();
}
