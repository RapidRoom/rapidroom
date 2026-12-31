use super::*;
use crate::library::file_ops::ImportSettings;
use crate::library::file_transfer::{
    TransferOutcome, TransferSummary, copy_bytes, hash_file_until, transfer,
};
use crate::library::import_index::{CardFileKind, ImportIndex, check_already_imported_in};
use crate::library::import_plan::plan_destinations;
use crate::library::rapidroom_card_files::read_card;
use crate::library::rapidroom_import_batch::{ImportStep, run_import_batch};
use chrono::Local;

const AVCHD: &[u8] = include_bytes!("../../tests/fixtures/card-clips/avchd.m2ts");
const RECORDED: &str = "2024-05-03T14:22:31+09:00";

fn utc(date: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(date).unwrap().into()
}

fn put(root: &Path, files: &[&str]) {
    for file in files {
        let path = root.join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, file).unwrap();
    }
}

fn sony_xml(date: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<NonRealTimeMeta xmlns="urn:schemas-professionalDisc:nonRealTimeMeta:ver.2.20" lastUpdate="{date}">
	<Duration value="250"/>
	<CreationDate value="{date}"/>
	<Device manufacturer="Sony" modelName="ILCE-7CM2" serialNo="4294967295"/>
</NonRealTimeMeta>
"#
    )
}

/// Everything a Sony camera writes: photos, an XAVC S clip and an AVCHD clip.
fn sony_card(card: &Path) {
    put(
        card,
        &[
            "DCIM/100MSDCF/DSC00001.ARW",
            "DCIM/100MSDCF/DSC00001.JPG",
            "PRIVATE/SONY/SONYCARD.IND",
            "PRIVATE/M4ROOT/MEDIAPRO.XML",
            "PRIVATE/M4ROOT/STATUS.BIN",
            "PRIVATE/M4ROOT/CLIP/._C0001.MP4",
            "PRIVATE/M4ROOT/CLIP/C0001.MP4",
            "PRIVATE/M4ROOT/SUB/._C0001S03.MP4",
            "PRIVATE/M4ROOT/SUB/C0001S03.MP4",
            "PRIVATE/M4ROOT/SUB/C0001S03.XML",
            "PRIVATE/M4ROOT/THMBNL/C0001T01.JPG",
            "PRIVATE/AVCHD/AVCHDTN/THUMB.TDT",
            "PRIVATE/AVCHD/BDMV/INDEX.BDM",
            "PRIVATE/AVCHD/BDMV/CLIPINF/00000.CPI",
            "PRIVATE/AVCHD/BDMV/PLAYLIST/00000.MPL",
            "PRIVATE/AVCHD/BDMV/STREAM/00000.MTS",
        ],
    );
    fs::write(
        card.join("PRIVATE/M4ROOT/CLIP/C0001M01.XML"),
        sony_xml(RECORDED),
    )
    .unwrap();
    fs::write(card.join("PRIVATE/AVCHD/BDMV/STREAM/00000.MTS"), AVCHD).unwrap();
}

fn listed(card: &Path) -> Vec<(String, CardFileKind)> {
    read_card(card)
        .photos
        .into_iter()
        .map(|file| {
            let path = Path::new(&file.path).strip_prefix(card).unwrap();
            (path.to_string_lossy().into_owned(), file.kind)
        })
        .collect()
}

#[test]
fn a_sony_card_lists_its_photos_and_clips_and_none_of_its_own_files() {
    let root = tempfile::tempdir().unwrap();
    sony_card(root.path());
    let expected = [
        ("DCIM/100MSDCF/DSC00001.ARW", CardFileKind::Raw),
        ("DCIM/100MSDCF/DSC00001.JPG", CardFileKind::Image),
        ("PRIVATE/AVCHD/BDMV/STREAM/00000.MTS", CardFileKind::Video),
        ("PRIVATE/M4ROOT/CLIP/C0001.MP4", CardFileKind::Video),
    ]
    .map(|(path, kind)| (path.to_string(), kind));
    assert_eq!(listed(root.path()), expected);
    assert_eq!(read_card(root.path()).stays.proxies, 1);

    // A card that only holds clips is a card too.
    fs::remove_dir_all(root.path().join("DCIM")).unwrap();
    assert_eq!(listed(root.path()), expected[2..]);
}

