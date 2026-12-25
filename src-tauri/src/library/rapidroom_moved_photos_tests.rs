use super::now;
use crate::ai::jobs;
use crate::library::folders::rename_folder_on_disk;
use crate::library::rapidroom_file_ops::move_files_on_disk_with_partial;
use crate::metadata::sidecar::update_sidecar_file;
use std::fs;
use std::path::Path;

fn text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

#[test]
fn a_late_result_goes_to_the_photo_where_it_is_now() {
    let dir = tempfile::tempdir().unwrap();
    let (first, other) = (dir.path().join("first"), dir.path().join("other"));
    fs::create_dir_all(&first).unwrap();
    fs::create_dir_all(&other).unwrap();
    let photo = first.join("A.jpg");
    fs::write(&photo, b"photo").unwrap();
    let old = text(&photo);

    let since = now();
    let (_, moved) = move_files_on_disk_with_partial(std::slice::from_ref(&old), &text(&other));
    moved.unwrap();
    rename_folder_on_disk(&text(&other), "third").unwrap();

    let third = dir.path().join("third");
    let copy = since.path_now(&format!("{old}?vc=ab12cd"));
    assert_eq!(copy, format!("{}?vc=ab12cd", text(&third.join("A.jpg"))));
    let rate = |path: &str| {
        let sidecar = crate::library::sidecars::parse_virtual_path(path).1;
        update_sidecar_file(&sidecar, |metadata| metadata.rating = 4)
    };
    assert_eq!(since.write(&old, rate).unwrap().unwrap().rating, 4);
    assert!(third.join("A.jpg.rrdata").exists());
    assert!(!first.join("A.jpg.rrdata").exists());

    fs::remove_file(third.join("A.jpg")).unwrap();
    fs::remove_file(third.join("A.jpg.rrdata")).unwrap();
    assert!(since.write(&old, rate).unwrap().is_none());
    assert_eq!(fs::read_dir(&third).unwrap().count(), 0);
}

#[test]
fn swapped_names_are_followed_and_a_new_photo_under_the_old_name_is_not() {
    let pair = |from: &str, to: &str| (from.into(), to.into());
    let since = now();
    super::note(&[
        pair("/swap/A.jpg", "/swap/B.jpg"),
        pair("/swap/B.jpg", "/swap/A.jpg"),
    ]);
    assert_eq!(since.path_now("/swap/A.jpg"), "/swap/B.jpg");
    assert_eq!(since.path_now("/swap/B.jpg"), "/swap/A.jpg");
    assert_eq!(now().path_now("/swap/A.jpg"), "/swap/A.jpg");
}

#[test]
fn waiting_ai_jobs_go_along_with_their_photo() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("before");
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("A.jpg"), b"photo").unwrap();
    let waiting = jobs::tests_support::wait_in_queue(&text(&folder.join("A.jpg")));
    rename_folder_on_disk(&text(&folder), "after").unwrap();
    assert_eq!(
        waiting.paths_in(dir.path()),
        [text(&dir.path().join("after").join("A.jpg"))]
    );
}

#[test]
fn no_first_sidecar_for_a_photo_that_is_gone() {
    let dir = tempfile::tempdir().unwrap();
    let photo = dir.path().join("A.jpg");
    let sidecar = dir.path().join("A.jpg.rrdata");
    assert!(update_sidecar_file(&sidecar, |_| {}).is_err());
    let update = crate::metadata::sidecar::update_sidecar(&sidecar, &photo, |_| {});
    assert!(update.is_err());
    assert!(!sidecar.exists());
}
