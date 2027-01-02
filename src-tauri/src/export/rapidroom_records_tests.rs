use super::*;
use crate::export::encode::write_export_bytes;
use crate::export::export_framing::{InstagramRatio, NormalizedFrame};
use crate::export::original::original_output_path;
use crate::export::rapidroom_export::{reserve_item_output_paths, reserve_mask_export_paths};
use crate::metadata::sidecar::ImageMetadata;
use serde_json::json;

fn fingerprint(keep_metadata: bool, rating: u8, framing: Option<&InstagramFraming>) -> String {
    let metadata = ImageMetadata {
        meta: crate::metadata::sidecar::Meta {
            rating,
            rating_is_explicit: rating > 0,
            ..Default::default()
        },
        ..ImageMetadata::default()
    };
    fingerprint_of(keep_metadata, &metadata, framing)
}

fn fingerprint_of(
    keep_metadata: bool,
    metadata: &ImageMetadata,
    framing: Option<&InstagramFraming>,
) -> String {
    let settings = serde_json::from_value(json!({
        "jpegQuality": 90,
        "keepMetadata": keep_metadata,
        "stripGps": false
    }))
    .unwrap();
    fingerprint_with(&settings, metadata, framing)
}

fn fingerprint_with(
    settings: &ExportSettings,
    metadata: &ImageMetadata,
    framing: Option<&InstagramFraming>,
) -> String {
    let records = ExportRecords {
        app_version: "test".into(),
        ..Default::default()
    };
    records.fingerprint(
        Path::new("/photos/source.ARW"),
        &json!({"exposure": 0.5}),
        "jpeg",
        settings,
        &AppSettings::default(),
        true,
        framing,
        &ExportXmp::from_metadata(metadata),
    )
}

#[test]
fn marking_a_keyword_private_makes_earlier_exports_outdated() {
    use crate::catalog::keywords::{KeywordFlags, Node, Tree, path_key};
    let path = vec!["Family".to_string()];
    let with_family = |private: bool| {
        let mut tree = Tree::default();
        let id = path_key(&path);
        tree.nodes.insert(
            id.clone(),
            Node {
                id,
                path: path.clone(),
                name: path[0].clone(),
                flags: KeywordFlags {
                    private,
                    ..Default::default()
                },
                synonyms: Vec::new(),
                parent: None,
                children: Vec::new(),
            },
        );
        crate::metadata::xmp::rapidroom_tests::RULES
            .with(|rules| rules.replace(Some(std::sync::Arc::new(tree))));
        [
            fingerprint(true, 0, None),
            fingerprint(true, 0, None),
            fingerprint(false, 0, None),
        ]
    };
    let public = with_family(false);
    let private = with_family(true);
    crate::metadata::xmp::rapidroom_tests::RULES.with(|rules| rules.replace(None));
    assert_eq!(public[0], public[1]);
    assert_ne!(public[0], private[0]);
    assert_eq!(public[2], private[2], "without metadata nothing changes");
}

#[test]
fn overwrite_fingerprint_covers_only_metadata_that_will_be_written() {
    assert_ne!(fingerprint(true, 3, None), fingerprint(true, 4, None));
    assert_eq!(fingerprint(false, 3, None), fingerprint(false, 4, None));

    let first = InstagramFraming {
        version: 1,
        ratio: InstagramRatio::Portrait,
        geometry_signature: "geometry".into(),
        frame: NormalizedFrame {
            x: 0.0,
            y: 0.0,
            width: 0.8,
            height: 1.0,
        },
    };
    let second = InstagramFraming {
        frame: NormalizedFrame {
            x: 0.1,
            ..first.frame.clone()
        },
        ..first.clone()
    };
    assert_ne!(
        fingerprint(true, 3, Some(&first)),
        fingerprint(true, 3, Some(&second))
    );
}

