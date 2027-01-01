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
