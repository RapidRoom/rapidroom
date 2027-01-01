//! #1193: a `.rrdata` that can't be read for a moment must not be taken for "no edits yet".
use super::*;
use crate::metadata::sidecar::{get_primary_sidecar_path, update_primary_metadata};

const FULL: &str = r#"{"version":2,"rating":5,"rating_is_explicit":true,"tags":["user:trip"],"appliedPreset":{"name":"Film"},"denoise":{"marked":true},"thirdParty":{"keep":[1,2]},"adjustments":{"exposure":1.25}}"#;
const XMP: &str = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description rdf:about="" xmlns:xmp="http://ns.adobe.com/xap/1.0/" xmlns:dc="http://purl.org/dc/elements/1.1/" xmp:Rating="5"><dc:subject><rdf:Bag><rdf:li>beach</rdf:li></rdf:Bag></dc:subject></rdf:Description></rdf:RDF></x:xmpmeta>"#;

struct Photo {
    _dir: tempfile::TempDir,
    source: PathBuf,
    sidecar: PathBuf,
}

impl Photo {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("photo.jpg");
        fs::write(&source, b"photo").unwrap();
        fs::write(source.with_extension("xmp"), XMP).unwrap();
        let sidecar = get_primary_sidecar_path(&source);
        fs::write(&sidecar, FULL).unwrap();
        Self {
            _dir: dir,
            source,
            sidecar,
        }
    }

    fn saved(&self) -> Value {
        serde_json::from_slice(&fs::read(&self.sidecar).unwrap()).unwrap()
    }
}

fn exif() -> HashMap<String, String> {
    HashMap::from([("Model".into(), "X".into())])
}

/// Every way a photo's `.rrdata` is changed, and whether it reports an error.
type Writer = fn(&Photo) -> bool;
const WRITERS: [(&str, Writer); 9] = [
    ("flag, stars, label and edits", |p| {
        update_sidecar_file(&p.sidecar, |m| m.title = "New".into()).is_err()
    }),
    ("keywords and the metadata panel", |p| {
        crate::metadata::sidecar::update_sidecar(&p.sidecar, &p.source, |m| m.title = "New".into())
            .is_err()
    }),
    ("camera data", |p| {
        update_primary_metadata(&p.source, true, |m| m.exif = Some(exif())).is_err()
    }),
    ("photo date", |p| {
        update_capture_time_override(&p.sidecar, Some("2026-01-01T00:00:00".into())).is_err()
    }),
    ("Style", |p| {
        update_applied_preset(&p.sidecar, serde_json::json!({"name":"Other"})).is_err()
    }),
    ("framing", |p| {
        update_export_framing(&p.sidecar, |_| Ok(serde_json::json!({"a":1}))).is_err()
    }),
    ("whole document", |p| {
        let _guard = lock_sidecar(&p.sidecar).unwrap();
        write_sidecar_locked(
            &p.sidecar,
            r#"{"version":2,"rating":5,"tags":["user:trip"],"thirdParty":{"keep":[1,2]},"adjustments":{"exposure":1.25}}"#,
        )
        .is_err()
    }),
    // These two run in the background and report nothing.
    ("opening a photo", |p| {
        persist_missing_exif(&p.source, exif());
        true
    }),
    ("values from the .xmp", |p| {
        let _ = crate::metadata::xmp::load_sidecar_syncing_xmp(&p.source, &p.sidecar);
        true
    }),
];

#[test]
fn a_read_that_fails_never_costs_the_edits() {
    for (name, write) in WRITERS {
        let control = Photo::new();
        write(&control);
        assert_ne!(
            control.saved(),
            serde_json::from_str::<Value>(FULL).unwrap(),
            "{name}"
        );

        let mut failures = 0;
        let faults: [fn(usize); 2] = [read_faults::fail, read_faults::lose];
        for (read, fault) in (1..=8).flat_map(|read| faults.map(|fault| (read, fault))) {
            let photo = Photo::new();
            fault(read);
            let failed = write(&photo);
            let was_reached = !read_faults::is_waiting();
            read_faults::fail(0);
            let saved = photo.saved();
            let place = format!("{name}, read {read}: {saved}");
            assert_eq!(saved["adjustments"]["exposure"], 1.25, "{place}");
            assert_eq!(saved["rating"], 5, "{place}");
            assert_eq!(saved["thirdParty"]["keep"][1], 2, "{place}");
            assert_eq!(saved["denoise"]["marked"], true, "{place}");
            assert!(saved["appliedPreset"]["name"].is_string(), "{place}");
            assert!(saved["tags"].to_string().contains("user:trip"), "{place}");
            if was_reached && failed {
                failures += 1;
            }
        }
        assert!(failures > 0, "{name} reports no error");
    }
}

