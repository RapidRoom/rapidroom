use super::*;
use crate::library::file_ops::card_mode_test_support::CardMode;
use crate::metadata::rapidroom_location::{restore_locations, set_location_for_paths};
use crate::metadata::sidecar::{get_primary_sidecar_path, load_sidecar};
use tauri::async_runtime::block_on;

const PLACE: (f64, f64) = (48.137154, 11.576124);
/// The place of the source in its XMP and in the Photoshop block of a TIFF.
const OLD: &str = "48,8.229240N";
const XMP: &str = r#"<e:GPSLatitude>48,8.229240N</e:GPSLatitude><e:GPSLongitude>11,34.567440E</e:GPSLongitude><e:GPSAltitude>5190/10</e:GPSAltitude><ext:LocationCreated xmlns:ext="http://iptc.org/std/Iptc4xmpExt/2008-02-29/"><rdf:Bag><rdf:li rdf:parseType="Resource"><e:GPSLatitude>48,8.229240N</e:GPSLatitude></rdf:li></rdf:Bag></ext:LocationCreated><dji:GpsLatitude xmlns:dji="http://www.dji.com/drone-dji/1.0/">+48.137154</dji:GpsLatitude><dji:LRFTargetLat xmlns:dji="http://www.dji.com/drone-dji/1.0/">48.2</dji:LRFTargetLat><s:Latitude xmlns:s="https://www.skydio.com/drone-skydio/1.0/">48.137154</s:Latitude><mm:Pantry xmlns:mm="http://ns.adobe.com/xap/1.0/mm/"><rdf:Bag><rdf:li><rdf:Description e:GPSLongitude="11,34.567441E"/></rdf:li></rdf:Bag></mm:Pantry><photoshop:City xmlns:photoshop="http://ns.adobe.com/photoshop/1.0/">Munich</photoshop:City>"#;
const XMP_NAMES: [&str; 7] = [
    OLD,
    "GPSAltitude",
    "LocationCreated",
    "GpsLatitude",
    "LRFTargetLat",
    "s:Latitude",
    "11,34.567441E",
];

fn source_exif() -> Metadata {
    let part = |nominator, denominator| uR64 {
        nominator,
        denominator,
    };
    let mut exif = exif_with(0x8649, OLD.as_bytes().to_vec());
    exif.set_tag(ExifTag::Make("Sony".to_string()));
    exif.set_tag(ExifTag::GPSLatitude(vec![
        part(48, 1),
        part(8, 1),
        part(137_544, 10_000),
    ]));
    exif.set_tag(ExifTag::GPSLatitudeRef("N".to_string()));
    exif.set_tag(ExifTag::GPSLongitude(vec![
        part(11, 1),
        part(34, 1),
        part(340_464, 10_000),
    ]));
    exif.set_tag(ExifTag::GPSLongitudeRef("E".to_string()));
    exif.set_tag(ExifTag::GPSAltitude(vec![part(519, 1)]));
    exif.set_tag(ExifTag::GPSAltitudeRef(vec![0]));
    exif.set_tag(ExifTag::GPSImgDirection(vec![part(90, 1)]));
    exif
}

fn jpeg_source() -> Photo {
    let photo = Photo::jpeg(&packet("", "", &[XMP]));
    let mut bytes = std::fs::read(&photo.path).unwrap();
    source_exif()
        .write_to_vec(&mut bytes, FileExtension::JPEG)
        .unwrap();
    std::fs::write(&photo.path, bytes).unwrap();
    photo
}

fn tiff_source() -> Photo {
    Photo::tiff(&source_exif(), Some(&packet("", "", &[XMP])))
}

struct Exported {
    format: &'static str,
    gps: HashMap<u16, String>,
    place: Option<(f64, f64)>,
    text: String,
}

