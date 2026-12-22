use super::rapidroom_listing::{listing_rows, scan_dir, scan_recursive};
use std::fs;
use std::path::Path;

const UUID: &str = "0f8fad5b-d9cb-469f-a165-70867728950e";

/// (virtual path relative to `root`, sidecar exists) per listed row, through
/// both folder-listing entry points.
fn listed(root: &Path) -> [Vec<(String, bool)>; 2] {
    let rel = |path: String| path.replace(&format!("{}/", root.display()), "");
    let no_video = || false;
    let root_str = root.to_string_lossy();

    let (images, mut sidecars, _) = scan_dir(&root_str, &no_video).unwrap();
    let mut flat = Vec::new();
    for (entry, name) in images {
        let rows = sidecars.remove(&entry.path());
        flat.extend(listing_rows(&entry.path(), &name, rows));
    }

    let (images, mut sidecars) = scan_recursive(&root_str, &no_video).unwrap();
    let mut recursive = Vec::new();
    for entry in images {
        let name = entry.file_name().to_string_lossy().into_owned();
        let rows = sidecars.remove(entry.path());
        recursive.extend(listing_rows(entry.path(), &name, rows));
    }

    [flat, recursive].map(|rows| {
        let mut rows: Vec<_> = rows
            .into_iter()
            .map(|row| (rel(row.virtual_path), row.sidecar_exists))
            .collect();
        rows.sort();
        rows
    })
}

#[test]
fn recursive_listing_skips_hidden_directory_trees() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join(".Trash-1000/files")).unwrap();
    fs::create_dir(dir.path().join("sub")).unwrap();
    fs::write(dir.path().join("a.jpg"), "a").unwrap();
    fs::write(dir.path().join(".Trash-1000/files/b.jpg"), "b").unwrap();
    fs::write(dir.path().join("sub/c.jpg"), "c").unwrap();

    let (images, _) = scan_recursive(&dir.path().to_string_lossy(), &|| false).unwrap();
    let mut names: Vec<_> = images
        .iter()
        .map(|entry| {
            entry
                .path()
                .strip_prefix(dir.path())
                .unwrap()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    names.sort();
    assert_eq!(names, ["a.jpg", "sub/c.jpg"]);
}

#[test]
fn imported_lightroom_copy_does_not_hide_the_original() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("a.ARW"), "raw").unwrap();
    fs::write(dir.path().join(format!("a.ARW.{UUID}.rrdata")), "{}").unwrap();

    for rows in listed(dir.path()) {
        assert_eq!(
            rows,
            vec![
                ("a.ARW".to_string(), false),
                (format!("a.ARW?vc={UUID}"), true)
            ]
        );
    }
}

#[test]
fn copy_beside_an_edited_original_lists_each_row_once() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("a.ARW"), "raw").unwrap();
    fs::write(dir.path().join("a.ARW.rrdata"), "{}").unwrap();
    fs::write(dir.path().join(format!("a.ARW.{UUID}.rrdata")), "{}").unwrap();
    fs::write(dir.path().join("a.ARW.abc123.rrdata"), "{}").unwrap();

    for rows in listed(dir.path()) {
        assert_eq!(
            rows,
            vec![
                ("a.ARW".to_string(), true),
                (format!("a.ARW?vc={UUID}"), true),
                ("a.ARW?vc=abc123".to_string(), true),
            ]
        );
    }
}
