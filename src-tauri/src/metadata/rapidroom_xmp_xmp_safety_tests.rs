use super::*;
use crate::library::file_ops::card_mode_test_support::{CardMode, folders, snapshot};

fn write_metadata(path: &Path) {
    let metadata = ImageMetadata {
        meta: crate::metadata::sidecar::Meta {
            rating: 3,
            ..crate::metadata::sidecar::Meta::from_tags(vec![
                "user:family & <friends>".into(),
                format!("{COLOR_TAG_PREFIX}red"),
            ])
        },
        ..Default::default()
    };
    sync_metadata_to_xmp(path, &path.with_extension("arw.rrdata"), &metadata, true);
}

#[test]
fn external_literal_and_plain_subjects_keep_separate_identities() {
    let _card = CardMode::off();
    let dir = tempfile::tempdir().unwrap();
    let raw = dir.path().join("sample.arw");
    let sidecar = get_primary_sidecar_path(&raw);
    let xmp = raw.with_extension("xmp");
    fs::write(
        &xmp,
        xmp_dom::update(
            xmp_dom::SKELETON,
            0,
            None,
            &["Paris".into(), "user:beach".into(), "beach".into()],
        )
        .unwrap(),
    )
    .unwrap();

    let mut metadata = ImageMetadata {
        meta: crate::metadata::sidecar::Meta {
            ..crate::metadata::sidecar::Meta::from_tags(vec!["Paris".into(), "ai-only".into()])
        },
        ..Default::default()
    };
    assert!(sync_metadata_from_xmp(&raw, &sidecar, &mut metadata));
    assert_eq!(
        metadata.legacy_tags().as_deref().unwrap(),
        ["user:Paris", "ai-only", "user:user:beach", "user:beach"]
    );
    assert!(!sync_metadata_from_xmp(&raw, &sidecar, &mut metadata));
    let mut imported = ImageMetadata::default();
    merge_xmp_metadata_fields(&xmp_dom::read(&xmp).unwrap(), &mut imported);
    assert_eq!(
        imported.legacy_tags().as_deref().unwrap(),
        ["user:Paris", "user:user:beach", "user:beach"]
    );

    sync_metadata_to_xmp(&raw, &sidecar, &metadata, true);
    assert_eq!(
        extract_xmp_tags(&xmp_dom::read(&xmp).unwrap()),
        ["Paris", "user:beach", "beach"]
    );
}

#[test]
fn lightroom_packet_with_a_240_pair_keeps_one_keyword_through_every_path() {
    let _card = CardMode::off();
    let dir = tempfile::tempdir().unwrap();
    let raw = dir.path().join("sample.arw");
    let sidecar = get_primary_sidecar_path(&raw);
    let xmp = raw.with_extension("xmp");
    fs::write(&xmp, xmp_dom::ADOBE_USER_BEACH_PACKET).unwrap();

    let mut metadata = ImageMetadata {
        meta: crate::metadata::sidecar::Meta {
            ..crate::metadata::sidecar::Meta::from_tags(vec!["user:beach".into()])
        },
        ..Default::default()
    };
    assert!(!sync_metadata_from_xmp(&raw, &sidecar, &mut metadata));
    assert_eq!(metadata.legacy_tags().as_deref().unwrap(), ["user:beach"]);
    let mut imported = ImageMetadata {
        meta: crate::metadata::sidecar::Meta {
            ..crate::metadata::sidecar::Meta::from_tags(vec!["user:beach".into()])
        },
        ..Default::default()
    };
    merge_xmp_metadata_fields(xmp_dom::ADOBE_USER_BEACH_PACKET, &mut imported);
    assert_eq!(imported.legacy_tags().as_deref().unwrap(), ["user:beach"]);

    sync_metadata_to_xmp(&raw, &sidecar, &metadata, true);
    assert_eq!(
        extract_xmp_tags(&xmp_dom::read(&xmp).unwrap()),
        ["user:beach"]
    );
}

