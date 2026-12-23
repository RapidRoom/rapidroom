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
}

fn use_store(dir: Option<PathBuf>) {
    *STORE_DIR.lock().unwrap_or_else(PoisonError::into_inner) = dir;
    *STORE.lock().unwrap_or_else(PoisonError::into_inner) = None;
    export_keywords::invalidate();
}

impl Library {
    /// `here` stays connected, `drive` gets unplugged. Both hold a photo with `Rr867Family|Anna`.
    fn new() -> Library {
        let library = Library {
            _catalog: catalog_guard(),
            dir: tempfile::tempdir().unwrap(),
        };
        use_store(Some(library.dir.path().join("store")));
        for folder in ["here", "drive"] {
            let photo = library.photo(folder);
            fs::create_dir_all(photo.parent().unwrap()).unwrap();
            fs::write(&photo, b"raw").unwrap();
            update_sidecar(&get_primary_sidecar_path(&photo), &photo, |metadata| {
                metadata.meta.keywords = vec![family_anna()];
            })
            .unwrap();
        }
        let photos = library.dir.path().join("photos");
        set_library_roots(vec![library_root(&photos, true)]);
        for folder in ["here", "drive"] {
            refresh_dir(&photos.join(folder), &ListingContext::current()).unwrap();
        }
        index::drain();
        change(|stored| stored_entry(stored, &path(&["Rr867Family"])).flags.private = true)
            .unwrap();
        library
    }

    fn photo(&self, folder: &str) -> PathBuf {
        self.dir
            .path()
            .join("photos")
            .join(folder)
            .join("IMG_1.ARW")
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

fn path(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| name.to_string()).collect()
}

fn family_anna() -> Vec<String> {
    path(&["Rr867Family", "Anna"])
}

fn is_private(keyword: &[String]) -> bool {
    export_keywords::is_private(keyword, &export_keywords::rules().unwrap())
}

fn stored(name: &str) -> bool {
    stored_paths().contains(&path(&[name]))
}

#[test]
fn a_private_keyword_stays_private_on_photos_a_rename_could_not_reach() {
    let library = Library::new();
    library.unplug();
    rename_keyword(path_key(&path(&["Rr867Family"])), "Rr867Relatives").unwrap();
    drop(editing());
    library.plug_in();

    let renamed = path(&["Rr867Relatives", "Anna"]);
    assert_eq!(library.keywords("here"), std::slice::from_ref(&renamed));
    assert_eq!(library.keywords("drive"), [family_anna()]);
    assert!(is_private(&renamed));
    assert!(is_private(&family_anna()));

    merge_keyword(
        path_key(&path(&["Rr867Family"])),
        path_key(&path(&["Rr867Relatives"])),
    )
    .unwrap();
    drop(editing());
    assert_eq!(library.keywords("drive"), std::slice::from_ref(&renamed));
    assert!(is_private(&renamed));
    assert!(!stored("Rr867Family"));
}

#[test]
fn deleting_a_private_keyword_keeps_it_private_until_every_photo_is_rewritten() {
    let library = Library::new();
    library.unplug();
    delete_keyword(path_key(&path(&["Rr867Family"]))).unwrap();
    drop(editing());
    library.plug_in();
    assert!(library.keywords("here").is_empty());
    assert!(is_private(&family_anna()));

    delete_keyword(path_key(&path(&["Rr867Family"]))).unwrap();
    drop(editing());
    assert!(library.keywords("drive").is_empty());
    assert!(!stored("Rr867Family"));
}

#[test]
fn a_rename_that_reaches_every_photo_leaves_no_old_keyword() {
    let library = Library::new();
    rename_keyword(path_key(&path(&["Rr867Family"])), "Rr867Relatives").unwrap();
    drop(editing());
    assert_eq!(
        library.keywords("drive"),
        [path(&["Rr867Relatives", "Anna"])]
    );
    assert!(!stored("Rr867Family"));
}

#[test]
fn an_unreadable_keyword_list_is_not_taken_for_an_empty_one() {
    let library = Library::new();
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
}
