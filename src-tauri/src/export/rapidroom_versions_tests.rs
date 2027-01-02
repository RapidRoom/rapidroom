use super::*;
use crate::render::hdr::Headroom;
use serde_json::json;
use std::cell::Cell;

fn version(name: &str, folder: &str, template: &str, format: &str, extra: Value) -> ExportVersion {
    let mut settings = json!({
        "jpegQuality": 90, "keepMetadata": true, "stripGps": false, "filenameTemplate": template,
    });
    settings
        .as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    serde_json::from_value(json!({
        "name": name,
        "outputFolderOrFile": folder,
        "exportSettings": settings,
        "outputFormat": format,
    }))
    .unwrap()
}

fn suffixes(versions: Vec<ExportVersion>) -> Vec<Option<String>> {
    let versions = prepare(versions, &["/photos/a.ARW".into()]).unwrap();
    versions
        .iter()
        .map(|version| version.name_suffix.clone())
        .collect()
}

#[test]
fn only_versions_that_want_the_same_name_get_the_name_of_their_preset() {
    let same = "{original_filename}";
    let original =
        |subfolder: &str| json!({"destinationType": "originalFolder", "subfolder": subfolder});
    assert_eq!(
        suffixes(vec![
            version("Full size", "/out", same, "jpg", json!({})),
            version("Web/small", "/out", same, "jpg", json!({})),
            version("Print", "/out", same, "tiff", json!({})),
            version(
                "Share",
                "/out",
                "{original_filename}_share",
                "jpg",
                json!({})
            ),
            version("Away", "/elsewhere", same, "jpg", json!({})),
            version("Beside", "/out", same, "jpg", original("web")),
            version("Beside too", "/out", same, "jpg", original("web/")),
            version("Deeper", "/out", same, "jpg", original("web/small")),
        ]),
        [
            Some("Full size"),
            Some("Web_small"),
            None,
            None,
            None,
            Some("Beside"),
            Some("Beside too"),
            None
        ]
        .map(|suffix| suffix.map(String::from))
    );
    assert_eq!(
        suffixes(vec![version("Alone", "/out", same, "jpg", json!({}))]),
        [None]
    );
}

#[test]
fn the_name_of_the_preset_survives_a_long_file_name() {
    let mut long = version("", "/out", "", "jpg", json!({}));
    assert_eq!(long.with_suffix("IMG_1".into()), "IMG_1");
    long.name_suffix = Some("Web".into());
    assert_eq!(long.with_suffix("IMG_1".into()), "IMG_1_Web");
    let name = long.with_suffix("写".repeat(66));
    assert!(name.ends_with("写_Web") && name.len() <= file_naming::MAX_STEM_BYTES);
}

#[test]
fn a_photo_counts_as_done_when_one_of_its_versions_ends_early() {
    let permit = Arc::new(tokio::sync::Semaphore::new(1))
        .try_acquire_owned()
        .unwrap();
    let versions = Arc::new(vec![
        version("A", "/out", "a", "jpg", json!({})),
        version("B", "/out", "b", "jpg", json!({})),
    ]);
    let photo = SharedPhoto::new(&versions, permit);
    let photos_done = AtomicUsize::new(0);
    drop(VersionEnd::new(&photo, &photos_done));
    assert_eq!(photos_done.load(Ordering::SeqCst), 0);
    let written = VersionEnd::new(&photo, &photos_done);
    written.count();
    assert_eq!(photos_done.load(Ordering::SeqCst), 1);
    drop(written);
    assert_eq!(photos_done.load(Ordering::SeqCst), 1, "counted once");
}

#[test]
fn a_version_without_a_folder_keeps_its_reason() {
    let away = || ExportVersion {
        blocked: Some("The folder is away".into()),
        ..version("Away", "", "a", "jpg", json!({}))
    };
    let paths = ["/photos/a.ARW".to_string()];
    assert_eq!(
        prepare(vec![away()], &paths).unwrap_err(),
        "The folder is away"
    );
    let both = vec![away(), version("Good", "/out", "a", "jpg", json!({}))];
    let versions = prepare(both, &paths).unwrap();
    assert_eq!(versions[0].blocked.as_deref(), Some("The folder is away"));
    assert!(versions[1].blocked.is_none());
}

#[test]
fn a_fault_of_one_version_blocks_only_that_version() {
    let bad = || {
        version(
            "Bad",
            "/out",
            "a",
            "webp",
            json!({"printProfile": {
                "profilePath": "/none.icc", "intent": "perceptual", "blackPointCompensation": true
            }}),
        )
    };
    let paths = ["/photos/a.ARW".to_string()];
    assert!(prepare(vec![bad()], &paths).is_err());
    let versions = prepare(
        vec![bad(), version("Good", "/out", "a", "jpg", json!({}))],
        &paths,
    )
    .unwrap();
    assert!(versions[0].blocked.is_some());
    assert!(versions[1].blocked.is_none());

    let permit = Arc::new(tokio::sync::Semaphore::new(1))
        .try_acquire_owned()
        .unwrap();
    let photo = SharedPhoto::new(&versions, permit);
    assert!(photo.take_turn(1).is_last(), "nothing is kept for it");
    assert!(photo.is_complete(), "the photo is done without it");
}

