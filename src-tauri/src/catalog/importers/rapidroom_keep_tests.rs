use super::*;
use crate::integrations::lightroom::test_catalog::TestCatalog;
use crate::metadata::rapidroom_sidecar::{apply_user_flag, apply_user_rating};
use rusqlite::Connection;
use serde_json::json;

/// A catalog of `app` with one photo, `photo.tif`, next to it.
struct Library {
    dir: tempfile::TempDir,
    app: SourceApp,
    path: PathBuf,
    db: Connection,
}

/// The smallest TIFF header with the EXIF rating a camera writes.
fn camera_file(stars: u8) -> Vec<u8> {
    let mut tiff = b"II\x2a\0\x08\0\0\0\x01\0\x46\x47\x03\0\x01\0\0\0".to_vec();
    tiff.extend([stars, 0, 0, 0, 0, 0, 0, 0]);
    tiff
}

impl Library {
    fn new(app: SourceApp) -> Self {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("photo.tif"), camera_file(4)).unwrap();
        let folder = dir.path().display().to_string();
        let name = match app {
            SourceApp::Lightroom => "test.lrcat",
            SourceApp::Darktable => "library.db",
            SourceApp::Digikam => "digikam4.db",
            SourceApp::CaptureOne => "test.cosessiondb",
        };
        let path = dir.path().join(name);
        let db = match app {
            SourceApp::Lightroom => {
                let catalog = TestCatalog::create(&path);
                catalog.root(1, &format!("{folder}/"), None);
                catalog.folder(1, 1, "");
                catalog.image(1, 1, "photo", "tif");
                catalog.connection
            }
            _ => Connection::open(&path).unwrap(),
        };
        let tables = match app {
            SourceApp::Lightroom => {
                "ALTER TABLE Adobe_images ADD COLUMN rating;
                ALTER TABLE Adobe_images ADD COLUMN pick;
                ALTER TABLE Adobe_images ADD COLUMN colorLabels;
                CREATE TABLE AgLibraryIPTC (image, caption, copyright);
                INSERT INTO AgLibraryIPTC VALUES (1, '', '');
                CREATE TABLE AgInternedIptcCity (id_local, value);
                INSERT INTO AgInternedIptcCity VALUES (1, 'Kyoto');
                CREATE TABLE AgInternedIptcCountry (id_local, value);
                INSERT INTO AgInternedIptcCountry VALUES (1, 'Japan');
                CREATE TABLE AgHarvestedIptcMetadata (image, cityRef, countryRef);"
            }
            SourceApp::Darktable => {
                "CREATE TABLE film_rolls (id, folder);
                INSERT INTO film_rolls VALUES (1, 'FOLDER');
                CREATE TABLE images (id, film_id, filename, flags, version);
                INSERT INTO images VALUES (1, 1, 'photo.tif', 0, 0);"
            }
            SourceApp::Digikam => {
                "CREATE TABLE AlbumRoots (id, label, identifier, specificPath);
                INSERT INTO AlbumRoots VALUES (1, 'Photos', 'networkshareid:?mountpath=FOLDER', '/');
                CREATE TABLE Albums (id, albumRoot, relativePath);
                INSERT INTO Albums VALUES (1, 1, '/');
                CREATE TABLE Images (id, album, name, status);
                INSERT INTO Images VALUES (1, 1, 'photo.tif', 1);
                CREATE TABLE ImageInformation (imageid, rating);
                INSERT INTO ImageInformation VALUES (1, 0);"
            }
            SourceApp::CaptureOne => {
                "CREATE TABLE ZENTITIES (Z_ENT, ZNAME);
                CREATE TABLE ZPATHLOCATION (Z_PK, ZRELATIVEPATH, ZISRELATIVE);
                INSERT INTO ZPATHLOCATION VALUES (1, '', 1);
                CREATE TABLE ZIMAGE (Z_PK, ZIMAGEFILENAME, ZIMAGELOCATION);
                INSERT INTO ZIMAGE VALUES (1, 'photo.tif', 1);
                CREATE TABLE ZVARIANT (Z_PK, ZIMAGE, ZCOMBINEDSETTINGS);
                INSERT INTO ZVARIANT VALUES (1, 1, 1);
                CREATE TABLE ZVARIANTMETADATA (ZLAYER, ZBASIC_RATING);
                INSERT INTO ZVARIANTMETADATA VALUES (1, 0);"
            }
        };
        db.execute_batch(&tables.replace("FOLDER", &folder))
            .unwrap();
        Self { dir, app, path, db }
    }

    fn sql(&self, sql: &str) {
        self.db.execute_batch(sql).unwrap();
    }

    fn rate(&self, stars: u8) {
        self.sql(&match self.app {
            SourceApp::Lightroom => format!("UPDATE Adobe_images SET rating = {stars}"),
            SourceApp::Darktable => format!("UPDATE images SET flags = {stars}"),
            SourceApp::Digikam => format!("UPDATE ImageInformation SET rating = {stars}"),
            SourceApp::CaptureOne => {
                format!("UPDATE ZVARIANTMETADATA SET ZBASIC_RATING = {stars}")
            }
        });
    }

    fn photo(&self) -> PathBuf {
        self.dir.path().join("photo.tif")
    }

    fn here(&self, edit: impl FnOnce(&mut ImageMetadata)) {
        sidecar::update_sidecar_file(&get_primary_sidecar_path(&self.photo()), edit).unwrap();
    }

    fn saved(&self) -> ImageMetadata {
        sidecar::load_sidecar(&get_primary_sidecar_path(&self.photo()))
    }

    fn conflicts(&self) -> Value {
        json!(count(self.app, &self.path, &AtomicBool::new(false)).unwrap())
    }

    fn import(&self, options: Value, base: Option<PhotoBase>, linked: bool) -> Done {
        self.try_import(options, base, linked).unwrap()
    }

    fn try_import(
        &self,
        options: Value,
        base: Option<PhotoBase>,
        linked: bool,
    ) -> Result<Done, String> {
        let source = self.app.read(&self.path).unwrap();
        let options = serde_json::from_value(options).unwrap();
        let ctx = Ctx {
            linked,
            ..Ctx::new(&source, "src_test".into(), options)
        };
        let image = &source.images[0];
        let photo = locate(image, &root_paths(&source), None).unwrap();
        let base = base.map(|value| Row {
            entity: photo.to_string_lossy().into_owned(),
            value,
        });
        let work = Work {
            image,
            values: ctx.values(image),
            base: base.as_ref(),
        };
        sync_photo(&work, &ctx, &HashMap::new(), &photo, None)
    }

    /// What the plug-in would write into the Lightroom catalog.
    fn sent(&self, bridge: &lrbridge::Base) -> Option<lrbridge::PhotoChange> {
        let saved = self.saved();
        let path = self.photo().to_string_lossy().into_owned();
        let photo = lrbridge::Photo {
            id: path.clone(),
            path,
            capture_time: None,
            values: PhotoValues {
                rating: resolve_rating(&self.photo(), &saved),
                pick: pick_of(&saved.meta.flag),
                label: saved.meta.label.clone(),
                keywords: Vec::new(),
            },
        };
        lrbridge::changes_since(&[photo], &[], bridge, &HashSet::new(), 0)
            .photos
            .pop()
    }
}

