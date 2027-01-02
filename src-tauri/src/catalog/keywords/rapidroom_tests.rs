use super::*;
use crate::catalog::export_keywords;
use crate::catalog::index::rapidroom_tests::catalog_guard;
use crate::catalog::index::roots::{library_root, set_library_roots};
use crate::library::listing::{ListingContext, list_from_disk_io, refresh_dir};
use crate::library::rapidroom_file_actions::begin_rename;
use crate::metadata::sidecar::{get_primary_sidecar_path, load_sidecar, update_sidecar};
use std::fs;

static STORE_DIR: Mutex<Option<PathBuf>> = Mutex::new(None);

pub(in crate::catalog::keywords) fn store_dir() -> Option<PathBuf> {
    STORE_DIR
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
}

pub(super) fn is_own(folder: &Path) -> bool {
    store_dir().is_some_and(|dir| dir.parent().is_some_and(|own| folder.starts_with(own)))
}

struct Library {
    _catalog: std::sync::MutexGuard<'static, ()>,
    dir: tempfile::TempDir,
    old: String,
    new: String,
}

fn use_store(dir: Option<PathBuf>) {
    *STORE_DIR.lock().unwrap_or_else(PoisonError::into_inner) = dir;
    *STORE.lock().unwrap_or_else(PoisonError::into_inner) = None;
    export_keywords::invalidate();
}

impl Library {
    /// `here` stays connected, `drive` gets unplugged. Both hold a photo with `<old>|Anna`.
    /// The index is shared by all tests, so each one uses its own keyword.
    fn new(name: &str) -> Library {
        let library = Library {
            _catalog: catalog_guard(),
            dir: tempfile::tempdir().unwrap(),
            old: format!("{name}Family"),
            new: format!("{name}Relatives"),
        };
        use_store(Some(library.dir.path().join("store")));
        for folder in ["here", "drive"] {
            let photo = library.photo(folder);
            fs::create_dir_all(photo.parent().unwrap()).unwrap();
            fs::write(&photo, b"raw").unwrap();
            update_sidecar(&get_primary_sidecar_path(&photo), &photo, |metadata| {
                metadata.meta.keywords = vec![library.old_anna()];
            })
            .unwrap();
        }
        let photos = library.dir.path().join("photos");
        set_library_roots(vec![library_root(&photos, true)]);
        for folder in ["here", "drive"] {
            refresh_dir(&photos.join(folder), &ListingContext::current()).unwrap();
        }
        index::drain();
        update_index("UPDATE images SET pending = 0");
        change(|stored| stored_entry(stored, &path(&[&library.old])).flags.private = true).unwrap();
        library
    }

    fn photo(&self, folder: &str) -> PathBuf {
        self.dir
            .path()
            .join("photos")
            .join(folder)
            .join("IMG_1.ARW")
    }

    fn old_anna(&self) -> Vec<String> {
        path(&[&self.old, "Anna"])
    }

    fn unplug(&self) {
        fs::rename(
            self.dir.path().join("photos/drive"),
            self.dir.path().join("away"),
        )
        .unwrap();
    }

    fn plug_in(&self) {
        fs::rename(
            self.dir.path().join("away"),
            self.dir.path().join("photos/drive"),
        )
        .unwrap();
    }

    fn keywords(&self, folder: &str) -> Vec<Vec<String>> {
        load_sidecar(&get_primary_sidecar_path(&self.photo(folder)))
            .meta
            .keywords
    }
}

impl Drop for Library {
    fn drop(&mut self) {
        drop(editing());
        set_library_roots(Vec::new());
        use_store(None);
    }
}

fn update_index(changes: &'static str) {
    index::submit_wait(1, move |conn| conn.execute_batch(changes)).unwrap();
}

fn path(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| name.to_string()).collect()
}

fn is_private(keyword: &[String]) -> bool {
    export_keywords::is_private(keyword, &export_keywords::rules().unwrap())
}

