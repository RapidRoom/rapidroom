use super::*;
use crate::metadata::xmp_dom;

fn source(body: &str) -> String {
    format!(
        r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><r:RDF xmlns:r="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><r:Description r:about="" xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:xmp="http://ns.adobe.com/xap/1.0/" xmlns:develop="http://ns.adobe.com/camera-raw-settings/1.0/" xmlns:orient="http://ns.adobe.com/tiff/1.0/" xmlns:e="http://ns.adobe.com/exif/1.0/">{body}</r:Description></r:RDF></x:xmpmeta>"#
    )
}

#[test]
fn oversized_source_xmp_falls_back_to_a_valid_jpeg_metadata_segment() {
    let dir = tempfile::tempdir().unwrap();
    let source_path = dir.path().join("source.png");
    let oversized = source(&format!(
        "<dc:subject><r:Bag><r:li>source</r:li></r:Bag></dc:subject><foreign:History xmlns:foreign=\"urn:foreign\">{}</foreign:History>",
        "x".repeat(70_000)
    ));
    let image = image::DynamicImage::new_rgb8(1, 1);
    let mut source_bytes = Vec::new();
    image
        .write_with_encoder(image::codecs::png::PngEncoder::new(&mut source_bytes))
        .unwrap();
    embed_png_xmp(&mut source_bytes, &oversized);
    std::fs::write(&source_path, source_bytes).unwrap();

    let xmp = ExportXmp::from_metadata(&ImageMetadata {
        meta: crate::metadata::sidecar::Meta {
            rating: 3,
            ..crate::metadata::sidecar::Meta::from_tags(vec!["user:a".into()])
        },
        ..ImageMetadata::default()
    });
    let mut jpeg = vec![0xff, 0xd8, 0xff, 0xd9];
    embed_xmp(
        &mut jpeg,
        source_path.to_str().unwrap(),
        FileExtension::JPEG,
        ExportMetadataPrivacy::gps_only(false),
        &xmp,
    );

    assert_eq!(&jpeg[..4], &[0xff, 0xd8, 0xff, 0xe1]);
    let segment_len = u16::from_be_bytes([jpeg[4], jpeg[5]]) as usize;
    assert!(segment_len > 2 && segment_len + 4 <= jpeg.len());
    let text = String::from_utf8_lossy(&jpeg);
    assert!(text.contains("<xmp:Rating>3</xmp:Rating>"));
    assert!(text.contains("<rdf:li>a</rdf:li>"));
    assert!(text.contains("<rdf:li>source</rdf:li>"));
    assert!(!text.contains("foreign:History"));
}

#[test]
fn decoded_source_keywords_round_trip_once() {
    let input = source(
        "<dc:subject><r:Bag><r:li>Literal &amp;amp; token</r:li><r:li>R&amp;D &lt;東京&gt;</r:li></r:Bag></dc:subject>",
    );
    let expected = xmp::extract_xmp_tags(&input);
    assert_eq!(expected, vec!["Literal &amp; token", "R&D <東京>"]);
    let output = build_export_xmp(
        &ExportXmp::from_metadata(&ImageMetadata::default()),
        Some(&input),
    )
    .unwrap();
    assert_eq!(xmp::extract_xmp_tags(&output), expected);
}

#[test]
fn explicit_rating_and_flag_clears_replace_embedded_values() {
    for (body, metadata) in [
        (
            "<xmp:Rating>5</xmp:Rating>",
            ImageMetadata {
                meta: crate::metadata::sidecar::Meta {
                    rating_is_explicit: true,
                    ..Default::default()
                },
                ..Default::default()
            },
        ),
        (
            "<xmp:Rating>-1</xmp:Rating>",
            ImageMetadata {
                meta: crate::metadata::sidecar::Meta {
                    flag_is_explicit: true,
                    ..Default::default()
                },
                ..Default::default()
            },
        ),
    ] {
        let output =
            build_export_xmp(&ExportXmp::from_metadata(&metadata), Some(&source(body))).unwrap();
        assert_eq!(xmp_dom::metadata(&output).rating, Some(0));
    }
    let output = build_export_xmp(
        &ExportXmp::from_metadata(&ImageMetadata::default()),
        Some(&source("<xmp:Rating>5</xmp:Rating>")),
    )
    .unwrap();
    assert_eq!(xmp_dom::metadata(&output).rating, Some(5));
}

#[test]
fn rendered_export_removes_aliased_source_edits_and_dimensions() {
    let input = source(r#"<develop:Exposure2012>2</develop:Exposure2012><develop:Mask><r:Description develop:Exposure2012="3"/></develop:Mask><orient:Orientation>6</orient:Orientation><orient:ImageWidth>999</orient:ImageWidth><e:PixelYDimension>888</e:PixelYDimension><r:Description r:about="nested" orient:Orientation="8"/>"#).replace("r:about=\"\"", "r:about=\"\" develop:Contrast2012=\"42\" orient:ImageLength=\"777\"");
    let output = build_export_xmp(
        &ExportXmp::from_metadata(&ImageMetadata::default()),
        Some(&input),
    )
    .unwrap();
    for stale in [
        "Exposure2012",
        "Contrast2012",
        "<orient:Orientation>",
        "ImageWidth",
        "ImageLength",
        "PixelYDimension",
    ] {
        assert!(
            !output.contains(stale),
            "stale rendered-image property {stale}"
        );
    }
    assert!(output.contains("r:about=\"nested\" orient:Orientation=\"8\""));
    xmp_dom::validate(&output).unwrap();
}

#[test]
fn export_merge_preserves_unrelated_subjects_and_rebound_prefixes() {
    let foreign = r#"<r:Description r:about="other" xmlns:orient="http://ns.adobe.com/tiff/1.0/" orient:Orientation="8"><orient:ImageWidth>42</orient:ImageWidth></r:Description>"#;
    let input = source(r#"<crs:Exposure2012 xmlns:crs="urn:foreign">keep</crs:Exposure2012><tiff:Orientation xmlns:tiff="urn:foreign">keep too</tiff:Orientation>"#).replace("</r:RDF>", &format!("{foreign}</r:RDF>"));
    let output = build_export_xmp(
        &ExportXmp::from_metadata(&ImageMetadata::default()),
        Some(&input),
    )
    .unwrap();
    assert!(output.contains(foreign));
    assert!(output.contains("urn:foreign\">keep"));
    assert!(output.contains("urn:foreign\">keep too"));
    xmp_dom::validate(&output).unwrap();
}

#[test]
fn withheld_and_unknown_source_keywords_stay_out_of_the_hierarchy() {
    let input = source(
        r#"<h:hierarchicalSubject xmlns:h="http://ns.adobe.com/lightroom/1.0/"><r:Bag><r:li>Family|Anna</r:li><r:li>Places|Kauai</r:li></r:Bag></h:hierarchicalSubject>"#,
    );
    let mut xmp = ExportXmp::from_metadata(&ImageMetadata::default());
    for (withheld, expected) in [
        (Some(vec!["Family|Anna".to_string()]), vec!["Places|Kauai"]),
        (None, vec![]),
    ] {
        xmp.withheld = withheld;
        let output = build_export_xmp(&xmp, Some(&input)).unwrap();
        assert_eq!(xmp::extract_xmp_hierarchy(&output), expected);
    }
}