/// The bridge's record after an import, as `record_lightroom_state` stores it.
fn recorded(done: &Done) -> lrbridge::Base {
    let mut base = lrbridge::Base::default();
    for state in lightroom_photos(std::slice::from_ref(done), &HashMap::new()) {
        if let LightroomState::Photo {
            path,
            lr_id,
            values,
        } = state
        {
            base.photos.insert(
                path.clone(),
                lrbridge::PhotoBase {
                    values,
                    path,
                    lr_id,
                    ..Default::default()
                },
            );
        }
    }
    base
}

const APPS: [SourceApp; 4] = [
    SourceApp::Lightroom,
    SourceApp::Darktable,
    SourceApp::Digikam,
    SourceApp::CaptureOne,
];

#[test]
fn every_app_asks_and_keeps_by_default() {
    for app in APPS {
        let library = Library::new(app);
        library.rate(2);
        assert_eq!(library.conflicts(), json!(0), "{app:?}");
        library.here(|m| apply_user_rating(m, 5));
        assert_eq!(library.conflicts(), json!(1), "{app:?}");
        library.import(json!({}), None, false);
        assert_eq!(library.saved().rating, 5, "{app:?}");
        library.import(json!({"useAppValues": true}), None, false);
        assert_eq!(library.saved().rating, 2, "{app:?}");
        assert_eq!(library.conflicts(), json!(0), "{app:?}");
    }
}