#[test]
fn clips_in_the_photo_folders_and_in_a_plain_folder_are_listed() {
    let root = tempfile::tempdir().unwrap();
    put(
        root.path(),
        &[
            "DCIM/100CANON/MVI_0002.MP4",
            "DCIM/100GOPRO/GX010003.LRV",
            "DCIM/100GOPRO/GX010003.MP4",
            "Backup/OLD.MOV",
        ],
    );
    let names = |found: Vec<(String, CardFileKind)>| -> Vec<String> {
        found.into_iter().map(|(path, _)| path).collect()
    };
    assert_eq!(
        names(listed(root.path())),
        ["DCIM/100CANON/MVI_0002.MP4", "DCIM/100GOPRO/GX010003.MP4"]
    );
    assert_eq!(names(listed(&root.path().join("Backup"))), ["OLD.MOV"]);
}

#[test]
fn an_avchd_clip_tells_when_it_was_recorded() {
    let root = tempfile::tempdir().unwrap();
    let clip = root.path().join("00000.MTS");
    let date_of = |bytes: &[u8]| {
        fs::write(&clip, bytes).unwrap();
        avchd_date(&clip).map(|date| date.to_rfc3339())
    };
    // The date ExifTool reads from this file.
    assert_eq!(date_of(AVCHD).unwrap(), "2024-05-03T00:00:01+09:00");
    let without_time_codes: Vec<u8> = AVCHD
        .chunks(192)
        .flat_map(|packet| packet[4..].to_vec())
        .collect();
    assert_eq!(
        date_of(&without_time_codes).unwrap(),
        "2024-05-03T00:00:01+09:00"
    );

    let zone = AVCHD.windows(4).position(|w| w == b"MDPM").unwrap() + 6;
    let mut changed = AVCHD.to_vec();
    // New York in summer.
    changed[zone] = 0x40 | 0x20 | (5 << 1);
    assert_eq!(date_of(&changed).unwrap(), "2024-05-03T00:00:01-04:00");
    changed[zone + 3] = 0x13;
    assert_eq!(date_of(&changed), None, "there is no month 13");
    assert_eq!(date_of(&AVCHD[..700]), None);
    assert_eq!(date_of(b""), None);
}

#[test]
fn a_clip_without_a_date_has_the_time_of_the_file_on_the_card() {
    // Loads FFmpeg the way the tests of its read errors need it.
    let _video = crate::video::libav::tests::lock();
    let root = tempfile::tempdir().unwrap();
    let clip = root.path().join("C0001.MP4");
    fs::write(&clip, b"clip").unwrap();
    let finished = utc("2024-05-03T05:30:00Z");
    let file = fs::File::options().write(true).open(&clip).unwrap();
    file.set_modified(finished.into()).unwrap();
    assert_eq!(clip_capture_time(&clip), Some(finished));

    fs::write(root.path().join("C0001M01.XML"), "not from a camera").unwrap();
    assert_eq!(clip_capture_time(&clip), Some(finished));
    fs::write(root.path().join("C0001M01.XML"), sony_xml(RECORDED)).unwrap();
    assert_eq!(clip_capture_time(&clip), Some(utc(RECORDED)));
}

struct Import {
    summary: TransferSummary,
    removed: Vec<PathBuf>,
}

fn import(card: &Path, library: &Path, index: &ImportIndex, template: &str) -> Import {
    let clips: Vec<String> = read_card(card)
        .photos
        .into_iter()
        .filter(|file| file.kind == CardFileKind::Video)
        .map(|file| file.path)
        .collect();
    let mut removed = Vec::new();
    let summary = run_import_batch(
        &clips,
        &library.to_string_lossy(),
        &ImportSettings {
            filename_template: template.into(),
            organize_by_date: true,
            date_folder_format: "YYYY-MM-DD".into(),
            delete_after_import: true,
        },
        Some(card),
        false,
        &mut ImportStep {
            index: Some(index),
            copy: &mut copy_bytes,
            trash: &mut |path| {
                removed.push(path.strip_prefix(card).unwrap().to_path_buf());
                Ok(())
            },
            in_library: false,
        },
        &mut |_, _| {},
    );
    Import { summary, removed }
}

