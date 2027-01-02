use super::*;
use crate::app::settings::AppSettings;
use crate::catalog::index;
use crate::library::file_ops::card_mode_test_support::CardMode;
use crate::metadata::sidecar::{get_primary_sidecar_path, load_sidecar, update_sidecar};
use crate::metadata::xmp;
use std::path::PathBuf;
use std::sync::MutexGuard;
use tauri::async_runtime::block_on;

const MUNICH: [(&str, &str); 6] = [
    ("GPSLatitude", "48 deg 8 min 13.8 sec"),
    ("GPSLatitudeRef", "N"),
    ("GPSLongitude", "11 deg 34 min 34 sec"),
    ("GPSLongitudeRef", "E"),
    ("GPSAltitude", "519.5 meters above sea level"),
    ("GPSAltitudeRef", "above sea level"),
];

fn exif(changes: &[(&str, &str)]) -> HashMap<String, String> {
    MUNICH
        .iter()
        .chain(changes)
        .map(|(key, value)| (key.to_string(), value.to_string()))
        .collect()
}

fn gps(lat: f64, lon: f64, alt: Option<f64>) -> Gps {
    Gps { lat, lon, alt }
}

/// Changed EXIF texts and the location they give.
type Case<'a> = (&'a [(&'a str, &'a str)], Option<Gps>);

#[test]
fn the_files_own_gps_is_read_as_the_exif_readers_write_it() {
    let munich = gps(48.1371667, 11.5761111, Some(519.5));
    let cases: [Case; 7] = [
        (&[], Some(munich.clone())),
        // RAW files and videos.
        (
            &[("GPSAltitude", "519.5"), ("GPSAltitudeRef", "0")],
            Some(munich.clone()),
        ),
        (&[("GPSAltitude", "519.5 m")], Some(munich.clone())),
        (
            &[
                ("GPSLatitudeRef", "S"),
                ("GPSLongitudeRef", "W"),
                ("GPSAltitude", "12"),
                ("GPSAltitudeRef", "1"),
            ],
            Some(gps(-48.1371667, -11.5761111, Some(-12.0))),
        ),
        (&[("GPSLatitude", "NaN deg NaN min NaN sec")], None),
        (&[("GPSLatitude", "148 deg 8 min 13.8 sec")], None),
        (
            &[
                ("GPSLatitude", "0 deg 0 min 0 sec"),
                ("GPSLongitude", "0 deg 0 min 0 sec"),
            ],
            None,
        ),
    ];
    for (changes, expected) in cases {
        assert_eq!(exif_gps(&exif(changes)), expected, "{changes:?}");
    }
}

/// ExifTool and some geotagging programs can write the place to the XMP alone.
#[test]
fn a_place_only_in_the_xmp_of_a_jpeg_is_the_files_own() {
    let jpeg = |attributes: &str| {
        let packet = format!(
            "http://ns.adobe.com/xap/1.0/\0<x:xmpmeta xmlns:x=\"adobe:ns:meta/\"><rdf:RDF \
             xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\"><rdf:Description \
             rdf:about=\"\" xmlns:exif=\"http://ns.adobe.com/exif/1.0/\" {attributes}/>\
             </rdf:RDF></x:xmpmeta>"
        );
        let mut bytes = vec![0xff, 0xd8, 0xff, 0xe1];
        bytes.extend((packet.len() as u16 + 2).to_be_bytes());
        bytes.extend(packet.as_bytes());
        bytes.extend([0xff, 0xda, 0, 2, 0xff, 0xd9]);
        crate::metadata::exif_processing::read_exif_data_in("IMG.JPG", &bytes[..])
    };
    let found = exif_gps(&jpeg(
        "exif:GPSLatitude=\"33,51.407064S\" exif:GPSLongitude=\"151,12.917802E\" \
         exif:GPSAltitude=\"425/100\" exif:GPSAltitudeRef=\"1\"",
    ))
    .unwrap();
    assert!(within(
        SAME_GPS,
        (found.lat, found.lon),
        (-33.8567844, 151.2152967)
    ));
    assert_eq!(found.alt, Some(-4.25));

    for nowhere in [
        "",
        "exif:GPSLatitude=\"0,0N\" exif:GPSLongitude=\"0,0E\"",
        "exif:GPSLatitude=\"33,51.4S\"",
        "exif:GPSLatitude=\"99,0N\" exif:GPSLongitude=\"11,0E\"",
    ] {
        assert!(jpeg(nowhere).is_empty(), "{nowhere}");
    }
}

