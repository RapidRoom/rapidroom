use super::*;
use crate::library::file_ops::CARD_READ_ONLY_ERROR;
use crate::library::file_ops::card_mode_test_support::{CardMode, folders, path_str, snapshot};
use crate::metadata::xmp;

fn tags_in(sidecar: &Path) -> Vec<String> {
    crate::metadata::sidecar::load_sidecar(sidecar)
        .legacy_tags()
        .unwrap_or_default()
}

#[test]
fn clearing_ai_tags_preserves_keywords_from_an_unopened_xmp() {
    let _card = CardMode::off();
    let dir = tempfile::tempdir().unwrap();
    let photo = dir.path().join("photo.jpg");
    fs::write(&photo, b"photo").unwrap();
    let sidecar = photo.with_extension("jpg.rrdata");
    fs::write(
        &sidecar,
        serde_json::to_vec(&ImageMetadata {
            meta: crate::metadata::sidecar::Meta {
                ..crate::metadata::sidecar::Meta::from_tags(vec![
                    "Paris".into(),
                    "ai-only".into(),
                    "user:beach".into(),
                ])
            },
            ..Default::default()
        })
        .unwrap(),
    )
    .unwrap();
    let xmp = photo.with_extension("xmp");
    fs::write(
            &xmp,
            r#"<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#" xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:xmp="http://ns.adobe.com/xap/1.0/"><rdf:Description rdf:about="" xmp:Rating="4" xmp:Label="Blue"><dc:subject><rdf:Bag><rdf:li>Paris</rdf:li><rdf:li>client-x</rdf:li></rdf:Bag></dc:subject></rdf:Description></rdf:RDF>"#,
        )
        .unwrap();

    assert_eq!(
        clear_ai_tags_in_tree(&path_str(dir.path()), Some(false)).unwrap(),
        1
    );
    assert_eq!(
        tags_in(&sidecar),
        ["color:blue", "user:Paris", "user:beach", "user:client-x"]
    );
    let written = fs::read_to_string(&xmp).unwrap();
    assert_eq!(
        xmp::extract_xmp_tags(&written),
        ["Paris", "client-x", "beach"]
    );
    assert_eq!(xmp::extract_xmp_rating(&written), Some(4));
    assert_eq!(xmp::extract_xmp_label(&written).as_deref(), Some("Blue"));
    assert_eq!(
        clear_ai_tags_in_tree(&path_str(dir.path()), Some(false)).unwrap(),
        0
    );
}

#[test]
fn new_literal_prefix_round_trips_and_removes_without_touching_culling() {
    let _card = CardMode::off();
    let dir = tempfile::tempdir().unwrap();
    let photo = dir.path().join("photo.jpg");
    fs::write(&photo, b"photo").unwrap();
    let rrdata = photo.with_extension("jpg.rrdata");
    let xmp_path = photo.with_extension("xmp");
    let packet = crate::metadata::xmp_dom::update(
        crate::metadata::xmp_dom::SKELETON,
        4,
        Some("Blue"),
        &["Paris".into(), "beach".into()],
    )
    .unwrap();
    fs::write(&xmp_path, packet).unwrap();

    modify_tags_for_path(&path_str(&photo), Some(false), None, |tags| {
        tags.push("user:user:beach".into())
    })
    .unwrap();
    let packet = fs::read_to_string(&xmp_path).unwrap();
    assert_eq!(xmp::extract_xmp_rating(&packet), Some(4));
    assert_eq!(xmp::extract_xmp_label(&packet).as_deref(), Some("Blue"));
    assert_eq!(
        xmp::extract_xmp_tags(&packet),
        ["Paris", "beach", "user:beach"]
    );

    let loaded = xmp::load_sidecar_syncing_xmp(&photo, &rrdata).unwrap();
    assert!(
        loaded
            .legacy_tags()
            .as_ref()
            .unwrap()
            .contains(&"user:user:beach".into())
    );
    modify_tags_for_path(
        &path_str(&photo),
        Some(false),
        Some("user:user:beach"),
        |tags| {
            tags.retain(|tag| tag != "user:user:beach");
        },
    )
    .unwrap();
    let after = xmp::load_sidecar_syncing_xmp(&photo, &rrdata).unwrap();
    assert_eq!(
        after.legacy_tags().unwrap(),
        ["color:blue", "user:Paris", "user:beach"]
    );
    assert_eq!(
        xmp::extract_xmp_tags(&fs::read_to_string(xmp_path).unwrap()),
        ["Paris", "beach"]
    );
}

