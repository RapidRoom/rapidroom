use super::*;
use crate::library::file_ops::card_mode_test_support::CardMode;
use crate::metadata::rapidroom_location::{FILE_GPS, place_photos, restore_places};
use crate::metadata::sidecar::{ImageMetadata, get_primary_sidecar_path, update_sidecar};
use serde_json::{Value, json};
use std::path::PathBuf;
use tauri::async_runtime::block_on;

const NOON: i64 = 1_730_808_000; // 2024-11-05 12:00:00 UTC

fn map(values: &[(&str, &str)]) -> HashMap<String, String> {
    values
        .iter()
        .map(|(key, value)| (key.to_string(), value.to_string()))
        .collect()
}

fn seconds(
    exif: &[(&str, &str)],
    corrected: Option<&str>,
    shift: i32,
) -> (Option<i64>, Option<i64>) {
    let (utc, wall) = times(&map(exif), corrected, shift);
    (
        utc.map(|utc| utc.timestamp()),
        wall.map(|wall| wall.and_utc().timestamp()),
    )
}

#[test]
fn the_zone_comes_first_then_the_gps_time_and_a_time_corrected_by_hours_is_local() {
    let clock = ("DateTimeOriginal", "2024:11:05 21:00:00");
    let zone = ("OffsetTimeOriginal", "+09:00");
    let gps = [
        ("GPSDateStamp", "2024:11:05"),
        ("GPSTimeStamp", "11:59:30.5"),
    ];
    let nine = NOON + 9 * 3600;
    assert_eq!(seconds(&[clock], None, 0), (None, Some(nine)));
    // iPhone, Pixel and Galaxy; the GPS time is that of the last fix.
    assert_eq!(
        seconds(&[clock, zone, gps[0], gps[1]], None, 0),
        (Some(NOON), Some(nine))
    );
    // Older phones.
    assert_eq!(
        seconds(&[clock, gps[0], gps[1]], None, 0),
        (Some(NOON - 30), Some(nine))
    );
    // A clock that was five minutes slow keeps its zone.
    assert_eq!(
        seconds(&[clock, zone], None, 5),
        (Some(NOON + 300), Some(nine + 300))
    );
    // One hour is the daylight saving time that nobody set: another zone than the recorded one.
    assert_eq!(seconds(&[clock, zone], None, 60), (None, Some(nine + 3600)));
    // Never set to the new country, then corrected in the library.
    let home = [
        ("DateTimeOriginal", "2024:11:05 02:00:00"),
        ("OffsetTimeOriginal", "-10:00"),
    ];
    assert_eq!(seconds(&home, None, 0).0, Some(NOON));
    assert_eq!(seconds(&home, None, 19 * 60), (None, Some(nine)));
    assert_eq!(
        seconds(&home, Some("2024-11-05T21:00:00"), 0),
        (None, Some(nine))
    );
    assert_eq!(
        seconds(&[gps[0], ("GPSTimeStamp", "24:61:00")], None, 0),
        (None, None)
    );
}

fn track(gpx: &str) -> Result<Track, String> {
    let mut track = Track::default();
    read_track(gpx, &mut track).map(|()| track)
}

