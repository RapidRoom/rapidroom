use super::*;

#[test]
fn a_raw_replaced_in_place_is_read_again() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("IMG_0001.ARW");
    std::fs::write(&path, b"first capture").unwrap();
    let path = path.to_string_lossy().to_string();
    remember(
        &path,
        AsShot {
            source_peak: 2.0,
            ..AsShot::reference()
        },
    );
    assert_eq!(as_shot(&path).source_peak, 2.0);
    // Tethering writes the next capture to the same name.
    std::fs::write(&path, b"a different, longer capture").unwrap();
    assert_eq!(as_shot(&path).source_peak, AsShot::reference().source_peak);
}

#[test]
fn the_cache_does_not_grow_without_bound() {
    let mut cache = HashMap::new();
    for index in 0..MAX_CACHED_PATHS + 10 {
        insert_bounded(
            &mut cache,
            format!("/missing/bound-{index}.arw"),
            (None, AsShot::reference()),
        );
    }
    assert!(cache.len() <= MAX_CACHED_PATHS);
    assert!(!cache.is_empty());
}

/// #1370: such a raw shows its embedded preview, and its white balance is only assumed.
#[test]
fn a_raw_whose_data_cannot_be_read_does_not_say_its_light() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("IMG_0001.ARW");
    std::fs::write(&path, b"a camera that nobody knows").unwrap();
    let path = path.to_string_lossy().to_string();
    assert_eq!(
        as_shot_for(&path, &serde_json::Value::Null).light,
        Light::Unreadable
    );
    assert_eq!(as_shot(&path).light, Light::Unreadable);
    assert_eq!(crate::merge::white_balance::of_sources([&path]), None);
    // A file that is away for a moment may well say it.
    std::fs::remove_file(&path).unwrap();
    assert_eq!(as_shot(&path).light, Light::Known);
}
