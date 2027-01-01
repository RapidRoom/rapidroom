//! #886: a photo that has only an `.xmp` is exported with the values the library shows.
use super::*;
use crate::catalog::index::rapidroom_tests::NOT_RUNNING;
use crate::catalog::keywords::{KeywordFlags, Node, Tree, path_key};
use crate::export::rapidroom_export::load_export_sidecar;
use crate::export::settings::ExportAdjustmentsMode;
use crate::library::sidecars::parse_virtual_path;
use crate::metadata::export_metadata::export_xmp_packet;
use crate::metadata::export_privacy::ExportMetadataPrivacy;
use crate::metadata::sidecar::ImageMetadata;
use crate::metadata::xmp::rapidroom_tests::RULES;
use crate::metadata::xmp::rapidroom_tests::seed::{Listed, xmp_sync};
use serde_json::json;
use std::fs;

const PACKET: &str = r#"<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#" xmlns:xmp="http://ns.adobe.com/xap/1.0/" xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:photoshop="http://ns.adobe.com/photoshop/1.0/"><rdf:Description rdf:about="" xmp:Rating="3" xmp:Label="Blue" photoshop:City="Hilo"><dc:subject><rdf:Bag><rdf:li>Lava</rdf:li><rdf:li>Family</rdf:li></rdf:Bag></dc:subject><dc:title><rdf:Alt><rdf:li xml:lang="x-default">Dawn title</rdf:li></rdf:Alt></dc:title><dc:description><rdf:Alt><rdf:li xml:lang="x-default">Dawn caption</rdf:li></rdf:Alt></dc:description><dc:creator><rdf:Seq><rdf:li>Some Author</rdf:li></rdf:Seq></dc:creator><dc:rights><rdf:Alt><rdf:li xml:lang="x-default">Some Rights</rdf:li></rdf:Alt></dc:rights></rdf:Description></rdf:RDF>"#;

const VALUES: [&str; 9] = [
    ">3<",
    ">Blue<",
    ">Hilo<",
    ">Lava<",
    ">Family<",
    ">Dawn title<",
    ">Dawn caption<",
    ">Some Author<",
    ">Some Rights<",
];

/// Runs `test` as in the app, and as in a headless run, which has no catalog.
fn with_and_without_catalog(test: impl Fn(&Listed)) {
    for headless in [false, true] {
        let p = Listed::new("IMG.ARW");
        fs::write(&p.xmp, PACKET).unwrap();
        NOT_RUNNING.set(headless);
        test(&p);
        NOT_RUNNING.set(false);
    }
}

fn batch() -> ExportAdjustmentsMode {
    ExportAdjustmentsMode::UseSidecars {
        active_path: None,
        active_adjustments: None,
    }
}

fn loaded(path: &str, mode: &ExportAdjustmentsMode, is_current_edit: bool) -> ImageMetadata {
    let (source, sidecar) = parse_virtual_path(path);
    let settings = AppSettings::default();
    load_export_sidecar(&sidecar, &source, &settings, mode, is_current_edit).unwrap()
}

fn packet(path: &str, metadata: &ImageMetadata) -> String {
    export_xmp_packet(
        path,
        ExportMetadataPrivacy::gps_only(false),
        &ExportXmp::from_metadata(metadata),
    )
    .unwrap_or_default()
}

fn files(p: &Listed) -> Vec<(PathBuf, Vec<u8>)> {
    let mut files: Vec<_> = fs::read_dir(p.dir.path())
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .map(|path| (path.clone(), fs::read(path).unwrap()))
        .collect();
    files.sort();
    files
}

#[test]
fn every_export_mode_carries_the_values_and_leaves_files_and_edits_alone() {
    with_and_without_catalog(|p| {
        let before = files(p);
        let edits = json!({"exposure": 0.5});
        let editor = ExportAdjustmentsMode::UseSidecars {
            active_path: Some(p.path()),
            active_adjustments: Some(edits.clone()),
        };
        let fixed = ExportAdjustmentsMode::GlobalOverride(edits);
        for (mode, is_current_edit) in [(batch(), false), (editor, true), (fixed, false)] {
            let metadata = loaded(&p.path(), &mode, is_current_edit);
            let written = packet(&p.path(), &metadata);
            for value in VALUES {
                assert!(written.contains(value), "{value} is missing: {written}");
            }
            xmp_sync(false);
            let unsynced = loaded(&p.path(), &mode, is_current_edit);
            xmp_sync(true);
            assert_eq!(metadata.adjustments, unsynced.adjustments);
        }
        assert_eq!(files(p), before);
    });
}

#[test]
fn values_only_the_xmp_has_join_an_edited_photo() {
    with_and_without_catalog(|p| {
        let sidecar = r#"{"version":1,"adjustments":{"exposure":0.5}}"#;
        fs::write(&p.sidecar, sidecar).unwrap();
        let metadata = loaded(&p.path(), &batch(), false);
        assert_eq!(metadata.title, "Dawn title");
        assert_eq!(metadata.adjustments["exposure"], 0.5);
        assert_eq!(fs::read_to_string(&p.sidecar).unwrap(), sidecar);
    });
}

/// The catalog of a new computer, or one made before XMP sync was on, has no record of the `.xmp`.
#[test]
fn values_the_user_cleared_stay_out_when_the_catalog_never_saw_the_xmp() {
    with_and_without_catalog(|p| {
        let unseen = p.xmp.with_extension("ARW.xmp");
        fs::rename(&p.xmp, &unseen).unwrap();
        crate::metadata::xmp::rapidroom_tests::seed::forget(p);
        let cleared = r#"{"version":1,"cleared":["title","creator","keywords","label"]}"#;
        fs::write(&p.sidecar, cleared).unwrap();
        let written = packet(&p.path(), &loaded(&p.path(), &batch(), false));
        for value in VALUES {
            let kept = [">3<", ">Hilo<", ">Dawn caption<", ">Some Rights<"].contains(&value);
            assert_eq!(written.contains(value), kept, "{value}: {written}");
        }
    });
}

