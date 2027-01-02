use super::*;
use crate::integrations::lightroom::test_catalog::TestCatalog;
use crate::library::rapidroom_history::history_path;
use crate::library::two_phase_rename::{crash, execute};
use crate::metadata::rapidroom_sidecar::apply_user_rating;
use serde_json::json;
use std::time::{Duration, SystemTime};

fn trash_folder() -> PathBuf {
    crate::catalog::data_dir().unwrap().join("trash")
}

/// The trash of these tests. Without its folder it refuses, like one on a network share.
pub(in super::super) fn to_trash(paths: &[PathBuf]) -> Result<(), String> {
    for path in paths {
        crash::step();
        let mut to = trash_folder().join(path.file_name().unwrap());
        while to.exists() {
            to.as_mut_os_string().push("_");
        }
        std::fs::rename(path, to).map_err(text)?;
    }
    Ok(())
}

thread_local! {
    /// The photos in albums, for the tests that have some.
    static ALBUMS: std::cell::RefCell<Option<Vec<String>>> = const { std::cell::RefCell::new(None) };
}

pub(in super::super) fn change_albums(
    renamed: Option<&HashMap<String, String>>,
    gone: Option<&HashSet<String>>,
) -> Result<bool, String> {
    ALBUMS.with_borrow_mut(|albums| {
        let Some(albums) = albums else {
            return Ok(false);
        };
        crash::step();
        for path in albums {
            if gone.is_some_and(|gone| gone.contains(path)) {
                path.clear();
            }
            if let Some(new) = albums::moved_path(path, renamed, None) {
                *path = new;
            }
        }
        Ok(true)
    })
}

#[path = "rapidroom_renumbered_random_tests.rs"]
mod random;

#[path = "rapidroom_jpeg_half_tests.rs"]
mod jpeg_half;

/// A Lightroom catalog with `1.tif` to `5.tif`, each with an edit that says which photo it is of.
struct Library {
    dir: tempfile::TempDir,
    /// The ending of its photos. An `arw` can have a JPEG beside it.
    ending: &'static str,
    catalog: TestCatalog,
    _guard: Option<std::sync::MutexGuard<'static, ()>>,
}

/// The one that is never imported: an import that ends before its albums needs no window.
const LAST: i64 = 99;

impl Library {
    fn new() -> Self {
        let guard = crate::catalog::index::rapidroom_tests::catalog_guard();
        let mut library = Self::beside_others("tif");
        library._guard = Some(guard);
        library
    }

    /// For a test that holds the guard itself.
    fn beside_others(ending: &'static str) -> Self {
        // In memory where there is such a folder: every step waits for the disk.
        let memory = tempfile::tempdir_in("/dev/shm");
        let dir = memory.or_else(|_| tempfile::tempdir()).unwrap();
        let catalog = TestCatalog::create(&dir.path().join("test.lrcat"));
        catalog.root(1, &format!("{}/", dir.path().display()), None);
        catalog.folder(1, 1, "");
        for id in [1, 2, 3, 4, 5, LAST] {
            catalog.image(id, 1, &id.to_string(), ending);
        }
        let library = Self {
            dir,
            ending,
            catalog,
            _guard: None,
        };
        for id in [1, 2, 3, 4, 5, LAST] {
            library.write(id, id as u64, id as usize);
        }
        std::fs::create_dir_all(library.path("data/trash")).unwrap();
        crate::catalog::TEST_DATA_DIR.set(Some(library.path("data")));
        library
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn photo(&self, name: i64) -> PathBuf {
        self.path(&format!("{name}.{}", self.ending))
    }

    fn jpeg(&self, name: i64) -> PathBuf {
        self.path(&format!("{name}.jpg"))
    }

    /// The photo, and its JPEG if there is one. The catalog knows only the first.
    fn halves(&self, name: i64) -> Vec<PathBuf> {
        let both = [self.photo(name), self.jpeg(name)];
        both.into_iter().filter(|path| path.exists()).collect()
    }

    fn sidecar(&self, name: i64) -> PathBuf {
        get_primary_sidecar_path(&self.photo(name))
    }

    /// A camera's file, changed `seconds` after some time in the past.
    fn write(&self, name: i64, seconds: u64, length: usize) {
        self.write_file(&self.photo(name), seconds, length);
    }

    fn write_file(&self, photo: &Path, seconds: u64, length: usize) {
        let mut tiff = b"II\x2a\0\x08\0\0\0\x01\0\x0f\x01\x02\0\x04\0\0\0SON\0\0\0\0\0".to_vec();
        tiff.resize(tiff.len() + length, 0);
        std::fs::write(photo, tiff).unwrap();
        let time = SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000 + seconds);
        let file = std::fs::File::options().write(true).open(photo);
        file.unwrap().set_modified(time).unwrap();
    }

    fn edit(&self, name: i64) {
        sidecar::update_sidecar_file(&self.sidecar(name), |metadata| {
            metadata.adjustments = json!({ "exposure": name });
        })
        .unwrap();
    }

    /// The photo whose edit lies beside `name`, 0 for none.
    fn edit_at(&self, name: i64) -> i64 {
        let metadata = sidecar::load_sidecar(&self.sidecar(name));
        metadata.adjustments["exposure"].as_i64().unwrap_or(0)
    }

    fn edits(&self) -> [i64; 5] {
        [1, 2, 3, 4, 5].map(|name| self.edit_at(name))
    }

    /// Lightroom gives photos other names, all at once, and leaves the `.rrdata`.
    fn rename(&self, names: &[(i64, i64)]) {
        let moves = names.iter().flat_map(|(from, to)| {
            let to = self.photo(*to);
            let halves = self.halves(*from).into_iter();
            halves.map(move |half| {
                let to = to.with_extension(half.extension().unwrap());
                FileMove::new(half, to)
            })
        });
        execute(&moves.collect::<Vec<_>>()).unwrap();
        for (from, to) in names {
            self.sql(&format!(
                "UPDATE AgLibraryFile SET baseName = 'new {to}' WHERE baseName = '{from}'"
            ));
        }
        self.sql("UPDATE AgLibraryFile SET baseName = replace(baseName, 'new ', '')");
    }