struct Photo {
    _catalog: MutexGuard<'static, ()>,
    _mode: CardMode,
    _dir: tempfile::TempDir,
    raw: PathBuf,
}

impl Photo {
    fn new(file: &HashMap<String, String>) -> Self {
        let catalog = index::rapidroom_tests::catalog_guard();
        xmp::configure(&AppSettings {
            enable_xmp_sync: Some(true),
            create_xmp_if_missing: Some(true),
            ..Default::default()
        });
        let dir = tempfile::tempdir().unwrap();
        let raw = dir.path().join("IMG.ARW");
        std::fs::write(&raw, []).unwrap();
        let photo = Self {
            _catalog: catalog,
            _mode: CardMode::off(),
            _dir: dir,
            raw,
        };
        update_sidecar(&photo.sidecar(), &photo.raw, |metadata| {
            metadata.exif = Some(file.clone());
        })
        .unwrap();
        photo
    }

    fn sidecar(&self) -> PathBuf {
        get_primary_sidecar_path(&self.raw)
    }

    fn path(&self) -> String {
        self.raw.to_string_lossy().into_owned()
    }

    fn set(&self, gps: Option<Gps>) -> HashMap<String, PlaceRestore> {
        let before = block_on(set_location_for_paths(vec![self.path()], gps)).unwrap();
        self.write_xmp();
        before
    }

    fn restore(&self, before: HashMap<String, PlaceRestore>) {
        let result = block_on(restore_places(before)).unwrap();
        assert_eq!(result.restored, [self.path()]);
        self.write_xmp();
    }

    fn write_xmp(&self) {
        xmp::flush_pending();
    }

    fn packet(&self) -> String {
        std::fs::read_to_string(self.raw.with_extension("xmp")).unwrap_or_default()
    }

    /// As the panel shows it after the `.xmp` was read again.
    fn shown(&self) -> ShownLocation {
        let mut loaded = block_on(load_locations_for_paths(vec![self.path()])).unwrap();
        loaded.remove(&self.path()).unwrap()
    }
}

impl Drop for Photo {
    fn drop(&mut self) {
        xmp::configure(&AppSettings::default());
    }
}

#[test]
fn a_location_goes_to_the_xmp_and_comes_back_and_undo_restores_the_files_own() {
    let photo = Photo::new(&exif(&[]));
    let original = photo.shown();
    assert!(original.from_file && original.gps.is_some());

    let sydney = gps(-33.8567844, 151.2152967, Some(-4.25));
    let first = photo.set(Some(sydney.clone()));
    assert_eq!(first[&photo.path()].to, OwnLocation::default());
    assert!(photo.packet().contains("GPSLatitude"));
    assert_eq!(photo.shown().gps.as_ref(), Some(&sydney));
    assert!(photo.set(Some(sydney.clone())).is_empty(), "no change");

    assert!(!photo.shown().from_file);

    // Only the .xmp is left, as after an import on another computer.
    let saved = std::fs::read(photo.sidecar()).unwrap();
    std::fs::remove_file(photo.sidecar()).unwrap();
    assert_eq!(photo.shown().gps, Some(sydney.clone()));
    std::fs::write(photo.sidecar(), saved).unwrap();

    let second = photo.set(Some(gps(51.5, -0.125, None)));
    assert_eq!(second[&photo.path()].to.gps, Some(sydney.clone()));
    assert_eq!(photo.shown().gps, Some(gps(51.5, -0.125, None)));
    assert!(!photo.packet().contains("GPSAltitude"));

    photo.restore(second);
    assert_eq!(photo.shown().gps, Some(sydney));
    photo.restore(first);
    assert!(!photo.packet().contains("GPSLatitude"));
    assert_eq!(photo.shown(), original);
}

