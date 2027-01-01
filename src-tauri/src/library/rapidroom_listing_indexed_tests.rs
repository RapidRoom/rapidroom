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