fn exported(photo: &Photo, strip: bool) -> Vec<Exported> {
    let settings = serde_json::from_value(serde_json::json!({
        "jpegQuality": 90, "keepMetadata": true, "stripGps": strip,
        "resize": null, "filenameTemplate": null, "watermark": null,
    }))
    .unwrap();
    let png = FileExtension::PNG {
        as_zTXt_chunk: true,
    };
    [
        ("jpg", FileExtension::JPEG),
        ("tiff", FileExtension::TIFF),
        ("png", png),
        ("webp", FileExtension::WEBP),
        ("jxl", FileExtension::JXL),
    ]
    .into_iter()
    .map(|(format, file_type)| {
        let output = photo.path.with_file_name(format!("export.{format}"));
        crate::export::encode::save_image_with_metadata(
            &image::DynamicImage::new_rgb8(16, 8),
            None,
            &output,
            photo.path.to_str().unwrap(),
            &ExportXmp::from_metadata(&load_sidecar(&get_primary_sidecar_path(&photo.path))),
            &settings,
        )
        .unwrap();
        let bytes = std::fs::read(&output).unwrap();
        std::fs::remove_file(&output).unwrap();
        let exif = Metadata::new_from_vec(&bytes, file_type).unwrap();
        assert!(
            exif.get_tag(&ExifTag::Make(String::new())).next().is_some(),
            "{format}"
        );
        let gps = exif
            .get_ifds()
            .iter()
            .filter(|ifd| ifd.get_ifd_type() == ExifTagGroup::GPS)
            .flat_map(|ifd| ifd.get_tags())
            .map(|tag| (tag.as_u16(), format!("{tag:?}")))
            .collect();
        let mut text = bytes;
        for tag in exif.get_ifds().iter().flat_map(|ifd| ifd.get_tags()) {
            text.extend(tag.value_as_u8_vec(&exif.get_endian()));
        }
        Exported {
            format,
            gps,
            place: exif_place(&exif),
            text: String::from_utf8_lossy(&text).into_owned(),
        }
    })
    .collect()
}

fn is_at(output: &Exported, (lat, lon): (f64, f64)) -> bool {
    output
        .place
        .is_some_and(|found| (found.0 - lat).abs() < 1e-6 && (found.1 - lon).abs() < 1e-6)
}

const ALTITUDE: u16 = 6;
const DIRECTION: u16 = 0x11;

#[test]
fn every_format_has_the_new_place_and_nothing_of_the_old_one() {
    let _mode = CardMode::off();
    for source in [jpeg_source, tiff_source] {
        let photo = source();
        let path = photo.path.to_str().unwrap().to_string();
        let set = |lat, lon, alt| {
            let gps = Some(Gps { lat, lon, alt });
            block_on(set_location_for_paths(vec![path.clone()], gps)).unwrap()
        };
        let has_old = |output: &Exported| XMP_NAMES.map(|name| output.text.contains(name));
        let original = || {
            for output in exported(&photo, false) {
                let format = output.format;
                assert!(is_at(&output, PLACE), "{format}: {:?}", output.place);
                assert_eq!(has_old(&output), [true; 7], "{format}");
                assert!(output.gps.contains_key(&DIRECTION), "{format}");
            }
        };
        let stripped = || {
            for output in exported(&photo, true) {
                let format = output.format;
                assert!(output.gps.is_empty(), "{format}: {:?}", output.gps);
                assert_eq!(has_old(&output), [false; 7], "{format}");
                assert!(!output.text.contains("Munich"), "{format}");
            }
        };
        original();
        stripped();

        let before = set(-33.856784, 151.215297, None);
        for output in exported(&photo, false) {
            let format = output.format;
            assert!(is_at(&output, (-33.856784, 151.215297)), "{format}");
            assert_eq!(output.gps.len(), 4, "{format}: {:?}", output.gps);
            assert_eq!(has_old(&output), [false; 7], "{format}");
            assert!(output.text.contains("Munich"), "{format}");
        }
        stripped();
        block_on(restore_locations(before)).unwrap();
        original();

        // Five metres away the file's altitude and direction still fit.
        set(48.1372, 11.57612, None);
        for output in exported(&photo, false) {
            let format = output.format;
            assert!(is_at(&output, (48.1372, 11.57612)), "{format}");
            assert!(output.gps[&ALTITUDE].contains("51900"), "{format}");
            assert!(output.gps.contains_key(&DIRECTION), "{format}");
        }

        block_on(set_location_for_paths(vec![path.clone()], None)).unwrap();
        for output in exported(&photo, false) {
            let format = output.format;
            assert!(output.gps.is_empty(), "{format}: {:?}", output.gps);
            assert_eq!(has_old(&output), [false; 7], "{format}");
            assert!(output.text.contains("Munich"), "{format}");
        }
        stripped();
    }
}

#[test]
fn a_drones_own_place_goes_too_when_only_the_exif_has_the_photos() {
    let _mode = CardMode::off();
    let drone = r#"<dji:GpsLatitude xmlns:dji="http://www.dji.com/drone-dji/1.0/">+48.137154</dji:GpsLatitude>"#;
    let photo = Photo::tiff(&source_exif(), Some(&packet("", "", &[drone])));
    let gps = Some(Gps {
        lat: -33.856784,
        lon: 151.215297,
        alt: None,
    });
    let path = photo.path.to_str().unwrap().to_string();
    block_on(set_location_for_paths(vec![path], gps)).unwrap();
    for output in exported(&photo, false) {
        assert!(!output.text.contains("GpsLatitude"), "{}", output.format);
    }
}
