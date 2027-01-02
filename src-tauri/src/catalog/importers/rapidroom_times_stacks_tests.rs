use super::*;
use crate::integrations::lightroom::test_catalog::TestCatalog;
use crate::library::capture_dates::set_photo_capture_override;
use crate::library::photo_stacks::{StackAction, edit_photo_stack_on_disk};
use rusqlite::Connection;
use serde_json::json;

const OLD: &str = "2024-07-01T09:00:00";
const NEW: &str = "2024-07-01T18:00:00";
const OLDER: &str = "2024-07-01T07:15:00";
const LATER: &str = "2024-07-01T19:30:00";

/// Three photos `1.tif`…`3.tif` in the catalog's folder, and the notes of the last import.
struct Library {
    dir: tempfile::TempDir,
    db: Connection,
    base: Base,
    shifted: bool,
    /// Whether the edits of other photos wait for the next import.
    waiting: bool,
}

impl Library {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let catalog = TestCatalog::create(&dir.path().join("test.lrcat"));
        catalog.root(1, &format!("{}/", dir.path().display()), None);
        catalog.folder(1, 1, "");
        for id in 1..=3 {
            std::fs::write(dir.path().join(format!("{id}.tif")), tiff(OLD)).unwrap();
            catalog.image(id, 1, &id.to_string(), "tif");
        }
        let db = catalog.connection;
        db.execute_batch(
            "ALTER TABLE Adobe_images ADD COLUMN captureTime;
            ALTER TABLE Adobe_images ADD COLUMN originalCaptureTime;
            CREATE TABLE AgLibraryFolderStackImage (id_local INTEGER PRIMARY KEY, image, position, stack);",
        )
        .unwrap();
        Self {
            dir,
            db,
            base: Base::default(),
            shifted: false,
            waiting: false,
        }
    }

    fn corrects(&self, id: i64, time: Option<&str>) {
        self.db
            .execute(
                "UPDATE Adobe_images SET captureTime = ?2, originalCaptureTime = ?3 WHERE id_local = ?1",
                rusqlite::params![id, time.unwrap_or(OLD), time.map(|_| OLD)],
            )
            .unwrap();
    }

    fn stacks(&self, images: &[i64]) {
        for (position, image) in images.iter().enumerate() {
            self.db
                .execute(
                    "INSERT INTO AgLibraryFolderStackImage (image, position, stack) VALUES (?1, ?2, 7)",
                    rusqlite::params![image, position as i64 + 1],
                )
                .unwrap();
        }
    }

    /// Whether the import window asks about this photo.
    fn asks(&self, id: usize) -> bool {
        let source = super::super::super::lightroom::read_catalog(&self.db, None).unwrap();
        let ctx = Ctx::new(&source, "src_test".into(), ApplyOptions::default());
        let image = &source.images[id - 1];
        let work = Work {
            image,
            values: ctx.values(image),
            base: self.base.images.get(&image.key),
        };
        let photo = self.photo(&format!("{id}.tif"));
        let ours = sidecar::load_sidecar(&get_primary_sidecar_path(&photo));
        ctx.is_time_conflict(&work, &photo, &ours)
    }

    fn photo(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn paths(&self, names: &[&str]) -> Vec<String> {
        names
            .iter()
            .map(|name| self.photo(name).to_string_lossy().into_owned())
            .collect()
    }

    fn set_here(&self, name: &str, time: Option<&str>) {
        set_photo_capture_override(&self.photo(name).to_string_lossy(), time).unwrap();
    }

    fn time(&self, name: &str) -> Option<String> {
        sidecar::load_sidecar(&get_primary_sidecar_path(&self.photo(name))).capture_time_override
    }

    fn place(&self, name: &str) -> Option<u32> {
        let sidecar = sidecar::load_sidecar(&get_primary_sidecar_path(&self.photo(name)));
        sidecar.stack.map(|stack| stack.position)
    }

    /// One import of all photos, as `import_source` does it, without the library's albums.
    fn import(&mut self, use_app_values: bool) -> ApplyReport {
        let source = super::super::super::lightroom::read_catalog(&self.db, None).unwrap();
        let options = ApplyOptions {
            use_app_values,
            ..ApplyOptions::default()
        };
        let folder_shifts = self
            .shifted
            .then(|| HashMap::from([(self.dir.path().to_string_lossy().replace('\\', "/"), 60)]));
        let ctx = Ctx {
            folder_shifts,
            ..Ctx::new(&source, "src_test".into(), options)
        };
        let mut report = ApplyReport::default();
        let mut done = Vec::new();
        for image in &source.images {
            let base = self.base.images.get(&image.key);
            let work = Work {
                image,
                values: ctx.values(image),
                base,
            };
            let path = locate(image, &root_paths(&source), base).unwrap();
            let result = outcome(sync_photo(&work, &ctx, &HashMap::new(), &path, None));
            tally(result, &mut report, &mut done);
        }
        apply_times(&ctx, &mut done, &mut report);
        report.is_waiting = self.waiting;
        (self.base.stacks, self.base.seen) =
            stack_and_note(&source, &done, &self.base.stacks, &mut report, |item| {
                rapidroom_renumbered::seen(&item.path, None)
            });
        for item in done {
            let row = Row {
                entity: item.record,
                value: item.base,
            };
            self.base.images.insert(item.key, row);
        }
        // As the next start of the app reads them.
        self.base = serde_json::from_value(json!(self.base)).unwrap();
        report
    }
}

