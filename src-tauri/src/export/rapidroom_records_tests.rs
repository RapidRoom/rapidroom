use super::*;
use crate::export::export_framing::{InstagramRatio, NormalizedFrame};
use crate::metadata::sidecar::ImageMetadata;
use serde_json::json;

fn fingerprint(keep_metadata: bool, rating: u8, framing: Option<&InstagramFraming>) -> String {
    let records = ExportRecords {
        file: None,
        app_version: "test".into(),
        previous: HashMap::new(),
        updated: Mutex::default(),
        written: Mutex::default(),
    };
    let settings: ExportSettings = serde_json::from_value(json!({
        "jpegQuality": 90,
        "keepMetadata": keep_metadata,
        "stripGps": false
    }))
    .unwrap();
    let metadata = ImageMetadata {
        meta: crate::metadata::sidecar::Meta {
            rating,
            rating_is_explicit: rating > 0,
            ..Default::default()
        },
        ..ImageMetadata::default()
    };
    records.fingerprint(
        Path::new("/photos/source.ARW"),
        &json!({"exposure": 0.5}),
        "jpeg",
        &settings,
        &AppSettings::default(),
        true,
        framing,
        &ExportXmp::from_metadata(&metadata),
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