#[test]
fn clearing_a_text_makes_earlier_exports_outdated() {
    let _mode = crate::library::file_ops::card_mode_test_support::CardMode::off();
    let dir = tempfile::tempdir().unwrap();
    let photo = dir.path().join("photo.jpg");
    std::fs::write(&photo, []).unwrap();
    let saved = || {
        crate::metadata::sidecar::load_sidecar(&crate::metadata::sidecar::get_primary_sidecar_path(
            &photo,
        ))
    };
    let before = [true, false].map(|keep| fingerprint_of(keep, &saved(), None));
    crate::catalog::iptc::set_meta_for_paths(
        vec![photo.to_str().unwrap().to_string()],
        serde_json::from_value(json!({ "title": "" })).unwrap(),
    )
    .unwrap();
    let after = [true, false].map(|keep| fingerprint_of(keep, &saved(), None));
    assert_ne!(before[0], after[0]);
    assert_eq!(before[1], after[1], "without metadata nothing changes");
}

#[test]
fn another_print_profile_makes_earlier_exports_outdated() {
    let dir = tempfile::tempdir().unwrap();
    let paper = |name: &str, bytes: &[u8]| {
        let path = dir.path().join(name);
        std::fs::write(&path, bytes).unwrap();
        path.to_str().unwrap().to_string()
    };
    let export = |profile: serde_json::Value| {
        let settings = serde_json::from_value(json!({
            "jpegQuality": 90,
            "keepMetadata": false,
            "stripGps": false,
            "printProfile": profile
        }))
        .unwrap();
        fingerprint_with(&settings, &ImageMetadata::default(), None)
    };
    let matte = paper("matte.icc", b"matte");
    let glossy = paper("glossy.icc", b"glossy");
    let chosen = json!({ "profilePath": matte });
    let first = export(chosen.clone());
    assert_eq!(first, export(chosen.clone()));
    assert_ne!(first, export(json!(null)));
    assert_ne!(first, export(json!({ "profilePath": glossy })));
    assert_ne!(
        first,
        export(json!({ "profilePath": matte, "intent": "perceptual" }))
    );
    assert_ne!(
        first,
        export(json!({ "profilePath": matte, "blackPointCompensation": false }))
    );
    let proof = json!({ "profilePath": matte, "gamutWarning": true, "simulatePaper": true });
    assert_eq!(first, export(proof), "the soft proof changes no file");
    paper("matte.icc", b"a new measurement");
    assert_ne!(first, export(chosen));
}

/// Exports `photos` to `out` as `A.jpg` each, with the real names, writer and records.
fn export_as_a(data: &Path, out: &Path, photos: &[PathBuf], action: ConflictAction) -> Vec<String> {
    let records = ExportRecords {
        file: Some(data.join(RECORDS_FILE)),
        ..Default::default()
    };
    let name_of = |path: &Path| path.file_name().unwrap().to_string_lossy().into_owned();
    let mut used = std::collections::HashSet::new();
    let mut names = Vec::new();
    for photo in photos {
        let is_own = |path: &Path| records.is_own_number(path, action, photo, photos);
        let main = reserve_item_output_paths(
            out.join("A.jpg"),
            "A",
            "jpg",
            false,
            action,
            true,
            photos,
            is_own,
            &mut used,
        )
        .unwrap();
        let original = original_output_path(&main.path);
        if action == ConflictAction::Skip && main.path.exists() && original.exists() {
            names.extend([&main.path, &original].map(|path| name_of(path)));
            continue;
        }
        // Two presets with other formats ask for one name of the mask.
        let (_, alpha) = reserve_mask_export_paths(
            out,
            "A",
            0,
            "jpg",
            action.replaces(),
            photos,
            is_own,
            &mut used,
        );
        for (path, may_replace, is_numbered) in [
            (&main.path, main.may_replace, main.is_numbered),
            (&original, main.may_replace, main.is_numbered),
            (&alpha.path, alpha.may_replace, alpha.is_numbered),
        ] {
            names.push(name_of(path));
            write_export_bytes(path, photo.to_string_lossy().as_bytes(), may_replace).unwrap();
            if is_numbered {
                records.record_number(path, photo);
            }
        }
    }
    records.save();
    // A skipped photo gets no masks. Their number shows in the count of the files.
    names.retain(|name| !name.contains("_mask_"));
    names.sort();
    names
}