/// The smallest TIFF with a `DateTimeOriginal`.
fn tiff(time: &str) -> Vec<u8> {
    let mut tiff = b"II\x2a\0\x08\0\0\0\x01\0\x69\x87\x04\0\x01\0\0\0\x1a\0\0\0\0\0\0\0".to_vec();
    tiff.extend(b"\x01\0\x03\x90\x02\0\x14\0\0\0\x2c\0\0\0\0\0\0\0");
    tiff.extend(time.replace('-', ":").replace('T', " ").bytes());
    tiff.push(0);
    tiff
}

#[test]
fn a_corrected_time_arrives_once() {
    let mut library = Library::new();
    library.corrects(1, Some(NEW));
    let report = library.import(false);
    assert_eq!(library.time("1.tif").as_deref(), Some(NEW));
    assert_eq!(library.time("2.tif"), None);
    assert_eq!((report.updated, report.updates), (1, 1));
    assert_eq!(library.import(false).updates, 0);
}

#[test]
fn the_time_follows_lightroom_until_it_is_set_here() {
    let mut library = Library::new();
    library.corrects(1, Some(NEW));
    library.import(false);
    library.corrects(1, Some(LATER));
    library.import(false);
    assert_eq!(library.time("1.tif").as_deref(), Some(LATER));
    library.corrects(1, None);
    library.import(false);
    assert_eq!(library.time("1.tif"), None);

    library.corrects(1, Some(NEW));
    library.import(false);
    library.set_here("1.tif", Some(LATER));
    library.corrects(1, None);
    library.import(false);
    assert_eq!(library.time("1.tif").as_deref(), Some(LATER));
}

#[test]
fn a_time_set_or_removed_here_stays() {
    let mut library = Library::new();
    library.set_here("1.tif", Some(LATER));
    library.corrects(1, Some(NEW));
    library.corrects(2, Some(NEW));
    library.import(false);
    assert_eq!(library.time("1.tif").as_deref(), Some(LATER));
    library.set_here("2.tif", None);
    library.import(false);
    assert_eq!(library.time("2.tif"), None);
    // Unless the import window is told to take Lightroom's values.
    library.import(true);
    assert_eq!(library.time("1.tif").as_deref(), Some(NEW));
}

#[test]
fn a_folder_with_a_shifted_clock_keeps_it() {
    let mut library = Library::new();
    library.shifted = true;
    library.corrects(1, Some(NEW));
    library.import(false);
    assert_eq!(library.time("1.tif"), None);
}