/// Taken for no values of its own, the photo would get the other app's (#1193).
#[test]
fn a_photo_that_cannot_be_read_keeps_its_values() {
    let library = Library::new(SourceApp::Lightroom);
    library.rate(2);
    library.here(|m| apply_user_rating(m, 5));
    sidecar::read_faults::fail(1);
    assert!(library.try_import(json!({}), None, false).is_err());
    assert_eq!(library.saved().rating, 5);
}

#[test]
fn keeping_fills_only_what_is_empty() {
    let library = Library::new(SourceApp::Lightroom);
    library.rate(2);
    library.sql(
        "UPDATE Adobe_images SET pick = -1, colorLabels = 'Red';
        UPDATE AgLibraryIPTC SET caption = 'Theirs', copyright = 'Theirs';
        INSERT INTO AgHarvestedIptcMetadata VALUES (1, 1, 1);",
    );
    library.here(|m| {
        apply_user_rating(m, 5);
        apply_user_flag(m, Some(ImageFlag::Pick));
        m.caption = "Ours".into();
        m.location = Some(Location {
            city: "Kyoto".into(),
            ..Location::default()
        });
    });
    library.import(json!({}), None, false);
    let saved = library.saved();
    assert_eq!(saved.rating, 5);
    assert_eq!(saved.flag, Some(ImageFlag::Pick));
    assert_eq!(saved.caption, "Ours");
    assert_eq!(saved.label.as_deref(), Some("red"));
    assert_eq!(saved.copyright, "Theirs");
    assert_eq!(saved.location.as_ref().unwrap().country, "Japan");

    library.here(|m| m.location.as_mut().unwrap().city = "Nara".into());
    library.here(|m| m.location.as_mut().unwrap().country.clear());
    library.import(json!({}), None, false);
    assert_eq!(library.saved().location.as_ref().unwrap().city, "Nara");
    assert_eq!(library.saved().location.as_ref().unwrap().country, "");
}

#[test]
fn what_counts_as_set_in_rapidroom() {
    type Edit = fn(&mut ImageMetadata);
    let cases: [(&str, Edit, bool); 7] = [
        ("never touched", |_| {}, false),
        ("camera stars copied", |m| m.rating = 4, false),
        ("stars", |m| m.rating = 3, true),
        ("stars removed", |m| apply_user_rating(m, 0), true),
        ("flag removed", |m| apply_user_flag(m, None), true),
        ("label", |m| m.label = Some("blue".into()), true),
        ("text removed", |m| m.cleared = vec!["caption".into()], true),
    ];
    for (name, edit, asks) in cases {
        let library = Library::new(SourceApp::Lightroom);
        library.rate(2);
        library.sql(
            "UPDATE Adobe_images SET pick = 1, colorLabels = 'Red';
            UPDATE AgLibraryIPTC SET caption = 'Theirs';",
        );
        // Written as is: an update works out `cleared` itself.
        let mut before = ImageMetadata::default();
        edit(&mut before);
        let sidecar_path = get_primary_sidecar_path(&library.photo());
        std::fs::write(sidecar_path, serde_json::to_vec(&before).unwrap()).unwrap();
        assert_eq!(library.conflicts(), json!(u8::from(asks)), "{name}");
        library.import(json!({}), None, false);
        let after = library.saved();
        assert_eq!(
            after.rating,
            if name.starts_with("stars") {
                before.rating
            } else {
                2
            },
            "{name}"
        );
        assert_eq!(after.flag.is_none(), name == "flag removed", "{name}");
        assert_eq!(after.caption.is_empty(), name == "text removed", "{name}");
        let label = if name == "label" { "blue" } else { "red" };
        assert_eq!(after.label.as_deref(), Some(label), "{name}");
    }
}

