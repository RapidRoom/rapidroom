use super::save_capture;

#[test]
fn tether_capture_keeps_earlier_capture_with_same_name() {
    let dir = tempfile::tempdir().unwrap();
    let first = save_capture(dir.path(), "capt0000.arw", b"earlier").unwrap();
    let second = save_capture(dir.path(), "capt0000.arw", b"later").unwrap();

    assert_eq!(first, dir.path().join("capt0000.arw"));
    assert_eq!(second, dir.path().join("capt0000 (1).arw"));
    assert_eq!(std::fs::read(first).unwrap(), b"earlier");
    assert_eq!(std::fs::read(second).unwrap(), b"later");
}

#[test]
fn tether_capture_keeps_camera_paths_inside_destination() {
    let dir = tempfile::tempdir().unwrap();
    let destination = dir.path().join("captures");
    std::fs::create_dir(&destination).unwrap();
    let absolute = dir.path().join("absolute.arw");

    for (camera_name, basename) in [
        ("../relative.arw", "relative.arw"),
        (absolute.to_str().unwrap(), "absolute.arw"),
    ] {
        let saved = save_capture(&destination, camera_name, b"capture").unwrap();
        assert_eq!(saved, destination.join(basename));
        assert_eq!(std::fs::read(saved).unwrap(), b"capture");
        assert!(!dir.path().join(basename).exists());
    }
}
