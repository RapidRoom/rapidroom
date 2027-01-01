use super::*;
use crate::catalog::importers::SourceApp;
use crate::integrations::lightroom::test_catalog::TestCatalog;

/// A Lightroom catalog from Windows with one photo in each of its folders, and
/// copies of the folders below `nas/Photos`.
struct Moved {
    dir: tempfile::TempDir,
    path: PathBuf,
}

const FOLDERS: [&str; 4] = [
    "D:/Photos/2023/",
    "D:/Photos/2024/",
    "D:/Scans/",
    "//SERVER/Archive/",
];

impl Moved {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        for folder in ["2023", "2024"] {
            std::fs::create_dir_all(dir.path().join("nas/Photos").join(folder)).unwrap();
        }
        let path = dir.path().join("test.lrcat");
        let catalog = TestCatalog::create(&path);
        for (id, folder) in (1..).zip(FOLDERS) {
            catalog.root(id, folder, None);
            catalog.folder(id, id, "");
            catalog.image(id, id, &format!("photo{id}"), "ARW");
        }
        Self { dir, path }
    }

    fn at(&self, folder: &str) -> String {
        self.dir.path().join(folder).to_string_lossy().into_owned()
    }

    fn relinked(&self, chosen: &[(&str, &str)]) -> ImportSource {
        let mut source = SourceApp::Lightroom.read(&self.path).unwrap();
        let chosen = chosen
            .iter()
            .map(|(from, to)| (from.to_string(), self.at(to)))
            .collect();
        relocate(&mut source, &chosen);
        source
    }
}

fn found(source: &ImportSource) -> Vec<bool> {
    to_relink(source)
        .iter()
        .map(|folder| folder.found)
        .collect()
}

#[test]
#[cfg(unix)]
fn one_choice_finds_the_neighbouring_folders_of_a_windows_catalog() {
    let moved = Moved::new();
    let before = to_relink(&moved.relinked(&[]));
    assert_eq!(
        before
            .iter()
            .map(|folder| (folder.catalog_path.as_str(), folder.found, folder.photos))
            .collect::<Vec<_>>(),
        FOLDERS.map(|folder| (folder, false, 1))
    );

    let source = moved.relinked(&[("D:/Photos/2024/", "nas/Photos/2024")]);
    assert_eq!(source.roots[0].path, moved.at("nas/Photos/2023"));
    assert_eq!(source.roots[1].path, moved.at("nas/Photos/2024"));
    assert_eq!(found(&source), [true, true, false, false]);
    let relinked = to_relink(&source)
        .iter()
        .map(|f| f.relinked)
        .collect::<Vec<_>>();
    assert_eq!(relinked, [true, true, false, false]);
    assert_eq!(to_relink(&source)[0].catalog_path, FOLDERS[0]);

    // A folder next to `Photos` is found there too once it exists, not before.
    std::fs::create_dir(moved.at("nas/Scans")).unwrap();
    let source = moved.relinked(&[("D:/Photos/2024/", "nas/Photos/2024")]);
    assert_eq!(source.roots[2].path, moved.at("nas/Scans"));
}

#[test]
#[cfg(unix)]
fn a_choice_for_the_drive_and_one_for_the_folder_itself() {
    let moved = Moved::new();
    let source = moved.relinked(&[("D:/", "nas"), ("//SERVER/Archive/", "nas/Photos/2023")]);
    assert_eq!(source.roots[1].path, moved.at("nas/Photos/2024"));
    assert_eq!(source.roots[3].path, moved.at("nas/Photos/2023"));
    assert_eq!(found(&source), [true, true, false, true]);

    // The own choice wins over what follows from another one; a folder that is gone does not.
    let source = moved.relinked(&[
        ("D:/", "nas"),
        ("D:/Photos/2023/", "nas/Photos"),
        ("D:/Photos/2024/", "gone"),
    ]);
    assert_eq!(source.roots[0].path, moved.at("nas/Photos"));
    assert_eq!(source.roots[1].path, moved.at("nas/Photos/2024"));
}