#[test]
fn a_reject_does_not_land_on_stars_given_here() {
    let library = Library::new(SourceApp::Lightroom);
    library.sql("UPDATE Adobe_images SET pick = -1");
    library.here(|m| apply_user_rating(m, 5));
    assert_eq!(library.conflicts(), json!(1));
    let done = library.import(json!({}), None, false);
    assert_eq!(library.saved().flag, None);
    let sent = library.sent(&recorded(&done)).unwrap();
    assert_eq!((sent.rating, sent.pick), (Some(5), None));
}

#[test]
fn sync_leaves_kept_values_and_follows_the_others() {
    let library = Library::new(SourceApp::Lightroom);
    library.rate(2);
    library.sql("UPDATE Adobe_images SET colorLabels = 'Red'");
    library.here(|m| apply_user_rating(m, 5));
    let first = library.import(json!({}), None, false);

    library.rate(3);
    library.sql("UPDATE Adobe_images SET colorLabels = 'Green'");
    let second = library.import(json!({}), Some(first.base), true);
    assert_eq!(library.saved().rating, 5);
    assert_eq!(library.saved().label.as_deref(), Some("green"));

    // The same value on both sides again: from here on it follows Lightroom.
    library.rate(5);
    let third = library.import(json!({}), Some(second.base), true);
    library.rate(1);
    let fourth = library.import(json!({}), Some(third.base), true);
    assert_eq!(library.saved().rating, 1);

    // Asked again in the import window, the other app's values win on request.
    library.here(|m| apply_user_rating(m, 4));
    let kept = library.import(json!({}), Some(fourth.base), true);
    assert_eq!(library.saved().rating, 4);
    library.import(json!({"useAppValues": true}), Some(kept.base), true);
    assert_eq!(library.saved().rating, 1);
}

#[test]
fn kept_values_reach_lightroom_only_after_a_change_here() {
    let library = Library::new(SourceApp::Lightroom);
    library.rate(2);
    library.sql("UPDATE Adobe_images SET pick = 1, colorLabels = 'Red'");
    library.here(|m| {
        apply_user_rating(m, 5);
        apply_user_flag(m, None);
        m.label = Some("blue".into());
    });
    let mut done = library.import(json!({}), None, false);
    assert_eq!(library.sent(&recorded(&done)), None);

    // Still not after a sync, whatever changed in Lightroom.
    library.rate(3);
    done = library.import(json!({}), Some(done.base), true);
    assert_eq!(library.sent(&recorded(&done)), None);

    library.here(|m| m.label = Some("green".into()));
    let mut bridge = recorded(&done);
    let change = library.sent(&bridge).unwrap();
    assert_eq!(change.label.as_deref(), Some("green"));
    assert_eq!((change.rating, change.pick), (None, None));

    // Lightroom applied it. The kept rating must survive that and the next sync.
    let changes = lrbridge::ChangeFile {
        batch: "1".into(),
        photos: vec![change.clone()],
        ..Default::default()
    };
    let ack = lrbridge::AckFile {
        batch: "1".into(),
        photos: vec![lrbridge::AckEntry {
            id: change.id,
            status: "applied".into(),
            ..Default::default()
        }],
        ..Default::default()
    };
    let update = lrbridge::apply_ack(&bridge, &changes, &ack, 0);
    bridge.apply(&update);
    assert_eq!(library.sent(&bridge), None);
    pushed(&mut done.base, &update.photos[0].1.values);
    library.sql("UPDATE Adobe_images SET colorLabels = 'Green'");
    done = library.import(json!({}), Some(done.base), true);
    assert_eq!(library.saved().rating, 5);
    assert_eq!(library.sent(&recorded(&done)), None);

    // A change here is sent, also when a sync comes first.
    library.here(|m| apply_user_rating(m, 4));
    assert_eq!(library.sent(&recorded(&done)).unwrap().rating, Some(4));
    done = library.import(json!({}), Some(done.base), true);
    let change = library.sent(&recorded(&done)).unwrap();
    assert_eq!((change.rating, change.pick), (Some(4), None));
}