#[test]
fn undo_of_set_paste_and_remove_leaves_a_newer_place_and_names_the_photo() {
    for change in [Some(gps(48.1372, 11.5761, None)), None] {
        let photo = Photo::new(&exif(&[]));
        let steps = photo.set(change);
        let written = &steps[&photo.path()].from;
        assert_eq!(written.gps, photo.shown().gps);
        assert_eq!(written.removed, photo.shown().removed);
        let newer = gps(1.0, 2.0, Some(3.0));
        photo.set(Some(newer.clone()));
        let saved = std::fs::read(photo.sidecar()).unwrap();
        let skipped = block_on(restore_places(steps)).unwrap();
        assert_eq!(skipped.changed, [photo.path()]);
        assert!(skipped.restored.is_empty() && skipped.unsaved.is_empty());
        assert_eq!(photo.shown().gps, Some(newer));
        assert_eq!(std::fs::read(photo.sidecar()).unwrap(), saved);
    }
}

#[test]
fn undo_and_redo_know_their_place_after_another_program_wrote_the_xmp() {
    let photo = Photo::new(&exif(&[]));
    let outside = |attributes: &str| {
        let packet = format!(
            "<x:xmpmeta xmlns:x=\"adobe:ns:meta/\"><rdf:RDF \
             xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\"><rdf:Description \
             rdf:about=\"\" xmlns:exif=\"http://ns.adobe.com/exif/1.0/\" {attributes}/>\
             </rdf:RDF></x:xmpmeta>"
        );
        std::fs::write(photo.raw.with_extension("xmp"), packet).unwrap();
    };
    let altitude = "exif:GPSAltitude=\"5195/10\" exif:GPSAltitudeRef=\"0\"";
    let place = "exif:GPSLatitude=\"48,8.3341N\" exif:GPSLongitude=\"11,34.5674E\"";
    let files_own = "exif:GPSLatitude=\"48,8.2300N\" exif:GPSLongitude=\"11,34.5667E\"";
    let original = photo.shown();
    for rounded in [format!("{place} {altitude}"), place.to_string()] {
        let steps = photo.set(Some(gps(48.138_901_2, 11.576_123_4, Some(519.57))));
        let step = &steps[&photo.path()];
        let redo = PlaceRestore {
            from: step.to.clone(),
            to: step.from.clone(),
        };
        outside(&rounded);
        photo.restore(steps);
        assert_eq!(photo.shown(), original);

        outside(&format!("{files_own} {altitude}"));
        photo.restore(HashMap::from([(photo.path(), redo)]));
        assert_eq!(photo.shown().gps.unwrap().lat, 48.138_901_2);
        photo.set(None);
        block_on(restore_places(HashMap::from([(
            photo.path(),
            PlaceRestore {
                from: own_location(&photo.path()),
                to: OwnLocation::default(),
            },
        )])))
        .unwrap();
        photo.write_xmp();
    }
    // An altitude that somebody added is newer.
    let steps = photo.set(Some(gps(48.138_901_2, 11.576_123_4, None)));
    outside(&format!("{place} {altitude}"));
    assert_eq!(restore(&steps).unwrap().changed, [photo.path()]);
}

#[test]
fn a_removed_location_stays_away_through_other_edits_and_the_xmp() {
    let photo = Photo::new(&exif(&[]));
    let original = photo.shown();
    let removed = ShownLocation {
        gps: None,
        from_file: false,
        removed: true,
    };
    let first = photo.set(None);
    assert_eq!(photo.shown(), removed);
    assert!(photo.set(None).is_empty(), "nothing left to remove");
    update_sidecar(&photo.sidecar(), &photo.raw, |metadata| {
        metadata.meta.title = "Harbour".into();
    })
    .unwrap();
    photo.write_xmp();
    crate::metadata::sidecar::update_sidecar_file(&photo.sidecar(), |metadata| {
        metadata.meta.keywords = vec![vec!["Boat".into()]];
    })
    .unwrap();
    photo.write_xmp();
    assert_eq!(photo.shown(), removed);

    // Another program gives the photo a place, which is then removed as well.
    let packet = photo.packet().replacen(
        "<rdf:Description ",
        r#"<rdf:Description xmlns:exif="http://ns.adobe.com/exif/1.0/" exif:GPSLatitude="51,30N" exif:GPSLongitude="0,7.5W" "#,
        1,
    );
    assert!(packet.contains("51,30N"));
    std::fs::write(photo.raw.with_extension("xmp"), packet).unwrap();
    assert_eq!(photo.shown().gps, Some(gps(51.5, -0.125, None)));
    photo.set(None);
    assert!(!photo.packet().contains("GPSLatitude"));
    assert_eq!(photo.shown(), removed);

    photo.restore(first);
    assert_eq!(photo.shown(), original);
    assert_eq!(load_sidecar(&photo.sidecar()).title, "Harbour");
}

