use super::*;
use crate::metadata::sidecar::{get_primary_sidecar_path, load_sidecar, update_sidecar_file};
use serde_json::json;
use std::collections::HashMap;
use std::path::PathBuf;

fn photo(dir: &Path, bytes: usize) -> PathBuf {
    let photo = dir.join("photo.jpg");
    std::fs::write(&photo, vec![1; bytes]).unwrap();
    photo
}

fn save(photo: &Path, exposure: i64) -> ImageMetadata {
    let sidecar = get_primary_sidecar_path(photo);
    let change = |metadata: &mut ImageMetadata| {
        metadata.adjustments = json!({ "exposure": exposure });
    };
    update_sidecar_file(&sidecar, change).unwrap();
    load_sidecar(&sidecar)
}

#[test]
fn a_saved_edit_keeps_the_stamp_of_its_photo() {
    let dir = tempfile::tempdir().unwrap();
    let first = photo(dir.path(), 3);
    let first_stamp = stamp_of(&first).unwrap();
    let saved = save(&first, 1);
    assert_eq!(owner(&saved, None), Owner::Photo(first_stamp));

    // Another photo has the name now. Its first save keeps what was there before.
    photo(dir.path(), 4);
    let mut other = saved.clone();
    note(&first, &mut other);
    assert_eq!(other.adjustments, saved.adjustments);
    assert_eq!(owner(&other, None), Owner::Photo(first_stamp));
    let mixed = save(&first, 2);
    assert_eq!(owner(&mixed, None), Owner::Mixed);

    // An import took it for the photo it lies beside.
    let at = kept(&mixed)[0].at;
    let other_stamp = stamp_of(&first).unwrap();
    assert_eq!(owner(&mixed, Some(at)), Owner::Photo(other_stamp));
    assert_eq!(owner(&mixed, Some(at - 1)), Owner::Mixed);
}

#[test]
fn the_kept_stamp_goes_when_the_photo_is_back() {
    let dir = tempfile::tempdir().unwrap();
    let path = photo(dir.path(), 3);
    let time = std::fs::metadata(&path).unwrap().modified().unwrap();
    let mut metadata = save(&path, 1);
    metadata.exif = Some(HashMap::from([("Make".into(), "SONY".into())]));
    photo(dir.path(), 4);
    note(&path, &mut metadata);
    assert!(metadata.extra.contains_key(KEY));
    photo(dir.path(), 3);
    let file = std::fs::File::options().write(true).open(&path).unwrap();
    file.set_modified(time).unwrap();
    note(&path, &mut metadata);
    assert!(!metadata.extra.contains_key(KEY));
    // The camera data in it can be that of the other photo.
    assert_eq!(metadata.exif_stamp, Some(READ_AGAIN));
}

/// The photo changes again after an import has settled the first change.
#[test]
fn every_change_of_the_photo_is_kept() {
    let dir = tempfile::tempdir().unwrap();
    let path = photo(dir.path(), 3);
    save(&path, 1);
    photo(dir.path(), 4);
    let second = stamp_of(&path).unwrap();
    let settled = kept(&save(&path, 2))[0].at;
    std::thread::sleep(std::time::Duration::from_millis(3));
    photo(dir.path(), 5);
    let mut third = load_sidecar(&get_primary_sidecar_path(&path));
    note(&path, &mut third);
    assert_eq!(owner(&third, Some(settled)), Owner::Photo(second));
    third.adjustments = json!({ "exposure": 3 });
    assert_eq!(owner(&third, Some(settled)), Owner::Mixed);

    for bytes in 6..30 {
        photo(dir.path(), bytes);
        note(&path, &mut third);
    }
    assert_eq!(kept(&third).len(), MOST);
    assert_eq!(owner(&third, None), Owner::Mixed);
}

#[test]
fn a_picture_made_from_a_photo_is_no_edit_of_it() {
    let document = json!({
        "exif": { "Make": "SONY" }, "exif_stamp": [1, 2], "rating": 3,
        "edit_of": [{ "photo": [3, 4], "edit": "", "at": 5 }],
    });
    let mut fields = document.as_object().unwrap().clone();
    assert!(forget(&mut fields));
    assert_eq!(
        json!(fields),
        json!({ "exif": { "Make": "SONY" }, "exif_stamp": [1, 2], "rating": 3 })
    );
    fields.remove("exif");
    assert!(forget(&mut fields));
    assert_eq!(json!(fields), json!({ "rating": 3 }));
    assert!(!forget(&mut fields));
}

/// An export gives the copies of a photo their numbers, maybe long after another photo got its name.
#[test]
fn the_number_of_a_virtual_copy_is_no_change_of_its_edit() {
    let dir = tempfile::tempdir().unwrap();
    let first = photo(dir.path(), 3);
    let copy = format!("{}?vc=abc123", first.to_string_lossy());
    let sidecar = crate::library::sidecars::parse_virtual_path(&copy).1;
    let save = |rating: u8| {
        update_sidecar_file(&sidecar, |metadata| metadata.rating = rating).unwrap();
    };
    save(1);
    let first_stamp = stamp_of(&first).unwrap();
    photo(dir.path(), 4);
    // Only the word about the photo, as when a file listing stores camera data.
    save(1);
    let numbers = crate::library::rapidroom_copy_numbers::copy_numbers(&[copy]);
    assert_eq!(numbers.into_values().collect::<Vec<_>>(), [1]);
    let saved = load_sidecar(&sidecar);
    assert!(saved.extra.contains_key(COPY_NUMBER_KEY));
    assert_eq!(owner(&saved, None), Owner::Photo(first_stamp));
}