#[test]
fn linking_later_does_not_send_what_the_window_kept() {
    let library = Library::new(SourceApp::Lightroom);
    library.rate(2);
    let first = library.import(json!({}), None, false);
    library.here(|m| apply_user_rating(m, 5));
    let unlinked = library.import(json!({}), Some(first.base.clone()), false);
    assert_eq!(library.sent(&recorded(&unlinked)), None);
    // With the link already on, the same change was made for both.
    let linked = library.import(json!({}), Some(first.base), true);
    assert_eq!(library.sent(&recorded(&linked)).unwrap().rating, Some(5));
}

#[test]
fn virtual_copies_are_asked_about_too() {
    let library = Library::new(SourceApp::Lightroom);
    library.rate(2);
    library.sql(
        "INSERT INTO Adobe_images (id_local, rootFile, masterImage, rating) VALUES (2, 1, 1, 3)",
    );
    assert_eq!(library.conflicts(), json!(0));
    let source = library.app.read(&library.path).unwrap();
    let id = source_id(&library.path, source.catalog_id.as_deref());
    let ctx = Ctx::new(&source, id, ApplyOptions::default());
    let copy = virtual_path(&library.photo().to_string_lossy(), &ctx.copy_tag("2"));
    sidecar::update_sidecar_file(&parse_virtual_path(&copy).1, |m| apply_user_rating(m, 5))
        .unwrap();
    assert_eq!(library.conflicts(), json!(1));
}

/// The window counts a photo exactly when the two choices leave different values.
#[test]
fn a_photo_counts_only_when_the_choice_changes_it() {
    let place = |sublocation: &str, city: &str| {
        Some(Location {
            sublocation: sublocation.into(),
            city: city.into(),
            ..Location::default()
        })
    };
    for (ours, asks) in [
        (place("Gion", "Kyoto"), false),
        (place("Gion", "Nara"), true),
    ] {
        let library = Library::new(SourceApp::Lightroom);
        library.sql(
            "UPDATE Adobe_images SET colorLabels = 'Red';
            INSERT INTO AgHarvestedIptcMetadata VALUES (1, 1, 1);",
        );
        library.here(|m| {
            m.location = ours;
            m.label = Some("red".into());
        });
        assert_eq!(library.conflicts(), json!(u8::from(asks)));
        let base = library.import(json!({}), None, false).base;
        let kept = library.saved().meta;
        library.import(json!({"useAppValues": true}), Some(base), false);
        let used = library.saved().meta;
        assert_eq!(kept != used, asks);
        let place = used.location.unwrap();
        assert_eq!(
            (place.city.as_str(), place.country.as_str()),
            ("Kyoto", "Japan")
        );
        // The other app has no such part, so nothing replaces it.
        assert_eq!(place.sublocation, if asks { "" } else { "Gion" });
    }
}

#[test]
fn a_capture_time_set_here_and_corrected_there_asks() {
    use crate::library::capture_dates::set_photo_capture_override as set_time;
    let library = Library::new(SourceApp::Lightroom);
    library.sql(
        "ALTER TABLE Adobe_images ADD COLUMN captureTime;
        ALTER TABLE Adobe_images ADD COLUMN originalCaptureTime;
        UPDATE Adobe_images SET captureTime = '2024-07-01T18:00:00',
            originalCaptureTime = '2024-07-01T09:00:00';",
    );
    assert_eq!(library.conflicts(), json!(0));
    let photo = library.photo().to_string_lossy().into_owned();
    for (ours, asks) in [("2024-07-01T12:00:00", 1), ("2024-07-01T18:00:00", 0)] {
        set_time(&photo, Some(ours)).unwrap();
        assert_eq!(library.conflicts(), json!(asks), "{ours}");
    }
}

