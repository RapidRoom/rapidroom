use super::*;
use crate::library::albums::{AlbumItem, finalize_rename_albums_locked, follow_late_rename_locked};
use crate::library::rapidroom_rename_lock::lock_in;
use std::time::Duration;

/// Stops like a crash before the rename with this number.
struct StopsAt(usize);

impl Renamer for StopsAt {
    fn rename(&mut self, from: &Path, to: &Path) -> io::Result<()> {
        if self.0 == 0 {
            std::panic::resume_unwind(Box::new("crash"));
        }
        self.0 -= 1;
        DiskRenamer.rename(from, to)
    }

    fn exists(&self, path: &Path) -> bool {
        DiskRenamer.exists(path)
    }
}

struct Library {
    dir: tempfile::TempDir,
    /// What `References::moved` was told.
    moved: Vec<PathChange>,
    albums_fail: bool,
}

impl References for Library {
    fn moved(&mut self, outcome: &RenameOutcome) {
        self.moved.extend(outcome.images.clone());
    }

    fn follow(&mut self, record: &RenameFinalization, since: SystemTime) -> Result<bool, String> {
        if self.albums_fail {
            return Err("No space left on device".into());
        }
        let albums = self.dir.path().join("albums.json");
        let changed = fs::metadata(&albums).unwrap().modified().unwrap();
        let renames = record.outcome.image_map();
        if changed <= since {
            finalize_rename_albums_locked(&albums, &mut 0, record.operation, &renames).unwrap();
            // The next rename of the same look sees the albums as they were, see `RenameReferences`.
            set_time(&albums, changed);
            return Ok(true);
        }
        follow_late_rename_locked(&albums, &mut 0, record.operation, renames)
    }
}

fn set_time(path: &Path, time: SystemTime) {
    let file = fs::OpenOptions::new().append(true).open(path).unwrap();
    file.set_modified(time).unwrap();
}

/// `A.jpg` with its edit files, and so on. Every file holds its first name.
const FILES: [&str; 3] = ["", ".rrdata", ".xmp"];

impl Library {
    fn new(photos: &[&str]) -> Self {
        let library = Self {
            dir: tempfile::tempdir().unwrap(),
            moved: Vec::new(),
            albums_fail: false,
        };
        for photo in photos {
            fs::create_dir_all(library.path(photo).parent().unwrap()).unwrap();
            for file in FILES {
                let name = format!("{photo}{file}");
                fs::write(library.path(&name), &name).unwrap();
            }
        }
        library.list_in_album(photos, Duration::from_secs(3600));
        library
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join("photos").join(name)
    }

    fn intent(&self) -> PathBuf {
        self.dir.path().join("rename_intent.json")
    }

    /// The album file is as old as `age`.
    fn list_in_album(&self, photos: &[&str], age: Duration) {
        let album = AlbumItem::Album {
            count: 0,
            kind: Default::default(),
            rule: None,
            id: "best".into(),
            name: "Best".into(),
            icon: None,
            images: photos
                .iter()
                .map(|photo| self.path(photo).to_string_lossy().into_owned())
                .collect(),
        };
        let albums = self.dir.path().join("albums.json");
        fs::write(&albums, serde_json::to_vec(&[album]).unwrap()).unwrap();
        set_time(&albums, SystemTime::now() - age);
    }

    fn album(&self) -> Vec<String> {
        let albums = fs::read(self.dir.path().join("albums.json")).unwrap();
        let albums: serde_json::Value = serde_json::from_slice(&albums).unwrap();
        let albums = albums.get("tree").unwrap_or(&albums);
        let images = albums[0]["images"].as_array().unwrap();
        let photos = self.path("");
        images
            .iter()
            .map(|image| Path::new(image.as_str().unwrap()))
            .map(|image| image.strip_prefix(&photos).unwrap())
            .map(|image| image.to_string_lossy().into_owned())
            .collect()
    }

    fn outcome(&self, renames: &[(&str, &str)]) -> RenameOutcome {
        let change = |from: &str, to: &str| PathChange {
            from: self.path(from).to_string_lossy().into_owned(),
            to: self.path(to).to_string_lossy().into_owned(),
        };
        let files = renames.iter().flat_map(|(from, to)| {
            FILES.map(|file| change(&format!("{from}{file}"), &format!("{to}{file}")))
        });
        RenameOutcome {
            files: files.collect(),
            images: renames.iter().map(|(from, to)| change(from, to)).collect(),
        }
    }

