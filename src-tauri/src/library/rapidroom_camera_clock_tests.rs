use super::*;
use crate::library::batch_rename::{RenameOptions, plan_rename};
use crate::library::file_ops::{ImportSettings, generate_filename_for_sidecar};
use crate::library::rapidroom_card_clips::with_camera_date;
use crate::library::rapidroom_file_ops::import_source;
use little_exif::exif_tag::ExifTag;
use little_exif::metadata::Metadata;

const NAME: &str = "{YYYY}{MM}{DD}_{hh}{mm}{ss}";

/// Runs the test again in a process of its own, on a computer in Hawaii.
fn is_in_hawaii(test: &str) -> bool {
    const HAWAII: &str = "HST10";
    if std::env::var("TZ").as_deref() == Ok(HAWAII) {
        let ahead = chrono::Local::now().offset().local_minus_utc();
        assert_eq!(ahead, -10 * 3600);
        return true;
    }
    let module = &module_path!()["rapidraw_lib::".len()..];
    let result = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", &format!("{module}::{test}")])
        .env("TZ", HAWAII)
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&result.stdout);
    assert!(result.status.success(), "{text}");
    assert!(text.contains("1 passed"), "{text}");
    false
}

fn photo(folder: &Path, name: &str, date: &str, zone: Option<&str>) -> PathBuf {
    let path = folder.join(name);
    image::RgbImage::new(8, 6).save(&path).unwrap();
    let mut metadata = Metadata::new();
    metadata.set_tag(ExifTag::DateTimeOriginal(date.into()));
    if let Some(zone) = zone {
        metadata.set_tag(ExifTag::OffsetTimeOriginal(zone.into()));
    }
    metadata.write_to_file(&path).unwrap();
    path
}

fn import(source: &Path, library: &Path) -> PathBuf {
    let settings = ImportSettings {
        filename_template: NAME.into(),
        organize_by_date: true,
        date_folder_format: "YYYY-MM-DD".into(),
        delete_after_import: false,
    };
    let destination = library.to_string_lossy();
    import_source(&source.to_string_lossy(), 0, 1, &destination, &settings).unwrap();
    let mut files = walkdir::WalkDir::new(library)
        .into_iter()
        .map(Result::unwrap)
        .filter(|entry| entry.file_type().is_file())
        .map(|entry| entry.into_path())
        .filter(|path| path.extension() == source.extension());
    let imported = files.next().unwrap();
    assert_eq!(files.next(), None);
    imported
}

fn renamed(paths: &[&Path], template: &str) -> Vec<String> {
    let paths: Vec<String> = paths
        .iter()
        .map(|path| path.to_string_lossy().into_owned())
        .collect();
    let plan = plan_rename(&paths, template, &RenameOptions::default()).unwrap();
    assert_eq!(plan.preview.errors, Vec::<String>::new());
    let name = |path: &str| Path::new(path).file_name()?.to_str().map(String::from);
    let entries = plan.preview.entries.iter();
    entries.map(|entry| name(&entry.to).unwrap()).collect()
}

#[test]
fn folders_and_names_show_the_clock_of_the_camera() {
    if !is_in_hawaii("folders_and_names_show_the_clock_of_the_camera") {
        return;
    }
    // Japan, London in winter, and a camera that stores no time zone.
    for zone in [Some("+09:00"), Some("+00:00"), None] {
        let dir = tempfile::tempdir().unwrap();
        let source = photo(dir.path(), "DSC00001.jpg", "2025:11:26 08:00:05", zone);
        let library = dir.path().join("library");

        let imported = import(&source, &library);
        let expected = library.join("2025-11-26/20251126_080005.jpg");
        assert_eq!(imported, expected, "{zone:?}");

        assert_eq!(renamed(&[&source], NAME), ["20251126_080005.jpg"]);
        let exported = generate_filename_for_sidecar(
            NAME,
            &source,
            &crate::metadata::sidecar::get_primary_sidecar_path(&source),
            1,
            1,
            &name_date_or_legacy(&source),
        );
        assert_eq!(exported, "20251126_080005", "{zone:?}");
        // "Move to Date Folders" leaves the imported photo where it is.
        let shown = displayed_capture(&imported, None).unwrap();
        assert_eq!(shown.wall.date().to_string(), "2025-11-26", "{zone:?}");
    }
}