fn picture(value: u8) -> DynamicImage {
    DynamicImage::ImageRgb8(image::RgbImage::from_pixel(2, 2, image::Rgb([value; 3])))
}

fn key(exposure: f32, headroom: f32) -> RenderKey {
    RenderKey {
        adjustments: json!({ "exposure": exposure }),
        renders: vec![(
            RenderOptions {
                headroom: Headroom::from_stops(headroom),
                ..Default::default()
            },
            RenderOutputPrecision::EightBit,
        )],
    }
}

#[test]
fn versions_share_the_decoded_photo_and_equal_pictures_only() {
    let made = Cell::new(0);
    let make = |value| {
        made.set(made.get() + 1);
        picture(value)
    };
    let mut kept = Kept::new(vec![true; 4]);
    let edit = json!({"exposure": 1.0});

    kept.to_come[0] = false;
    let first = kept.source(&edit, || Ok(Arc::new(make(1)))).unwrap();
    // Version 3 has the same render options as version 0.
    let render = kept
        .rendered(key(1.0, 0.0), |version| version == 3, || Ok(vec![make(2)]))
        .unwrap();
    assert_eq!(made.get(), 2);

    kept.to_come[1] = false;
    let second = kept.source(&edit, || Ok(Arc::new(make(9)))).unwrap();
    assert!(Arc::ptr_eq(&first, &second));
    // A changed edit is never served from what was kept.
    let changed = kept
        .source(&json!({"exposure": 2.0}), || Ok(Arc::new(make(3))))
        .unwrap();
    assert_eq!(*changed, picture(3));
    assert_eq!(made.get(), 3);

    kept.to_come[3] = false;
    let again = kept
        .rendered(key(1.0, 0.0), |version| version == 3, || Ok(vec![make(9)]))
        .unwrap();
    assert_eq!(again, render);
    assert!(kept.rendered.is_none(), "nobody wants it again");
    for other in [key(2.0, 0.0), key(1.0, 2.0)] {
        kept.rendered = Some((key(1.0, 0.0), vec![picture(2)]));
        let fresh = kept.rendered(other, |_| false, || Ok(vec![picture(7)]));
        assert_eq!(fresh.unwrap(), [picture(7)]);
    }

    kept.to_come[2] = false;
    drop(
        kept.source(&json!({"exposure": 2.0}), || Ok(Arc::new(make(9))))
            .unwrap(),
    );
    assert!(kept.source.is_none(), "the last version keeps nothing");
}

#[test]
fn a_crashed_version_leaves_nothing_behind_for_the_next_one() {
    let permit = Arc::new(tokio::sync::Semaphore::new(1))
        .try_acquire_owned()
        .unwrap();
    let versions = Arc::new(vec![
        version("A", "/out", "a", "jpg", json!({})),
        version("B", "/out", "b", "jpg", json!({})),
    ]);
    let photo = SharedPhoto::new(&versions, permit);
    let other = Arc::clone(&photo);
    let crashed = std::thread::spawn(move || {
        let mut kept = other.take_turn(0);
        kept.source(&json!({}), || Ok(Arc::new(picture(1))))
            .unwrap();
        panic!("crash on purpose");
    });
    assert!(crashed.join().is_err());
    let mut kept = photo.take_turn(1);
    assert_eq!(
        *kept
            .source(&json!({}), || Ok(Arc::new(picture(5))))
            .unwrap(),
        picture(5)
    );
}

#[test]
fn the_memory_is_held_until_the_photo_is_done() {
    let (batch, app) = (MemoryBudget::new(900), MemoryBudget::new(900));
    let go_on = AtomicBool::new(false);
    let stop = AtomicBool::new(true);
    let mut kept = Kept::new(vec![true; 2]);
    kept.reserve(600, &batch, &app, &go_on).unwrap();
    assert!(
        batch.reserve(200, Some(&stop)).is_none(),
        "800 of 900 are taken"
    );
    // A version that needs less or the same uses what is held, one that needs more asks again.
    kept.reserve(600, &batch, &app, &stop).unwrap();
    kept.reserve(660, &batch, &app, &stop).unwrap();
    drop(kept);
    assert!(batch.reserve(900, Some(&stop)).is_some());
    assert!(app.reserve(900, Some(&stop)).is_some());
}
