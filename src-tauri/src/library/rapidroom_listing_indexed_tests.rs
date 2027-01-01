//! Reading the stored values of some photos of a folder.
use super::outside_tests::Folder;
use super::*;

#[test]
fn some_photos_of_a_folder_are_looked_up_by_their_names() {
    let folder = Folder::new();
    let name = "the \"Ü\" one.jpg";
    for name in ["first.jpg", name, "last.jpg"] {
        folder.write(name, b"jpeg");
    }
    folder.refresh();

    let paths = [name, "not there.jpg"].map(|n| folder.file(n).to_string_lossy().into_owned());
    let found = indexed_photos(&paths, "f.kind", "", |row| row.get::<_, String>(2));
    assert_eq!(found, [Some("photo".to_string()), None]);

    // A name is no pattern, belongs to its folder, and there can be more than SQLite takes as values.
    for name in ["100%_a.jpg", "100%xa.jpg"] {
        folder.write(name, b"jpeg");
    }
    std::fs::create_dir(folder.file("sub")).unwrap();
    folder.write("sub/only here.jpg", b"jpeg");
    folder.refresh();
    let mut paths: Vec<String> = (0..40_000).map(|n| format!("no {n}.jpg")).collect();
    paths.extend(["only here.jpg", "100%_a.jpg"].map(String::from));
    let paths: Vec<String> = paths
        .iter()
        .map(|name| folder.file(name).to_string_lossy().into_owned())
        .collect();
    let found = indexed_photos(&paths, "f.name", "", |row| row.get::<_, String>(2));
    let found: Vec<_> = found
        .into_iter()
        .enumerate()
        .filter_map(|(at, name)| Some((at, name?)))
        .collect();
    assert_eq!(found, [(40_001, "100%_a.jpg".to_string())]);

    // Not by reading every row of the folder, each with its camera data.
    let steps: Vec<String> = index::get()
        .unwrap()
        .read(|conn| {
            conn.prepare(&format!(
                "EXPLAIN QUERY PLAN {}",
                indexed_photos_query("f.exif", CURRENT_PHOTOS)
            ))?
            .query_map(rusqlite::params!["", "", "[]"], |row| row.get(3))?
            .collect()
        })
        .unwrap();
    assert!(
        steps
            .iter()
            .any(|step| step.starts_with("SEARCH f ") && step.contains("name=?")),
        "{steps:?}"
    );
}