#[test]
fn an_xmp_that_was_not_read_yet_counts() {
    let _catalog = crate::catalog::index::rapidroom_tests::catalog_guard();
    let settings = |sync| crate::app::settings::AppSettings {
        enable_xmp_sync: Some(sync),
        ..Default::default()
    };
    crate::metadata::xmp::configure(&settings(true));
    let library = Library::new(SourceApp::Lightroom);
    library.rate(2);
    let xmp = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description rdf:about="" xmlns:xmp="http://ns.adobe.com/xap/1.0/" xmp:Rating="5"/></rdf:RDF></x:xmpmeta>"#;
    std::fs::write(library.photo().with_extension("xmp"), xmp).unwrap();
    let asked = library.conflicts();
    let done = library.import(json!({}), None, false);
    let saved = library.saved().rating;
    crate::metadata::xmp::configure(&settings(false));
    assert_eq!((asked, saved), (json!(1), 5));
    assert_eq!(library.sent(&recorded(&done)), None);
}

#[test]
fn counting_stops_with_the_window() {
    let library = Library::new(SourceApp::Lightroom);
    library.rate(2);
    library.here(|m| apply_user_rating(m, 5));
    let path = library.path.to_string_lossy().into_owned();
    let counted = |id: &str| {
        let count = import_catalog_conflicts(library.app, path.clone(), id.into());
        tauri::async_runtime::block_on(count).unwrap()
    };
    preview(library.app, &library.path).unwrap();
    assert_eq!(counted("open"), Some(1));
    import_catalog_stop_counting(Some("closed".into()));
    assert_eq!(counted("closed"), None);
    assert_eq!(counted("closed"), Some(1));
}