fn stored(name: &str) -> bool {
    stored_paths().contains(&path(&[name]))
}

#[test]
fn a_private_keyword_stays_private_on_photos_a_rename_could_not_reach() {
    let library = Library::new("Rename");
    library.unplug();
    rename_keyword(path_key(&path(&[&library.old])), &library.new).unwrap();
    drop(editing());
    library.plug_in();

    let renamed = path(&[&library.new, "Anna"]);
    assert_eq!(library.keywords("here"), std::slice::from_ref(&renamed));
    assert_eq!(library.keywords("drive"), [library.old_anna()]);
    assert!(is_private(&renamed));
    assert!(is_private(&library.old_anna()));

    merge_keyword(
        path_key(&path(&[&library.old])),
        path_key(&path(&[&library.new])),
    )
    .unwrap();
    drop(editing());
    assert_eq!(library.keywords("drive"), std::slice::from_ref(&renamed));
    assert!(is_private(&renamed));
    assert!(!stored(&library.old));
}

#[test]
fn deleting_a_private_keyword_keeps_it_private_until_every_photo_is_rewritten() {
    let library = Library::new("Delete");
    library.unplug();
    delete_keyword(path_key(&path(&[&library.old]))).unwrap();
    drop(editing());
    library.plug_in();
    assert!(library.keywords("here").is_empty());
    assert!(is_private(&library.old_anna()));

    delete_keyword(path_key(&path(&[&library.old]))).unwrap();
    drop(editing());
    assert!(library.keywords("drive").is_empty());
    assert!(!stored(&library.old));
}

#[test]
fn a_rename_that_reaches_every_photo_leaves_no_old_keyword() {
    let library = Library::new("Reached");
    rename_keyword(path_key(&path(&[&library.old])), &library.new).unwrap();
    drop(editing());
    assert_eq!(library.keywords("drive"), [path(&[&library.new, "Anna"])]);
    assert!(!stored(&library.old));
}

/// A slow folder shows its photos before their keywords are read (#632).
#[test]
fn a_private_keyword_stays_private_while_photos_are_unread() {
    let library = Library::new("Unread");
    update_index("UPDATE images SET pending = 1, keywords = NULL");
    rename_keyword(path_key(&path(&[&library.old])), &library.new).unwrap();
    drop(editing());
    assert_eq!(library.keywords("here"), [library.old_anna()]);
    assert!(is_private(&library.old_anna()));

    for folder in ["here", "drive"] {
        let folder = library.photo(folder);
        refresh_dir(folder.parent().unwrap(), &ListingContext::current()).unwrap();
    }
    index::drain();
    // The other rows belong to other tests.
    update_index("UPDATE images SET pending = 0");
    delete_keyword(path_key(&path(&[&library.old]))).unwrap();
    drop(editing());
    assert!(library.keywords("here").is_empty());
    assert!(!stored(&library.old));
}

/// `<old>` is public here and only `<old>|Anna` is private, so the merge makes a private entry.
#[test]
fn undo_of_a_merge_keeps_the_keyword_private_on_photos_it_cannot_reach() {
    for (name, unplugged, tagged_earlier, tagged_later) in [
        ("MergeAway", true, false, false),
        ("MergeHere", false, false, false),
        ("MergeEarlier", false, true, false),
        ("MergeLater", false, false, true),
    ] {
        let library = Library::new(name);
        let merged = path(&[&library.new, "Anna"]);
        change(|stored| {
            stored_entry(stored, &path(&[&library.old])).flags.private = false;
            stored_entry(stored, &library.old_anna()).flags.private = true;
            stored_entry(stored, &path(&[&library.new]));
        })
        .unwrap();
        let tag_another = || {
            let photo = library.photo("here").with_file_name("IMG_2.ARW");
            fs::write(&photo, b"raw").unwrap();
            update_sidecar(&get_primary_sidecar_path(&photo), &photo, |metadata| {
                metadata.meta.keywords = vec![merged.clone()];
            })
            .unwrap();
            refresh_dir(photo.parent().unwrap(), &ListingContext::current()).unwrap();
            index::drain();
            update_index("UPDATE images SET pending = 0");
        };
        if tagged_earlier {
            tag_another();
        }
        let undo = merge_keyword(
            path_key(&path(&[&library.old])),
            path_key(&path(&[&library.new])),
        )
        .unwrap();
        drop(editing());
        assert_eq!(library.keywords("drive"), std::slice::from_ref(&merged));

        if unplugged {
            library.unplug();
        }
        if tagged_later {
            tag_another();
        }
        restore_keyword(undo).unwrap();
        drop(editing());
        if unplugged {
            library.plug_in();
            assert_eq!(library.keywords("drive"), std::slice::from_ref(&merged));
            assert!(is_private(&merged));
        } else {
            assert_eq!(library.keywords("drive"), [library.old_anna()]);
            assert_eq!(stored_paths().contains(&merged), tagged_later);
            assert_eq!(is_private(&merged), tagged_later);
        }
        assert_eq!(library.keywords("here"), [library.old_anna()]);
        assert!(is_private(&library.old_anna()));
    }
}