#[test]
fn a_time_that_is_in_the_file_is_no_correction() {
    let mut library = Library::new();
    std::fs::write(library.photo("1.tif"), tiff(NEW)).unwrap();
    library.corrects(1, Some(NEW));
    assert_eq!(library.import(false).updates, 0);
    assert_eq!(library.time("1.tif"), None);
    // So there is nothing to ask at the next import. A time set here is a question.
    assert!(!library.asks(1));
    library.set_here("2.tif", Some(LATER));
    library.corrects(2, Some(NEW));
    assert!(library.asks(2));
    library.corrects(1, Some(LATER));
    assert!(!library.asks(1), "the old time is in the file");
    library.import(false);
    assert_eq!(library.time("1.tif").as_deref(), Some(LATER));
}

#[test]
fn notes_from_before_take_the_time_at_the_next_import() {
    let mut library = Library::new();
    library.import(false);
    library.corrects(1, Some(NEW));
    library.import(false);
    assert_eq!(library.time("1.tif").as_deref(), Some(NEW));
}

#[test]
fn the_jpeg_of_a_pair_gets_the_time_and_the_stack() {
    let mut library = Library::new();
    std::fs::write(library.photo("1.jpg"), b"jpeg").unwrap();
    library.corrects(1, Some(NEW));
    library.stacks(&[1, 2]);
    library.import(false);
    assert_eq!(library.time("1.jpg").as_deref(), Some(NEW));
    let places = ["1.jpg", "1.tif", "2.tif"].map(|name| library.place(name).is_some());
    assert_eq!(places, [true; 3]);
    assert_eq!(library.place("1.tif"), Some(0));
}

/// Two files of one photo of which only the TIFF is in the catalog.
fn with_other_half(name: &str) -> Library {
    let library = Library::new();
    std::fs::write(library.photo(name), b"picture").unwrap();
    library
}

#[test]
fn the_other_half_of_a_pair_keeps_a_date_of_its_own() {
    let mut library = Library::new();
    let (tiff, away) = (library.photo("1.tif"), library.photo("away.tif"));
    std::fs::rename(&tiff, &away).unwrap();
    std::fs::write(library.photo("1.jpg"), b"jpeg").unwrap();
    library.set_here("1.jpg", Some(LATER));
    std::fs::rename(&away, &tiff).unwrap();
    library.corrects(2, Some(NEW));
    assert!(!library.asks(2));
    library.corrects(1, Some(NEW));
    assert!(library.asks(1), "the two choices differ for the JPEG");
    library.import(false);
    let times = |library: &Library| ["1.tif", "1.jpg"].map(|name| library.time(name));
    assert_eq!(times(&library), [NEW, LATER].map(|time| Some(time.into())));
    // Each goes on with its own.
    library.corrects(1, Some(OLDER));
    library.import(false);
    assert_eq!(
        times(&library),
        [OLDER, LATER].map(|time| Some(time.into()))
    );
    library.import(true);
    assert_eq!(
        times(&library),
        [OLDER, OLDER].map(|time| Some(time.into()))
    );
    library.corrects(1, None);
    library.import(false);
    assert_eq!(times(&library), [None, None]);
}

#[test]
fn a_date_of_the_photo_itself_keeps_the_other_half_from_another_one() {
    let mut library = Library::new();
    library.set_here("1.tif", Some(LATER));
    std::fs::write(library.photo("1.jpg"), b"jpeg").unwrap();
    library.corrects(1, Some(NEW));
    library.import(false);
    assert_eq!(library.time("1.tif").as_deref(), Some(LATER));
    assert_eq!(library.time("1.jpg"), None);
}

#[test]
fn a_half_with_an_entry_of_its_own_in_the_catalog_follows_that() {
    let mut library = Library::new();
    std::fs::rename(library.photo("2.tif"), library.photo("1.dng")).unwrap();
    library
        .db
        .execute_batch(
            "UPDATE AgLibraryFile SET baseName = '1', extension = 'dng' WHERE id_local = 2;",
        )
        .unwrap();
    library.corrects(1, Some(NEW));
    library.corrects(2, Some(LATER));
    library.import(false);
    assert_eq!(library.time("1.tif").as_deref(), Some(NEW));
    assert_eq!(library.time("1.dng").as_deref(), Some(LATER));
}

