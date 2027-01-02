use super::photo_metadata;
use crate::library::sidecars::store_user_rating;
use crate::metadata::exif_processing::rating_samples::{sony_arw, xmp_packet};
use std::fs;
use std::path::PathBuf;

struct Shot {
    _dir: tempfile::TempDir,
    raw: PathBuf,
    sidecar: PathBuf,
    xmp: PathBuf,
}

fn camera_rated(stars: &str) -> Shot {
    let dir = tempfile::tempdir().unwrap();
    let raw = dir.path().join("DSC00001.ARW");
    fs::write(&raw, sony_arw(true, Some(stars), None)).unwrap();
    Shot {
        sidecar: dir.path().join("DSC00001.ARW.rrdata"),
        xmp: dir.path().join("DSC00001.xmp"),
        raw,
        _dir: dir,
    }
}

fn shown_rating(shot: &Shot, xmp_sync: bool) -> u8 {
    photo_metadata(&shot.raw, &shot.sidecar, xmp_sync).map_or(0, |metadata| metadata.rating)
}

fn catalog_rating(shot: &Shot) -> u8 {
    let dir = shot.raw.parent().unwrap();
    let entries = super::read_entries(dir, false).unwrap();
    let files = super::build_file_rows(
        dir,
        &entries,
        None,
        false,
        &super::XmpView::default(),
        super::Fill::All,
    );
    files[0].images[0].facts.rating
}

#[test]
fn embedded_rating_without_sidecar() {
    let shot = camera_rated("4");
    assert_eq!(shown_rating(&shot, false), 4);
    assert_eq!(shown_rating(&shot, true), 4);
    assert_eq!(catalog_rating(&shot), 4);
    assert!(
        !shot.sidecar.exists(),
        "reading a camera rating must not create a sidecar"
    );
}

#[test]
fn sidecar_rating_overrides_embedded() {
    let shot = camera_rated("4");
    fs::write(
        &shot.sidecar,
        r#"{"version":1,"rating":2,"adjustments":{}}"#,
    )
    .unwrap();
    assert_eq!(shown_rating(&shot, false), 2);

    let shot = camera_rated("4");
    fs::write(&shot.xmp, xmp_packet("5")).unwrap();
    assert_eq!(shown_rating(&shot, true), 5);
    // Folder metadata reads must not turn a fresh photo into a saved
    // manual recipe before the editor/default policy sees it.
    assert!(
        crate::metadata::sidecar::load_sidecar(&shot.sidecar)
            .adjustments
            .is_null()
    );

    let shot = camera_rated("4");
    store_user_rating(&shot.sidecar, 1);
    fs::write(&shot.xmp, xmp_packet("5")).unwrap();
    assert_eq!(shown_rating(&shot, true), 1);
}

#[test]
fn skeleton_xmp_sidecar_does_not_hide_embedded_rating() {
    let shot = camera_rated("4");
    fs::write(&shot.xmp, xmp_packet("0")).unwrap();
    assert_eq!(shown_rating(&shot, true), 4);
}

#[test]
fn user_cleared_rating_stays_cleared() {
    let shot = camera_rated("4");
    assert_eq!(shown_rating(&shot, false), 4);
    store_user_rating(&shot.sidecar, 0);
    assert_eq!(catalog_rating(&shot), 0);
    assert_eq!(shown_rating(&shot, false), 0);

    fs::write(&shot.xmp, xmp_packet("5")).unwrap();
    assert_eq!(shown_rating(&shot, true), 0);

    // Other sidecar writes (edits, tags) keep the flag.
    let mut metadata = crate::metadata::sidecar::load_sidecar(&shot.sidecar);
    metadata.set_legacy_tags(vec!["portrait".into()]);
    fs::write(&shot.sidecar, serde_json::to_string(&metadata).unwrap()).unwrap();
    assert_eq!(shown_rating(&shot, true), 0);
}

#[test]
fn unflagged_zero_rating_falls_back_to_embedded() {
    // Sidecars written by edits (or before this flag existed) say nothing about the rating.
    let shot = camera_rated("3");
    fs::write(
        &shot.sidecar,
        r#"{"version":1,"rating":0,"adjustments":{"exposure":0.5}}"#,
    )
    .unwrap();
    assert_eq!(shown_rating(&shot, false), 3);
    assert_eq!(catalog_rating(&shot), 3);
    assert!(
        !fs::read_to_string(&shot.sidecar)
            .unwrap()
            .contains("rating_is_explicit")
    );
}

#[test]
fn malformed_files_show_no_rating() {
    let shot = camera_rated("4");
    fs::write(&shot.raw, b"II*\0\xff\xff\xff\xff garbage").unwrap();
    assert_eq!(shown_rating(&shot, true), 0);

    fs::write(&shot.sidecar, "{ not json").unwrap();
    fs::write(&shot.xmp, "<xmp:Rating>banana</xmp:Rating>").unwrap();
    assert!(photo_metadata(&shot.raw, &shot.sidecar, true).is_err());
    assert_eq!(shown_rating(&shot, true), 0);

    fs::remove_file(&shot.raw).unwrap();
    assert_eq!(shown_rating(&shot, false), 0);
}
