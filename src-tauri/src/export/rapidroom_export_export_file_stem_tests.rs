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