#[test]
fn the_altitude_stays_only_with_its_place_and_wrong_places_are_refused() {
    let photo = Photo::new(&exif(&[]));
    photo.set(Some(gps(48.1372, 11.5761, None)));
    assert_eq!(photo.shown().gps, Some(gps(48.1372, 11.5761, Some(519.5))));
    photo.set(Some(gps(48.2, 11.5761, None)));
    assert_eq!(photo.shown().gps, Some(gps(48.2, 11.5761, None)));
    // As an .xmp that repeats the GPS of the file.
    photo.set(Some(gps(48.137167, 11.576111, None)));
    assert!(photo.shown().from_file);
    for wrong in [
        gps(90.1, 0.0, None),
        gps(0.0, -180.1, None),
        gps(f64::NAN, 0.0, None),
        gps(1.0, 1.0, Some(f64::INFINITY)),
    ] {
        assert!(block_on(set_location_for_paths(vec![photo.path()], Some(wrong))).is_err());
    }
    assert!(same_place((10.0, 179.99999), (10.0, -179.99999)));
}

#[test]
fn rejecting_a_location_under_the_lock_does_not_create_a_sidecar() {
    let _catalog = index::rapidroom_tests::catalog_guard();
    let _mode = CardMode::off();
    let dir = tempfile::tempdir().unwrap();
    let raw = dir.path().join("new.ARW");
    std::fs::write(&raw, []).unwrap();
    let result = write_if(&raw.to_string_lossy(), &OwnLocation::default(), |_| false).unwrap();
    assert!(result.is_none());
    assert!(!get_primary_sidecar_path(&raw).exists());
}

#[test]
fn a_batch_changes_every_photo_or_none() {
    let photo = Photo::new(&exif(&[]));
    let other = photo.raw.with_file_name("OTHER.ARW");
    std::fs::write(&other, []).unwrap();
    // A folder in the place of the .rrdata cannot be replaced.
    std::fs::create_dir(get_primary_sidecar_path(&other)).unwrap();
    let paths = vec![photo.path(), other.to_string_lossy().into_owned()];
    let original = photo.shown();
    assert!(block_on(set_location_for_paths(paths, Some(gps(1.0, 2.0, None)))).is_err());
    assert_eq!(photo.shown(), original);
}

/// #980
#[test]
fn undo_and_redo_leave_out_photos_and_virtual_copies_deleted_since() {
    let photo = Photo::new(&exif(&[]));
    let gone = photo.raw.with_file_name("GONE.ARW");
    std::fs::write(&gone, []).unwrap();
    let gone_path = gone.to_string_lossy().into_owned();
    let copy = format!("{}?vc=ab12cd", photo.path());
    let copy_sidecar = parse_virtual_path(&copy).1;
    update_sidecar(&copy_sidecar, &photo.raw, |_| {}).unwrap();
    let paths = vec![photo.path(), copy, gone_path.clone()];
    let original = photo.shown();
    let before = block_on(set_location_for_paths(
        paths.clone(),
        Some(gps(1.0, 2.0, None)),
    ))
    .unwrap();
    assert_eq!(before.len(), 3);
    let gone_sidecar = get_primary_sidecar_path(&gone);
    for file in [&gone, &gone_sidecar, &copy_sidecar] {
        std::fs::remove_file(file).unwrap();
    }

    photo.restore(before);
    assert_eq!(photo.shown(), original);
    let redone = block_on(set_location_for_paths(
        paths.clone(),
        Some(gps(1.0, 2.0, None)),
    ));
    assert_eq!(redone.unwrap().len(), 1);
    crate::library::sidecars::update_keyword_metadata_for_paths(&paths, |metadata| {
        metadata.meta.title = "Title".into();
    })
    .unwrap();
    assert_eq!(load_sidecar(&photo.sidecar()).meta.title, "Title");
    // With no photo left nothing is saved, and the app must not show it as saved.
    assert!(
        block_on(set_location_for_paths(
            vec![gone_path],
            Some(gps(1.0, 2.0, None))
        ))
        .is_err()
    );
    assert!(!gone_sidecar.exists() && !copy_sidecar.exists());
}