#[test]
fn the_same_export_again_finds_its_own_numbers_and_no_other_file() {
    for action in [
        ConflictAction::Overwrite,
        ConflictAction::OverwriteIfChanged,
        ConflictAction::Skip,
    ] {
        let dir = tempfile::tempdir().unwrap();
        let (data, out) = (dir.path().join("data"), dir.path().join("out"));
        std::fs::create_dir_all(&out).unwrap();
        let photos = ["A.ARW", "A.JPG"].map(|name| dir.path().join(name));
        for photo in &photos {
            std::fs::write(photo, photo.to_string_lossy().as_bytes()).unwrap();
        }
        let files = || std::fs::read_dir(&out).unwrap().count();
        std::fs::write(out.join("A_1.jpg"), b"unrelated").unwrap();

        let first = export_as_a(&data, &out, &photos, action);
        assert!(first.contains(&"A_2.jpg".to_string()), "{first:?}");
        let count = files();
        for order in [[0, 1], [1, 0], [0, 1]] {
            let photos = order.map(|index| photos[index].clone());
            assert_eq!(
                export_as_a(&data, &out, &photos, action),
                first,
                "{action:?}"
            );
        }
        assert_eq!(files(), count, "{action:?}");

        // Another program puts its own file there, and another photo asks for the name.
        std::fs::write(out.join("A_2.jpg"), b"edited elsewhere").unwrap();
        let third = export_as_a(&data, &out, &photos, action);
        assert!(third.contains(&"A_3.jpg".to_string()), "{third:?}");
        let other = dir.path().join("other.ARW");
        std::fs::write(&other, b"other").unwrap();
        let fourth = export_as_a(&data, &out, &[other, photos[0].clone()], action);
        assert!(fourth.contains(&"A_4.jpg".to_string()), "{fourth:?}");

        let read = |name: &str| std::fs::read(out.join(name)).unwrap();
        assert_eq!(read("A_1.jpg"), b"unrelated");
        assert_eq!(read("A_2.jpg"), b"edited elsewhere");
        assert_eq!(read("A_3.jpg"), photos[1].to_string_lossy().as_bytes());
    }
}

#[test]
fn numbers_of_earlier_versions_and_of_keep_both_are_not_replaced() {
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("out");
    std::fs::create_dir_all(&out).unwrap();
    let photos = ["A.ARW", "A.JPG"].map(|name| dir.path().join(name));
    for photo in &photos {
        std::fs::write(photo, b"photo").unwrap();
    }
    let store = dir.path().join("derivatives.json");
    let names = ["A.jpg", "A_original.jpg", "A_1.jpg", "A_1_original.jpg"];
    let written: Vec<_> = names
        .iter()
        .enumerate()
        .map(|(index, name)| {
            std::fs::write(out.join(name), b"kept").unwrap();
            (
                out.join(name),
                photos[index / 2].clone(),
                DerivativeKind::Export,
            )
        })
        .collect();
    record_into(&store, &written).unwrap();
    let takes = |action, previous: HashMap<String, String>| {
        let records = ExportRecords {
            previous,
            earlier: OnceLock::from((
                DerivativeIndex::default(),
                DerivativeIndex::from_file(&store),
            )),
            ..Default::default()
        };
        records.is_own_number(&out.join("A_1.jpg"), action, &photos[1], &photos)
    };
    let fingerprints = HashMap::from([(record_key(&out.join("A_1.jpg")), "x".to_string())]);
    assert!(!takes(ConflictAction::Overwrite, HashMap::new()));
    assert!(!takes(ConflictAction::OverwriteIfChanged, HashMap::new()));
    assert!(!takes(ConflictAction::CreateUnique, fingerprints.clone()));
    assert!(takes(ConflictAction::OverwriteIfChanged, fingerprints));
    assert!(takes(ConflictAction::Skip, HashMap::new()));
}

// #1433: the next export replaced the records of all others.
#[test]
fn damaged_export_records_are_set_aside() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join(RECORDS_FILE);
    let export = dir.path().join("a.jpg");
    std::fs::write(&export, b"export").unwrap();
    std::fs::write(&file, r#"{"/old.jpg":"12"#).unwrap();
    let records = ExportRecords {
        file: Some(file.clone()),
        ..ExportRecords::default()
    };
    records.record(&export, "34".into());
    records.save();
    assert_eq!(read_records(&file).unwrap()[&record_key(&export)], "34");
    let notices = crate::library::rapidroom_own_files::take_notices_in(dir.path());
    let copy = notices[0].copy.as_ref().unwrap();
    assert_eq!(std::fs::read(copy).unwrap(), br#"{"/old.jpg":"12"#);
}