#[test]
fn photos_of_two_time_zones_are_numbered_in_the_order_they_were_taken() {
    if !is_in_hawaii("photos_of_two_time_zones_are_numbered_in_the_order_they_were_taken") {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    // One hour before the other, with a later clock.
    let japan = photo(dir.path(), "b.jpg", "2025:11:26 08:00:00", Some("+09:00"));
    let hawaii = photo(dir.path(), "a.jpg", "2025:11:25 14:00:00", Some("-10:00"));
    assert_eq!(
        renamed(&[&hawaii, &japan], "{sequence}_{DD}-{hh}"),
        ["1_26-08.jpg", "2_25-14.jpg"]
    );
}

#[test]
fn a_clip_goes_by_the_clock_in_its_xml_in_the_import_and_in_the_library() {
    if !is_in_hawaii("a_clip_goes_by_the_clock_in_its_xml_in_the_import_and_in_the_library") {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let clip = dir.path().join("C0001.MP4");
    fs::write(&clip, "clip").unwrap();
    let xml = r#"<CreationDate value="2025-11-26T08:00:05+09:00"/>"#;
    fs::write(dir.path().join("C0001M01.XML"), xml).unwrap();
    let library = dir.path().join("library");

    let imported = import(&clip, &library);
    assert_eq!(imported, library.join("2025-11-26/20251126_080005.MP4"));

    // The container has the same moment in UTC, which reads as the day before in Hawaii.
    let container: HashMap<String, String> = HashMap::from([
        ("DateTimeOriginal".into(), "2025:11:25 13:00:05".into()),
        ("Duration".into(), "0:04.00".into()),
    ]);
    let exif = with_camera_date(&imported, container.clone());
    let shown = effective_capture(&exif, None, 0).unwrap();
    assert_eq!(shown.wall.to_string(), "2025-11-26 08:00:05");
    assert_eq!(shown.instant.to_rfc3339(), "2025-11-25T23:00:05+00:00");
    assert_eq!(exif["Duration"], "0:04.00");

    fs::remove_file(imported.with_file_name("20251126_080005M01.XML")).unwrap();
    assert_eq!(with_camera_date(&imported, container.clone()), container);
}

#[test]
fn the_catalog_and_the_library_read_the_date_of_an_avchd_clip() {
    if !is_in_hawaii("the_catalog_and_the_library_read_the_date_of_an_avchd_clip") {
        return;
    }
    if crate::video::libav::get().is_none() {
        eprintln!("skipped: the FFmpeg libraries are not available");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let clip = dir.path().join("00000.MTS");
    let recorded = include_bytes!("../../tests/fixtures/card-clips/avchd.m2ts");
    fs::write(&clip, recorded).unwrap();

    let info = crate::video::ffmpeg::probe(&clip).unwrap();
    assert_eq!(info.captured.as_deref(), Some("2024:05:03 00:00:01"));
    assert_eq!(info.exif["OffsetTimeOriginal"], "+09:00");
    let named = name_date_or_legacy(&clip);
    assert_eq!(named.to_rfc3339(), "2024-05-03T00:00:01+09:00");
}

/// A clip with the time of its container and the EXIF dates that its camera put next to it.
fn movie(path: &Path, container: &str, exif_dates: &[&str]) {
    movie_of(path, container, 0, exif_dates);
}

fn movie_of(path: &Path, container: &str, seconds_long: u32, exif_dates: &[&str]) {
    let atom = |kind: &[u8; 4], body: &[u8]| {
        let size = u32::try_from(body.len() + 8).unwrap().to_be_bytes();
        [&size[..], kind, body].concat()
    };
    let time = |text| DateTime::parse_from_rfc3339(text).unwrap().timestamp();
    let seconds = u32::try_from(time(container) - time("1904-01-01T00:00:00Z")).unwrap();
    let mut header = vec![0; 100];
    header[4..8].copy_from_slice(&seconds.to_be_bytes());
    header[12..16].copy_from_slice(&1000u32.to_be_bytes());
    header[16..20].copy_from_slice(&(seconds_long * 1000).to_be_bytes());
    let thumbnail = [b"\xff\xd8\xff\xe1", exif_dates.join("\0").as_bytes()].concat();
    let thumbnail = atom(b"CNTH", &atom(b"CNDA", &thumbnail));
    let movie = [atom(b"udta", &thumbnail), atom(b"mvhd", &header)].concat();
    let clip = [
        atom(b"ftyp", b"qt  "),
        atom(b"mdat", &[7; 64]),
        atom(b"moov", &movie),
    ];
    fs::write(path, clip.concat()).unwrap();
}

/// Issue #1157. Container and EXIF as in a clip of a Canon PowerShot ELPH 100 HS, which writes its own
/// clock into both, and as a camera set to Japan writes them that keeps to the standard.
#[test]
fn a_clip_goes_by_the_clock_that_its_camera_wrote_into_it() {
    if !is_in_hawaii("a_clip_goes_by_the_clock_that_its_camera_wrote_into_it") {
        return;
    }
    for (container, camera, named, instant, zone) in [
        (
            "2012-03-10T08:44:13Z",
            "2012:03:10 08:44:13",
            "2012-03-10/20120310_084413.MOV",
            "2012-03-10T18:44:13+00:00",
            None,
        ),
        // The container has the time of the end, eleven seconds later (as in a Nikon D5200's clip).
        (
            "2012-03-13T04:00:12Z",
            "2012:03:13 04:00:01",
            "2012-03-13/20120313_040001.MOV",
            "2012-03-13T14:00:01+00:00",
            None,
        ),
        (
            "2025-11-25T23:00:05Z",
            "2025:11:26 08:00:05",
            "2025-11-26/20251126_080005.MOV",
            "2025-11-25T23:00:05+00:00",
            Some("+09:00"),
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let clip = dir.path().join("MVI_0001.MOV");
        movie(&clip, container, &[camera, camera]);
        let library = dir.path().join("library");
        let imported = import(&clip, &library);
        assert_eq!(imported, library.join(named));

        let exif = with_camera_date(&imported, HashMap::new());
        assert_eq!(exif.get("OffsetTimeOriginal").map(String::as_str), zone);
        let shown = effective_capture(&exif, None, 0).unwrap();
        assert_eq!(shown.instant.to_rfc3339(), instant);
    }
}

#[test]
fn a_date_in_a_clip_that_may_be_another_moment_changes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let clip = dir.path().join("MVI_0001.MOV");
    let container = HashMap::from([("DateTimeOriginal".to_string(), "as it was".to_string())]);
    for dates in [
        &[][..],
        &["2012:03:12 08:44:13"],
        &["2012:03:10 08:44:13", "2012:03:10 12:44:13"],
        &["2012:13:41 08:44:13"],
    ] {
        movie(&clip, "2012-03-10T08:44:13Z", dates);
        let exif = with_camera_date(&clip, container.clone());
        assert_eq!(exif, container, "{dates:?}");
    }
    for broken in [&b""[..], b"\0\0\0\x10moov\0\0\0\x08mvhd", b"RIFF"] {
        fs::write(&clip, broken).unwrap();
        assert_eq!(with_camera_date(&clip, container.clone()), container);
    }
}

/// A photo that 2.9 put into the folder of this computer's day, imported again.
#[test]
fn a_photo_in_the_folder_of_the_local_day_is_not_imported_again() {
    use crate::library::file_transfer::{copy_bytes, hash_file};
    use crate::library::import_index::{ImportIndex, check_already_imported_in, head_hash};
    use crate::library::rapidroom_import_batch::{ImportStep, run_import_batch};
    if !is_in_hawaii("a_photo_in_the_folder_of_the_local_day_is_not_imported_again") {
        return;
    }
    for (zone, card_dialog, with_index) in [
        (Some("+09:00"), false, true),
        (None, false, true),
        (Some("+09:00"), true, true),
        (Some("+09:00"), true, false),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let card = dir.path().join("card");
        let library = dir.path().join("library");
        fs::create_dir(&card).unwrap();
        let source = photo(&card, "DSC00001.jpg", "2025:11:26 08:00:05", zone);
        let old = library.join(if zone.is_some() {
            "2025-11-25"
        } else {
            "2025-11-26"
        });
        fs::create_dir_all(&old).unwrap();
        let archived = old.join("DSC00001.jpg");
        fs::copy(&source, &archived).unwrap();
        let index = ImportIndex::open(&dir.path().join("index.db")).unwrap();
        let (head, full) = (head_hash(&source).unwrap(), hash_file(&source).unwrap());
        let size = fs::metadata(&source).unwrap().len();
        index
            .record(size, &head, &full, "DSC00001.jpg", &archived)
            .unwrap();

        let sources = [source.clone()];
        let checks = check_already_imported_in(&index, &sources, Some(&library));
        assert!(checks[0].archived_as.is_some(), "the card dialog knows it");

        let summary = run_import_batch(
            &[source.to_string_lossy().into_owned()],
            &library.to_string_lossy(),
            &ImportSettings {
                filename_template: "{original_filename}".into(),
                organize_by_date: true,
                date_folder_format: "YYYY-MM-DD".into(),
                delete_after_import: false,
            },
            card_dialog.then_some(card.as_path()),
            card_dialog,
            &mut ImportStep {
                index: with_index.then_some(&index),
                copy: &mut copy_bytes,
                trash: &mut |_| Ok(()),
                in_library: false,
            },
            &mut |_, _| {},
            None,
        );
        let twice = library.join("2025-11-26/DSC00001.jpg").exists() && archived.exists();
        let again = zone.is_some() && !with_index;
        assert_eq!(
            summary.completed == 1,
            again,
            "{zone:?} {card_dialog} {with_index}"
        );
        assert_eq!(twice && zone.is_some(), again);
    }
}

/// A clip that 2.10 put into the folder of the day before, imported again.
#[test]
fn a_clip_in_the_folder_of_the_wrong_day_is_not_imported_again() {
    use crate::library::file_transfer::{copy_bytes, hash_file};
    use crate::library::import_index::{ImportIndex, head_hash};
    use crate::library::rapidroom_import_batch::{ImportStep, run_import_batch};
    if !is_in_hawaii("a_clip_in_the_folder_of_the_wrong_day_is_not_imported_again") {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let library = dir.path().join("library");
    let source = dir.path().join("MVI_0001.MOV");
    movie(&source, "2012-03-10T08:44:13Z", &["2012:03:10 08:44:13"]);
    let archived = library.join("2012-03-09/MVI_0001.MOV");
    fs::create_dir_all(archived.parent().unwrap()).unwrap();
    fs::copy(&source, &archived).unwrap();
    let index = ImportIndex::open(&dir.path().join("index.db")).unwrap();
    let (head, full) = (head_hash(&source).unwrap(), hash_file(&source).unwrap());
    let size = fs::metadata(&source).unwrap().len();
    index
        .record(size, &head, &full, "MVI_0001.MOV", &archived)
        .unwrap();

    let summary = run_import_batch(
        &[source.to_string_lossy().into_owned()],
        &library.to_string_lossy(),
        &ImportSettings {
            filename_template: "{original_filename}".into(),
            organize_by_date: true,
            date_folder_format: "YYYY-MM-DD".into(),
            delete_after_import: false,
        },
        None,
        false,
        &mut ImportStep {
            index: Some(&index),
            copy: &mut copy_bytes,
            trash: &mut |_| Ok(()),
            in_library: false,
        },
        &mut |_, _| {},
        None,
    );
    assert_eq!((summary.completed, summary.errors), (0, vec![]));
    assert!(!library.join("2012-03-10").exists());
}

/// The container of a Nikon D5200 has the camera's own time at the end of the clip.
#[test]
fn a_long_clip_gets_no_time_zone_from_its_length() {
    let dir = tempfile::tempdir().unwrap();
    let clip = dir.path().join("DSC_0001.MOV");
    for (container, zone) in [
        ("2025-03-13T05:00:20Z", None),
        ("2025-03-12T19:00:01Z", Some("+09:00")),
    ] {
        movie_of(&clip, container, 3619, &["2025:03:13 04:00:01"]);
        let exif = with_camera_date(&clip, HashMap::new());
        assert_eq!(exif["DateTimeOriginal"], "2025:03:13 04:00:01");
        assert_eq!(exif.get("OffsetTimeOriginal").map(String::as_str), zone);
    }
}

/// A phone clip from Japan, with Apple's own date. 2.9 put it into the folder of this computer's day.
/// An exported one has the time of the export in its container.
#[test]
fn a_phone_clip_in_the_folder_of_the_local_day_is_not_imported_again() {
    use crate::library::file_transfer::hash_file;
    use crate::library::import_index::{ImportIndex, head_hash};
    use crate::library::rapidroom_import_batch::find_in_folder_of_local_day;
    if !is_in_hawaii("a_phone_clip_in_the_folder_of_the_local_day_is_not_imported_again") {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let library = dir.path().join("library");
    let settings = ImportSettings {
        filename_template: "{original_filename}".into(),
        organize_by_date: true,
        date_folder_format: "YYYY-MM-DD".into(),
        delete_after_import: false,
    };
    let index = ImportIndex::open(&dir.path().join("index.db")).unwrap();
    let capture = DateTime::parse_from_rfc3339("2025-11-26T08:00:05+09:00").unwrap();
    for (name, container) in [
        ("ORIGINAL.MOV", "2025-11-25T23:00:05Z"),
        ("EXPORTED.MOV", "2025-12-20T20:00:00Z"),
    ] {
        let source = dir.path().join(name);
        movie(&source, container, &[]);
        let archived = library.join("2025-11-25").join(name);
        fs::create_dir_all(archived.parent().unwrap()).unwrap();
        fs::copy(&source, &archived).unwrap();
        let (head, full) = (head_hash(&source).unwrap(), hash_file(&source).unwrap());
        let size = fs::metadata(&source).unwrap().len();
        index.record(size, &head, &full, name, &archived).unwrap();
        let destination = library.to_string_lossy();
        assert!(
            find_in_folder_of_local_day(
                &source,
                Some(capture),
                &destination,
                &settings,
                Some(&index)
            )
            .is_some(),
            "{name}"
        );
    }
}