    fn rename(&self, renames: &[(&str, &str)], renamer: &mut impl Renamer) -> Result<(), String> {
        let outcome = self.outcome(renames);
        let moves: Vec<FileMove> = outcome
            .files
            .iter()
            .map(|file| FileMove::new(&file.from, &file.to))
            .collect();
        let record = RenameFinalization::new(outcome, false);
        execute_with_optional_journal(&moves, renamer, Some(&self.intent()), Some(record))
            .map_err(String::from)
    }

    /// A rename that stops before its step `at`.
    fn crash(&self, renames: &[(&str, &str)], at: usize) {
        let rename = || self.rename(renames, &mut StopsAt(at));
        let stopped = std::panic::catch_unwind(std::panic::AssertUnwindSafe(rename));
        assert!(stopped.is_err() || at >= renames.len() * 2 * FILES.len());
        assert!(self.intent().exists());
    }

    fn recover(&mut self) -> Recovered {
        let intent = self.intent();
        let recovered = recover(&intent, |_| true, self).unwrap();
        assert!(!intent.exists(), "the way is not free");
        recovered
    }

    /// Like the command: first what is left, then the rename, then the albums.
    fn rename_now(&mut self, renames: &[(&str, &str)]) -> Result<(), String> {
        self.recover();
        self.rename(renames, &mut DiskRenamer)?;
        self.recover();
        Ok(())
    }

    fn files(&self) -> Vec<(String, String)> {
        let walk = walkdir::WalkDir::new(self.path("")).into_iter().flatten();
        let mut files: Vec<(String, String)> = walk
            .filter(|entry| entry.file_type().is_file())
            .map(|entry| {
                let name = entry.path().strip_prefix(self.path("")).unwrap();
                let content = fs::read_to_string(entry.path()).unwrap();
                (name.to_string_lossy().into_owned(), content)
            })
            .collect();
        files.sort();
        files
    }

    fn content(&self, name: &str) -> String {
        fs::read_to_string(self.path(name)).unwrap()
    }

    fn records(&self) -> usize {
        records(&self.intent()).len()
    }

    fn closed(&self) -> usize {
        let folder = folder_of_records(&self.intent());
        fs::read_dir(folder).map_or(0, |entries| entries.count()) - self.records()
    }
}

fn is_hidden(name: &str) -> bool {
    name.contains(".rrrename-")
}

const SWAP: [(&str, &str); 2] = [("a/A.jpg", "a/B.jpg"), ("a/B.jpg", "a/A.jpg")];

/// T5's fault 3: an import saved into an edit file between the move and the last check.
#[test]
fn an_edit_saved_right_after_the_move_does_not_hold_the_rename_up() {
    let mut library = Library::new(&["a/A.jpg", "a/B.jpg"]);
    library.rename(&SWAP, &mut DiskRenamer).unwrap();
    for file in [".rrdata", ".xmp", ".rrhistory"] {
        fs::write(library.path(&format!("a/A.jpg{file}")), "imported").unwrap();
    }
    let mut followed = 0;
    let follow = |_: &RenameFinalization| {
        followed += 1;
        Ok(())
    };
    recover_and_finalize(&library.intent(), follow).unwrap();
    assert_eq!(followed, 1);
    library.rename_now(&[("a/A.jpg", "a/C.jpg")]).unwrap();
    assert_eq!(library.content("a/C.jpg"), "a/B.jpg");
    assert_eq!(library.content("a/C.jpg.rrdata"), "imported");
}