#[test]
fn gpx_1_0_and_1_1_with_segments_odd_times_and_points_that_do_not_count() {
    let gpx = r#"<?xml version="1.0"?>
<!DOCTYPE gpx [<!ENTITY lol "lol"><!ENTITY file SYSTEM "file:///etc/passwd">]>
<gpx version="1.1" xmlns="http://www.topografix.com/GPX/1/1" xmlns:x="urn:x">
 <metadata><time>2020-01-01T00:00:00Z</time></metadata>
 <wpt lat="1" lon="1"><time>2024-11-05T12:00:00Z</time></wpt>
 <rte><rtept lat="2" lon="2"><time>2024-11-05T12:00:00Z</time></rtept></rte>
 <trk><name>&lol;&file;</name>
  <trkseg>
   <trkpt lat="35.5" lon="139.25"><ele>12.5</ele><time>2024-11-05T12:00:00Z</time>
     <extensions><x:time>2001-01-01T00:00:00Z</x:time></extensions></trkpt>
   <trkpt lat="35.6" lon="139.25"><time>2024-11-05T21:01:00.250+09:00</time><ele>NaN</ele></trkpt>
   <trkpt lat="35.7" lon="139.25"/>
   <trkpt lat="35.7" lon="139.25"><ele>3</ele></trkpt>
   <trkpt lat="95.7" lon="139.25"><time>2024-11-05T12:02:00Z</time></trkpt>
   <trkpt lat="35.7" lon="139.25"><time>&file;</time></trkpt>
  </trkseg>
  <trkseg><trkpt lon="-0.5" lat="-1"><time> 2024-11-05T12:03:00 </time></trkpt></trkseg>
 </trk>
 <trk><trkseg><trkpt lat="1" lon="2"><time>2024-11-05T12:04:00Z</time></trkpt></trkseg></trk>
</gpx>"#;
    let read = track(gpx).unwrap();
    assert_eq!(
        read.points,
        [
            (NOON, 35.5, 139.25, Some(12.5), 1),
            (NOON + 60, 35.6, 139.25, None, 1),
            (NOON + 180, -1.0, -0.5, None, 2),
            (NOON + 240, 1.0, 2.0, None, 3),
        ]
    );
    assert_eq!(read.left_out, 4);

    let old = r#"<g:gpx version="1.0" xmlns:g="http://www.topografix.com/GPX/1/0"><g:trk><g:trkseg>
        <g:trkpt lat="3" lon="4"><g:time>2024-11-05T12:00:00Z</g:time><g:speed>1</g:speed></g:trkpt>
        <g:trkpt lat="5" lon="6"><g:time>2024-11-05T12:0"#;
    assert_eq!(
        track(old).unwrap().points,
        [(NOON, 3.0, 4.0, None, 1)],
        "the recorder was switched off in the middle of a point"
    );
    // A recorder that loses power stops anywhere, also inside a tag.
    for end in [
        "<g:tim",
        "<g:time>2024-11-05T12:0</g:ti",
        "<g:name a=\"",
        "<!-- ",
    ] {
        let whole = old.trim_end_matches("<g:time>2024-11-05T12:0");
        let cut = format!("{whole}{end}");
        assert_eq!(track(&cut).unwrap().points.len(), 1, "{end}");
    }
    assert!(track("<gpx").is_err());
    // Without a fix, some loggers write zeros.
    let zero = "<gpx><trkpt lat=\"0.0\" lon=\"-0\"><time>2024-11-05T12:00:00Z</time></trkpt></gpx>";
    assert_eq!(
        track(zero).unwrap(),
        Track {
            points: vec![],
            left_out: 1
        }
    );
    assert!(track("<kml><trkpt lat=\"1\" lon=\"2\"/></kml>").is_err());
    assert!(track("").is_err());
}

#[test]
fn several_files_keep_their_segments_apart_and_other_encodings_are_read() {
    let dir = tempfile::tempdir().unwrap();
    let gpx = |lat: f64| {
        format!(
            "<gpx><trk><trkseg><trkpt lat=\"{lat}\" lon=\"1\"><time>2024-11-05T12:00:00Z</time>\
             </trkpt></trkseg></trk></gpx>"
        )
    };
    let (one, two) = (dir.path().join("1.gpx"), dir.path().join("2.gpx"));
    // A name in Latin-1, as older programs wrote it.
    let mut latin = gpx(1.0)
        .replace("<trk>", "<trk><name>M?nchen</name>")
        .into_bytes();
    let letter = latin.iter().position(|byte| *byte == b'?').unwrap();
    latin[letter] = 0xFC;
    std::fs::write(&one, latin).unwrap();
    let wide: Vec<u8> = format!("\u{feff}{}", gpx(2.0))
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    std::fs::write(&two, wide).unwrap();
    let names: Vec<String> = [&one, &two]
        .map(|p| p.to_string_lossy().into_owned())
        .into();
    let read = read_tracks(&names).unwrap();
    assert_eq!(
        read.points,
        [(NOON, 1.0, 1.0, None, 1), (NOON, 2.0, 1.0, None, 2)]
    );
    let gone = read_tracks(&[dir.path().join("3.gpx").to_string_lossy().into_owned()]);
    assert!(gone.unwrap_err().starts_with("3.gpx: "));
}