#[cfg(unix)]
#[test]
fn a_file_without_access_is_an_error_and_stays_as_it_is() {
    use std::os::unix::fs::PermissionsExt;
    let p = Photo::new();
    let mode = |mode| {
        fs::set_permissions(&p.sidecar, fs::Permissions::from_mode(mode)).unwrap();
    };
    mode(0o000);
    assert!(fs::read(&p.sidecar).is_err(), "do not run this as root");
    // The drive answers again between the read and the write.
    let result = update_sidecar_file(&p.sidecar, |m| {
        mode(0o644);
        m.rating = 1;
    });
    let error = result.unwrap_err();
    assert!(error.contains("Failed to save metadata"), "{error}");
    assert!(try_load_sidecar(&p.sidecar).is_err());
    assert!(has_sidecar(&p.sidecar));
    mode(0o644);
    assert_eq!(fs::read_to_string(&p.sidecar).unwrap(), FULL);
}

#[test]
fn only_a_missing_or_empty_file_means_no_edits_yet() {
    let p = Photo::new();
    assert_eq!(try_load_sidecar(&p.sidecar).unwrap().rating, 5);
    read_faults::fail(1);
    assert!(try_load_sidecar(&p.sidecar).is_err());
    for damaged in [br#"{"rating": -1}"#.as_slice(), b"[1,2]", &[0xff, 0xfe]] {
        fs::write(&p.sidecar, damaged).unwrap();
        let error = try_load_sidecar(&p.sidecar).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
        assert!(error.to_string().contains("could not be read"), "{error}");
    }
    for empty in ["", " \n"] {
        fs::write(&p.sidecar, empty).unwrap();
        assert!(try_load_sidecar(&p.sidecar).unwrap().adjustments.is_null());
    }
    fs::remove_file(&p.sidecar).unwrap();
    assert!(try_load_sidecar(&p.sidecar).unwrap().adjustments.is_null());
    // No file can have such a name.
    let long = p.source.with_file_name("a".repeat(300));
    assert!(try_load_sidecar(&long).is_ok());
}

/// Otherwise the editor shows an empty edit, and its autosave writes it.
#[test]
fn a_photo_does_not_open_without_edits_that_were_away_for_a_moment() {
    let p = Photo::new();
    for fault in [read_faults::fail, read_faults::lose] {
        for read in 1..=2 {
            fault(read);
            let opened = load_to_edit(&p.source, &p.sidecar);
            read_faults::fail(0);
            if let Ok(opened) = opened {
                assert_eq!(opened.adjustments["exposure"], 1.25, "read {read}");
            }
        }
    }
    fs::remove_file(&p.sidecar).unwrap();
    assert!(
        load_to_edit(&p.source, &p.sidecar)
            .unwrap()
            .adjustments
            .is_null()
    );
    fs::remove_file(&p.source).unwrap();
    assert!(load_to_edit(&p.source, &p.sidecar).is_err());
}

#[test]
fn no_first_sidecar_in_a_folder_that_is_gone() {
    let dir = tempfile::tempdir().unwrap();
    let sidecar = dir.path().join("share/photo.jpg.rrdata");
    assert!(update_sidecar_file(&sidecar, |m| m.rating = 4).is_err());
}

#[test]
fn an_edit_log_that_cannot_be_read_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let read = crate::metadata::history::read_log_file::<Vec<Value>>;
    assert!(read(&dir.path().join("none.json")).unwrap().is_empty());
    assert!(read(dir.path()).is_err());
}