#[test]
fn a_half_finished_pair_is_finished_by_the_next_import() {
    // Lightroom can have yet another time by then, or its first one again.
    for next in [Some(NEW), Some(LATER), None] {
        let mut library = with_other_half("1.webp");
        let blocked = get_primary_sidecar_path(&library.photo("1.webp"));
        std::fs::create_dir(&blocked).unwrap();
        library.corrects(1, Some(NEW));
        let report = library.import(false);
        assert_eq!((report.updated, report.updates), (1, 1));
        assert_eq!(report.times_saved, 1);
        assert_eq!(report.unsaved_times.len(), 1);
        assert_eq!(
            report.unsaved_times[0].path,
            library.photo("1.webp").to_string_lossy()
        );
        assert!(!report.unsaved_times[0].reason.is_empty());
        assert_eq!(library.time("1.tif").as_deref(), Some(NEW));
        // Still blocked: nothing is counted again.
        let blocked_again = library.import(false);
        assert_eq!((blocked_again.updates, blocked_again.times_saved), (0, 0));
        assert_eq!(blocked_again.unsaved_times.len(), 1);

        std::fs::remove_dir(&blocked).unwrap();
        library.corrects(1, next);
        assert!(!library.asks(1));
        let finished = library.import(false);
        assert_eq!(finished.updates, 1, "{next:?}");
        assert!(finished.unsaved_times.is_empty());
        assert_eq!(library.time("1.tif").as_deref(), next);
        assert_eq!(library.time("1.webp").as_deref(), next);
        assert_eq!(library.import(false).updates, 0);

        // Finished, so the next date set here is the user's own.
        library.set_here("1.tif", Some(NEW));
        library.corrects(1, Some(OLDER));
        library.import(false);
        let stays = if next == Some(NEW) { OLDER } else { NEW };
        assert_eq!(library.time("1.webp").as_deref(), Some(stays));
    }
}

#[test]
fn a_photo_that_cannot_be_saved_counts_as_nothing_and_comes_later() {
    let mut library = with_other_half("1.webp");
    let blocked = get_primary_sidecar_path(&library.photo("1.tif"));
    std::fs::create_dir(&blocked).unwrap();
    library.corrects(1, Some(NEW));
    assert_eq!(library.import(false).updates, 0);
    assert_eq!(library.time("1.webp"), None);
    std::fs::remove_dir(&blocked).unwrap();
    assert_eq!(library.import(false).updates, 1);
    assert_eq!(library.time("1.webp").as_deref(), Some(NEW));
}

#[test]
fn a_stack_arrives_with_its_cover_and_is_then_ours() {
    let mut library = Library::new();
    library.stacks(&[3, 1]);
    library.import(false);
    let places = ["3.tif", "1.tif", "2.tif"].map(|name| library.place(name));
    assert_eq!(places, [Some(0), Some(1), None]);
    let id = |library: &Library| {
        sidecar::load_sidecar(&get_primary_sidecar_path(&library.photo("1.tif"))).stack
    };
    let first = id(&library);
    assert_eq!(library.import(false).updates, 0);
    assert_eq!(id(&library), first);

    edit_photo_stack_on_disk(library.paths(&["1.tif"]), StackAction::Unstack).unwrap();
    library.import(true);
    assert_eq!(library.place("1.tif"), None);
    // Also when the notes of earlier imports are gone.
    library.base = Base::default();
    library.import(false);
    assert_eq!(library.place("1.tif"), None);
}

#[test]
fn a_stack_made_here_is_not_touched() {
    let mut library = Library::new();
    edit_photo_stack_on_disk(library.paths(&["1.tif", "2.tif"]), StackAction::Stack).unwrap();
    library.stacks(&[3, 2]);
    let report = library.import(false);
    let places = ["1.tif", "2.tif", "3.tif"].map(|name| library.place(name));
    assert_eq!(places, [Some(0), Some(1), None]);
    assert!(report.not_transferred.is_empty());
}