/// As Lightroom writes it, with the GPS that `MUNICH` has in the file.
const COPY: &str = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description rdf:about="" xmlns:exif="http://ns.adobe.com/exif/1.0/" exif:GPSLatitude="48,8.230000N" exif:GPSLongitude="11,34.566667E"/></rdf:RDF></x:xmpmeta>"#;
const HOUR: std::time::Duration = std::time::Duration::from_secs(3600);

fn write_packet(raw: &Path, packet: &str, time: std::time::SystemTime) {
    let path = raw.with_extension("xmp");
    std::fs::write(&path, packet).unwrap();
    let file = std::fs::File::options().write(true).open(&path).unwrap();
    file.set_modified(time).unwrap();
}

#[test]
fn a_removed_location_does_not_come_back_when_lightroom_repeats_the_files_own() {
    let photo = Photo::new(&exif(&[]));
    let later = std::time::SystemTime::now() + HOUR;
    photo.set(Some(gps(47.0, 11.0, None)));
    photo.set(None);
    write_packet(&photo.raw, COPY, later);
    assert!(photo.shown().removed);
    // Another place is a new one.
    write_packet(&photo.raw, &COPY.replace("48,", "46,"), later + HOUR);
    assert_eq!(photo.shown().gps.map(|gps| gps.lat), Some(46.1371667));
}

#[test]
fn a_location_removed_after_an_older_rrdata_came_back_stays_removed() {
    let photo = Photo::new(&exif(&[]));
    let sidecar = std::fs::read(photo.sidecar()).unwrap();
    photo.set(Some(gps(47.0, 11.0, None)));
    std::fs::write(photo.sidecar(), sidecar).unwrap();
    photo.set(None);
    assert!(photo.shown().removed);
    assert!(!photo.packet().contains("GPSLatitude"));
}

#[test]
fn a_location_removed_without_reading_the_xmp_does_not_come_back_from_it() {
    let photo = Photo::new(&exif(&[]));
    let updating = |on| {
        xmp::configure(&AppSettings {
            enable_xmp_sync: Some(on),
            ..Default::default()
        });
    };
    updating(false);
    let dir = tempfile::tempdir().unwrap();
    let raw = dir.path().join("IMG.ARW");
    std::fs::write(&raw, []).unwrap();
    let old = COPY.replace("48,", "47,");
    write_packet(&raw, &old, std::time::SystemTime::now() - HOUR);
    std::fs::copy(photo.sidecar(), get_primary_sidecar_path(&raw)).unwrap();
    let path = raw.to_string_lossy().into_owned();
    block_on(set_location_for_paths(vec![path.clone()], None)).unwrap();
    updating(true);
    let shown = block_on(load_locations_for_paths(vec![path.clone()])).unwrap();
    assert!(shown[&path].removed, "{shown:?}");
}

#[test]
fn a_location_from_elsewhere_ends_the_removal() {
    let _mode = CardMode::off();
    let dir = tempfile::tempdir().unwrap();
    let raw = dir.path().join("a.ARW");
    std::fs::write(&raw, b"raw").unwrap();
    let sidecar = get_primary_sidecar_path(&raw);
    let removed = r#"{"version":1,"rating":0,"adjustments":null,"cleared":["file_gps","newer"]}"#;
    std::fs::write(&sidecar, removed).unwrap();
    update_sidecar(&sidecar, &raw, |metadata| metadata.meta.rating = 2).unwrap();
    let cleared = load_sidecar(&sidecar).meta.cleared;
    assert_eq!(cleared.iter().filter(|name| *name == FILE_GPS).count(), 1);
    assert!(cleared.contains(&"newer".to_string()));
    update_sidecar(&sidecar, &raw, |metadata| {
        metadata.meta.gps = Some(gps(48.1, 11.5, None))
    })
    .unwrap();
    let cleared = load_sidecar(&sidecar).meta.cleared;
    assert_eq!(cleared, ["newer"]);
}