#[test]
fn a_virtual_copy_does_not_take_the_xmp_of_its_original() {
    with_and_without_catalog(|p| {
        let copy = format!("{}?vc=abc123", p.path());
        assert_eq!(packet(&copy, &loaded(&copy, &batch(), false)), "");
        fs::write(parse_virtual_path(&copy).1, r#"{"version":1,"rating":2}"#).unwrap();
        let written = packet(&copy, &loaded(&copy, &batch(), false));
        assert!(written.contains(">2<"), "{written}");
        for value in VALUES {
            assert!(!written.contains(value), "{value}: {written}");
        }
    });
}

#[test]
fn with_xmp_sync_off_the_export_ignores_the_xmp_like_the_library() {
    with_and_without_catalog(|p| {
        xmp_sync(false);
        assert_eq!(packet(&p.path(), &loaded(&p.path(), &batch(), false)), "");
        assert_eq!(stem(p), "0_0star_");
    });
}

#[test]
fn private_keywords_from_the_xmp_stay_out_of_the_export() {
    let path = vec!["Family".to_string()];
    let id = path_key(&path);
    let node = Node {
        id: id.clone(),
        name: path[0].clone(),
        path,
        flags: KeywordFlags {
            private: true,
            ..Default::default()
        },
        synonyms: Vec::new(),
        parent: None,
        children: Vec::new(),
    };
    with_and_without_catalog(|p| {
        let mut tree = Tree::default();
        tree.nodes.insert(id.clone(), node.clone());
        RULES.with(|rules| rules.replace(Some(std::sync::Arc::new(tree))));
        let written = packet(&p.path(), &loaded(&p.path(), &batch(), false));
        RULES.with(|rules| rules.replace(None));
        assert!(written.contains(">Lava<"), "{written}");
        assert!(!written.contains("Family"), "{written}");
    });
}

#[test]
fn overwrite_if_changed_sees_a_changed_xmp() {
    let records = ExportRecords {
        file: None,
        app_version: "test".into(),
        previous: HashMap::new(),
        updated: Mutex::default(),
        written: Mutex::default(),
    };
    let settings: ExportSettings =
        serde_json::from_value(json!({"jpegQuality": 90, "keepMetadata": true, "stripGps": false}))
            .unwrap();
    with_and_without_catalog(|p| {
        let fingerprint = || {
            let metadata = loaded(&p.path(), &batch(), false);
            records.fingerprint(
                &p.photo,
                &metadata.adjustments,
                "jpeg",
                &settings,
                &AppSettings::default(),
                true,
                None,
                &ExportXmp::from_metadata(&metadata),
            )
        };
        let first = fingerprint();
        assert_eq!(fingerprint(), first);
        fs::write(&p.xmp, PACKET.replace("Dawn title", "A later title")).unwrap();
        assert_ne!(fingerprint(), first);
    });
}

fn stem(p: &Listed) -> String {
    let template = Some("{rating}_{stars}_{label}");
    crate::export::export_file_stem(template, &p.photo, &p.sidecar, 1, 1, None)
}

#[test]
fn file_names_use_the_rating_and_label_of_the_xmp() {
    with_and_without_catalog(|p| assert_eq!(stem(p), "3_3star_blue"));
}

#[test]
fn file_names_use_the_title_creator_and_copyright_of_the_xmp() {
    with_and_without_catalog(|p| {
        let template = Some("{title}_{author}_{copyright}");
        let stem = crate::export::export_file_stem(template, &p.photo, &p.sidecar, 1, 1, None);
        assert_eq!(stem, "Dawn title_Some Author_Some Rights");
    });
}

#[test]
fn a_virtual_copy_is_named_with_its_own_rating() {
    let dir = tempfile::tempdir().unwrap();
    let photo = dir.path().join("IMG.ARW");
    fs::write(&photo, b"photo").unwrap();
    let (_, original) = parse_virtual_path(&photo.to_string_lossy());
    let (_, copy) = parse_virtual_path(&format!("{}?vc=abc123", photo.display()));
    fs::write(&original, r#"{"rating":5,"ratingIsExplicit":true}"#).unwrap();
    fs::write(&copy, r#"{"rating":2,"ratingIsExplicit":true}"#).unwrap();
    let stem = crate::export::export_file_stem(Some("{rating}"), &photo, &copy, 1, 1, Some(1));
    assert_eq!(stem, "2_VC01");
}

#[test]
fn a_duplicated_photo_keeps_the_values_of_the_xmp() {
    with_and_without_catalog(|p| {
        let copy = crate::library::file_ops::duplicate_file_on_disk(&p.path()).unwrap();
        let saved = crate::metadata::sidecar::load_sidecar(&parse_virtual_path(&copy).1);
        assert_eq!((saved.rating, saved.title.as_str()), (3, "Dawn title"));
        assert!(!p.sidecar.exists());
    });
}

#[test]
fn a_photo_whose_edits_cannot_be_read_is_not_exported_without_them() {
    let p = Listed::new("IMG.ARW");
    let path = p.photo.to_string_lossy().into_owned();
    let (source, sidecar) = parse_virtual_path(&path);
    fs::write(&sidecar, r#"{"version":2,"adjustments":{"exposure":1.25}}"#).unwrap();
    let load = || load_export_sidecar(&sidecar, &source, &AppSettings::default(), &batch(), false);
    crate::metadata::sidecar::read_faults::fail(1);
    assert!(load().is_err());
    assert_eq!(load().unwrap().adjustments["exposure"], 1.25);
}