#[test]
fn a_hundred_thousand_points_are_read_quickly() {
    let point = |i: i64| {
        let time = DateTime::from_timestamp(NOON + i, 0).unwrap();
        format!(
            "<trkpt lat=\"{}\" lon=\"139.7\"><ele>1</ele><time>{}</time></trkpt>\n",
            35.0 + i as f64 * 1e-6,
            time.format("%Y-%m-%dT%H:%M:%SZ")
        )
    };
    let gpx = format!(
        "<gpx><trk><trkseg>{}</trkseg></trk></gpx>",
        (0..100_000).map(point).collect::<String>()
    );
    let start = std::time::Instant::now();
    assert_eq!(track(&gpx).unwrap().points.len(), 100_000);
    // 0.1 s in a release build; this is for a busy computer and a test build.
    assert!(start.elapsed().as_secs() < 20, "{:?}", start.elapsed());
}

fn photo(dir: &Path, name: &str, exif: &[(&str, &str)]) -> PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, "photo").unwrap();
    update_sidecar(&get_primary_sidecar_path(&path), &path, |metadata| {
        metadata.exif = Some(map(exif));
    })
    .unwrap();
    path
}

const PLACE: [(&str, &str); 4] = [
    ("GPSLatitude", "48 deg 8 min 13.8 sec"),
    ("GPSLatitudeRef", "N"),
    ("GPSLongitude", "11 deg 34 min 34 sec"),
    ("GPSLongitudeRef", "E"),
];

#[test]
fn only_a_place_in_the_file_counts_as_known_and_looking_writes_nothing() {
    let _card = CardMode::off();
    let dir = tempfile::tempdir().unwrap();
    let phone = photo(dir.path(), "phone.jpg", &PLACE);
    let hidden = photo(dir.path(), "hidden.jpg", &PLACE);
    let camera = photo(
        dir.path(),
        "camera.ARW",
        &[("DateTimeOriginal", "2024:11:05 12:00:00")],
    );
    let clip = photo(
        dir.path(),
        "clip.MP4",
        &[("DateTimeOriginal", "2024:11:05 12:00:00")],
    );
    let set = |path: &PathBuf, change: &dyn Fn(&mut ImageMetadata)| {
        update_sidecar(&get_primary_sidecar_path(path), path, change).unwrap();
    };
    let munich = Gps {
        lat: 1.0,
        lon: 2.0,
        alt: None,
    };
    set(&hidden, &|m| m.meta.cleared = vec![FILE_GPS.into()]);
    set(&camera, &|m| m.meta.gps = Some(munich.clone()));
    let names = || {
        let mut names: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        names.sort();
        names
    };
    let before = names();
    let read = |path: &PathBuf, is_source| moment(&path.to_string_lossy(), is_source, None);
    assert!(read(&phone, true).in_file && read(&phone, true).gps.is_some());
    assert!(!read(&hidden, true).in_file && read(&hidden, true).gps.is_none());
    assert!(read(&hidden, false).is_removed && !read(&phone, false).is_removed);
    let camera = read(&camera, false);
    assert_eq!((camera.in_file, camera.gps), (false, Some(munich)));
    assert_eq!((camera.utc, camera.clock), (None, Some(NOON)));
    assert!(read(&dir.path().join("gone.jpg"), true).is_away);
    assert_eq!(read(&clip, false).clock, None, "a clip's time can be UTC");
    assert_eq!(names(), before);
}