#[test]
fn known_legacy_double_prefix_is_migrated_once() {
    let _card = CardMode::off();
    let dir = tempfile::tempdir().unwrap();
    let photo = dir.path().join("photo.jpg");
    fs::write(&photo, b"photo").unwrap();
    let sidecar = photo.with_extension("jpg.rrdata");
    let xmp_path = photo.with_extension("xmp");
    let metadata = ImageMetadata {
        meta: crate::metadata::sidecar::Meta {
            ..crate::metadata::sidecar::Meta::from_tags(vec![
                "user:beach".into(),
                "user:user:beach".into(),
            ])
        },
        ..Default::default()
    };
    fs::write(&sidecar, serde_json::to_vec(&metadata).unwrap()).unwrap();
    fs::write(
        &xmp_path,
        crate::metadata::xmp_dom::update(
            &crate::metadata::xmp_dom::SKELETON
                .replace("<x:xmpmeta ", "<x:xmpmeta x:xmptk=\"RapidRAW\" "),
            0,
            None,
            metadata.legacy_tags().as_deref().unwrap(),
        )
        .unwrap(),
    )
    .unwrap();

    let loaded = xmp::load_sidecar_syncing_xmp(&photo, &sidecar).unwrap();
    assert_eq!(loaded.legacy_tags(), metadata.legacy_tags());
    xmp::sync_metadata_to_xmp(&photo, &sidecar, &loaded, false);
    assert_eq!(
        xmp::extract_xmp_tags(&fs::read_to_string(&xmp_path).unwrap()),
        ["beach", "user:beach"]
    );
    assert_eq!(
        xmp::load_sidecar_syncing_xmp(&photo, &sidecar)
            .unwrap()
            .legacy_tags(),
        metadata.legacy_tags()
    );
}

#[test]
fn editor_reload_waits_for_the_xmp_keyword_removal_transaction() {
    use std::sync::mpsc;
    use std::time::Duration;

    let _card = CardMode::off();
    let dir = tempfile::tempdir().unwrap();
    let photo = dir.path().join("photo.jpg");
    fs::write(&photo, b"photo").unwrap();
    let sidecar = photo.with_extension("jpg.rrdata");
    let xmp_path = photo.with_extension("xmp");
    fs::write(
        &xmp_path,
        crate::metadata::xmp_dom::update(
            crate::metadata::xmp_dom::SKELETON,
            0,
            None,
            &["Paris".into()],
        )
        .unwrap(),
    )
    .unwrap();
    let (entered, in_transaction) = mpsc::channel();
    let (resume, release) = mpsc::channel();
    std::thread::scope(|scope| {
        let photo_ref = &photo;
        let writer = scope.spawn(move || {
            modify_tags_for_path(
                &path_str(photo_ref),
                Some(false),
                Some("user:Paris"),
                |tags| {
                    entered.send(()).unwrap();
                    release.recv().unwrap();
                    tags.retain(|tag| tag != "user:Paris");
                },
            )
            .unwrap();
        });
        in_transaction.recv_timeout(Duration::from_secs(5)).unwrap();
        let (done, loaded) = mpsc::channel();
        let sidecar_ref = &sidecar;
        let reader = scope.spawn(move || {
            done.send(xmp::load_sidecar_syncing_xmp(photo_ref, sidecar_ref).unwrap())
                .unwrap()
        });
        let early = loaded.recv_timeout(Duration::from_millis(100));
        resume.send(()).unwrap();
        writer.join().unwrap();
        assert!(matches!(early, Err(mpsc::RecvTimeoutError::Timeout)));
        assert!(
            loaded
                .recv_timeout(Duration::from_secs(5))
                .unwrap()
                .legacy_tags()
                .is_none()
        );
        reader.join().unwrap();
    });
    assert!(xmp::extract_xmp_tags(&fs::read_to_string(xmp_path).unwrap()).is_empty());
    assert!(tags_in(&sidecar).is_empty());
}

#[test]
fn removing_ordinary_tag_drops_its_unmarked_user_prefixed_keyword() {
    let _card = CardMode::off();
    let dir = tempfile::tempdir().unwrap();
    let photo = dir.path().join("photo.jpg");
    fs::write(&photo, b"photo").unwrap();
    let sidecar = photo.with_extension("jpg.rrdata");
    let xmp_path = photo.with_extension("xmp");
    let metadata = ImageMetadata {
        meta: crate::metadata::sidecar::Meta {
            ..crate::metadata::sidecar::Meta::from_tags(vec!["user:beach".into()])
        },
        ..Default::default()
    };
    fs::write(&sidecar, serde_json::to_vec(&metadata).unwrap()).unwrap();
    fs::write(
        &xmp_path,
        crate::metadata::xmp_dom::update(
            crate::metadata::xmp_dom::SKELETON,
            4,
            None,
            &["user:beach".into()],
        )
        .unwrap(),
    )
    .unwrap();

    modify_tags_for_path(&path_str(&photo), Some(false), Some("user:beach"), |tags| {
        tags.retain(|tag| tag != "user:beach");
    })
    .unwrap();
    let packet = fs::read_to_string(&xmp_path).unwrap();
    assert!(xmp::extract_xmp_tags(&packet).is_empty());
    assert!(
        xmp::load_sidecar_syncing_xmp(&photo, &sidecar)
            .unwrap()
            .legacy_tags()
            .is_none()
    );
}

