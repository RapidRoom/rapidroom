use super::*;
use little_exif::{exif_tag::ExifTag, filetype::FileExtension, metadata::Metadata, rational::uR64};

fn shown(name: &str, nominator: u32, denominator: u32) -> Option<String> {
    let mut image = std::io::Cursor::new(Vec::new());
    image::DynamicImage::new_rgb8(16, 16)
        .write_to(&mut image, image::ImageFormat::Jpeg)
        .unwrap();
    let mut bytes = image.into_inner();
    let mut metadata = Metadata::new();
    metadata.set_tag(ExifTag::ExposureTime(vec![uR64 {
        nominator,
        denominator,
    }]));
    metadata
        .write_to_vec(&mut bytes, FileExtension::JPEG)
        .unwrap();
    // A raw name takes the other reader, on the same EXIF block.
    read_exif_data_from_bytes(name, &bytes).remove("ExposureTime")
}

#[test]
fn a_shutter_time_reads_as_the_camera_shows_it() {
    for name in ["photo.jpg", "photo.arw"] {
        for (nominator, denominator, expected) in [
            (3, 10, "0.3 s"),
            (4, 10, "0.4 s"),
            (5, 10, "0.5 s"),
            (6, 10, "0.6 s"),
            (13, 10, "1.3 s"),
            (30, 1, "30 s"),
            (1, 2, "1/2 s"),
            (1, 8000, "1/8000 s"),
            (10, 600, "1/60 s"),
            (9990, 1_000_000, "1/100 s"),
        ] {
            assert_eq!(
                shown(name, nominator, denominator).as_deref(),
                Some(expected),
                "{name} {nominator}/{denominator}"
            );
        }
    }
}

#[test]
fn a_time_that_an_older_version_stored_rounded_is_not_an_edit() {
    for (nominator, stored, used) in [(4, "1/3 s", 0.4), (7, "1/1 s", 0.7), (4, "2 s", 2.0)] {
        let dir = tempfile::tempdir().unwrap();
        let photo = dir.path().join("photo.arw");
        let mut image = std::io::Cursor::new(Vec::new());
        image::DynamicImage::new_rgb8(16, 16)
            .write_to(&mut image, image::ImageFormat::Jpeg)
            .unwrap();
        let mut bytes = image.into_inner();
        let mut metadata = Metadata::new();
        metadata.set_tag(ExifTag::ExposureTime(vec![uR64 {
            nominator,
            denominator: 10,
        }]));
        metadata
            .write_to_vec(&mut bytes, FileExtension::JPEG)
            .unwrap();
        std::fs::write(&photo, &bytes).unwrap();
        let sidecar = format!(
            r#"{{"version":1,"rating":0,"adjustments":null,"exif":{{"ExposureTime":"{stored}"}}}}"#
        );
        std::fs::write(dir.path().join("photo.arw.rrdata"), sidecar).unwrap();
        let settings = read_exposure_settings(photo.to_str().unwrap(), &bytes);
        assert_eq!(settings.seconds, Some(used), "{nominator}/10, {stored}");
    }
}
