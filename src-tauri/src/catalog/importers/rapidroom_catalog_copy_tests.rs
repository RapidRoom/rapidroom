use super::*;

fn catalog(dir: &Path) -> PathBuf {
    let path = dir.join("Trips.lrcat");
    fs::write(&path, vec![1; 3000]).unwrap();
    fs::write(dir.join("Trips.lrcat-wal"), vec![2; 500]).unwrap();
    path
}

fn names(folder: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

#[test]
fn the_copy_lies_in_the_folder_of_the_app_and_goes_with_its_last_user() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("cache/catalog-copies");
    let source = catalog(dir.path());

    let copy = copy_to(&folder, &[&source], &["-wal"], |_| None).unwrap();
    let file = copy.file(0, &source);
    assert!(file.starts_with(&folder));
    assert_eq!(fs::read(&file).unwrap(), vec![1; 3000]);
    assert_eq!(
        names(file.parent().unwrap()),
        ["source0.lrcat", "source0.lrcat-wal"]
    );
    drop(copy);
    assert_eq!(names(&folder), [LOCK]);
}

#[test]
fn a_full_drive_is_named_before_anything_is_copied() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("catalog-copies");
    let source = catalog(dir.path());
    let needed = 3500 + TO_SPARE;

    let error = copy_to(&folder, &[&source], &["-wal"], |_| Some(needed - 1)).unwrap_err();
    assert!(
        error.starts_with("No space left for a copy of ")
            && error.contains("needs 0.3 GB free")
            && error.ends_with("only 0.2 GB are free."),
        "{error}"
    );
    assert_eq!(names(&folder), [LOCK]);
    assert!(copy_to(&folder, &[&source], &["-wal"], |_| Some(needed)).is_ok());
}

#[test]
fn a_copy_that_fails_leaves_nothing_behind() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("catalog-copies");
    let missing = dir.path().join("data.db");
    let error = copy_to(&folder, &[&catalog(dir.path()), &missing], &[], free_space).unwrap_err();
    assert!(error.contains("data.db"), "{error}");
    assert_eq!(names(&folder), [LOCK]);
}

#[test]
fn a_start_removes_leftovers_but_no_copy_in_use_and_nothing_foreign() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("catalog-copies");
    let source = catalog(dir.path());
    remove_leftovers_in(&folder);
    assert!(!folder.exists());

    let used = copy_to(&folder, &[&source], &["-wal"], |_| None).unwrap();
    for (copy, file) in [
        ("copy-crashed", "source0.lrcat"),
        ("copy-crashed", "source0.lrcat-shm"),
        ("copy-with-a-note", "source0.lrcat"),
        ("copy-with-a-note", "note.txt"),
        ("my photos", "source0.lrcat"),
    ] {
        fs::create_dir_all(folder.join(copy)).unwrap();
        fs::write(folder.join(copy).join(file), "x").unwrap();
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink(folder.join("my photos"), folder.join("copy-link")).unwrap();

    remove_leftovers_in(&folder);
    assert!(used.file(0, &source).is_file());
    assert!(folder.join("copy-crashed").is_dir());

    drop(used);
    remove_leftovers_in(&folder);
    assert!(!folder.join("copy-crashed").exists());
    assert_eq!(names(&folder.join("copy-with-a-note")), ["note.txt"]);
    assert_eq!(names(&folder.join("my photos")), ["source0.lrcat"]);
}

#[test]
fn the_free_space_of_a_drive_is_read() {
    let dir = tempfile::tempdir().unwrap();
    assert!(free_space(dir.path()).unwrap() > 0);
    assert_eq!(free_space(&dir.path().join("missing")), None);
}