impl Library {
    /// What a rename of the photo on a slow drive does on the disk and in the index.
    fn rename_photo(&self, folder: &str) {
        let photo = self.photo(folder);
        let renamed = photo.with_file_name("NEW.ARW");
        let [from, to] = [&photo, &renamed].map(|path| get_primary_sidecar_path(path));
        fs::rename(&photo, &renamed).unwrap();
        fs::rename(&from, &to).unwrap();
        // The folder is listed again before the rename ends, and the values come later.
        refresh_dir(renamed.parent().unwrap(), &ListingContext::current()).unwrap();
        index::drain();
        update_index(
            "UPDATE images SET pending = 1, keywords = NULL
             WHERE file_id IN (SELECT file_id FROM files WHERE name = 'NEW.ARW')",
        );
        index::note_paths_moved(&[(photo, renamed), (from, to)]);
    }

    fn assert_renamed_with(&self, folder: &str, keyword: &[String]) {
        let photo = self.photo(folder);
        assert!(!get_primary_sidecar_path(&photo).exists());
        let sidecar = get_primary_sidecar_path(&photo.with_file_name("NEW.ARW"));
        assert_eq!(load_sidecar(&sidecar).meta.keywords, [keyword.to_vec()]);
    }
}

#[test]
fn a_merge_waits_for_a_rename_of_its_photos_and_follows_a_later_one() {
    let library = Library::new("Renaming");
    let merged = path(&[&library.new, "Anna"]);
    change(|stored| {
        stored_entry(stored, &path(&[&library.new]));
    })
    .unwrap();
    let (old, new) = (path(&[&library.old]), path(&[&library.new]));

    let running = begin_rename(&[library.photo("here")]).unwrap();
    let (from, into) = (path_key(&old), path_key(&new));
    let merge = std::thread::spawn(move || merge_keyword(from, into).unwrap());
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert!(!merge.is_finished());
    assert_eq!(library.keywords("here"), [library.old_anna()]);
    library.rename_photo("here");
    drop(running);
    let undo = merge.join().unwrap();
    drop(editing());
    library.assert_renamed_with("here", &merged);
    assert_eq!(library.keywords("drive"), [merged]);

    library.rename_photo("drive");
    restore_keyword(undo).unwrap();
    drop(editing());
    library.assert_renamed_with("here", &library.old_anna());
    library.assert_renamed_with("drive", &library.old_anna());
}