/// As RapidRoom 2.11.1 wrote it, with files that have changed since. Only the paths are filled in.
fn write_old_record(library: &Library, renames: &[(&str, &str)]) {
    let photos = library.path("a");
    let photos = photos.to_string_lossy();
    let outcome = library.outcome(renames);
    let steps: Vec<String> = outcome
        .files
        .iter()
        .enumerate()
        .map(|(index, file)| {
            format!(
                r#"{{"from":"{}","temp":"{photos}/.rrrename-4711-{index}-0.tmp","to":"{}","stamp":{{"identity":{{"device":1,"inode":{index}}},"size":1,"modified":[1,2]}}}}"#,
                file.from, file.to
            )
        })
        .collect();
    let list = |changes: &[PathChange]| {
        let changes = changes
            .iter()
            .map(|c| format!(r#"{{"from":"{}","to":"{}"}}"#, c.from, c.to));
        changes.collect::<Vec<_>>().join(",")
    };
    let record = format!(
        r#"{{"phase":"finalizing","steps":[{}],"directories":{{"{photos}":{{"canonical":"{photos}","identity":{{"device":1,"inode":2}}}}}},
        "finalization":{{"operation":"6f7a1a52-6c2f-4a5c-9f43-0c8f5d3a7f10","renamed_at":"2027-01-01T18:00:00.123456789+00:00",
        "outcome":{{"files":[{}],"images":[{}]}},"undo":false}}}}"#,
        steps.join(","),
        list(&outcome.files),
        list(&outcome.images),
    );
    fs::write(library.intent(), record).unwrap();
}

