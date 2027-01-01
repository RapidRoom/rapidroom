use super::{photo_metadata, rapidroom_listing::scan_dir};
use crate::library::rapidroom_file_ops::card_mode_test_support::{CardMode, snapshot};
use crate::metadata::exif_processing::rating_samples::xmp_packet;
use crate::metadata::xmp::load_sidecar_syncing_xmp;
use std::fs;
use std::path::Path;

/// Lists and reads every photo the way the app does with XMP sync on, writes allowed.
fn list_and_read(dir: &Path, photos: &[&str]) {
    let (images, _, _) = scan_dir(&dir.to_string_lossy(), &|| false).unwrap();
    assert_eq!(images.len(), photos.len());
    for name in photos {
        let photo = dir.join(name);
        let sidecar = dir.join(format!("{name}.rrdata"));
        photo_metadata(&photo, &sidecar, true).unwrap();
        load_sidecar_syncing_xmp(&photo, &sidecar).unwrap();
    }
}

#[test]
fn listing_and_reading_a_folder_creates_no_files() {
    let _card = CardMode::off();
    let dir = tempfile::tempdir().unwrap();
    for name in ["a.jpg", "b.jpg", "c.jpg"] {
        fs::write(dir.path().join(name), b"photo").unwrap();
    }
    // One XMP with nothing to import, one sidecar already in step, one photo with neither.
    fs::write(dir.path().join("a.xmp"), xmp_packet("0")).unwrap();
    fs::write(dir.path().join("b.xmp"), xmp_packet("0")).unwrap();
    fs::write(
        dir.path().join("b.jpg.rrdata"),
        r#"{"version":1,"rating":0}"#,
    )
    .unwrap();

    let before = snapshot(dir.path());
    list_and_read(dir.path(), &["a.jpg", "b.jpg", "c.jpg"]);
    assert_eq!(snapshot(dir.path()), before);
}

#[test]
fn importing_an_xmp_rating_writes_the_sidecar_and_leaves_no_lock_file() {
    let _card = CardMode::off();
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("a.jpg"), b"photo").unwrap();
    fs::write(dir.path().join("a.xmp"), xmp_packet("4")).unwrap();

    list_and_read(dir.path(), &["a.jpg"]);

    let mut names: Vec<String> = fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    assert_eq!(names, ["a.jpg", "a.jpg.rrdata", "a.xmp"]);
    assert_eq!(
        crate::metadata::sidecar::load_sidecar(&dir.path().join("a.jpg.rrdata")).rating,
        4
    );
}

#[test]
fn stale_lock_files_are_cleaned_in_the_background_once_per_folder() {
    use super::rapidroom_listing::clean_stale_lock_files_in_background as clean;
    let dir = tempfile::tempdir().unwrap();
    let stale = |name: &str| {
        let path = dir.path().join(name);
        fs::write(&path, b"").unwrap();
        path
    };
    assert!(clean(dir.path(), &[]).is_none());
    let first = stale(".a.jpg.rrdata.rapidroom-lock");
    assert_eq!(
        clean(dir.path(), std::slice::from_ref(&first))
            .unwrap()
            .join()
            .unwrap(),
        1
    );
    assert!(!first.exists());
    // The same folder is not tried again this session.
    let second = stale(".b.jpg.rrdata.rapidroom-lock");
    assert!(clean(dir.path(), std::slice::from_ref(&second)).is_none());
    assert!(second.exists());
}

#[test]
fn the_folder_scan_hands_stale_lock_files_to_the_cleanup() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("a.jpg"), b"photo").unwrap();
    fs::write(dir.path().join(".a.jpg.rrdata.rapidroom-lock"), b"").unwrap();
    fs::write(dir.path().join(".other.txt"), b"").unwrap();
    let (images, _, lock_files) = scan_dir(&dir.path().to_string_lossy(), &|| false).unwrap();
    assert_eq!(images.len(), 1);
    assert_eq!(
        lock_files,
        [dir.path().join(".a.jpg.rrdata.rapidroom-lock")]
    );
}

#[test]
fn opening_a_folder_removes_what_a_crash_left_there() {
    let _card = CardMode::off();
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("a.jpg"), b"photo").unwrap();
    let file = |name: &str| {
        let path = dir.path().join(name);
        (fs::File::create(&path).unwrap(), path)
    };
    let (_, lock) = file(".a.jpg.rrdata.rapidroom-lock");
    let (unfinished, old) = file(".rr-Ab12Cd.tmp");
    let two_days = std::time::Duration::from_secs(2 * 24 * 60 * 60);
    unfinished
        .set_modified(std::time::SystemTime::now() - two_days)
        .unwrap();
    let (_, being_written) = file(".rr-Ab12Ce.tmp");
    super::scan_dir(dir.path(), &super::ListingContext::for_changes()).unwrap();
    for _ in 0..200 {
        if !lock.exists() && !old.exists() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert!(!lock.exists() && !old.exists());
    assert!(being_written.exists());
}