#[test]
fn photos_below_a_folder_without_hidden_ones_and_bins() {
    let dir = tempfile::tempdir().unwrap();
    for name in [
        "100/a.HEIC",
        "b.jpg",
        "b.mov",
        "notes.txt",
        ".c.jpg",
        ".trashed/d.jpg",
        "#recycle/e.jpg",
        "@eaDir/f.jpg",
    ] {
        let path = dir.path().join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, "x").unwrap();
    }
    let found = photos_below(dir.path()).unwrap();
    let names: Vec<_> = found
        .iter()
        .map(|path| Path::new(path).strip_prefix(dir.path()).unwrap())
        .collect();
    assert_eq!(names, [Path::new("100/a.HEIC"), Path::new("b.jpg")]);
    assert!(photos_below(&dir.path().join("gone")).is_err());
}

#[cfg(unix)]
#[test]
fn a_photo_that_cannot_be_opened_is_away_and_not_without_a_time() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("locked.ARW");
    std::fs::write(&path, "photo").unwrap();
    let is_away = || moment(&path.to_string_lossy(), true, None).is_away;
    assert!(!is_away());
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
    assert!(is_away());
}

/// Each photo with its new place and the one that the window showed, as the app sends them.
fn give<const N: usize>(places: [(&PathBuf, Gps, Option<Gps>); N]) -> Value {
    let places: serde_json::Map<String, Value> = places
        .into_iter()
        .map(|(path, gps, seen)| {
            let seen = json!({"gps": seen, "removed": false});
            let name = path.to_string_lossy().into_owned();
            (name, json!({"gps": gps, "seen": seen}))
        })
        .collect();
    let places = serde_json::from_value(places.into()).unwrap();
    serde_json::to_value(block_on(place_photos(places)).unwrap()).unwrap()
}

/// Undo and redo of what `give` answered.
fn step(placed: &Value, from: &str, to: &str) -> Value {
    let photos = placed["before"].as_object().unwrap().keys();
    let steps: serde_json::Map<String, Value> = photos
        .map(|name| {
            let step = json!({"from": placed[from][name], "to": placed[to][name]});
            (name.clone(), step)
        })
        .collect();
    let steps = serde_json::from_value(steps.into()).unwrap();
    serde_json::to_value(block_on(restore_places(steps)).unwrap()).unwrap()
}

