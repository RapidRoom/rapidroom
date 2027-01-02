use super::*;
use crate::integrations::lightroom::test_catalog::TestCatalog;
use crate::metadata::rapidroom_sidecar::apply_user_rating;
use serde_json::json;

const KEYWORD: &str = "Japan";

/// A Lightroom catalog with `old/A.tif`: three stars, a keyword and a virtual copy.
struct Library {
    dir: tempfile::TempDir,
    catalog: TestCatalog,
}

impl Library {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        for folder in ["old", "new"] {
            std::fs::create_dir(dir.path().join(folder)).unwrap();
        }
        std::fs::write(dir.path().join("old/A.tif"), b"II\x2a\0\x08\0\0\0\0\0\0\0").unwrap();
        let catalog = TestCatalog::create(&dir.path().join("test.lrcat"));
        catalog.root(1, &format!("{}/", dir.path().display()), None);
        catalog.folder(1, 1, "old/");
        catalog.folder(2, 1, "new/");
        catalog.image(1, 1, "A", "tif");
        catalog.virtual_copy(2, 1);
        catalog
            .connection
            .execute_batch(&format!(
                "ALTER TABLE Adobe_images ADD COLUMN rating;
                UPDATE Adobe_images SET rating = 3;
                CREATE TABLE AgLibraryKeyword (id_local, name, parent);
                INSERT INTO AgLibraryKeyword VALUES (7, '{KEYWORD}', NULL);
                CREATE TABLE AgLibraryKeywordImage (id_local, image, tag);
                INSERT INTO AgLibraryKeywordImage VALUES (1, 1, 7);"
            ))
            .unwrap();
        Self { dir, catalog }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    /// What Lightroom does: it moves the photo and leaves the `.rrdata` of other programs.
    fn move_in_lightroom(&self) {
        std::fs::rename(self.path("old/A.tif"), self.path("new/B.tif")).unwrap();
        self.catalog
            .connection
            .execute_batch("UPDATE AgLibraryFile SET folder = 2, baseName = 'B'")
            .unwrap();
    }

    /// One import of both images, and the notes it leaves for the next one.
    fn import(&self, base: &HashMap<String, Row<PhotoBase>>) -> HashMap<String, Row<PhotoBase>> {
        rows(self.sync(base))
    }

    fn sync(&self, base: &HashMap<String, Row<PhotoBase>>) -> Vec<Done> {
        let source = SourceApp::Lightroom.read(&self.path("test.lrcat")).unwrap();
        let options = ApplyOptions {
            keep_synced: true,
            ..ApplyOptions::default()
        };
        let ctx = Ctx {
            linked: !base.is_empty(),
            ..Ctx::new(&source, "src_test".into(), options)
        };
        let paths = HashMap::from([("7".to_string(), vec![KEYWORD.to_string()])]);
        let roots = root_paths(&source);
        let photo = locate(&source.images[0], &roots, base.get("1")).unwrap();
        let sync = |image: &SourceImage| {
            let work = Work {
                image,
                values: ctx.values(image),
                base: base.get(&image.key),
            };
            let tag = image.master_key.as_ref().map(|_| ctx.copy_tag(&image.key));
            sync_photo(&work, &ctx, &paths, &photo, tag.as_deref()).unwrap()
        };
        source.images.iter().map(sync).collect()
    }
}

fn rows(done: Vec<Done>) -> HashMap<String, Row<PhotoBase>> {
    let row = |item: Done| Row {
        entity: item.record,
        value: item.base,
    };
    done.into_iter()
        .map(|item| (item.key.clone(), row(item)))
        .collect()
}

fn load(record: &str) -> ImageMetadata {
    sidecar::load_sidecar(&parse_virtual_path(record).1)
}

#[test]
fn a_photo_moved_in_lightroom_keeps_what_was_done_here() {
    let library = Library::new();
    let first = library.import(&HashMap::new());
    assert_eq!(load(&first["1"].entity).rating, 3);
    let edit = json!({"exposure": 2});
    sidecar::update_sidecar_file(
        &get_primary_sidecar_path(&library.path("old/A.tif")),
        |metadata| {
            metadata.adjustments = edit.clone();
            apply_user_rating(metadata, 5);
        },
    )
    .unwrap();

    std::fs::write(library.path("old/A.tif.rrexif"), r#"{"Make":"SONY"}"#).unwrap();

    library.move_in_lightroom();
    let second = library.import(&first);
    assert!(library.path("new/B.tif.rrexif").exists());
    assert!(!library.path("old/A.tif.rrexif").exists());
    let moved = load(&second["1"].entity);
    assert_eq!(
        second["1"].entity,
        library.path("new/B.tif").to_string_lossy()
    );
    assert_eq!((moved.rating, &moved.adjustments), (5, &edit));
    assert_eq!(moved.meta.keywords, [[KEYWORD]]);
    assert_eq!(load(&second["2"].entity).rating, 3);
    // Lightroom is still to be told about the stars given here, as before the move.
    assert_eq!(second["1"].value, first["1"].value);
    assert!(!library.path("old/A.tif.rrdata").exists());
}

#[test]
fn a_moved_photo_without_its_sidecar_starts_from_lightroom_again() {
    let library = Library::new();
    let first = library.import(&HashMap::new());
    library.move_in_lightroom();
    for file in std::fs::read_dir(library.path("old")).unwrap() {
        std::fs::remove_file(file.unwrap().path()).unwrap();
    }
    // The app has listed the new folder already.
    sidecar::update_sidecar_file(
        &get_primary_sidecar_path(&library.path("new/B.tif")),
        |metadata| metadata.exif = Some(HashMap::from([("Model".into(), "Camera".into())])),
    )
    .unwrap();
    let second = library.import(&first);
    let moved = load(&second["1"].entity);
    assert_eq!(moved.rating, 3);
    assert_eq!(moved.meta.keywords, [[KEYWORD]]);
    assert_eq!(load(&second["2"].entity).rating, 3);
}

#[test]
fn a_folder_renamed_with_its_sidecars_keeps_what_was_taken_away_here() {
    let library = Library::new();
    let first = library.import(&HashMap::new());
    sidecar::update_sidecar_file(
        &get_primary_sidecar_path(&library.path("old/A.tif")),
        |metadata| apply_user_rating(metadata, 0),
    )
    .unwrap();
    std::fs::remove_dir(library.path("new")).unwrap();
    std::fs::rename(library.path("old"), library.path("new")).unwrap();
    library
        .catalog
        .connection
        .execute_batch("UPDATE AgLibraryFile SET folder = 2")
        .unwrap();
    let second = library.import(&first);
    assert_eq!(load(&second["1"].entity).rating, 0);
}

#[test]
fn albums_follow_a_photo_moved_in_lightroom() {
    let library = Library::new();
    let first = library.import(&HashMap::new());
    library.move_in_lightroom();
    let done = library.sync(&first);
    let renames = moved(&first, &done, &[]);
    for item in done {
        let old = &first[&item.key].entity;
        assert_eq!(
            albums::moved_path(old, Some(&renames), None),
            Some(item.record)
        );
    }
    let second = library.import(&first);
    assert!(moved(&second, &library.sync(&second), &[]).is_empty());
}