/// The index drops the photo when its old folder is listed in the middle of the move.
#[cfg(unix)]
#[test]
fn a_private_keyword_stays_private_on_a_photo_moved_to_a_folder_that_cannot_be_read() {
    use std::os::unix::fs::PermissionsExt;
    // "MovedTwice": the new folder is renamed afterwards. "MovedOut": it was not in the index.
    for name in ["MovedAway", "MovedTwice", "MovedOut"] {
        let library = Library::new(name);
        let [photo, other] = ["here", "drive"].map(|folder| library.photo(folder));
        let [here, drive] = [&photo, &other].map(|photo| photo.parent().unwrap().to_path_buf());
        let list = |folder: &Path| {
            refresh_dir(folder, &ListingContext::current()).unwrap();
            index::drain();
            update_index("UPDATE images SET pending = 0");
        };
        update_sidecar(&get_primary_sidecar_path(&other), &other, |metadata| {
            metadata.meta.keywords.clear();
        })
        .unwrap();
        list(&drive);
        // The rows from before the library had its root.
        update_index(
            "DELETE FROM images WHERE file_id IN
             (SELECT file_id FROM files JOIN dirs USING (dir_id) WHERE listed_key IS NULL)",
        );

        let mut folder = drive;
        if name == "MovedOut" {
            folder = library.dir.path().join("outside");
            fs::create_dir(&folder).unwrap();
        }
        let moved = folder.join("MOVED.ARW");
        let [from, to] = [&photo, &moved].map(|path| get_primary_sidecar_path(path));
        fs::rename(&photo, &moved).unwrap();
        fs::rename(&from, &to).unwrap();
        list(&here);
        index::note_paths_moved(&[(photo, moved), (from, to)]);
        if name == "MovedTwice" {
            let renamed = folder.with_file_name("later");
            fs::rename(&folder, &renamed).unwrap();
            index::note_paths_moved(&[(folder, renamed.clone())]);
            folder = renamed;
        }
        let sidecar = get_primary_sidecar_path(&folder.join("MOVED.ARW"));
        let lock = |mode| fs::set_permissions(&folder, fs::Permissions::from_mode(mode)).unwrap();
        lock(0o000);
        // The Library opened with its subfolders.
        let above = folder.parent().unwrap().to_string_lossy();
        list_from_disk_io(&above, true, &ListingContext::current()).unwrap();
        index::drain();
        rename_keyword(path_key(&path(&[&library.old])), &library.new).unwrap();
        drop(editing());
        lock(0o755);
        assert_eq!(load_sidecar(&sidecar).meta.keywords, [library.old_anna()]);
        assert!(is_private(&library.old_anna()), "{name}");

        delete_keyword(path_key(&path(&[&library.old]))).unwrap();
        drop(editing());
        assert!(load_sidecar(&sidecar).meta.keywords.is_empty(), "{name}");
        assert!(!stored(&library.old), "{name}");
    }
}

#[test]
fn a_move_that_ends_while_the_photos_are_looked_up_is_read_too() {
    let library = Library::new("EndsBetween");
    let mut moved = false;
    let action = settle_moves(|| {
        if !std::mem::replace(&mut moved, true) {
            let running = begin_rename(&[library.photo("here")]).unwrap();
            library.rename_photo("here");
            drop(running);
        }
        Ok(HashSet::new())
    });
    drop(action.unwrap());
    let here = library.photo("here").parent().unwrap().to_path_buf();
    assert!(!unread_after_moves().contains(&here));
}