#[test]
fn clips_are_imported_with_their_xml_by_the_rules_for_photos() {
    let root = tempfile::tempdir().unwrap();
    let (card, library) = (root.path().join("card"), root.path().join("library"));
    sony_card(&card);
    let folder = |date: DateTime<Utc>| {
        library.join(date.with_timezone(&Local).format("%Y-%m-%d").to_string())
    };
    let xavc = folder(utc(RECORDED));
    let avchd = folder(utc("2024-05-03T00:00:01+09:00"));
    // Another clip already has the name: the clip and its .XML get the same new one.
    put(&xavc, &["trip-C0001.MP4"]);
    let index = ImportIndex::open(&root.path().join("app/import_index.db")).unwrap();

    let done = import(&card, &library, &index, "trip-{original_filename}");

    assert_eq!(done.summary.errors, Vec::<String>::new());
    assert_eq!((done.summary.completed, done.summary.renamed), (2, 1));
    let clip = xavc.join("trip-C0001-2.MP4");
    assert_eq!(fs::read(&clip).unwrap(), b"PRIVATE/M4ROOT/CLIP/C0001.MP4");
    assert_eq!(
        fs::read_to_string(xavc.join("trip-C0001-2M01.XML")).unwrap(),
        sony_xml(RECORDED)
    );
    assert_eq!(fs::read(avchd.join("trip-00000.MTS")).unwrap(), AVCHD);
    let modified: DateTime<Utc> = fs::metadata(&clip).unwrap().modified().unwrap().into();
    assert_eq!(modified, utc(RECORDED));
    // "Delete after import" takes the .XML with its clip and nothing else.
    assert_eq!(
        done.removed,
        [
            "PRIVATE/AVCHD/BDMV/STREAM/00000.MTS",
            "PRIVATE/M4ROOT/CLIP/C0001M01.XML",
            "PRIVATE/M4ROOT/CLIP/C0001.MP4",
        ]
        .map(PathBuf::from)
    );

    let source = card.join("PRIVATE/M4ROOT/CLIP/C0001.MP4");
    let checks = check_already_imported_in(&index, &[source], None);
    assert_eq!(checks[0].archived_as, Some(clip.to_string_lossy().into()));
}

#[test]
fn a_clip_already_there_gets_only_the_companion_it_lacks() {
    let root = tempfile::tempdir().unwrap();
    let (card, library) = (root.path().join("card"), root.path().join("library"));
    put(&card, &["C0001.MP4", "C0001M01.XML", "C0001.THM"]);
    fs::create_dir(&library).unwrap();
    for name in ["C0001.MP4", "C0001.THM"] {
        fs::copy(card.join(name), library.join(name)).unwrap();
    }
    let import = || {
        let wanted = (card.join("C0001.MP4"), library.join("C0001.MP4"));
        let planned = plan_destinations(std::slice::from_ref(&wanted)).unwrap();
        let outcome = transfer(&wanted.0, &planned[0], false).unwrap();
        let mut names: Vec<_> = fs::read_dir(&library)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        (matches!(outcome, TransferOutcome::Identical), names)
    };
    let (skipped, names) = import();
    assert!(skipped, "the clip itself was there");
    assert_eq!(names, ["C0001.MP4", "C0001.THM", "C0001M01.XML"]);
    let xml = library.join("C0001M01.XML");
    assert_eq!(fs::read(&xml).unwrap(), b"C0001M01.XML");

    // Another .XML under that name is somebody's: both clips stay whole.
    fs::write(&xml, "other").unwrap();
    let (skipped, names) = import();
    assert!(!skipped);
    assert_eq!(fs::read(&xml).unwrap(), b"other");
    assert!(names.contains(&"C0001-2M01.XML".to_string()));
}

#[test]
fn a_clips_thumbnail_file_does_not_keep_its_metadata_on_the_card() {
    let root = tempfile::tempdir().unwrap();
    let (card, library) = (root.path().join("card"), root.path().join("library"));
    put(
        &card,
        &[
            "DCIM/100CANON/MVI_0002.MOV",
            "DCIM/100CANON/MVI_0002.THM",
            "DCIM/100CANON/MVI_0002.XMP",
            "DCIM/100GOPRO/GL010003.LRV",
            "DCIM/100GOPRO/GX010003.MP4",
        ],
    );
    let index = ImportIndex::open(&root.path().join("app/import_index.db")).unwrap();
    let done = import(&card, &library, &index, "clip-{sequence}");
    assert_eq!(done.summary.completed, 2);
    assert_eq!(done.removed.len(), 5);
    let mut names: Vec<String> = walkdir::WalkDir::new(&library)
        .into_iter()
        .flatten()
        .filter(|entry| entry.file_type().is_file())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    assert_eq!(
        names,
        [
            "clip-1.MOV",
            "clip-1.THM",
            "clip-1.XMP",
            "clip-2.GL.LRV",
            "clip-2.MP4"
        ]
    );
}

#[test]
fn reading_a_long_clip_ends_when_the_check_is_stopped() {
    let root = tempfile::tempdir().unwrap();
    let clip = root.path().join("C0001.MP4");
    fs::write(&clip, vec![7; 6 << 20]).unwrap();
    let asked = std::cell::Cell::new(0);
    let stopped = || {
        asked.set(asked.get() + 1);
        asked.get() > 2
    };
    assert!(hash_file_until(&clip, &stopped).is_err());
    assert_eq!(asked.get(), 3, "the rest of the clip is not read");
}
