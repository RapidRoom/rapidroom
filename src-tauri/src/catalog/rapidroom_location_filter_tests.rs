//! `gps:yes` and `gps:no`, from real sidecars through the library index.

use super::*;
use crate::app::settings::AppSettings;
use crate::catalog::index::{self, rows};
use crate::library::file_ops::card_mode_test_support::CardMode;
use crate::metadata::rapidroom_location::{FILE_GPS, set_location_for_paths};
use crate::metadata::sidecar::{Gps, ImageMetadata};
use crate::metadata::xmp;
use std::collections::HashMap;
use std::path::Path;
use tauri::async_runtime::block_on;

/// Reading `.xmp` sidecars is a setting, off by default.
struct XmpSync;

impl XmpSync {
    fn on() -> Self {
        xmp::configure(&AppSettings {
            enable_xmp_sync: Some(true),
            ..Default::default()
        });
        Self
    }
}

impl Drop for XmpSync {
    fn drop(&mut self) {
        xmp::configure(&AppSettings::default());
    }
}

fn file_exif() -> HashMap<String, String> {
    [
        ("GPSLatitude", "48 deg 8 min 13.8 sec"),
        ("GPSLatitudeRef", "N"),
        ("GPSLongitude", "11 deg 34 min 34 sec"),
        ("GPSLongitudeRef", "E"),
    ]
    .map(|(key, value)| (key.to_string(), value.to_string()))
    .into()
}

fn write_rrdata(dir: &Path, name: &str, metadata: &ImageMetadata) {
    std::fs::write(
        dir.join(format!("{name}.rrdata")),
        serde_json::to_vec(metadata).unwrap(),
    )
    .unwrap();
}

fn found(dir: &Path, query: &str) -> Vec<String> {
    index::barrier();
    let scope = QueryScope {
        folder: Some(dir.to_string_lossy().into_owned()),
        ..Default::default()
    };
    let mut names: Vec<String> = index::get()
        .unwrap()
        .read(|conn| search(conn, query, &scope))
        .unwrap()
        .iter()
        .map(|path| {
            Path::new(path)
                .file_name()
                .unwrap()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    names.sort();
    names
}

/// What the EXIF reader stores for a file.
fn read_exif(dir: &Path, name: &str, exif: HashMap<String, String>) {
    let (root, rel) = index::roots::locate_dir(dir).unwrap();
    let file_id = index::get()
        .unwrap()
        .read(|conn| rows::read_tree(conn, &root.id, &rel, false))
        .unwrap()[0]
        .files
        .iter()
        .find(|(file, _)| file == name)
        .unwrap()
        .1
        .file_id;
    index::submit_wait(1, move |conn| {
        rows::store_exif(conn, file_id, &exif, &rows::exif_columns(&exif))
    })
    .unwrap();
}

#[test]
fn locations_from_the_file_the_xmp_and_our_edits_are_found() {
    // In this order, like the location tests: the other way round, both can wait forever.
    let _catalog = index::rapidroom_tests::catalog_guard();
    let _card = CardMode::off();
    let _xmp = XmpSync::on();
    let folder = tempfile::tempdir().unwrap();
    let dir = folder.path();
    for name in ["edited", "file", "none", "removed", "xmp"] {
        std::fs::write(dir.join(format!("{name}.ARW")), "raw").unwrap();
    }
    let mut own = ImageMetadata::default();
    own.meta.gps = Some(Gps {
        lat: 35.0,
        lon: 135.7,
        alt: None,
    });
    write_rrdata(dir, "edited.ARW", &own);
    let file = ImageMetadata {
        exif: Some(file_exif()),
        ..Default::default()
    };
    write_rrdata(dir, "file.ARW", &file);
    let mut removed = file.clone();
    removed.meta.cleared = vec![FILE_GPS.to_string()];
    write_rrdata(dir, "removed.ARW", &removed);
    std::fs::write(
        dir.join("xmp.xmp"),
        "<x:xmpmeta xmlns:x=\"adobe:ns:meta/\"><rdf:RDF \
         xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\"><rdf:Description rdf:about=\"\" \
         xmlns:exif=\"http://ns.adobe.com/exif/1.0/\" exif:GPSLatitude=\"33,51.407064S\" \
         exif:GPSLongitude=\"151,12.917802E\"/></rdf:RDF></x:xmpmeta>",
    )
    .unwrap();

    let ctx = crate::library::listing::ListingContext::current();
    crate::library::listing::refresh_dir(dir, &ctx).unwrap();
    index::barrier();
    // Not read yet, so nobody knows whether it has a location.
    assert_eq!(found(dir, "gps:no"), ["removed.ARW"]);
    read_exif(dir, "file.ARW", file_exif());
    read_exif(dir, "removed.ARW", file_exif());
    read_exif(
        dir,
        "none.ARW",
        HashMap::from([("Model".to_string(), "X".to_string())]),
    );

    assert_eq!(found(dir, "gps:yes"), ["edited.ARW", "file.ARW", "xmp.ARW"]);
    assert_eq!(found(dir, "gps:no"), ["none.ARW", "removed.ARW"]);
    assert_eq!(found(dir, "-gps:yes"), ["none.ARW", "removed.ARW"]);

    // Edits in the app: one photo gets a location, one loses the file's own.
    let path = |name: &str| dir.join(name).to_string_lossy().into_owned();
    let place = Gps {
        lat: 1.0,
        lon: 2.0,
        alt: None,
    };
    block_on(set_location_for_paths(vec![path("none.ARW")], Some(place))).unwrap();
    block_on(set_location_for_paths(vec![path("file.ARW")], None)).unwrap();
    assert_eq!(found(dir, "gps:yes"), ["edited.ARW", "none.ARW", "xmp.ARW"]);
    assert_eq!(found(dir, "gps:no"), ["file.ARW", "removed.ARW"]);
}