/// Photos had the target before the merge, and it was not in the list yet: the merge makes it private.
#[cfg(unix)]
#[test]
fn undo_of_a_merge_makes_the_target_public_unless_a_missed_photo_has_it_from_the_merge() {
    use std::os::unix::fs::PermissionsExt;
    for (name, missed_by_merge) in [("MissedBoth", true), ("MissedUndo", false)] {
        let library = Library::new(name);
        let ocean = path(&[&library.new]);
        let photo = library.photo("here").with_file_name("IMG_2.ARW");
        fs::write(&photo, b"raw").unwrap();
        update_sidecar(&get_primary_sidecar_path(&photo), &photo, |metadata| {
            metadata.meta.keywords = vec![ocean.clone()];
        })
        .unwrap();
        for folder in ["here", "drive"] {
            let photo = library.photo(folder);
            update_sidecar(&get_primary_sidecar_path(&photo), &photo, |metadata| {
                metadata.meta.keywords = vec![path(&[&library.old])];
            })
            .unwrap();
            refresh_dir(photo.parent().unwrap(), &ListingContext::current()).unwrap();
        }
        index::drain();
        update_index("UPDATE images SET pending = 0");
        assert!(!is_private(&ocean));

        let drive = library.photo("drive").parent().unwrap().to_path_buf();
        let lock = |mode| fs::set_permissions(&drive, fs::Permissions::from_mode(mode)).unwrap();
        if missed_by_merge {
            lock(0o555);
        }
        let undo = merge_keyword(path_key(&path(&[&library.old])), path_key(&ocean)).unwrap();
        drop(editing());
        assert!(is_private(&ocean));
        lock(0o555);
        restore_keyword(undo).unwrap();
        drop(editing());
        lock(0o755);

        let left = if missed_by_merge {
            &library.old
        } else {
            &library.new
        };
        assert_eq!(library.keywords("drive"), [path(&[left])]);
        assert_eq!(is_private(&ocean), !missed_by_merge);
        assert!(is_private(&path(&[&library.old])));
    }
}

#[test]
fn the_undo_is_named_after_the_keyword_that_was_deleted_not_one_of_its_children() {
    let library = Library::new("Named");
    let undo = delete_keyword(path_key(&path(&[&library.old]))).unwrap();
    drop(editing());
    assert_eq!(undo.name, library.old);
    restore_keyword(undo).unwrap();
    drop(editing());
}

#[test]
fn undo_of_a_delete_or_merge_keeps_the_mark_of_keywords_from_ai() {
    for (name, into) in [("AiDelete", false), ("AiMerge", true)] {
        let library = Library::new(name);
        let (own, ai) = (path(&[&library.old]), path(&[&library.old, "Anna"]));
        // Not one whose `.xmp` has the keyword: there it is the user's.
        let photo = library.photo("here").with_file_name("IMG_2.ARW");
        fs::write(&photo, b"raw").unwrap();
        let sidecar = get_primary_sidecar_path(&photo);
        update_sidecar(&sidecar, &photo, |metadata| {
            metadata.meta.keywords = vec![own.clone(), ai.clone()];
            metadata.meta.from_ai = vec![ai.clone()];
        })
        .unwrap();
        refresh_dir(photo.parent().unwrap(), &ListingContext::current()).unwrap();
        index::drain();
        update_index("UPDATE images SET pending = 0");

        let id = path_key(&own);
        let undo = if into {
            let target = create_keyword(None, &library.new).unwrap();
            merge_keyword(id, target.id).unwrap()
        } else {
            delete_keyword(id).unwrap()
        };
        drop(editing());
        assert!(!load_sidecar(&sidecar).meta.keywords.contains(&ai));
        restore_keyword(undo).unwrap();
        drop(editing());

        let mut meta = load_sidecar(&sidecar).meta;
        meta.keywords.sort();
        assert_eq!(meta.keywords, [own, ai.clone()]);
        assert_eq!(meta.from_ai, [ai]);
    }
}

#[test]
fn undo_of_a_merge_keeps_the_mark_of_the_keyword_from_ai_that_was_merged_into() {
    let library = Library::new("AiInto");
    let (own, ai) = (path(&[&library.old]), path(&[&library.new]));
    let photo = library.photo("here").with_file_name("IMG_2.ARW");
    fs::write(&photo, b"raw").unwrap();
    let sidecar = get_primary_sidecar_path(&photo);
    update_sidecar(&sidecar, &photo, |metadata| {
        metadata.meta.keywords = vec![own.clone(), ai.clone()];
        metadata.meta.from_ai = vec![ai.clone()];
    })
    .unwrap();
    refresh_dir(photo.parent().unwrap(), &ListingContext::current()).unwrap();
    index::drain();
    update_index("UPDATE images SET pending = 0");

    let undo = merge_keyword(path_key(&own), path_key(&ai)).unwrap();
    drop(editing());
    let merged = load_sidecar(&sidecar).meta;
    assert_eq!(merged.keywords, std::slice::from_ref(&ai));
    assert!(merged.from_ai.is_empty());
    restore_keyword(undo).unwrap();
    drop(editing());

    let meta = load_sidecar(&sidecar).meta;
    assert_eq!(meta.keywords.len(), 2);
    assert!(meta.keywords.contains(&own));
    assert_eq!(meta.from_ai, [ai]);
}

