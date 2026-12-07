
use super::*;
use crate::library::file_ops::card_mode_test_support::{CardMode, folders, snapshot};

#[test]
fn legacy_rrexif_is_kept_on_the_card() {
    let f = folders();
    let exif = r#"{"Make":"Canon"}"#;
    for folder in [&f.dcim, &f.library] {
        fs::remove_file(folder.join("IMG_0001.jpg.rrdata")).unwrap();
        fs::write(folder.join("IMG_0001.jpg.rrexif"), exif).unwrap();
    }
    {
        let _mode = CardMode::on(&f.card);
        let before = snapshot(&f.card);
        let map = read_rrexif_sidecar(&f.dcim.join("IMG_0001.jpg")).unwrap();
        assert_eq!(map["Make"], "Canon");
        assert_eq!(snapshot(&f.card), before);
    }
    let _mode = CardMode::off();
    read_rrexif_sidecar(&f.library.join("IMG_0001.jpg")).unwrap();
    assert!(!f.library.join("IMG_0001.jpg.rrexif").exists());
}

#[test]
fn stale_exif_snapshot_is_not_rewritten_on_the_card() {
    let f = folders();
    let image = f.dcim.join("IMG_0001.jpg");
    fs::write(
        f.dcim.join("IMG_0001.jpg.rrdata"),
        r#"{"version":1,"rating":0,"adjustments":{},"exif":{"Make":"Canon"}}"#,
    )
    .unwrap();
    fs::File::options()
        .write(true)
        .open(&image)
        .unwrap()
        .set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(5))
        .unwrap();
    let _mode = CardMode::on(&f.card);
    let before = snapshot(&f.card);
    assert_eq!(read_rrexif_sidecar(&image).unwrap()["Make"], "Canon");
    assert_eq!(snapshot(&f.card), before);
}