#[test]
fn backs_up_malformed_bytes_before_repair_without_replacing_old_backup() {
    let _card = CardMode::off();
    let dir = tempfile::tempdir().unwrap();
    let raw = dir.path().join("sample.arw");
    let xmp = raw.with_extension("xmp");
    let broken = b"<rdf:Description xmp:Rating='2'><broken>";
    fs::write(&xmp, broken).unwrap();
    fs::write(dir.path().join("sample.xmp.bak"), "previous").unwrap();
    write_metadata(&raw);
    assert_eq!(
        fs::read(dir.path().join("sample.xmp.bak.1")).unwrap(),
        broken
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("sample.xmp.bak")).unwrap(),
        "previous"
    );
    let content = xmp_dom::read(&xmp).unwrap();
    assert_eq!(extract_xmp_rating(&content), Some(3));
    assert!(extract_xmp_tags(&content).contains(&"family & <friends>".into()));
}

#[test]
fn unsafe_sidecars_are_never_overwritten_or_backed_up() {
    let _card = CardMode::off();
    let dir = tempfile::tempdir().unwrap();
    let raw = dir.path().join("sample.arw");
    let xmp = raw.with_extension("xmp");
    for unsafe_xmp in [
        "<!DOCTYPE",
        "<!DOCTYPE a><a/>",
        &format!("{}{}", "<a>".repeat(65), "</a>".repeat(65)),
    ] {
        fs::write(&xmp, unsafe_xmp).unwrap();
        write_metadata(&raw);
        assert_eq!(fs::read_to_string(&xmp).unwrap(), unsafe_xmp);
        assert!(!dir.path().join("sample.xmp.bak").exists());
    }
    fs::File::create(&xmp)
        .unwrap()
        .set_len(xmp_dom::MAX_BYTES as u64 + 1)
        .unwrap();
    write_metadata(&raw);
    assert_eq!(
        fs::metadata(&xmp).unwrap().len(),
        xmp_dom::MAX_BYTES as u64 + 1
    );
    assert!(!dir.path().join("sample.xmp.bak").exists());
}

#[test]
fn failed_backup_keeps_malformed_original() {
    let _card = CardMode::off();
    let dir = tempfile::tempdir().unwrap();
    let raw = dir.path().join("sample.arw");
    let xmp = raw.with_extension("xmp");
    fs::write(&xmp, "<broken>").unwrap();
    for index in 0..100 {
        fs::write(
            dir.path().join(if index == 0 {
                "sample.xmp.bak".into()
            } else {
                format!("sample.xmp.bak.{index}")
            }),
            "existing backup",
        )
        .unwrap();
    }
    write_metadata(&raw);
    assert_eq!(fs::read_to_string(&xmp).unwrap(), "<broken>");
}

fn rated(rating: u8) -> ImageMetadata {
    ImageMetadata {
        meta: crate::metadata::sidecar::Meta {
            rating,
            ..Default::default()
        },
        ..Default::default()
    }
}

#[test]
fn xmp_write_back_refuses_the_card() {
    let f = folders();
    {
        let _mode = CardMode::on(&f.card);
        let before = snapshot(&f.card);
        sync_metadata_to_xmp(
            &f.dcim.join("IMG_0001.jpg"),
            &f.dcim.join("IMG_0001.jpg.rrdata"),
            &rated(5),
            true,
        );
        assert_eq!(snapshot(&f.card), before);
    }
    let _mode = CardMode::off();
    sync_metadata_to_xmp(
        &f.library.join("IMG_0001.jpg"),
        &f.library.join("IMG_0001.jpg.rrdata"),
        &f.rate_library_photo(5),
        true,
    );
    let xmp = fs::read_to_string(f.library.join("IMG_0001.xmp")).unwrap();
    assert!(xmp.contains("xmp:Rating=\"5\""));
}

#[test]
fn creating_a_missing_xmp_refuses_the_card() {
    let f = folders();
    fs::remove_file(f.dcim.join("IMG_0001.xmp")).unwrap();
    fs::remove_file(f.library.join("IMG_0001.xmp")).unwrap();
    {
        let _mode = CardMode::on(&f.card);
        let before = snapshot(&f.card);
        sync_metadata_to_xmp(
            &f.dcim.join("IMG_0001.jpg"),
            &f.dcim.join("IMG_0001.jpg.rrdata"),
            &rated(4),
            true,
        );
        assert_eq!(snapshot(&f.card), before);
    }
    let _mode = CardMode::off();
    sync_metadata_to_xmp(
        &f.library.join("IMG_0001.jpg"),
        &f.library.join("IMG_0001.jpg.rrdata"),
        &f.rate_library_photo(4),
        true,
    );
    assert_eq!(
        extract_xmp_rating(&fs::read_to_string(f.library.join("IMG_0001.xmp")).unwrap()),
        Some(4)
    );
}