#[test]
fn a_stack_over_two_folders_is_counted() {
    let mut library = Library::new();
    std::fs::create_dir(library.photo("sub")).unwrap();
    std::fs::rename(library.photo("2.tif"), library.photo("sub/2.tif")).unwrap();
    library
        .db
        .execute_batch(
            "INSERT INTO AgLibraryFolder (id_local, rootFolder, pathFromRoot) VALUES (2, 1, 'sub/');
            UPDATE AgLibraryFile SET folder = 2 WHERE id_local = 2;",
        )
        .unwrap();
    library.stacks(&[1, 2]);
    let report = library.import(false);
    assert_eq!(report.not_transferred.get("stacks"), Some(&1));
    assert_eq!(library.place("1.tif"), None);
}

#[test]
fn a_photo_that_is_gone_gets_its_time_at_the_next_import() {
    let library = Library::new();
    library.corrects(1, Some(NEW));
    let source = super::super::super::lightroom::read_catalog(&library.db, None).unwrap();
    let ctx = Ctx::new(&source, "src_test".into(), ApplyOptions::default());
    let image = &source.images[0];
    let work = Work {
        image,
        values: ctx.values(image),
        base: None,
    };
    let photo = library.photo("1.tif");
    let mut done = vec![sync_photo(&work, &ctx, &HashMap::new(), &photo, None).unwrap()];
    std::fs::remove_file(&photo).unwrap();
    apply_times(&ctx, &mut done, &mut ApplyReport::default());
    assert_eq!(done[0].base.values.time, None);
}

#[test]
fn a_stack_with_a_video_is_counted_and_a_shared_jpeg_comes_once() {
    let mut library = Library::new();
    std::fs::rename(library.photo("2.tif"), library.photo("2.mp4")).unwrap();
    library
        .db
        .execute_batch("UPDATE AgLibraryFile SET extension = 'mp4' WHERE id_local = 2;")
        .unwrap();
    library.stacks(&[1, 2]);
    let report = library.import(false);
    assert_eq!(report.not_transferred.get("stacks"), Some(&1));
    assert_eq!(library.place("1.tif"), None);

    let mut library = Library::new();
    std::fs::rename(library.photo("2.tif"), library.photo("1.dng")).unwrap();
    std::fs::write(library.photo("1.jpg"), b"jpeg").unwrap();
    library
        .db
        .execute_batch(
            "UPDATE AgLibraryFile SET baseName = '1', extension = 'dng' WHERE id_local = 2;",
        )
        .unwrap();
    library.stacks(&[1, 2, 3]);
    library.import(false);
    let places = ["1.tif", "1.jpg", "1.dng", "3.tif"].map(|name| library.place(name));
    assert_eq!(places, [Some(0), Some(1), Some(2), Some(3)]);
}

/// The next import knows renumbered photos by these notes, above all those with an edit of an older
/// version, which has no stamp.
#[test]
fn the_notes_of_an_import_are_taken_after_its_stacks() {
    let mut library = Library::new();
    for name in ["1.tif", "2.tif"] {
        let old = r#"{"version": 2, "adjustments": {"exposure": 1}, "exif": {"Make": "SONY"}}"#;
        std::fs::write(get_primary_sidecar_path(&library.photo(name)), old).unwrap();
    }
    library.stacks(&[1, 2]);
    library.import(false);
    assert_eq!(library.place("2.tif"), Some(1));
    let note = |seen: &Seen| {
        let mut note = json!(seen);
        note.as_object_mut().unwrap().remove("at");
        note
    };
    assert_eq!(library.base.seen.len(), 3);
    for (key, seen) in &library.base.seen {
        let photo = Path::new(&library.base.images[key].entity);
        let now = rapidroom_renumbered::seen(photo, None).unwrap();
        assert_eq!(note(seen), note(&now), "{}", photo.display());
    }
}

#[test]
fn stacks_wait_together_with_the_edits_of_renumbered_photos() {
    let mut library = Library::new();
    library.stacks(&[1, 2]);
    library.waiting = true;
    library.import(false);
    assert_eq!(library.place("1.tif"), None);
    library.waiting = false;
    library.import(false);
    assert_eq!(library.place("1.tif"), Some(0));
}