#[test]
fn a_folder_that_is_where_the_catalog_says_stays_there() {
    let dir = tempfile::tempdir().unwrap();
    let here = dir.path().join("a/Photos");
    std::fs::create_dir_all(&here).unwrap();
    std::fs::create_dir_all(dir.path().join("b/Photos")).unwrap();
    std::fs::create_dir_all(dir.path().join("b/Other")).unwrap();
    let path = dir.path().join("test.lrcat");
    TestCatalog::create(&path).root(1, &format!("{}/", here.display()), None);
    let text = |folder: &str| dir.path().join(folder).to_string_lossy().into_owned();

    let mut source = SourceApp::Lightroom.read(&path).unwrap();
    relocate(
        &mut source,
        &HashMap::from([(text("a/Other"), text("b/Other"))]),
    );
    assert_eq!(source.roots[0].path, text("a/Photos"));
    assert!(to_relink(&source).is_empty());

    // Unless it was chosen for this very folder.
    relocate(
        &mut source,
        &HashMap::from([(text("a/Photos"), text("b/Photos"))]),
    );
    assert_eq!(source.roots[0].path, text("b/Photos"));
}

/// Lightroom looks photos up by its own paths, so the photos of a relinked folder are not left
/// to it: they keep getting an `.xmp`.
#[test]
#[cfg(unix)]
fn a_relinked_folder_is_not_linked_with_lightroom() {
    use crate::catalog::importers::apply;
    let _catalog = crate::catalog::index::rapidroom_tests::catalog_guard();
    let moved = Moved::new();
    crate::catalog::TEST_DATA_DIR.set(Some(moved.dir.path().join("data")));
    let here = moved.at("here");
    std::fs::create_dir(&here).unwrap();
    TestCatalog {
        connection: rusqlite::Connection::open(&moved.path).unwrap(),
    }
    .root(9, &format!("{here}/"), None);

    let source = moved.relinked(&[("D:/Photos/2024/", "nas/Photos/2024")]);
    let report = apply::import_source(
        SourceApp::Lightroom,
        &moved.path,
        source,
        apply::ApplyOptions::default(),
        &|_, _| {},
        &|| true,
    )
    .unwrap();
    crate::catalog::lrbridge::imported();
    crate::catalog::TEST_DATA_DIR.set(None);

    assert_eq!(report.folders_not_found, 2);
    assert_eq!(report.folders.len(), 3);
    assert_eq!(report.roots, [here]);
}

#[test]
#[cfg(unix)]
fn a_digikam_folder_on_a_missing_drive_can_be_relinked() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("digikam4.db");
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute_batch(
            "CREATE TABLE AlbumRoots (id, label, identifier, specificPath);
            INSERT INTO AlbumRoots VALUES (1, 'Holidays', 'volumeid:?uuid=0123-rr1095', '/Pictures');
            CREATE TABLE Albums (id, albumRoot, relativePath);
            INSERT INTO Albums VALUES (1, 1, '/');
            CREATE TABLE Images (id, album, name, status);
            INSERT INTO Images VALUES (1, 1, 'photo.tif', 1);",
        )
        .unwrap();
    let mut source = SourceApp::Digikam.read(&path).unwrap();
    let [folder] = to_relink(&source).try_into().unwrap();
    assert_eq!(folder.catalog_path, "Holidays (/Pictures)");
    assert_eq!((folder.found, folder.photos), (false, 1));

    let here = dir.path().to_string_lossy().into_owned();
    relocate(
        &mut source,
        &HashMap::from([(folder.catalog_path, here.clone())]),
    );
    assert_eq!(source.roots[0].path, here);
    assert_eq!(source.roots[0].name, "Holidays");
}

#[test]
#[cfg(unix)]
fn digikam_folders_with_the_same_name_on_two_missing_drives_are_relinked_one_by_one() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("digikam4.db");
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute_batch(
            "CREATE TABLE AlbumRoots (id, label, identifier, specificPath);
            INSERT INTO AlbumRoots VALUES (1, 'Photos', 'volumeid:?uuid=0123-rr1095', '/Pictures');
            INSERT INTO AlbumRoots VALUES (2, 'Photos', 'volumeid:?uuid=4567-rr1095', '/Pictures');
            CREATE TABLE Albums (id, albumRoot, relativePath);
            CREATE TABLE Images (id, album, name, status);",
        )
        .unwrap();
    let mut source = SourceApp::Digikam.read(&path).unwrap();
    let named = |source: &ImportSource| -> Vec<String> {
        let folders = to_relink(source).into_iter();
        folders.map(|folder| folder.catalog_path).collect()
    };
    let before = ["Photos (/Pictures)", "Photos (/Pictures) 2"];
    assert_eq!(named(&source), before);

    let here = dir.path().to_string_lossy().into_owned();
    relocate(
        &mut source,
        &HashMap::from([(before[1].to_string(), here.clone())]),
    );
    assert_eq!(source.roots[1].path, here);
    assert_eq!(source.roots[0].path, before[0]);
    assert_eq!(found(&source), [false, true]);
}
