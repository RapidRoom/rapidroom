use super::*;
use crate::integrations::lightroom::test_catalog::TestCatalog;
use crate::library::rapidroom_own_files::take_notices_in;
use std::fs;

struct Library {
    dir: tempfile::TempDir,
    catalog: PathBuf,
    _db: TestCatalog,
}

impl Library {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let catalog = dir.path().join("test.lrcat");
        let db = TestCatalog::create(&catalog);
        db.root(1, &format!("{}/", dir.path().display()), None);
        db.folder(1, 1, "");
        db.image(1, 1, "photo", "tif");
        crate::catalog::TEST_DATA_DIR.set(Some(dir.path().join("data")));
        linked::read_again();
        Self {
            dir,
            catalog,
            _db: db,
        }
    }

    /// Stops before the albums, which need the whole app.
    fn import(&self) -> Result<ApplyReport, String> {
        let options = ApplyOptions::default();
        let report = run_until(
            SourceApp::Lightroom,
            &self.catalog,
            options,
            &|_, _| (),
            &|| true,
        );
        lrbridge::imported();
        report
    }

    fn record(&self) -> (String, PathBuf) {
        let source = SourceApp::Lightroom.read(&self.catalog).unwrap();
        let id = source_id(&self.catalog, source.catalog_id.as_deref());
        let path = base_path(&id).unwrap();
        (id, path)
    }

    fn entry(&self, source_id: &str) -> linked::LinkedCatalog {
        linked::LinkedCatalog {
            app: SourceApp::Lightroom,
            path: self.catalog.to_string_lossy().into_owned(),
            source_id: source_id.into(),
            roots: Vec::new(),
            start_from_edits: false,
            size: 0,
            modified: 0,
            synced_at: None,
            attempt: None,
        }
    }
}

impl Drop for Library {
    fn drop(&mut self) {
        crate::catalog::TEST_DATA_DIR.set(None);
        linked::read_again();
    }
}

// #1433: it was a first import then, without a word.
#[test]
fn an_import_stops_when_the_record_of_the_last_one_is_damaged() {
    let _catalog = crate::catalog::index::rapidroom_tests::catalog_guard();
    let library = Library::new();
    library.import().unwrap();
    let (id, record) = library.record();
    let bytes = fs::read(&record).unwrap();
    let damaged = &bytes[..bytes.len() / 2];
    fs::write(&record, damaged).unwrap();

    assert_eq!(library.import().err().unwrap(), RECORD_LOST);
    let notices = take_notices_in(library.dir.path());
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0].reason, Reason::ImportRecord);
    assert_eq!(
        fs::read(notices[0].copy.as_ref().unwrap()).unwrap(),
        damaged
    );

    // A linked catalog waits for the person, also after a change in Lightroom.
    linked::link(library.entry(&id));
    linked::check();
    assert!(!record.exists() && is_record_lost(&id));
    assert!(linked::list()[0].attempt.unwrap().cancelled);

    library.import().unwrap();
    assert!(record.exists() && !is_record_lost(&id));
}

#[test]
fn a_record_that_cannot_be_read_now_stops_the_import_and_stays() {
    let _catalog = crate::catalog::index::rapidroom_tests::catalog_guard();
    let library = Library::new();
    let (id, record) = library.record();
    fs::create_dir_all(&record).unwrap();
    let import = library.import().err().unwrap();
    let preview = preview(SourceApp::Lightroom, &library.catalog)
        .err()
        .unwrap();
    assert!(import.contains("could not be read") && preview == import);
    assert!(record.is_dir() && !is_record_lost(&id));
    assert!(take_notices_in(library.dir.path()).is_empty());
}

// #1433: the next link replaced all others.
#[test]
fn linked_catalogs_that_cannot_be_read_are_not_replaced() {
    let _catalog = crate::catalog::index::rapidroom_tests::catalog_guard();
    let library = Library::new();
    let list = library.dir.path().join("data/linked-catalogs.json");
    fs::create_dir_all(&list).unwrap();
    linked::link(library.entry(""));
    assert!(list.is_dir() && !linked::is_linked(&library.catalog));

    fs::remove_dir(&list).unwrap();
    let other = linked::LinkedCatalog {
        path: "/other.lrcat".into(),
        ..library.entry("")
    };
    let mut entries = vec![serde_json::to_value(&other).unwrap(); 2];
    entries[1]["app"] = "an app of a newer version".into();
    let damaged = serde_json::to_string(&entries).unwrap();
    fs::write(&list, &damaged).unwrap();
    linked::read_again();
    linked::link(library.entry(""));
    linked::read_again();
    let linked: Vec<String> = linked::list().into_iter().map(|entry| entry.path).collect();
    assert_eq!(linked, [other.path, library.catalog.display().to_string()]);
    let notices = take_notices_in(library.dir.path());
    let copy = notices[0].copy.as_ref().unwrap();
    assert_eq!(fs::read_to_string(copy).unwrap(), damaged);
}