#[test]
fn a_place_that_changed_since_is_left_alone_by_apply_undo_and_redo() {
    let _catalog = crate::catalog::index::rapidroom_tests::catalog_guard();
    let _card = CardMode::off();
    let dir = tempfile::tempdir().unwrap();
    let camera = photo(dir.path(), "camera.ARW", &[]);
    let phone = photo(dir.path(), "phone.jpg", &PLACE);
    let name = camera.to_string_lossy().into_owned();
    let sidecar = get_primary_sidecar_path(&camera);
    let at = |lat| Gps {
        lat,
        lon: 2.0,
        alt: None,
    };
    let now = || moment(&name, false, None).gps;
    let from_elsewhere = |lat| {
        update_sidecar(&sidecar, &camera, |metadata| {
            metadata.meta.gps = Some(at(lat));
        })
        .unwrap();
        std::fs::read(&sidecar).unwrap()
    };

    let newer = from_elsewhere(1.0);
    let placed = give([(&camera, at(2.0), None)]);
    assert_eq!(placed["changed"], json!([name]));
    assert_eq!(placed["before"], json!({}));
    assert_eq!(std::fs::read(&sidecar).unwrap(), newer, "not even written");

    // What another program rounded, and the GPS of the file, are what the window showed.
    let placed = give([(&camera, at(2.0), Some(at(1.000_004)))]);
    assert_eq!(now(), Some(at(2.0)));
    let seen = exif_gps(&map(&PLACE));
    assert_eq!(give([(&phone, at(5.0), seen)])["changed"], json!([]));

    // It can even be the old place again. Undo did not put it there and must not offer Redo.
    let newer = from_elsewhere(1.0);
    assert_eq!(step(&placed, "after", "before")["changed"], json!([name]));
    assert_eq!(std::fs::read(&sidecar).unwrap(), newer);
    let newer = from_elsewhere(3.0);
    assert_eq!(step(&placed, "after", "before")["changed"], json!([name]));
    assert_eq!(std::fs::read(&sidecar).unwrap(), newer);
    from_elsewhere(2.0);
    assert_eq!(step(&placed, "after", "before")["restored"], json!([name]));
    assert_eq!(now(), Some(at(1.0)));
    let newer = from_elsewhere(4.0);
    assert_eq!(step(&placed, "before", "after")["changed"], json!([name]));
    assert_eq!(std::fs::read(&sidecar).unwrap(), newer);

    // Taken away here or elsewhere meanwhile: not the same as never having had one.
    update_sidecar(&sidecar, &camera, |metadata| {
        metadata.meta.gps = None;
        metadata.meta.cleared = vec![FILE_GPS.to_string()];
    })
    .unwrap();
    assert_eq!(give([(&camera, at(2.0), None)])["changed"], json!([name]));
    assert_eq!(now(), None);
}

#[test]
fn a_source_gives_the_place_in_its_file_and_not_the_one_set_by_hand() {
    let _card = CardMode::off();
    let dir = tempfile::tempdir().unwrap();
    let phone = photo(dir.path(), "phone.jpg", &PLACE);
    let by_hand = Gps {
        lat: 1.0,
        lon: 2.0,
        alt: None,
    };
    update_sidecar(&get_primary_sidecar_path(&phone), &phone, |metadata| {
        metadata.meta.gps = Some(by_hand.clone());
    })
    .unwrap();
    let read = |is_source| moment(&phone.to_string_lossy(), is_source, None);
    assert!(read(true).in_file);
    assert_eq!(read(true).gps, exif_gps(&map(&PLACE)));
    assert_eq!(read(false).gps, Some(by_hand));
}

#[cfg(unix)]
#[test]
fn one_photo_that_cannot_be_saved_keeps_no_other_from_its_place() {
    use std::os::unix::fs::PermissionsExt;
    // In this order, like the location tests: the other way round, both can wait forever.
    let _catalog = crate::catalog::index::rapidroom_tests::catalog_guard();
    let _card = CardMode::off();
    let dir = tempfile::tempdir().unwrap();
    let locked = dir.path().join("locked");
    std::fs::create_dir(&locked).unwrap();
    let (good, bad) = (
        photo(dir.path(), "good.ARW", &[]),
        photo(&locked, "bad.ARW", &[]),
    );
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o555)).unwrap();
    let name = |path: &PathBuf| path.to_string_lossy().into_owned();
    let place = |lat| Gps {
        lat,
        lon: 139.7,
        alt: Some(3.0),
    };
    update_sidecar(&get_primary_sidecar_path(&good), &good, |metadata| {
        metadata.meta.gps = Some(place(1.0));
    })
    .unwrap();
    let placed = give([
        (&good, place(35.123_456_78), Some(place(1.0))),
        (&bad, place(36.0), None),
    ]);
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(placed["unsaved"][0]["path"], name(&bad));
    assert_eq!(placed["before"].as_object().unwrap().len(), 1);
    let at = |path: &PathBuf| moment(&name(path), false, None).gps;
    assert_eq!(at(&good), Some(place(35.123_456_8)));
    assert_eq!(at(&bad), None);

    step(&placed, "after", "before");
    assert_eq!(
        at(&good),
        Some(place(1.0)),
        "what was there before \"Replace\""
    );
}
