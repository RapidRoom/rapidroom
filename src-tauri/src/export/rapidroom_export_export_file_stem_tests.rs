use super::*;
use std::path::Path;

fn stem(template: &str) -> String {
    export_file_stem(
        Some(template),
        Path::new("/photos/IMG_0001.jpg"),
        Path::new("/photos/IMG_0001.jpg.rrdata"),
        1,
        1,
        None,
    )
}

#[test]
fn blank_template_falls_back_to_the_original_name() {
    assert_eq!(stem(""), "IMG_0001");
    assert_eq!(stem("   "), "IMG_0001");
    assert_eq!(stem("..."), "IMG_0001");
}

#[test]
fn separators_and_parent_references_cannot_leave_the_folder() {
    assert_eq!(stem("../{original_filename}"), "_IMG_0001");
    assert_eq!(stem("a/b"), "a_b");
    assert_eq!(stem("..\\..\\x"), "_.._x");
    for template in ["../x", "a/b", "/abs/x", "C:\\x", "{original_filename}/"] {
        let name = format!("{}.jpg", stem(template));
        assert!(!name.starts_with('.'));
        assert_eq!(Path::new(&name).components().count(), 1, "{template}");
    }
}

#[test]
fn explicit_export_paths_resolve_format_before_rendering() {
    let resolve = |path, format| resolve_export_output(PathBuf::from(path), format, true);
    assert_eq!(
        resolve("/exports/holiday", "jpeg"),
        (PathBuf::from("/exports/holiday.jpeg"), "jpeg".into())
    );
    assert_eq!(
        resolve("/exports/2026.12.01 beach", "jpeg"),
        (
            PathBuf::from("/exports/2026.12.01 beach.jpeg"),
            "jpeg".into()
        )
    );
    assert_eq!(
        resolve("/exports/recipe.cube", "jpeg"),
        (PathBuf::from("/exports/recipe.cube"), "cube".into())
    );
    assert_eq!(
        resolve("/exports/photo.PNG", "jpeg"),
        (PathBuf::from("/exports/photo.PNG"), "png".into())
    );
}

#[test]
fn ordinary_templates_are_unchanged() {
    assert_eq!(stem("{original_filename}_edited"), "IMG_0001_edited");
    assert_eq!(stem("trip IMG-1 (final)"), "trip IMG-1 (final)");
    assert_eq!(
        export_file_stem(
            Some("a<b>"),
            Path::new("/p/IMG_2.jpg"),
            Path::new("/p/IMG_2.jpg.rrdata"),
            1,
            1,
            Some(2)
        ),
        "a_b__VC02"
    );
}

#[test]
fn templates_cannot_produce_windows_device_names() {
    assert_eq!(stem("CON"), "_CON");
    assert_eq!(stem("nul.edited"), "_nul.edited");
    assert_eq!(stem("com1"), "_com1");
    assert_eq!(stem("LPT9. "), "_LPT9");
    assert_eq!(stem("{original_filename}."), "IMG_0001");
    assert_eq!(
        export_file_stem(
            Some("AUX"),
            Path::new("/p/IMG_2.jpg"),
            Path::new("/p/IMG_2.jpg.rrdata"),
            1,
            1,
            Some(2)
        ),
        "_AUX_VC02"
    );
}

#[test]
fn long_templates_fit_in_a_file_name() {
    let name = format!("{}.jpg", stem(&"写".repeat(200)));
    assert!(name.len() <= 255, "{}", name.len());
}

#[test]
fn preserved_folders_are_made_portable() {
    let rel = relative_export_dir_for_preserved_folders(
        Path::new("/photos/Trip./CON/IMG_1.jpg"),
        &["/photos".to_string()],
    );
    assert_eq!(rel, Some(PathBuf::from("Trip/_CON")));
}

// #1351: the number belongs to the copy, not to its place in the selection.
#[test]
fn a_virtual_copy_has_the_same_name_in_every_export() {
    use crate::library::sidecars::create_virtual_copy_on_disk;
    let _mode = crate::library::file_ops::card_mode_test_support::CardMode::off();
    let dir = tempfile::tempdir().unwrap();
    let photo = dir.path().join("IMG_1.jpg");
    std::fs::write(&photo, b"photo").unwrap();
    let photo = photo.to_str().unwrap().to_string();
    let first = create_virtual_copy_on_disk(&photo).unwrap();
    let second = create_virtual_copy_on_disk(&photo).unwrap();

    let names = |paths: &[&String]| -> Vec<String> {
        let paths: Vec<String> = paths.iter().map(|path| path.to_string()).collect();
        let total = paths.len();
        export_items(paths.clone(), &copy_numbers(&paths))
            .into_iter()
            .map(|(index, path, number)| {
                let (source, sidecar) = parse_virtual_path(&path);
                export_file_stem(None, &source, &sidecar, index + 1, total, number)
            })
            .collect()
    };
    assert_eq!(
        names(&[&first, &photo]),
        ["IMG_1_edited_VC01", "IMG_1_edited"]
    );
    assert_eq!(
        names(&[&second, &photo]),
        ["IMG_1_edited_VC02", "IMG_1_edited"]
    );
    assert_eq!(
        names(&[&second, &first]),
        ["IMG_1_edited_VC02", "IMG_1_edited_VC01"]
    );

    let suggested = |path: &String| {
        tauri::async_runtime::block_on(resolve_export_file_stem(path.clone(), None))
    };
    assert_eq!(suggested(&second), "IMG_1_edited_VC02");
    assert_eq!(suggested(&first), "IMG_1_edited_VC01");
    assert_eq!(suggested(&photo), "IMG_1_edited");
}