#[cfg(unix)]
#[test]
fn a_record_that_blocked_the_old_version_is_worked_off() {
    // (albums changed after that rename, the album now, whether the person has to look)
    for (is_changed, album, is_unclear) in [
        (false, ["a/B.jpg", "a/A.jpg", "a/new.jpg"], false),
        (true, ["a/A.jpg", "a/B.jpg", "a/new.jpg"], true),
    ] {
        let mut library = Library::new(&["a/A.jpg", "a/B.jpg", "a/old.jpg", "b/Z.jpg"]);
        let renames = [SWAP[0], SWAP[1], ("a/old.jpg", "a/new.jpg")];
        execute(
            &library
                .outcome(&renames)
                .files
                .iter()
                .map(|file| FileMove::new(&file.from, &file.to))
                .collect::<Vec<_>>(),
        )
        .unwrap();
        write_old_record(&library, &renames);
        library.list_in_album(
            &["a/A.jpg", "a/B.jpg", "a/old.jpg"],
            Duration::from_secs(if is_changed { 0 } else { 60 }),
        );
        if is_changed {
            set_time(
                &library.intent(),
                SystemTime::now() - Duration::from_secs(60),
            );
        }
        let before = library.files();

        let recovered = library.recover();
        assert_eq!(library.files(), before, "no file is touched");
        assert_eq!(library.album(), album);
        assert_eq!(recovered.notices.len(), usize::from(is_unclear));
        assert!(recovered.notices.iter().all(|n| n.reason == Reason::Albums));
        assert_eq!((library.records(), library.closed()), (0, 0));
        assert!(library.moved.is_empty(), "moved in an earlier session");

        library.rename_now(&[("b/Z.jpg", "b/Y.jpg")]).unwrap();
        library.rename_now(&[("a/A.jpg", "a/C.jpg")]).unwrap();
        assert_eq!(library.content("a/C.jpg"), "a/B.jpg");
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Since {
    EditSaved,
    PhotoChanged,
    PhotoDeleted,
    EditDeleted,
    NameTaken,
    OldNameTaken,
}

/// A crash at each step, and something else that happened to photo A until the next start.
#[test]
fn after_a_crash_only_what_cannot_be_known_waits() {
    use Since::*;
    let plain = [("a/A.jpg", "a/X.jpg"), ("a/B.jpg", "a/Y.jpg")];
    for renames in [plain, SWAP] {
        for since in [
            EditSaved,
            PhotoChanged,
            PhotoDeleted,
            EditDeleted,
            NameTaken,
            OldNameTaken,
        ] {
            for at in 0..=12 {
                let case = format!("{renames:?} {since:?} at {at}");
                let mut library = Library::new(&["a/A.jpg", "a/B.jpg", "b/Z.jpg"]);
                library.crash(&renames, at);
                let find = |content: &str| {
                    let files = library.files();
                    let found = files.iter().find(|file| file.1 == content);
                    library.path(&found.unwrap().0)
                };
                let (photo, edit) = (find("a/A.jpg"), find("a/A.jpg.rrdata"));
                let was_hidden = is_hidden(&photo.to_string_lossy());
                let stranger = match since {
                    NameTaken => Some(renames[0].1),
                    OldNameTaken => Some(renames[0].0),
                    _ => None,
                };
                match since {
                    EditSaved => fs::write(&edit, "a newer edit").unwrap(),
                    PhotoChanged => fs::write(&photo, "another program was here").unwrap(),
                    PhotoDeleted => fs::remove_file(&photo).unwrap(),
                    EditDeleted => fs::remove_file(&edit).unwrap(),
                    NameTaken | OldNameTaken => {
                        let path = library.path(stranger.unwrap());
                        if path.exists() {
                            continue;
                        }
                        fs::write(path, "a stranger").unwrap();
                    }
                }
                let contents = |library: &Library| {
                    let mut contents: Vec<String> =
                        library.files().into_iter().map(|file| file.1).collect();
                    contents.sort();
                    contents
                };
                let before = contents(&library);

                let recovered = library.recover();
                assert_eq!(contents(&library), before, "{case}: nothing is lost");
                let files = library.files();
                let name_of = |content: &str| {
                    let found = files.iter().find(|file| file.1 == content);
                    found.map(|file| file.0.clone())
                };
                // Photo B has a name, and its edit files the same one. Only in a swap the stranger can
                // have taken its last free name.
                let b = name_of("a/B.jpg").unwrap();
                let is_b_stuck = is_hidden(&b);
                assert!(
                    !is_b_stuck || (renames == SWAP && stranger.is_some()),
                    "{case}: {files:?}"
                );
                for file in [".rrdata", ".xmp"] {
                    let edit = name_of(&format!("a/B.jpg{file}")).unwrap();
                    assert!(is_b_stuck || edit == format!("{b}{file}"), "{case}");
                }
                if let Some(stranger) = stranger {
                    assert_eq!(library.content(stranger), "a stranger", "{case}");
                }
                let hidden = files.iter().filter(|file| is_hidden(&file.0)).count();
                let may_hide = match since {
                    PhotoChanged => was_hidden,
                    // Both names of a photo can be taken: one by the stranger, one by the other photo.
                    NameTaken | OldNameTaken => true,
                    _ => false,
                };
                assert!(hidden == 0 || may_hide, "{case}: {files:?}");
                assert_eq!(library.records(), usize::from(hidden > 0), "{case}");
                assert_eq!(recovered.notices.len(), library.records(), "{case}");
                if hidden == 0 && since == EditSaved {
                    let a = name_of("a/A.jpg").unwrap();
                    let edit = name_of("a newer edit").unwrap();
                    assert_eq!(edit, format!("{a}.rrdata"), "{case}");
                }
                // The album lists both photos under the names that they have now.
                let listed = library.album();
                assert!(is_b_stuck || listed[1] == b, "{case}: {listed:?}");
                if let Some(a) = name_of("a/A.jpg").filter(|name| !is_hidden(name)) {
                    assert_eq!(listed[0], a, "{case}");
                }

                // Again: nothing more happens, and nobody is told twice.
                let again = library.recover();
                assert!(again.notices.is_empty(), "{case}");
                assert_eq!(library.files(), files, "{case}");
                library.rename_now(&[("b/Z.jpg", "b/Y.jpg")]).unwrap();
            }
        }
    }
}

/// Photo B was changed, so the rename can't go back as a whole, and photo A can't go on.
#[test]
fn a_photo_whose_new_name_is_taken_gets_its_old_one_back() {
    let mut library = Library::new(&["a/A.jpg", "a/B.jpg"]);
    library.crash(&[("a/A.jpg", "a/X.jpg"), ("a/B.jpg", "a/Y.jpg")], 6);
    let files = library.files();
    let b = files.iter().find(|file| file.1 == "a/B.jpg").unwrap();
    assert!(is_hidden(&b.0));
    fs::write(library.path(&b.0), "another program was here").unwrap();
    fs::write(library.path("a/X.jpg"), "a stranger").unwrap();

    let recovered = library.recover();
    for file in FILES {
        let name = format!("a/A.jpg{file}");
        assert_eq!(library.content(&name), name);
    }
    assert_eq!(library.content("a/X.jpg"), "a stranger");
    assert_eq!(library.content(&b.0), "another program was here");
    assert_eq!(library.album(), ["a/A.jpg", "a/B.jpg"]);
    assert_eq!((recovered.notices.len(), library.records()), (1, 1));
    library.rename_now(&[("a/A.jpg", "a/C.jpg")]).unwrap();
}

#[test]
fn a_folder_that_is_away_waits_alone_and_is_finished_when_it_is_back() {
    for at in 1..=12 {
        let mut library = Library::new(&["a/A.jpg", "a/B.jpg", "b/Z.jpg"]);
        library.crash(&SWAP, at);
        let away = library.dir.path().join("away");
        fs::rename(library.path("a"), &away).unwrap();
        // The album follows also without the drive, when all files had their names.
        let is_moved = at == 12;

        let recovered = library.recover();
        assert_eq!(library.records(), usize::from(!is_moved), "at {at}");
        assert_eq!(recovered.notices.len(), library.records());
        if !is_moved {
            assert_eq!(recovered.notices[0].reason, Reason::FolderMissing);
            assert_eq!(recovered.notices[0].folder, library.path("a"));
        }
        library.rename_now(&[("b/Z.jpg", "b/Y.jpg")]).unwrap();
        assert_eq!(library.content("b/Y.jpg.rrdata"), "b/Z.jpg.rrdata");

        fs::rename(&away, library.path("a")).unwrap();
        assert!(library.recover().notices.is_empty());
        let files = library.files();
        assert!(files.iter().all(|file| !is_hidden(&file.0)), "{files:?}");
        assert_eq!((library.records(), library.closed()), (0, 0), "at {at}");
        let album = library.album();
        for (index, photo) in ["a/A.jpg", "a/B.jpg"].iter().enumerate() {
            assert_eq!(library.content(&album[index]), *photo, "at {at}");
            let edit = format!("{}.rrdata", album[index]);
            assert_eq!(library.content(&edit), format!("{photo}.rrdata"));
        }
    }
}

/// The place where a drive was: empty, or with other photos that have the same names.
#[cfg(unix)]
#[test]
fn another_drive_in_the_same_place_is_left_alone() {
    for has_photos in [false, true] {
        let mut library = Library::new(&["a/A.jpg", "a/B.jpg"]);
        library.crash(&SWAP, 7);
        let mut intent = read_intent(&library.intent()).unwrap().unwrap();
        for folder in intent.directories.values_mut() {
            folder.identity.device += 1;
        }
        for step in &mut intent.steps {
            step.stamp.as_mut().unwrap().identity.device += 1;
        }
        write_intent(&library.intent(), &intent).unwrap();
        let away = library.dir.path().join("away");
        fs::rename(library.path("a"), &away).unwrap();
        fs::create_dir(library.path("a")).unwrap();
        if has_photos {
            fs::write(library.path("a/A.jpg"), "another photo").unwrap();
            fs::write(library.path("a/B.jpg"), "one more photo").unwrap();
        }
        let before = library.files();

        let recovered = library.recover();
        assert_eq!(recovered.notices[0].reason, Reason::FolderMissing);
        assert_eq!(library.files(), before);
        assert_eq!(library.records(), 1);
        assert_eq!(library.album(), ["a/A.jpg", "a/B.jpg"]);

        fs::remove_dir_all(library.path("a")).unwrap();
        fs::rename(&away, library.path("a")).unwrap();
        library.recover();
        assert_eq!(library.records(), 0);
        let album = library.album();
        assert_eq!(library.content(&album[0]), "a/A.jpg");
        assert_eq!(library.content(&album[1]), "a/B.jpg");
    }
}

#[test]
fn names_of_hidden_files_stay_free_until_somebody_looked() {
    let mut library = Library::new(&["a/A.jpg", "a/B.jpg"]);
    library.crash(&[("a/A.jpg", "a/X.jpg")], 1);
    let find_hidden = |library: &Library| {
        let files = library.files();
        let hidden = files.into_iter().find(|file| is_hidden(&file.0));
        library.path(&hidden.unwrap().0)
    };
    let hidden = find_hidden(&library);
    fs::write(&hidden, "changed by another program").unwrap();
    let recovered = library.recover();
    assert_eq!(recovered.notices[0].reason, Reason::FilesLeft);
    assert_eq!(recovered.notices[0].folder, library.path("a"));

    for name in ["a/A.jpg", "a/X.jpg"] {
        let refused = library.rename_now(&[("a/B.jpg", name)]).unwrap_err();
        assert!(refused.contains(".rrrename"), "{refused}");
        assert_eq!(library.content("a/B.jpg"), "a/B.jpg");
    }
    library.rename_now(&[("a/B.jpg", "a/C.jpg")]).unwrap();

    // The person gives it a name. The record stays as a file, and is out of the way.
    fs::rename(&hidden, library.path("a/mine.jpg")).unwrap();
    library.rename_now(&[("a/C.jpg", "a/X.jpg")]).unwrap();
    assert_eq!((library.records(), library.closed()), (0, 1));
    assert_eq!(library.album(), ["a/A.jpg", "a/X.jpg"]);
}

#[test]
fn albums_that_cannot_be_written_follow_later_in_the_same_order() {
    let mut library = Library::new(&["a/A.jpg", "a/B.jpg"]);
    library.albums_fail = true;
    library.rename_now(&SWAP).unwrap();
    library.rename_now(&[("a/A.jpg", "a/C.jpg")]).unwrap();
    library.rename_now(&[("a/B.jpg", "a/A.jpg")]).unwrap();
    assert_eq!(library.records(), 3);
    assert_eq!(library.album(), ["a/A.jpg", "a/B.jpg"]);

    library.albums_fail = false;
    library.recover();
    assert_eq!(library.records(), 0);
    assert_eq!(library.content("a/A.jpg"), "a/A.jpg");
    assert_eq!(library.content("a/C.jpg"), "a/B.jpg");
    assert_eq!(library.album(), ["a/A.jpg", "a/C.jpg"]);
}

#[test]
fn a_record_that_cannot_be_read_is_kept_and_named() {
    let mut library = Library::new(&["a/A.jpg"]);
    fs::write(library.intent(), "{ half").unwrap();
    let recovered = library.recover();
    let [notice] = &recovered.notices[..] else {
        panic!("{recovered:?}");
    };
    assert_eq!(notice.reason, Reason::Unreadable);
    assert_eq!(fs::read_to_string(&notice.folder).unwrap(), "{ half");
    library.rename_now(&[("a/A.jpg", "a/B.jpg")]).unwrap();
    assert_eq!(library.album(), ["a/B.jpg"]);
    assert!(notice.folder.exists());
}

/// Before a rename, only records of its own folders are looked at: others can be on a hung share.
#[test]
fn a_rename_looks_only_at_its_own_folders() {
    let mut library = Library::new(&["a/A.jpg", "b/Z.jpg"]);
    library.crash(&[("a/A.jpg", "a/X.jpg")], 1);
    let away = library.dir.path().join("away");
    fs::rename(library.path("a"), &away).unwrap();
    library.recover();
    fs::rename(&away, library.path("a")).unwrap();
    let intent = library.intent();
    let waiting = waiting_folders(&intent);
    assert_eq!(waiting, [HashSet::from([library.path("a")])]);

    recover(&intent, |_| false, &mut library).unwrap();
    assert_eq!(library.records(), 1);
    let own = library.path("a");
    recover(&intent, |folders| folders.contains(&own), &mut library).unwrap();
    assert_eq!(library.records(), 0);
    assert_eq!(library.content("a/A.jpg"), "a/A.jpg");
}

impl Library {
    /// What this session said is forgotten, as after a new start of the app.
    fn restart(&self) {
        let mut told = TOLD.lock().unwrap();
        told.retain(|(record, _)| !record.starts_with(self.dir.path()));
    }

    fn hidden(&self, content: &str) -> PathBuf {
        let files = self.files();
        let found = files.iter().find(|file| file.1 == content).unwrap();
        assert!(is_hidden(&found.0), "{found:?}");
        self.path(&found.0)
    }
}

fn file_name(path: &Path) -> String {
    path.file_name().unwrap().to_string_lossy().into_owned()
}

/// A photo is missing from the library as long as it has a temporary name, so each start says it again:
/// the window may never have shown the message of the first one.
#[test]
fn hidden_photos_are_named_once_in_each_session() {
    let mut library = Library::new(&["a/A.jpg", "b/B.jpg"]);
    library.crash(&[("a/A.jpg", "a/X.jpg"), ("b/B.jpg", "b/Y.jpg")], 6);
    let hidden = [library.hidden("a/A.jpg"), library.hidden("b/B.jpg")];
    for file in &hidden {
        fs::write(file, "another program was here").unwrap();
    }
    let expected =
        [(&hidden[0], "a", "A.jpg"), (&hidden[1], "b", "B.jpg")].map(|(file, folder, name)| {
            Notice {
                reason: Reason::FilesLeft,
                folder: library.path(folder),
                files: vec![format!("{} = {name}", file_name(file))],
            }
        });
    assert_eq!(library.recover().notices, expected);
    assert_eq!(library.recover().notices, []);
    library.restart();
    assert_eq!(library.recover().notices, expected);
}

/// First the drive was away, then it is back, and the photo on it was changed.
#[test]
fn another_reason_is_said_too() {
    let mut library = Library::new(&["a/A.jpg"]);
    library.crash(&[("a/A.jpg", "a/X.jpg")], 3);
    fs::write(library.hidden("a/A.jpg"), "another program was here").unwrap();
    let away = library.dir.path().join("away");
    fs::rename(library.path("a"), &away).unwrap();
    assert_eq!(library.recover().notices[0].reason, Reason::FolderMissing);
    fs::rename(&away, library.path("a")).unwrap();
    assert_eq!(library.recover().notices[0].reason, Reason::FilesLeft);
}

/// No space for the folder of the records, for example.
#[test]
fn a_record_that_cannot_be_set_aside_is_said_and_kept() {
    let mut library = Library::new(&["a/A.jpg"]);
    library.crash(&[("a/A.jpg", "a/X.jpg")], 3);
    let hidden = library.hidden("a/A.jpg");
    fs::write(&hidden, "another program was here").unwrap();
    let intent = library.intent();
    let folder = folder_of_records(&intent);
    fs::write(&folder, "in the way").unwrap();

    recover(&intent, |_| true, &mut library).unwrap_err();
    let notices = blocked(&intent);
    assert_eq!(notices[0].reason, Reason::FilesLeft);
    assert_eq!(
        notices[0].files,
        [format!("{} = A.jpg", file_name(&hidden))]
    );
    assert!(intent.exists() && blocked(&intent).is_empty());

    fs::remove_file(&folder).unwrap();
    library.recover();
    assert_eq!(library.records(), 1);
}

/// An error of the disk can pass, unlike a damaged record.
#[test]
fn a_record_that_cannot_be_read_just_now_is_not_closed() {
    let mut library = Library::new(&["a/A.jpg"]);
    let record = folder_of_records(&library.intent()).join("000000000000001-a.json");
    fs::create_dir_all(&record).unwrap();
    assert_eq!(library.recover().notices[0].reason, Reason::Unreadable);
    assert_eq!((library.records(), library.closed()), (1, 0));
}

/// The app can be closed right after the note that a photo goes back.
#[test]
fn the_note_that_a_photo_goes_back_keeps_the_rest_of_the_record() {
    let library = Library::new(&["a/A.jpg"]);
    library.crash(&[("a/A.jpg", "a/X.jpg")], 3);
    fs::write(library.path("a/X.jpg"), "a stranger").unwrap();
    let mut intent = read_intent(&library.intent()).unwrap().unwrap();
    let rest = Rest {
        since: SystemTime::UNIX_EPOCH,
        pending: vec![RenameFinalization::new(library.outcome(&SWAP), false)],
        seen: true,
    };
    move_files(&library.intent(), &mut intent, &rest).unwrap();
    assert_eq!(library.content("a/A.jpg"), "a/A.jpg");
    let noted = read_intent(&library.intent()).unwrap().unwrap();
    assert!(noted.steps.iter().all(|step| step.back));
    assert_eq!(noted.unfinished, Some(rest));
}

/// The app was closed after the albums had the new names, and before the record was gone.
#[test]
fn albums_that_already_followed_need_no_look() {
    let mut library = Library::new(&["a/A.jpg", "a/B.jpg"]);
    library.rename(&SWAP, &mut DiskRenamer).unwrap();
    let intent = read_intent(&library.intent()).unwrap().unwrap();
    let record = intent.finalization.unwrap();
    library.follow(&record, SystemTime::now()).unwrap();
    let albums = library.dir.path().join("albums.json");
    set_time(&albums, SystemTime::now() + Duration::from_secs(60));

    assert_eq!(library.recover().notices, []);
    assert_eq!(library.album(), ["a/B.jpg", "a/A.jpg"]);
}

/// Undo is for the last rename, also when an older one is finished after it.
#[test]
fn a_rename_finished_late_does_not_take_the_undo_of_a_newer_one() {
    use crate::library::batch_rename::{finalize_undo_record, load_journal};
    let library = Library::new(&["a/A.jpg"]);
    let journal = library.dir.path().join("last_rename.json");
    let record = |to: &str, hour: u8| RenameFinalization {
        renamed_at: format!("2027-01-01T{hour:02}:00:00.5+00:00"),
        ..RenameFinalization::new(library.outcome(&[("a/A.jpg", to)]), false)
    };
    let undoes = || load_journal(&journal).unwrap().outcome.images[0].to.clone();
    let path = |name: &str| library.path(name).to_string_lossy().into_owned();
    finalize_undo_record(&journal, &record("a/first.jpg", 9)).unwrap();
    finalize_undo_record(&journal, &record("a/newer.jpg", 12)).unwrap();
    finalize_undo_record(&journal, &record("a/late.jpg", 10)).unwrap();
    assert_eq!(undoes(), path("a/newer.jpg"));
    let taken_back = RenameFinalization {
        undo: true,
        ..record("a/late.jpg", 10)
    };
    finalize_undo_record(&journal, &taken_back).unwrap();
    assert_eq!(undoes(), path("a/newer.jpg"));
}

/// Another RapidRoom, which stops moving files after the first ones but is still there.
#[test]
#[ignore = "started by another_program_leaves_a_running_rename_alone"]
fn renaming_program() {
    struct Waits(usize, PathBuf);

    impl Renamer for Waits {
        fn rename(&mut self, from: &Path, to: &Path) -> io::Result<()> {
            if self.0 == 0 {
                fs::write(&self.1, "")?;
                std::thread::sleep(Duration::from_secs(60));
            }
            self.0 -= 1;
            DiskRenamer.rename(from, to)
        }

        fn exists(&self, path: &Path) -> bool {
            DiskRenamer.exists(path)
        }
    }

    let dir = PathBuf::from(std::env::var_os("RAPIDROOM_RENAMING_DIR").unwrap());
    let _lock = lock_in(Some(&dir), Duration::ZERO).unwrap();
    let path = |name: &str| dir.join("photos").join(name);
    let moves: Vec<FileMove> = SWAP
        .iter()
        .flat_map(|(from, to)| FILES.map(|file| (format!("{from}{file}"), format!("{to}{file}"))))
        .map(|(from, to)| FileMove::new(path(&from), path(&to)))
        .collect();
    let mut renamer = Waits(4, dir.join("waits"));
    let _ = execute_with_renamer_and_journal(&moves, &mut renamer, &dir.join("rename_intent.json"));
}

/// An export from the command line, started while the window renames (#1300).
#[test]
fn another_program_leaves_a_running_rename_alone() {
    struct Program(std::process::Child);

    impl Drop for Program {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    let mut library = Library::new(&["a/A.jpg", "a/B.jpg"]);
    let before = library.files();
    let start = |library: &mut Library, wait| {
        let _lock = lock_in(Some(library.dir.path()), wait)?;
        Some(library.recover().restored)
    };
    let program = Program(
        std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "library::two_phase_rename::unfinished::tests::renaming_program",
                "--ignored",
            ])
            .env("RAPIDROOM_RENAMING_DIR", library.dir.path())
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap(),
    );
    let waits = library.dir.path().join("waits");
    let end = std::time::Instant::now() + Duration::from_secs(30);
    while !waits.exists() {
        assert!(std::time::Instant::now() < end, "it did not begin");
        std::thread::sleep(Duration::from_millis(20));
    }

    let halfway = library.files();
    assert_eq!(
        halfway.iter().filter(|(name, _)| is_hidden(name)).count(),
        4
    );
    assert_eq!(start(&mut library, Duration::from_millis(50)), None);
    assert_eq!(library.files(), halfway);
    assert!(library.intent().exists());

    // Now it is an interrupted one.
    drop(program);
    assert_eq!(start(&mut library, Duration::from_secs(10)), Some(4));
    assert_eq!(library.files(), before);
}