    fn sql(&self, sql: &str) {
        self.catalog.connection.execute_batch(sql).unwrap();
    }

    fn delete(&self, name: i64) {
        for half in self.halves(name) {
            std::fs::remove_file(half).unwrap();
        }
        self.sql(&format!(
            "DELETE FROM Adobe_images WHERE rootFile = {name};
            DELETE FROM AgLibraryFile WHERE id_local = {name}"
        ));
    }

    fn close_the_gap(&self) {
        self.delete(3);
        self.rename(&[(4, 3), (5, 4)]);
    }

    /// RapidRoom gives photos other names, and their edits go along.
    fn rename_here(&self, names: &[(i64, i64)]) {
        let pair = |(from, to): &(i64, i64)| {
            [
                (self.photo(*from), self.photo(*to)),
                (self.sidecar(*from), self.sidecar(*to)),
            ]
        };
        let moved: Vec<_> = names.iter().flat_map(pair).collect();
        let files = moved.iter().filter(|(from, _)| from.exists());
        let files: Vec<_> = files.map(|(a, b)| FileMove::new(a, b)).collect();
        execute(&files).unwrap();
        moved_photos::note(&moved);
    }

    /// An edit of an older version, without a word about its photo.
    fn old_edit(&self, name: i64, of: i64) {
        let json = format!(r#"{{"version": 1, "adjustments": {{"exposure": {of}}}}}"#);
        std::fs::write(self.sidecar(name), json).unwrap();
    }

    fn import(&self) -> ApplyReport {
        self.import_without_last(1)
    }

    /// Cancelled before the last `left` photos.
    fn import_without_last(&self, left: usize) -> ApplyReport {
        let masters = "SELECT count(*) FROM Adobe_images WHERE masterImage IS NULL";
        let connection = &self.catalog.connection;
        let photos: i64 = connection.query_row(masters, [], |row| row.get(0)).unwrap();
        let pool = rayon::ThreadPoolBuilder::new().num_threads(1).build();
        let (data, catalog) = (self.path("data"), self.path("test.lrcat"));
        let (albums, crash) = (ALBUMS.take(), crash::AFTER.take());
        let (report, albums) = pool.unwrap().install(|| {
            crate::catalog::TEST_DATA_DIR.set(Some(data));
            ALBUMS.set(albums);
            crash::AFTER.set(crash);
            let done = AtomicUsize::new(0);
            let report = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                run_until(
                    SourceApp::Lightroom,
                    &catalog,
                    ApplyOptions::default(),
                    &|current, _| done.store(current, Ordering::Relaxed),
                    &|| done.load(Ordering::Relaxed) + left >= photos as usize,
                )
            }));
            crate::catalog::TEST_DATA_DIR.set(None);
            (report, ALBUMS.take())
        });
        ALBUMS.set(albums);
        lrbridge::imported();
        // A person is never so fast that the next change looks like one of this moment.
        std::thread::sleep(Duration::from_millis(5));
        let report = report.unwrap_or_else(|crash| std::panic::resume_unwind(crash));
        report.unwrap()
    }

    /// `None` after a crash.
    fn import_with_crash(&self, after: usize) -> Option<ApplyReport> {
        crash::AFTER.set(Some(after));
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.import())).ok()
    }

    fn base(&self) -> Base {
        let source = SourceApp::Lightroom.read(&self.path("test.lrcat")).unwrap();
        load_base(&source_id(
            &self.path("test.lrcat"),
            source.catalog_id.as_deref(),
        ))
    }

    /// What the next import would do, with the albums.
    fn follow(&self) -> Renumbered {
        let source = SourceApp::Lightroom.read(&self.path("test.lrcat")).unwrap();
        let roots = root_paths(&source);
        follow(&source, &roots, &mut self.base(), &to_trash).unwrap()
    }

    fn unclear(&self, report: &ApplyReport) -> Vec<String> {
        let name = |path: &String| {
            let name = Path::new(path).file_stem().unwrap();
            name.to_string_lossy().into_owned()
        };
        let mut names: Vec<_> = report.unclear.iter().map(name).collect();
        names.sort();
        names
    }
}

impl Drop for Library {
    fn drop(&mut self) {
        crate::catalog::TEST_DATA_DIR.set(None);
    }
}

