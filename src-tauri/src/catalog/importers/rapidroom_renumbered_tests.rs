use super::*;
use crate::integrations::lightroom::test_catalog::TestCatalog;
use crate::library::rapidroom_history::history_path;
use crate::library::two_phase_rename::execute;
use crate::metadata::rapidroom_sidecar::apply_user_rating;
use serde_json::json;
use std::time::{Duration, SystemTime};

fn trash_folder() -> PathBuf {
    crate::catalog::data_dir().unwrap().join("trash")
}

/// The trash of these tests. Without its folder it refuses, like one on a network share.
pub(in super::super) fn to_trash(paths: &[PathBuf]) -> Result<(), String> {
    for path in paths {
        let to = trash_folder().join(path.file_name().unwrap());
        std::fs::rename(path, to).map_err(text)?;
    }
    Ok(())
}

/// A Lightroom catalog with `1.tif` to `5.tif`, each with an edit that says which photo it is of.
struct Library {
    dir: tempfile::TempDir,
    catalog: TestCatalog,
    _guard: std::sync::MutexGuard<'static, ()>,
}

/// The one that is never imported: an import that ends before its albums needs no window.
const LAST: i64 = 99;

impl Library {
    fn new() -> Self {
        let guard = crate::catalog::index::rapidroom_tests::catalog_guard();
        let dir = tempfile::tempdir().unwrap();
        let catalog = TestCatalog::create(&dir.path().join("test.lrcat"));
        catalog.root(1, &format!("{}/", dir.path().display()), None);
        catalog.folder(1, 1, "");
        for id in [1, 2, 3, 4, 5, LAST] {
            catalog.image(id, 1, &id.to_string(), "tif");
        }
        let library = Self {
            dir,
            catalog,
            _guard: guard,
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
        self.path(&format!("{name}.tif"))
    }

    fn sidecar(&self, name: i64) -> PathBuf {
        get_primary_sidecar_path(&self.photo(name))
    }

    /// A camera's file, changed `seconds` after some time in the past.
    fn write(&self, name: i64, seconds: u64, length: usize) {
        let mut tiff = b"II\x2a\0\x08\0\0\0\x01\0\x0f\x01\x02\0\x04\0\0\0SON\0\0\0\0\0".to_vec();
        tiff.resize(tiff.len() + length, 0);
        std::fs::write(self.photo(name), tiff).unwrap();
        let time = SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000 + seconds);
        let file = std::fs::File::options().write(true).open(self.photo(name));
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
        let moves = names
            .iter()
            .map(|(from, to)| FileMove::new(self.photo(*from), self.photo(*to)));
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
        std::fs::remove_file(self.photo(name)).unwrap();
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
        let report = pool.unwrap().install(|| {
            crate::catalog::TEST_DATA_DIR.set(Some(data));
            let done = AtomicUsize::new(0);
            let report = run_until(
                SourceApp::Lightroom,
                &catalog,
                ApplyOptions::default(),
                &|current, _| done.store(current, Ordering::Relaxed),
                &|| done.load(Ordering::Relaxed) + left >= photos as usize,
            );
            crate::catalog::TEST_DATA_DIR.set(None);
            report
        });
        lrbridge::imported();
        report.unwrap()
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
    rapidroom_own_renames::note(&found.pairs());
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
    let Ok(other) = tempfile::tempdir_in("/dev/shm") else {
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