#[test]
fn an_unreadable_keyword_list_is_not_taken_for_an_empty_one() {
    let library = Library::new("Unreadable");
    let file = store_dir().unwrap().join(FILE_NAME);
    assert!(load(None).unreadable.is_some());
    assert!(
        load(Some(library.dir.path().join("missing.json")))
            .unreadable
            .is_none()
    );

    fs::write(&file, b"{ broken").unwrap();
    use_store(store_dir());
    assert!(export_keywords::rules().is_none());
    note_added(vec![path(&["Rr867New"])]);
    assert_eq!(fs::read(&file).unwrap(), b"{ broken");

    let copy = file.with_extension("json.damaged");
    fs::write(&file, b"still broken").unwrap();
    assert!(export_keywords::rules().is_none());
    assert_eq!(fs::read(copy).unwrap(), b"{ broken");

    let repaired = r#"{"keywords":[{"path":["Rr867Repaired"],"flags":{"private":true}}]}"#;
    fs::write(&file, repaired).unwrap();
    assert!(is_private(&path(&["Rr867Repaired"])));
}

#[test]
fn a_keyword_no_photo_has_takes_the_spelling_it_is_typed_with() {
    let library = Library::new("Spelling");
    let stored = |name: &str| {
        stored_paths()
            .into_iter()
            .find(|keyword| path_key(keyword) == path_key(&path(&[name])))
            .unwrap()
    };
    let unused = path(&["rr1096 party"]);
    note_added(vec![unused.clone(), path(&["rr1096 party", "cake"])]);
    change(|list| stored_entry(list, &unused).flags.private = true).unwrap();

    adopt_spelling(&[path(&["Rr1096 Party"])]).unwrap();
    assert_eq!(stored("rr1096 party"), path(&["Rr1096 Party"]));
    assert!(stored_paths().contains(&path(&["Rr1096 Party", "cake"])));
    assert!(is_private(&path(&["Rr1096 Party"])));
    // The recent keywords would otherwise put the old spelling back on a photo.
    let recent = recent(usize::MAX);
    assert!(recent.contains(&path(&["Rr1096 Party", "cake"])));
    assert!(!recent.contains(&path(&["rr1096 party", "cake"])));

    // Small letters are how names are searched: an imported list keeps its capitals.
    adopt_spelling(&[path(&["rr1096 party", "Cake"])]).unwrap();
    assert_eq!(stored("rr1096 party"), path(&["Rr1096 Party"]));
    assert!(stored_paths().contains(&path(&["Rr1096 Party", "Cake"])));

    // Photos have this one: only "Rename Keyword" changes it.
    adopt_spelling(&[path(&[&library.old.to_uppercase()])]).unwrap();
    assert_eq!(stored(&library.old), path(&[&library.old]));
    assert_eq!(library.keywords("here"), [library.old_anna()]);
}

#[test]
fn a_large_keyword_list_is_stored_quickly() {
    let library = Library::new("Large");
    let entries: Vec<StoredKeyword> = (0..20_000)
        .map(|at| StoredKeyword {
            path: path(&[&library.new, &format!("Place {at}")]),
            ..StoredKeyword::default()
        })
        .collect();
    let count = || with_store(|stored| stored.keywords.len());
    let before = count();
    let started = std::time::Instant::now();
    set_entries(entries.clone()).unwrap();
    set_entries(entries).unwrap();
    assert!(started.elapsed().as_secs() < 5);
    assert_eq!(count(), before + 20_000);
}