#[test]
fn edits_follow_photos_whose_numbers_closed_a_gap() {
    let library = Library::new();
    library.import();
    for name in [2, 3, 4, 5] {
        library.edit(name);
    }
    sidecar::update_sidecar_file(&library.sidecar(5), |metadata| {
        apply_user_rating(metadata, 5);
        metadata.meta.keywords = vec![vec!["Japan".into()]];
    })
    .unwrap();
    std::fs::write(history_path(&library.sidecar(4)), r#"{"of": 4}"#).unwrap();
    std::fs::write(library.path("5.tif.rrexif"), r#"{"Make": "SONY"}"#).unwrap();
    let copy = library.path("5.tif.abc123.rrdata");
    std::fs::write(&copy, r#"{"version": 2, "rating": 4}"#).unwrap();

    library.close_the_gap();
    assert_eq!(library.edits(), [0, 2, 3, 4, 5]);
    let report = library.import();
    assert_eq!(library.edits(), [0, 2, 4, 5, 0]);
    assert_eq!((report.followed, library.unclear(&report)), (2, vec![]));

    let moved = sidecar::load_sidecar(&library.sidecar(4));
    assert_eq!(moved.rating, 5);
    assert_eq!(moved.meta.keywords, [["Japan"]]);
    let history = std::fs::read_to_string(history_path(&library.sidecar(3))).unwrap();
    assert_eq!(history, r#"{"of": 4}"#);
    assert!(!history_path(&library.sidecar(4)).exists());
    assert!(library.path("4.tif.rrexif").exists() && !library.path("5.tif.rrexif").exists());
    assert!(library.path("4.tif.abc123.rrdata").exists() && !copy.exists());
    // The edit of the deleted photo can still be brought back.
    let trashed = sidecar::load_sidecar(&library.path("data/trash/3.tif.rrdata"));
    assert_eq!(trashed.adjustments["exposure"], 3);

    let again = library.import();
    assert_eq!((again.followed, library.unclear(&again)), (0, vec![]));
    assert_eq!(library.edits(), [0, 2, 4, 5, 0]);
}

/// The usual case: the folder is open in RapidRoom, which reads the camera data again and stores
/// that of the photo that has the name now.
#[test]
fn edits_follow_although_the_folder_was_listed_in_between() {
    let library = Library::new();
    library.import();
    for name in [3, 4, 5] {
        library.edit(name);
        let photo = library.photo(name);
        let bytes = std::fs::read(&photo).unwrap();
        crate::metadata::sidecar::read_exif_data(&photo.to_string_lossy(), &bytes);
        sidecar::update_sidecar_file(&library.sidecar(name), |metadata| {
            metadata.exif = Some(HashMap::from([("Model".into(), name.to_string())]));
        })
        .unwrap();
    }
    library.close_the_gap();
    for name in [3, 4] {
        crate::metadata::exif_processing::read_rrexif_sidecar(&library.photo(name));
        let listed = sidecar::load_sidecar(&library.sidecar(name));
        assert!(listed.extra.contains_key(edit_of::KEY));
        assert!(!listed.exif.unwrap().contains_key("Model"));
        // The edit beside the photo stays in use until the import.
        assert_eq!(library.edit_at(name), name);
    }
    let report = library.import();
    assert_eq!(library.edits(), [0, 0, 4, 5, 0]);
    assert_eq!((report.followed, library.unclear(&report)), (2, vec![]));
    let moved = sidecar::load_sidecar(&library.sidecar(3));
    assert!(!moved.extra.contains_key(edit_of::KEY));
}

#[test]
fn two_photos_that_swapped_names_swap_their_edits() {
    let library = Library::new();
    library.import();
    library.edit(1);
    library.edit(2);
    library.rename(&[(1, 2), (2, 1)]);
    assert_eq!(library.import().followed, 2);
    assert_eq!(library.edits(), [2, 1, 0, 0, 0]);
}

#[test]
fn an_edit_changed_after_the_renumbering_stays_and_is_counted() {
    let library = Library::new();
    library.sql("ALTER TABLE Adobe_images ADD COLUMN rating; UPDATE Adobe_images SET rating = 3");
    library.import();
    for name in [3, 4, 5] {
        library.edit(name);
    }
    library.close_the_gap();
    // Stars for the photo that is 4 now, on top of the edit of the one that was 4.
    sidecar::update_sidecar_file(&library.sidecar(4), |metadata| {
        apply_user_rating(metadata, 1);
    })
    .unwrap();
    let report = library.import();
    // Nobody can say whose edit 4 is now, so the one of 5 has no place to go to.
    assert_eq!(library.edits(), [0, 0, 0, 4, 5]);
    assert_eq!(
        (report.followed, library.unclear(&report)),
        (0, vec!["4".into()])
    );
    // Lightroom is not told that the photo has one star.
    let base = library.base();
    assert_eq!(
        base.images["5"].value.kept.over(Default::default()).rating,
        1
    );

    // From now on it is the edit of the photo it lies beside, and goes along with it.
    library.rename(&[(1, 9)]);
    library.rename(&[(4, 1)]);
    library.import();
    assert_eq!(library.edit_at(1), 4);
}

#[test]
fn photos_of_a_burst_that_look_the_same_are_not_guessed() {
    let library = Library::new();
    library.write(4, 50, 7);
    library.write(5, 50, 7);
    library.import();
    for name in [3, 4, 5] {
        library.edit(name);
    }
    library.close_the_gap();
    let report = library.import();
    assert_eq!(library.edits(), [0, 0, 0, 4, 5]);
    assert_eq!(
        (report.followed, library.unclear(&report)),
        (0, vec!["4".into()])
    );
}

/// Most `.rrdata` of older versions have no stamp. The note of the last import says whose they are.
#[test]
fn an_edit_of_an_older_version_follows_when_the_last_import_saw_it() {
    for was_seen in [true, false] {
        let library = Library::new();
        let edit = |name: i64| {
            let json = format!(r#"{{"version": 2, "adjustments": {{"exposure": {name}}}}}"#);
            std::fs::write(library.sidecar(name), json).unwrap();
        };
        if !was_seen {
            library.import();
        }
        edit(1);
        edit(22);
        std::fs::rename(library.sidecar(22), library.sidecar(2)).unwrap();
        if was_seen {
            library.import();
        }
        library.rename(&[(1, 2), (2, 1)]);
        let report = library.import();
        if was_seen {
            assert_eq!((library.edit_at(1), library.edit_at(2)), (22, 1));
            assert_eq!((report.followed, library.unclear(&report)), (2, vec![]));
        } else {
            assert_eq!((library.edit_at(1), library.edit_at(2)), (1, 22));
            let both = vec!["1".to_string(), "2".into()];
            assert_eq!((report.followed, library.unclear(&report)), (0, both));
        }
    }
}

#[test]
fn without_a_trash_the_edit_of_the_deleted_photo_stays_and_is_counted() {
    let library = Library::new();
    library.import();
    for name in [3, 4, 5] {
        library.edit(name);
    }
    library.close_the_gap();
    std::fs::remove_dir(library.path("data/trash")).unwrap();
    let report = library.import();
    assert_eq!(library.edits(), [0, 0, 3, 4, 5]);
    assert_eq!(report.followed, 0);
    assert_eq!(library.unclear(&report), ["3", "4"]);
}

/// Renamed in RapidRoom, where edits and albums go along, and then found again in Lightroom.
#[test]
fn photos_renumbered_in_rapidroom_are_left_alone() {
    let library = Library::new();
    library.import();
    library.edit(1);
    library.edit(2);
    let pairs = [(1, 2), (2, 1)].map(|(from, to)| {
        [
            (library.photo(from), library.photo(to)),
            (library.sidecar(from), library.sidecar(to)),
        ]
    });
    let moved = pairs.concat();
    let files: Vec<_> = moved.iter().map(|(a, b)| FileMove::new(a, b)).collect();
    execute(&files).unwrap();
    moved_photos::note(&moved);
    library.sql("UPDATE AgLibraryFile SET baseName = 3 - baseName WHERE id_local IN (1, 2)");
    let found = library.follow();
    assert!(found.renamed.is_empty() && found.unclear.is_empty());
    library.import();
    assert_eq!((library.edit_at(1), library.edit_at(2)), (2, 1));
}

/// Also those of photos without an edit, and first the entry of the deleted photo.
#[test]
fn albums_follow_the_photos() {
    let library = Library::new();
    library.import();
    library.edit(5);
    library.close_the_gap();
    let found = library.follow();
    let path = |name| library.photo(name).to_string_lossy().into_owned();
    assert_eq!(found.gone, HashSet::from([path(3)]));
    let renamed = HashMap::from([(path(4), path(3)), (path(5), path(4))]);
    assert_eq!(found.renamed, renamed);
    // Another catalog with these photos finds them where they are, or the albums change twice.
    rapidroom_own_renames::note_found(&found.pairs());
    assert!(library.follow().renamed.is_empty());
}

#[test]
fn a_renamed_folder_counts_nothing() {
    let library = Library::new();
    library.import();
    library.edit(1);
    std::fs::create_dir(library.path("sub")).unwrap();
    for name in [1, 2, 3, 4, 5, LAST] {
        std::fs::rename(
            library.photo(name),
            library.path(&format!("sub/{name}.tif")),
        )
        .unwrap();
    }
    std::fs::rename(library.sidecar(1), library.path("sub/1.tif.rrdata")).unwrap();
    library.sql("UPDATE AgLibraryFolder SET pathFromRoot = 'sub/'");
    let report = library.import();
    assert_eq!((report.followed, library.unclear(&report)), (0, vec![]));
}

#[test]
fn files_that_a_crash_left_under_other_names_come_back_first() {
    use crate::library::two_phase_rename::{Renamer, execute_with_renamer_and_journal};
    struct Crashing(usize);
    impl Renamer for Crashing {
        fn rename(&mut self, from: &Path, to: &Path) -> std::io::Result<()> {
            self.0 += 1;
            assert!(self.0 < 3, "crash");
            std::fs::rename(from, to)
        }
        fn exists(&self, path: &Path) -> bool {
            path.exists()
        }
    }
    let library = Library::new();
    library.import();
    library.edit(1);
    library.edit(2);
    library.rename(&[(1, 2), (2, 1)]);
    let (one, two) = (library.sidecar(1), library.sidecar(2));
    let moves = [FileMove::new(&one, &two), FileMove::new(&two, &one)];
    let crash = std::panic::AssertUnwindSafe(|| {
        let _ = execute_with_renamer_and_journal(&moves, &mut Crashing(0), &journal().unwrap());
    });
    assert!(std::panic::catch_unwind(crash).is_err());
    assert!(!one.exists() && !two.exists());
    assert_eq!(library.import().followed, 2);
    assert_eq!((library.edit_at(1), library.edit_at(2)), (2, 1));
}

/// The drive is gone or refuses for a moment: the next import has to find the same work again.
#[cfg(unix)]
#[test]
fn edits_that_could_not_move_are_tried_again() {
    use std::os::unix::fs::PermissionsExt;
    let library = Library::new();
    library.import();
    library.edit(1);
    library.edit(2);
    library.rename(&[(1, 2), (2, 1)]);
    let allow = |mode| {
        let mode = std::fs::Permissions::from_mode(mode);
        std::fs::set_permissions(library.dir.path(), mode).unwrap();
    };
    allow(0o555);
    let report = library.import();
    allow(0o755);
    assert_eq!((report.followed, report.failed), (0, 2));
    assert!(report.is_waiting);
    assert_eq!(library.import().followed, 2);
    assert_eq!((library.edit_at(1), library.edit_at(2)), (2, 1));
}

/// Lightroom still names them as before, and its catalog is imported like that.
#[test]
fn a_catalog_that_does_not_know_a_rename_made_here_moves_nothing() {
    let library = Library::new();
    for name in [1, 2, 4] {
        library.edit(name);
    }
    library.import();
    library.rename_here(&[(1, 2), (2, 1)]);
    library.delete(3);
    library.rename_here(&[(4, 3), (5, 4)]);
    let edits = [2, 1, 4, 0, 0];
    assert_eq!(library.edits(), edits);
    let report = library.import();
    assert_eq!(library.edits(), edits);
    assert_eq!((report.followed, library.unclear(&report)), (0, vec![]));

    // Then the user shows Lightroom where they are.
    library.sql(
        "UPDATE AgLibraryFile SET baseName = CASE id_local
            WHEN 1 THEN '2' WHEN 2 THEN '1' WHEN 4 THEN '3' WHEN 5 THEN '4' ELSE baseName END",
    );
    let report = library.import();
    assert_eq!(library.edits(), edits);
    assert_eq!((report.followed, library.unclear(&report)), (0, vec![]));
}

/// Opening the folder stores the camera data of the photo that has the name now.
#[test]
fn an_old_edit_is_not_given_to_the_photo_it_was_listed_with() {
    for is_edited in [false, true] {
        let library = Library::new();
        library.old_edit(1, 11);
        library.old_edit(2, 22);
        library.import();
        library.rename(&[(1, 2), (2, 1)]);
        for name in [1, 2] {
            let exif = HashMap::from([("Make".into(), "SONY".into())]);
            crate::metadata::rapidroom_sidecar::persist_missing_exif(&library.photo(name), exif);
        }
        if is_edited {
            sidecar::update_sidecar_file(&library.sidecar(1), |metadata| {
                apply_user_rating(metadata, 1);
            })
            .unwrap();
        }
        let report = library.import();
        let edits = (library.edit_at(1), library.edit_at(2));
        if is_edited {
            assert_eq!(edits, (11, 22));
            assert_eq!(library.unclear(&report), ["1", "2"]);
        } else {
            assert_eq!(edits, (22, 11));
            assert_eq!((report.followed, library.unclear(&report)), (2, vec![]));
        }
    }
}

/// With a catalog that is kept in sync, an import comes between the two.
#[test]
fn the_gap_can_be_closed_long_after_the_photo_was_deleted() {
    for is_chain in [true, false] {
        let library = Library::new();
        for name in [3, 4, 5] {
            library.edit(name);
        }
        library.import();
        library.delete(3);
        library.import();
        library.import();
        library.rename(if is_chain {
            &[(4, 3), (5, 4)]
        } else {
            &[(4, 3)]
        });
        let report = library.import();
        let edits = if is_chain {
            [0, 0, 4, 5, 0]
        } else {
            [0, 0, 4, 0, 5]
        };
        assert_eq!(library.edits(), edits);
        let followed = if is_chain { 2 } else { 1 };
        assert_eq!(
            (report.followed, library.unclear(&report)),
            (followed, vec![])
        );
        let trashed = sidecar::load_sidecar(&library.path("data/trash/3.tif.rrdata"));
        assert_eq!(trashed.adjustments["exposure"], 3);
    }
}

#[test]
fn unclear_photos_that_a_cancelled_import_left_out_are_counted_and_not_sent() {
    let library = Library::new();
    library.sql("ALTER TABLE Adobe_images ADD COLUMN rating; UPDATE Adobe_images SET rating = 3");
    library.import();
    for name in [3, 4, 5] {
        library.edit(name);
    }
    library.close_the_gap();
    sidecar::update_sidecar_file(&library.sidecar(4), |metadata| {
        apply_user_rating(metadata, 1);
    })
    .unwrap();
    let report = library.import_without_last(2);
    assert_eq!(library.unclear(&report), ["4"]);
    library.import();
    let base = library.base();
    let kept = base.images["5"].value.kept.over(Default::default());
    assert_eq!(kept.rating, 1);
}

/// Lightroom can also move photos to another drive. One of them must not hold up the others.
#[cfg(target_os = "linux")]
#[test]
fn a_photo_on_another_drive_does_not_stop_the_others() {
    use std::os::unix::fs::MetadataExt;
    let library = Library::new();
    let Ok(other) = tempfile::tempdir() else {
        return;
    };
    let drive = |path: &Path| std::fs::metadata(path).unwrap().dev();
    if drive(other.path()) == drive(library.dir.path()) {
        return;
    }
    library.import();
    for name in [1, 2, 5] {
        library.edit(name);
    }
    library.rename(&[(1, 2), (2, 1)]);
    let there = other.path().join("5.tif");
    let time = std::fs::metadata(library.photo(5)).unwrap().modified();
    std::fs::copy(library.photo(5), &there).unwrap();
    let file = std::fs::File::options().write(true).open(&there).unwrap();
    file.set_modified(time.unwrap()).unwrap();
    std::fs::remove_file(library.photo(5)).unwrap();
    library
        .catalog
        .root(2, &format!("{}/", other.path().display()), None);
    library.catalog.folder(2, 2, "");
    library.sql("UPDATE AgLibraryFile SET folder = 2 WHERE id_local = 5");
    let report = library.import();
    assert_eq!((library.edit_at(1), library.edit_at(2)), (2, 1));
    assert_eq!(library.unclear(&report), Vec::<String>::new());
    let moved = sidecar::load_sidecar(&get_primary_sidecar_path(&there));
    assert_eq!(moved.adjustments["exposure"], 5);
}

/// After the crash the photos looked unedited, and one of them was edited again.
#[test]
fn an_edit_made_after_a_crash_does_not_stop_every_import() {
    use crate::library::two_phase_rename::{Renamer, execute_with_renamer_and_journal};
    struct Crashing(usize);
    impl Renamer for Crashing {
        fn rename(&mut self, from: &Path, to: &Path) -> std::io::Result<()> {
            self.0 += 1;
            assert!(self.0 < 3, "crash");
            std::fs::rename(from, to)
        }
        fn exists(&self, path: &Path) -> bool {
            path.exists()
        }
    }
    let library = Library::new();
    library.import();
    library.edit(1);
    library.edit(2);
    let (one, two) = (library.sidecar(1), library.sidecar(2));
    let moves = [FileMove::new(&one, &two), FileMove::new(&two, &one)];
    let crash = std::panic::AssertUnwindSafe(|| {
        let _ = execute_with_renamer_and_journal(&moves, &mut Crashing(0), &journal().unwrap());
    });
    assert!(std::panic::catch_unwind(crash).is_err());
    assert!(!one.exists() && !two.exists());
    std::fs::write(&one, r#"{"version": 2, "adjustments": {"exposure": 7}}"#).unwrap();
    library.import();
    assert_eq!(library.edit_at(1), 7);
    let all_edits = || {
        let files = std::fs::read_dir(library.dir.path()).unwrap();
        let texts = files.filter_map(|file| std::fs::read_to_string(file.unwrap().path()).ok());
        texts.collect::<String>()
    };
    for exposure in [1, 2, 7] {
        assert!(all_edits().contains(&format!("\"exposure\": {exposure}")));
    }
}

/// Taken out of the catalog and added again, or never deleted: the file has another name now.
#[test]
fn the_edit_of_a_photo_that_is_still_there_does_not_go_to_the_trash() {
    let library = Library::new();
    for name in [3, 4, 5] {
        library.edit(name);
    }
    library.import();
    std::fs::rename(library.photo(3), library.path("kept.tif")).unwrap();
    library.sql(
        "DELETE FROM Adobe_images WHERE rootFile = 3; DELETE FROM AgLibraryFile WHERE id_local = 3",
    );
    library.rename(&[(4, 3), (5, 4)]);
    let report = library.import();
    assert_eq!(library.edits(), [0, 0, 3, 4, 5]);
    assert_eq!(report.followed, 0);
    assert_eq!(library.unclear(&report), ["3", "4"]);
}

/// The catalog comes from another computer, and the files here still have their old names.
#[test]
fn a_catalog_that_is_ahead_of_the_files_moves_nothing() {
    let library = Library::new();
    for name in [3, 4, 5] {
        library.edit(name);
    }
    library.import();
    library.sql(
        "DELETE FROM Adobe_images WHERE rootFile = 3; DELETE FROM AgLibraryFile WHERE id_local = 3",
    );
    library.import();
    library.sql(
        "UPDATE AgLibraryFile SET baseName = '3' WHERE id_local = 4;
        UPDATE AgLibraryFile SET baseName = '4' WHERE id_local = 5",
    );
    let report = library.import();
    assert_eq!(library.edits(), [0, 0, 3, 4, 5]);
    assert_eq!(report.followed, 0);
}

/// "Recently edited" goes by the date of the sidecar.
#[test]
fn edits_that_follow_keep_their_date() {
    let library = Library::new();
    let past = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    for name in [3, 4, 5] {
        library.edit(name);
        let sidecar = std::fs::File::options()
            .write(true)
            .open(library.sidecar(name));
        sidecar.unwrap().set_modified(past).unwrap();
    }
    library.import();
    library.close_the_gap();
    // The folder was listed in between, so this one holds the kept stamp.
    let exif = HashMap::from([("Make".into(), "SONY".into())]);
    crate::metadata::rapidroom_sidecar::persist_missing_exif(&library.photo(4), exif);
    let listed = sidecar::load_sidecar(&library.sidecar(4));
    assert!(listed.extra.contains_key(edit_of::KEY));
    let sidecar = std::fs::File::options()
        .write(true)
        .open(library.sidecar(4));
    sidecar.unwrap().set_modified(past).unwrap();
    let report = library.import();
    assert_eq!(library.edits(), [0, 0, 4, 5, 0]);
    assert_eq!(report.followed, 2);
    for name in [3, 4] {
        let modified = std::fs::metadata(library.sidecar(name)).unwrap().modified();
        assert_eq!(modified.unwrap(), past);
    }
}

/// A folder that can't be written has no trash either, but that is not for good.
#[cfg(unix)]
#[test]
fn the_gap_is_closed_later_when_the_folder_is_read_only() {
    use std::os::unix::fs::PermissionsExt;
    let library = Library::new();
    library.import();
    for name in [3, 4, 5] {
        library.edit(name);
    }
    library.close_the_gap();
    let allow = |mode| {
        let mode = std::fs::Permissions::from_mode(mode);
        std::fs::set_permissions(library.dir.path(), mode).unwrap();
    };
    allow(0o555);
    let report = library.import();
    allow(0o755);
    assert_eq!(library.edits(), [0, 0, 3, 4, 5]);
    assert_eq!(library.unclear(&report), Vec::<String>::new());
    assert!(report.is_waiting);
    assert_eq!(library.import().followed, 2);
    assert_eq!(library.edits(), [0, 0, 4, 5, 0]);
}

/// The photo that has the name now was not in the last import.
#[test]
fn a_new_photo_does_not_keep_the_edit_of_another_one_unsaid() {
    let library = Library::new();
    for name in [3, 4] {
        library.edit(name);
    }
    library.import();
    library.delete(3);
    library.rename(&[(4, 9)]);
    for (id, name) in [(20, 3), (21, 4)] {
        library.write(name, id as u64, id as usize);
        library.catalog.image(id, 1, &name.to_string(), "tif");
    }
    library.sql(&format!(
        "UPDATE Adobe_images SET id_local = 200 WHERE id_local = {LAST}"
    ));
    let report = library.import();
    assert_eq!((library.edit_at(4), library.edit_at(9)), (0, 4));
    assert_eq!(
        (library.edit_at(3), library.unclear(&report)),
        (3, vec!["3".into()])
    );

    // Taken out of the catalog and added again, it is the same photo.
    library.sql("UPDATE Adobe_images SET id_local = 30 WHERE id_local = 21");
    library.sql("UPDATE Adobe_images SET id_local = 31 WHERE id_local = 20");
    let report = library.import();
    assert_eq!(library.unclear(&report), Vec::<String>::new());
}

#[test]
fn what_is_unclear_is_still_said_after_a_crash() {
    // Before and after each note and change of the albums, and without a crash.
    for after in 0..=5 {
        let library = Library::new();
        library.edit(4);
        library.import();
        library.rename(&[(4, 5), (5, 4)]);
        sidecar::update_sidecar_file(&library.sidecar(4), |metadata| {
            apply_user_rating(metadata, 5);
        })
        .unwrap();
        ALBUMS.set(Some(Vec::new()));
        let report = library.import_with_crash(after);
        assert_eq!(report.is_some(), after == 5, "{after}");
        let report = report.unwrap_or_else(|| library.import());
        assert_eq!(library.unclear(&report), ["4"], "{after}");
        assert_eq!(library.unclear(&library.import()), Vec::<String>::new());
    }
}

#[test]
fn a_crash_does_not_take_a_photo_out_of_its_albums() {
    for after in 0.. {
        let library = Library::new();
        library.edit(4);
        library.import();
        library.close_the_gap();
        library.edit(3);
        let photo = |name| library.photo(name).to_string_lossy().into_owned();
        ALBUMS.set(Some(vec![photo(3), photo(4), photo(5)]));
        let report = library.import_with_crash(after);
        let is_whole = report.is_some();
        let report = report.unwrap_or_else(|| library.import());
        assert_eq!(library.unclear(&report), ["3", "4"], "{after}");
        library.import();
        let albums = ALBUMS.take().unwrap();
        assert_eq!(albums, ["".into(), photo(3), photo(4)], "{after}");
        if is_whole {
            assert!(after > 4);
            break;
        }
    }
}

/// The photo itself has no edit, and the next one gets its name only later.
#[test]
fn the_virtual_copy_of_a_deleted_photo_goes_to_the_trash_too() {
    let library = Library::new();
    library.import();
    let copy = library.path("3.tif.abc123.rrdata");
    sidecar::update_sidecar_file(&copy, |metadata| apply_user_rating(metadata, 4)).unwrap();
    library.delete(3);
    library.import();
    library.rename(&[(4, 3)]);
    let report = library.import();
    assert_eq!(library.unclear(&report), Vec::<String>::new());
    assert!(!copy.exists() && library.path("data/trash/3.tif.abc123.rrdata").exists());
}

/// Lightroom can write into the files of photos. Then the stamp in a copy's `.rrdata` names no photo.
#[test]
fn a_virtual_copy_is_not_left_alone_where_no_photo_is() {
    let library = Library::new();
    library.edit(5);
    let copy = |name: i64| library.path(&format!("{name}.tif.abc123.rrdata"));
    sidecar::update_sidecar_file(&copy(5), |metadata| apply_user_rating(metadata, 4)).unwrap();
    library.write(5, 60, 60);
    library.import();
    library.close_the_gap();
    library.import();
    assert_eq!(library.edit_at(4), 5);
    assert!(copy(4).exists() && !copy(5).exists());
}

/// The first time, an import took what lay beside a photo for its edit. The second time counts anew.
#[test]
fn an_edit_changed_after_a_second_renumbering_is_unclear_too() {
    let library = Library::new();
    library.edit(1);
    // Another program writes into the file, and the next save finds another stamp.
    library.write(1, 70, 70);
    sidecar::update_sidecar_file(&library.sidecar(1), |metadata| {
        apply_user_rating(metadata, 2);
    })
    .unwrap();
    library.import();
    library.rename(&[(1, 2), (2, 1)]);
    sidecar::update_sidecar_file(&library.sidecar(1), |metadata| {
        apply_user_rating(metadata, 5);
    })
    .unwrap();
    let report = library.import();
    assert_eq!((library.edit_at(1), library.edit_at(2)), (1, 0));
    assert_eq!(
        (report.followed, library.unclear(&report)),
        (0, vec!["1".into()])
    );
}

/// A file that was never in the catalog can have the old name, or have left an edit at the new one.
#[test]
fn photos_outside_the_catalog_count_too() {
    let library = Library::new();
    std::fs::write(library.photo(7), "gone before the first import").unwrap();
    library.edit(7);
    std::fs::remove_file(library.photo(7)).unwrap();
    for name in [1, 2] {
        library.edit(name);
    }
    // Saved together with that of a photo in the catalog, as by a change of many.
    for name in [1, 7] {
        let file = std::fs::File::options()
            .write(true)
            .open(library.sidecar(name));
        file.unwrap().set_modified(SystemTime::UNIX_EPOCH).unwrap();
    }
    assert_eq!(stamp_of(&library.sidecar(1)), stamp_of(&library.sidecar(7)));
    library.import();
    library.rename(&[(1, 9), (2, 7)]);
    library.write(1, 80, 80);
    let report = library.import();
    assert_eq!((library.edit_at(1), library.edit_at(9)), (0, 1));
    assert_eq!(
        (library.edit_at(7), library.unclear(&report)),
        (7, vec!["7".into()])
    );
}

/// Nobody is at 3 any more, but what lies there is not of the photo that the last import saw there.
#[test]
fn the_edit_of_a_deleted_photo_is_not_brought_along() {
    let library = Library::new();
    library.import();
    library.rename(&[(1, 9)]);
    library.rename(&[(2, 1), (3, 2)]);
    library.rename(&[(9, 3)]);
    library.edit(3);
    library.sql(
        "DELETE FROM Adobe_images WHERE rootFile = 1; DELETE FROM AgLibraryFile WHERE id_local = 1",
    );
    std::fs::remove_file(library.photo(3)).unwrap();
    let report = library.import();
    assert_eq!(library.edits(), [0, 0, 3, 0, 0]);
    assert_eq!(library.unclear(&report), ["2"]);
}

/// Lightroom does not know a rename made here, and something else has the name that it still uses.
#[test]
fn values_go_to_the_photo_although_another_one_has_its_old_name() {
    let library = Library::new();
    library.sql("ALTER TABLE Adobe_images ADD COLUMN rating");
    library.import();
    library.rename_here(&[(1, 2), (2, 1)]);
    library.sql("UPDATE Adobe_images SET rating = 4 WHERE id_local = 1");
    // Another program writes into the file, so its stamp names no photo.
    library.write(1, 90, 90);
    for _ in 0..2 {
        library.import();
        let stars = [1, 2].map(|name| sidecar::load_sidecar(&library.sidecar(name)).rating);
        assert_eq!(stars, [0, 4]);
    }
    let place = library.photo(2).to_string_lossy().into_owned();
    assert_eq!(library.base().images["1"].entity, place);
}

/// The second catalog was imported after the renumbering and before the first one.
#[test]
fn a_rename_noted_by_another_catalog_is_not_applied_twice() {
    let library = Library::new();
    library.import();
    library.rename(&[(1, 2), (2, 1)]);
    library.import();
    let before = library.base();
    rapidroom_own_renames::note_found(&[
        (library.photo(1), library.photo(2)),
        (library.photo(2), library.photo(1)),
    ]);
    let after = library.base();
    for key in ["1", "2"] {
        assert_eq!(after.images[key].entity, before.images[key].entity);
    }
    assert!(library.follow().renamed.is_empty());
}

/// The same for the edit of a photo that was taken out of this catalog after the renumbering: later
/// its name goes to another photo.
#[test]
fn a_rename_noted_by_another_catalog_leaves_the_edit_of_a_removed_photo() {
    let library = Library::new();
    library.import();
    library.edit(1);
    library.rename(&[(1, 2), (2, 1)]);
    library.import();
    library.sql(
        "DELETE FROM Adobe_images WHERE rootFile = 1; DELETE FROM AgLibraryFile WHERE id_local = 1",
    );
    library.import();
    rapidroom_own_renames::note_found(&[
        (library.photo(1), library.photo(2)),
        (library.photo(2), library.photo(1)),
    ]);
    let place = library.photo(2).to_string_lossy().into_owned();
    assert_eq!(library.base().orphans["1"].entity, place);

    library.import();
    std::fs::remove_file(library.photo(2)).unwrap();
    library.edit(3);
    library.rename(&[(3, 2)]);
    let report = library.import();
    assert_eq!((report.followed, library.unclear(&report)), (1, vec![]));
    assert_eq!(library.edits(), [0, 3, 0, 0, 0]);
}

/// A catalog that does not know a renumbering made with another one learns nothing wrong from it.
#[test]
fn an_import_of_a_catalog_that_is_behind_does_not_mix_photos_up() {
    let library = Library::new();
    library.import();
    library.edit(1);
    library.rename(&[(1, 2), (2, 1)]);
    let renumber = "UPDATE AgLibraryFile SET baseName = 3 - baseName WHERE id_local IN (1, 2)";
    library.sql(renumber);
    library.import();
    assert_eq!(library.edits(), [1, 0, 0, 0, 0]);
    library.sql(renumber);
    assert_eq!(library.import().followed, 1);
    assert_eq!(library.edits(), [0, 1, 0, 0, 0]);
}

/// The other catalog's import has found it and moved the edit, then the names were given back.
#[test]
fn photos_that_got_their_names_back_get_their_edits_back() {
    let library = Library::new();
    library.import();
    library.edit(1);
    let swap = [(1, 2), (2, 1)];
    library.rename(&swap);
    std::fs::rename(library.sidecar(1), library.sidecar(2)).unwrap();
    let names = swap.map(|(from, to)| (library.photo(from), library.photo(to)));
    rapidroom_own_renames::note_found(&names);
    library.rename(&swap);
    assert_eq!(library.import().followed, 1);
    assert_eq!(library.edits(), [1, 0, 0, 0, 0]);
}

/// Two catalogs with the same photo: the edit that went along with one is found by the other.
#[test]
fn a_photo_renamed_with_two_catalogs_keeps_its_edit() {
    let library = Library::new();
    library.edit(3);
    library.import();
    ALBUMS.set(Some(Vec::new()));
    let files = std::fs::read_dir(library.path("data").join(BASES_DIR)).unwrap();
    let mut files = files.map(|file| file.unwrap().path());
    let base = files.find(|file| file.extension().is_some_and(|e| e == "json"));
    let (base, other) = (
        base.unwrap(),
        library.path("data").join(BASES_DIR).join("other.json"),
    );
    std::fs::copy(&base, &other).unwrap();
    library.rename(&[(3, 8)]);
    library.import();
    assert_eq!(library.edit_at(8), 3);

    std::fs::copy(&other, &base).unwrap();
    library.rename(&[(8, 9)]);
    library.import();
    ALBUMS.set(None);
    assert_eq!((library.edit_at(8), library.edit_at(9)), (0, 3));
}

/// The first import took each for the other one, as Lightroom did not know of the swap.
#[test]
fn a_photo_is_not_refused_for_ever() {
    let library = Library::new();
    let swap = [(1, 2), (2, 1)].map(|(a, b)| FileMove::new(library.photo(a), library.photo(b)));
    execute(&swap).unwrap();
    library.import();
    library.sql("UPDATE AgLibraryFile SET baseName = 3 - baseName WHERE id_local IN (1, 2)");
    library.import();
    library.import();
    let base = library.base();
    let places = ["1", "2"].map(|key| PathBuf::from(&base.images[key].entity));
    assert_eq!(places, [library.photo(2), library.photo(1)]);
}

/// A photo that is gone has left the edit of a virtual copy there, and none of its own.
#[test]
fn a_virtual_copy_left_at_the_new_name_counts_too() {
    let library = Library::new();
    library.import();
    library.write(8, 80, 80);
    let copy = library.path("8.tif.abc123.rrdata");
    sidecar::update_sidecar_file(&copy, |metadata| apply_user_rating(metadata, 4)).unwrap();
    std::fs::remove_file(library.photo(8)).unwrap();
    library.rename(&[(2, 8)]);
    let report = library.import();
    assert_eq!(library.unclear(&report), ["8"]);
    assert!(copy.exists());
}