#[test]
fn removing_ordinary_tag_drops_its_keyword_from_a_lightroom_packet() {
    let _card = CardMode::off();
    let dir = tempfile::tempdir().unwrap();
    let photo = dir.path().join("photo.jpg");
    fs::write(&photo, b"photo").unwrap();
    let sidecar = photo.with_extension("jpg.rrdata");
    let xmp_path = photo.with_extension("xmp");
    let metadata = ImageMetadata {
        meta: crate::metadata::sidecar::Meta {
            ..crate::metadata::sidecar::Meta::from_tags(vec!["user:beach".into()])
        },
        ..Default::default()
    };
    fs::write(&sidecar, serde_json::to_vec(&metadata).unwrap()).unwrap();
    fs::write(&xmp_path, crate::metadata::xmp_dom::ADOBE_USER_BEACH_PACKET).unwrap();

    modify_tags_for_path(&path_str(&photo), Some(false), Some("user:beach"), |tags| {
        tags.retain(|tag| tag != "user:beach");
    })
    .unwrap();
    let packet = fs::read_to_string(&xmp_path).unwrap();
    assert!(xmp::extract_xmp_tags(&packet).is_empty());
    assert!(tags_in(&sidecar).is_empty());
    assert!(
        xmp::load_sidecar_syncing_xmp(&photo, &sidecar)
            .unwrap()
            .legacy_tags()
            .is_none()
    );
}

#[test]
fn removing_a_keyword_keeps_other_xmp_keywords_after_a_stale_metadata_sync() {
    let _card = CardMode::off();
    let dir = tempfile::tempdir().unwrap();
    let photo = dir.path().join("photo.jpg");
    fs::write(&photo, b"photo").unwrap();
    let sidecar = photo.with_extension("jpg.rrdata");
    let xmp = photo.with_extension("xmp");
    let stale = ImageMetadata {
        meta: crate::metadata::sidecar::Meta {
            ..crate::metadata::sidecar::Meta::from_tags(vec!["user:beach".into()])
        },
        ..Default::default()
    };
    fs::write(&sidecar, serde_json::to_vec(&stale).unwrap()).unwrap();
    fs::write(
        &xmp,
        crate::metadata::xmp_dom::update(
            &crate::metadata::xmp_dom::SKELETON
                .replace("<x:xmpmeta ", "<x:xmpmeta x:xmptk=\"RapidRAW\" "),
            0,
            None,
            &["user:beach".into(), "Paris".into()],
        )
        .unwrap(),
    )
    .unwrap();

    modify_tags_for_path(&path_str(&photo), Some(false), Some("user:beach"), |tags| {
        tags.retain(|tag| tag != "user:beach");
    })
    .unwrap();
    xmp::sync_metadata_to_xmp(&photo, &sidecar, &stale, false);
    assert_eq!(tags_in(&sidecar), ["user:Paris"]);
    assert_eq!(
        xmp::extract_xmp_tags(&fs::read_to_string(&xmp).unwrap()),
        ["Paris"]
    );
}

#[test]
fn tag_cleanup_and_user_edits_share_one_sidecar_transaction() {
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        mpsc,
    };
    use std::time::Duration;
    let _mode = CardMode::off();
    let f = folders();
    let sidecar = f.library.join("IMG_0001.jpg.rrdata");
    let mut original: serde_json::Value =
        serde_json::from_slice(&fs::read(&sidecar).unwrap()).unwrap();
    original["stack"] = serde_json::json!({"id":"burst", "position":0});
    original["appliedPreset"] = serde_json::json!({"id":"preset"});
    original["exportFraming"] = serde_json::json!({"version":1});
    original["denoise"] = serde_json::json!({"version":1});
    fs::write(&sidecar, serde_json::to_vec(&original).unwrap()).unwrap();
    let root = path_str(&f.library);
    let (entered_tx, entered_rx) = mpsc::channel();
    let (allow_tx, allow_rx) = mpsc::channel();
    let allow_rx = Mutex::new(allow_rx);
    let cleaner = std::thread::spawn(move || {
        let first = AtomicBool::new(true);
        clear_tags_in_tree(&root, None, |tag| {
            if first.swap(false, Ordering::SeqCst) {
                entered_tx.send(()).unwrap();
                allow_rx.lock().unwrap().recv().unwrap();
            }
            tag.starts_with(USER_TAG_PREFIX) || tag.starts_with(COLOR_TAG_PREFIX)
        })
        .unwrap()
    });
    entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    let target = sidecar.clone();
    let (ready_tx, ready_rx) = mpsc::channel();
    let (done_tx, done_rx) = mpsc::channel();
    let writer = std::thread::spawn(move || {
        ready_tx.send(()).unwrap();
        crate::metadata::sidecar::update_sidecar_file(&target, |m| {
            m.rating = 5;
            m.adjustments = serde_json::json!({"exposure":1.25});
            m.keywords.push(vec!["new".into()]);
        })
        .unwrap();
        done_tx.send(()).unwrap();
    });
    ready_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    let premature = done_rx.recv_timeout(Duration::from_millis(150));
    allow_tx.send(()).unwrap();
    assert_eq!(cleaner.join().unwrap(), 1);
    writer.join().unwrap();
    assert!(
        premature.is_err(),
        "rating writer entered during tag transaction"
    );
    let saved: serde_json::Value = serde_json::from_slice(&fs::read(sidecar).unwrap()).unwrap();
    assert_eq!(saved["rating"], 5);
    assert_eq!(saved["adjustments"]["exposure"], 1.25);
    assert_eq!(
        saved["tags"],
        serde_json::json!(["color:red", "user:keep", "user:new"])
    );
    for key in crate::metadata::sidecar::SIDECAR_OWNED_FIELDS {
        assert_eq!(saved[key], original[key]);
    }
}