/// A sync that is cancelled after a photo must leave both records of it, the
/// import's and the link's, at the same state.
#[test]
fn a_cancelled_sync_does_not_lose_a_kept_rating() {
    let _catalog = crate::catalog::index::rapidroom_tests::catalog_guard();
    // One thread, so the first photo is done and the second is not.
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(1)
        .build()
        .unwrap();
    pool.install(|| {
        let library = Library::new(SourceApp::Lightroom);
        library.rate(2);
        library.sql(
            "INSERT INTO AgLibraryFile (id_local, folder, baseName, extension) VALUES (2, 1, 'photo2', 'tif');
            INSERT INTO Adobe_images (id_local, rootFile, rating) VALUES (2, 2, 3);",
        );
        std::fs::write(library.dir.path().join("photo2.tif"), camera_file(0)).unwrap();
        library.here(|m| apply_user_rating(m, 5));
        let photo = library.photo().to_string_lossy().into_owned();
        let data = library.dir.path().join("data");
        let key = lrbridge::catalog_key(&library.path);
        crate::catalog::TEST_DATA_DIR.set(Some(data));
        let sync = || {
            let done = AtomicUsize::new(0);
            let report = run_until(
                library.app,
                &library.path,
                ApplyOptions::default(),
                &|current, _| done.store(current, Ordering::Relaxed),
                &|| done.load(Ordering::Relaxed) > 0,
            )
            .unwrap();
            assert!(report.cancelled);
            assert_eq!(report.matched, 1);
        };
        // The first import, as it leaves both records when it completes.
        sync();
        let first = library.import(json!({}), None, false);
        let states = lightroom_photos(std::slice::from_ref(&first), &HashMap::new());
        lrbridge::record_lightroom_state(&library.path, &states).unwrap();
        assert_eq!(lrbridge::load_base(&key).photos[&photo].values.rating, 5);
        linked::link(linked::LinkedCatalog {
            app: library.app,
            path: library.path.to_string_lossy().into_owned(),
            source_id: String::new(),
            roots: Vec::new(),
            start_from_edits: false,
            size: 0,
            modified: 0,
            synced_at: None,
            attempt: None,
        });

        library.here(|m| apply_user_rating(m, 4));
        sync();
        library.here(|m| {
            apply_user_rating(m, 5);
            m.label = Some("green".into());
        });

        // The plug-in applies what the link sends, and the link notes it.
        let bridge = lrbridge::load_base(&key);
        let change = library.sent(&bridge).unwrap();
        library.rate(change.rating.unwrap_or(2));
        library.sql("UPDATE Adobe_images SET colorLabels = 'Green' WHERE id_local = 1");
        let changes = lrbridge::ChangeFile {
            batch: "1".into(),
            photos: vec![change],
            ..Default::default()
        };
        let ack = lrbridge::AckFile {
            batch: "1".into(),
            photos: vec![lrbridge::AckEntry {
                id: photo.clone(),
                status: "applied".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        note_pushed(
            &library.path,
            &lrbridge::apply_ack(&bridge, &changes, &ack, 0),
        );
        sync();
        assert_eq!(library.saved().rating, 5);
        linked::unlink(&library.path);
        crate::catalog::TEST_DATA_DIR.set(None);
    });
    lrbridge::imported();
}

#[test]
fn a_location_removed_here_stays_removed() {
    let theirs = Values {
        gps: Some(Gps {
            lat: 48.0,
            lon: 11.0,
            alt: None,
        }),
        ..Default::default()
    };
    let mut ours = Meta::default();
    let filled = |ours: &Meta| only_unset(&theirs, ours, Path::new("photo.tif")).gps;
    assert!(filled(&ours).is_some());
    ours.cleared = vec!["file_gps".into()];
    assert!(filled(&ours).is_none());
}

/// Runs an import that is cancelled once `photos` are done, without a window.
fn cancelled_after(library: &Library, photos: usize) -> ApplyReport {
    let done = AtomicUsize::new(0);
    let report = run_until(
        library.app,
        &library.path,
        ApplyOptions::default(),
        &|current, _| done.store(current, Ordering::Relaxed),
        &|| done.load(Ordering::Relaxed) >= photos,
    );
    lrbridge::imported();
    report.unwrap()
}

#[test]
fn a_virtual_copy_deleted_here_stays_deleted() {
    let _catalog = crate::catalog::index::rapidroom_tests::catalog_guard();
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(1)
        .build()
        .unwrap();
    pool.install(|| {
        let library = Library::new(SourceApp::Lightroom);
        library.sql(
            "INSERT INTO Adobe_images (id_local, rootFile, masterImage, rating)
             VALUES (2, 1, 1, 3), (3, 1, 1, 3)",
        );
        let source = library.app.read(&library.path).unwrap();
        let id = source_id(&library.path, source.catalog_id.as_deref());
        let ctx = Ctx::new(&source, id.clone(), ApplyOptions::default());
        let copy = virtual_path(&library.photo().to_string_lossy(), &ctx.copy_tag("2"));
        let copy = parse_virtual_path(&copy).1;
        crate::catalog::TEST_DATA_DIR.set(Some(library.dir.path().join("data")));
        assert_eq!(cancelled_after(&library, 2).virtual_copies, 1);
        let edits = std::fs::read(&copy).unwrap();
        let edits: serde_json::Value = serde_json::from_slice(&edits).unwrap();
        assert_eq!(edits["copyNumber"]["number"], 1);

        std::fs::remove_file(&copy).unwrap();
        cancelled_after(&library, 2);
        assert!(!copy.exists());
        // The record of it stays, so later imports leave it out too.
        assert!(load_base(&id).images.contains_key("2"));
        crate::catalog::TEST_DATA_DIR.set(None);
    });
}

#[test]
fn a_cancelled_import_leaves_its_folder_to_the_next_one() {
    let _catalog = crate::catalog::index::rapidroom_tests::catalog_guard();
    let library = Library::new(SourceApp::Lightroom);
    crate::catalog::TEST_DATA_DIR.set(Some(library.dir.path().join("data")));
    let first = cancelled_after(&library, 0);
    assert!(first.cancelled);
    assert_eq!(first.folders.len(), 1);
    assert_eq!(cancelled_after(&library, 0).folders, first.folders);
    crate::catalog::TEST_DATA_DIR.set(None);
}

#[test]
fn a_name_with_the_accents_of_a_mac_is_found() {
    let library = Library::new(SourceApp::Lightroom);
    library.sql("UPDATE AgLibraryFile SET baseName = 'Caf\u{e9}'");
    let on_disk = library.dir.path().join("Cafe\u{301}.tif");
    std::fs::rename(library.photo(), on_disk).unwrap();
    let source = library.app.read(&library.path).unwrap();
    assert!(locate(&source.images[0], &root_paths(&source), None).is_some());
}

#[test]
fn a_large_album_is_filled_quickly() {
    let paths: Vec<String> = (0..100_000)
        .map(|at| format!("/photos/2026/Japan/IMG_{at:06}.ARW"))
        .collect();
    let mut tree = Vec::new();
    let started = std::time::Instant::now();
    assert_eq!(add_images(&mut tree, albums::QUICK, &paths), paths.len());
    assert_eq!(add_images(&mut tree, albums::QUICK, &paths), 0);
    assert!(started.elapsed().as_secs() < 3);
}

/// Like a rename in the app while the import goes on: the catalog has the names from before.
#[test]
fn a_rename_between_two_photos_gives_each_its_own_values() {
    use crate::catalog::importers::apply::import_source;
    use crate::library::rapidroom_moved_photos::note;
    use crate::library::two_phase_rename::{FileMove, execute};
    use std::sync::atomic::{AtomicUsize, Ordering};

    let _catalog = crate::catalog::index::rapidroom_tests::catalog_guard();
    let library = Library::new(SourceApp::Darktable);
    library.sql(
        "INSERT INTO images VALUES (2, 1, 'B.tif', 0, 0);
        INSERT INTO images VALUES (3, 1, 'C.tif', 0, 0);
        UPDATE images SET flags = id;",
    );
    let path = |name: &str| library.dir.path().join(name);
    for name in ["B.tif", "C.tif"] {
        std::fs::write(path(name), camera_file(4)).unwrap();
    }
    let source = library.app.read(&library.path).unwrap();
    let swap = || {
        let pairs = [
            ("photo.tif", "B.tif"),
            ("photo.tif.rrdata", "B.tif.rrdata"),
            ("B.tif", "photo.tif"),
        ];
        let moved = pairs.map(|(from, to)| (path(from), path(to)));
        let moves = moved.each_ref().map(|(from, to)| FileMove::new(from, to));
        execute(&moves).unwrap();
        note(&moved);
    };

    // One photo after the other. Stopped before the third, because albums need the app.
    let asked = AtomicUsize::new(0);
    let pool = rayon::ThreadPoolBuilder::new().num_threads(1).build();
    let entities = pool.unwrap().install(|| {
        crate::catalog::TEST_DATA_DIR.set(Some(path("data")));
        let report = import_source(
            library.app,
            &library.path,
            source,
            Default::default(),
            &|done, _| {
                if done == 1 {
                    swap();
                }
            },
            &|| asked.fetch_add(1, Ordering::Relaxed) == 2,
        );
        let base = std::fs::read_dir(path("data/imports")).unwrap().next();
        let base = std::fs::read_to_string(base.unwrap().unwrap().path()).unwrap();
        crate::catalog::TEST_DATA_DIR.set(None);
        assert_eq!(report.unwrap().matched, 2);
        base
    });
    let rating = |name: &str| sidecar::load_sidecar(&get_primary_sidecar_path(&path(name))).rating;
    assert_eq!((rating("B.tif"), rating("photo.tif")), (1, 2));
    // The next import finds them under these names too.
    let base: Value = serde_json::from_str(&entities).unwrap();
    let images = base["images"].as_object().unwrap().values();
    let mut entities: Vec<_> = images
        .map(|row| {
            Path::new(row["entity"].as_str().unwrap())
                .file_name()
                .unwrap()
        })
        .collect();
    entities.sort();
    assert_eq!(entities, ["B.tif", "photo.tif"]);
}
