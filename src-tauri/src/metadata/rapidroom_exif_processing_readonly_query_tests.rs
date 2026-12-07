
use super::*;
use crate::metadata::exif_cache::{get_file_stamp, query_cache_file};
use little_exif::exif_tag::ExifTag;
use little_exif::filetype::FileExtension;
use little_exif::metadata::Metadata;

fn snapshot(paths: &[&Path]) -> Vec<(Vec<u8>, std::time::SystemTime)> {
    paths
        .iter()
        .map(|p| {
            (
                fs::read(p).unwrap(),
                p.metadata().unwrap().modified().unwrap(),
            )
        })
        .collect()
}

#[test]
fn queries_preserve_long_primary_legacy_physical_exif_and_cache_files() {
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("source.jpg");
    let mut encoded = Cursor::new(Vec::new());
    image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(2, 1, image::Rgb([30, 60, 90])))
        .write_to(&mut encoded, image::ImageFormat::Jpeg)
        .unwrap();
    let mut bytes = encoded.into_inner();
    let mut tags = Metadata::new();
    tags.set_tag(ExifTag::Make("Canon".into()));
    tags.write_to_vec(&mut bytes, FileExtension::JPEG).unwrap();
    fs::write(&source, &bytes).unwrap();
    let primary = get_primary_sidecar_path(&source);
    let legacy = get_rrexif_path(&source);
    let cache = directory.path().join("exif-cache.json");
    fs::write(&legacy, r#"{"Make":"Legacy","unknown":"keep"}"#).unwrap();
    let (mtime, size) = get_file_stamp(&source).unwrap();
    fs::write(
        &cache,
        serde_json::to_vec(&serde_json::json!({
            "source.jpg": {
                "mtime_ns": mtime,
                "size": size,
                "data": { "Make": "Cache" },
                "future": 42
            }
        }))
        .unwrap(),
    )
    .unwrap();
    for primary_exif in [
        serde_json::json!({"Make":"Primary","LongField":"z".repeat(900)}),
        serde_json::Value::Null,
    ] {
        fs::write(
            &primary,
            serde_json::to_vec(&serde_json::json!({
                "version": 1,
                "rating": 0,
                "exif": primary_exif,
                "adjustments": { "exposure": 0.7 },
                "future_owner_field": { "keep": true }
            }))
            .unwrap(),
        )
        .unwrap();
        serde_json::from_slice::<ImageMetadata>(&fs::read(&primary).unwrap()).unwrap();
        let paths = [
            source.as_path(),
            primary.as_path(),
            legacy.as_path(),
            cache.as_path(),
        ];
        let before = snapshot(&paths);
        let exif = read_exif_for_query(&primary, &source).unwrap();
        if primary_exif.is_null() {
            assert_eq!(exif["Make"], "Legacy");
        } else {
            assert_eq!(exif["Make"], "Primary");
            assert!(exif["LongField"].len() < 500);
        }
        assert_eq!(query_cache_file(&source, &cache).unwrap()["Make"], "Cache");
        assert_eq!(snapshot(&paths), before);
    }
    fs::remove_file(&legacy).unwrap();
    let paths = [source.as_path(), primary.as_path(), cache.as_path()];
    let before = snapshot(&paths);
    assert_eq!(
        read_exif_for_query(&primary, &source).unwrap()["Make"],
        "Canon"
    );
    assert_eq!(snapshot(&paths), before);
    let virtual_sidecar = directory.path().join("source-copy.rrdata");
    fs::write(
        &virtual_sidecar,
        r#"{"version":1,"rating":0,"adjustments":{"exposure":1},"future":"keep"}"#,
    )
    .unwrap();
    fs::write(
            &primary,
            r#"{"version":1,"rating":0,"adjustments":null,"exif":{"Make":"Physical primary"},"future":"keep"}"#,
        )
        .unwrap();
    let paths = [
        source.as_path(),
        primary.as_path(),
        virtual_sidecar.as_path(),
        cache.as_path(),
    ];
    let before = snapshot(&paths);
    assert_eq!(
        read_exif_for_query(&virtual_sidecar, &source).unwrap()["Make"],
        "Physical primary"
    );
    assert_eq!(snapshot(&paths), before);
}