#[test]
fn ai_tag_cleanup_never_touches_the_card() {
    let f = folders();
    let _mode = CardMode::on(&f.card);
    let before = snapshot(&f.card);
    let keep_user =
        |tag: &str| tag.starts_with(COLOR_TAG_PREFIX) || tag.starts_with(USER_TAG_PREFIX);

    assert_eq!(
        clear_tags_in_tree(&path_str(&f.dcim), Some(true), keep_user).unwrap_err(),
        CARD_READ_ONLY_ERROR
    );
    let parent = f.card.parent().unwrap();
    assert_eq!(
        clear_tags_in_tree(&path_str(parent), Some(true), keep_user).unwrap(),
        1
    );
    assert_eq!(snapshot(&f.card), before);
    assert_eq!(
        tags_in(&f.library.join("IMG_0001.jpg.rrdata")),
        vec!["color:red", "user:keep"]
    );
}

#[test]
fn clearing_all_tags_keeps_a_label_that_rapidready_saved_as_a_user_tag() {
    let _card = CardMode::off();
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("a.jpg"), b"photo").unwrap();
    let sidecar = dir.path().join("a.jpg.rrdata");
    // As RapidReady leaves it: `user:` added to our `color:green`, no top-level `color`.
    fs::write(
            &sidecar,
            r#"{"version":1,"rating":0,"adjustments":null,"flag":null,"tags":["user:color:green","user:trip"]}"#,
        )
        .unwrap();

    let keep_color = |tag: &str| tag.starts_with(COLOR_TAG_PREFIX);
    assert_eq!(
        clear_tags_in_tree(&path_str(dir.path()), None, keep_color).unwrap(),
        1
    );
    assert_eq!(tags_in(&sidecar), vec!["color:green"]);
}

#[test]
fn clearing_all_tags_never_touches_the_card() {
    let f = folders();
    let _mode = CardMode::on(&f.card);
    let before = snapshot(&f.card);
    let keep_color = |tag: &str| tag.starts_with(COLOR_TAG_PREFIX);

    assert_eq!(
        clear_tags_in_tree(&path_str(&f.card), None, keep_color).unwrap_err(),
        CARD_READ_ONLY_ERROR
    );
    let parent = f.card.parent().unwrap();
    assert_eq!(
        clear_tags_in_tree(&path_str(parent), None, keep_color).unwrap(),
        1
    );
    assert_eq!(snapshot(&f.card), before);
    assert_eq!(
        tags_in(&f.library.join("IMG_0001.jpg.rrdata")),
        vec!["color:red"]
    );
}

#[test]
fn tag_edits_refuse_the_card() {
    let f = folders();
    let add = |tags: &mut Vec<String>| tags.push("user:new".to_string());
    {
        let _mode = CardMode::on(&f.card);
        let before = snapshot(&f.card);
        let photo = path_str(&f.dcim.join("IMG_0001.jpg"));
        assert_eq!(
            modify_tags_for_path(&photo, Some(true), None, add).unwrap_err(),
            CARD_READ_ONLY_ERROR
        );
        assert_eq!(snapshot(&f.card), before);
    }
    let _mode = CardMode::off();
    modify_tags_for_path(&path_str(&f.library.join("IMG_0001.jpg")), None, None, add).unwrap();
    assert!(tags_in(&f.library.join("IMG_0001.jpg.rrdata")).contains(&"user:new".to_string()));
}
