use super::*;
use crate::catalog::export_keywords;
use crate::catalog::index::rapidroom_tests::catalog_guard;
use crate::catalog::index::roots::{library_root, set_library_roots};
use crate::library::listing::{ListingContext, refresh_dir};
use crate::metadata::sidecar::{get_primary_sidecar_path, load_sidecar, update_sidecar};
use std::fs;

static STORE_DIR: Mutex<Option<PathBuf>> = Mutex::new(None);

pub(in crate::catalog::keywords) fn store_dir() -> Option<PathBuf> {
    STORE_DIR
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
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
