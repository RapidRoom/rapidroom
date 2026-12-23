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

fn strings(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| name.to_string()).collect()
}

struct Rules;

impl Rules {
    fn private(paths: &[&[&str]]) -> Rules {
        use crate::catalog::keywords::{KeywordFlags, Node, Tree, path_key};
        let mut tree = Tree::default();
        for path in paths {
            let path = strings(path);
            let id = path_key(&path);
            let node = Node {
                id: id.clone(),
                name: path.last().unwrap().clone(),
                parent: None,
                synonyms: Vec::new(),
                flags: KeywordFlags {
                    private: true,
                    ..Default::default()
                },
                path,
                children: Vec::new(),
            };
            tree.nodes.insert(id, node);
        }
        crate::metadata::xmp::rapidroom_tests::RULES
            .with(|rules| rules.replace(Some(std::sync::Arc::new(tree))));
        Rules
    }
}

impl Drop for Rules {
    fn drop(&mut self) {
        crate::metadata::xmp::rapidroom_tests::RULES.with(|rules| rules.replace(None));
    }
}

const COPIES: &str = r#"<digiKam:TagsList xmlns:digiKam="http://www.digikam.org/ns/1.0/"><rdf:Seq><rdf:li>TOP/LEAF</rdf:li></rdf:Seq></digiKam:TagsList><MicrosoftPhoto:LastKeywordXMP xmlns:MicrosoftPhoto="http://ns.microsoft.com/photo/1.0/"><rdf:Bag><rdf:li>TOP/LEAF</rdf:li></rdf:Bag></MicrosoftPhoto:LastKeywordXMP><mediapro:CatalogSets xmlns:mediapro="http://ns.iview-multimedia.com/mediapro/1.0/"><rdf:Bag><rdf:li>TOP|LEAF</rdf:li></rdf:Bag></mediapro:CatalogSets>"#;
const SUBJECT: &str = "<dc:subject><rdf:Bag><rdf:li>TOP</rdf:li><rdf:li>LEAF</rdf:li><rdf:li>Beach</rdf:li></rdf:Bag></dc:subject>";
const HIERARCHY: &str = r#"<lr:hierarchicalSubject xmlns:lr="http://ns.adobe.com/lightroom/1.0/"><rdf:Bag><rdf:li>TOP|LEAF</rdf:li><rdf:li>Beach</rdf:li></rdf:Bag></lr:hierarchicalSubject>"#;

fn packet(top: &str, leaf: &str, fields: &[&str]) -> String {
    let body = fields.concat().replace("TOP", top).replace("LEAF", leaf);
    source(&body)
        .replace("<r:", "<rdf:")
        .replace("</r:", "</rdf:")
        .replace("xmlns:r=", "xmlns:rdf=")
        .replace("r:about", "rdf:about")
}

fn iptc(top: &str) -> Vec<u8> {
    let mut block = Vec::new();
    for (dataset, value) in [(25u8, top), (120, "The caption")] {
        block.extend([0x1C, 2, dataset, 0, value.len() as u8]);
        block.extend(value.as_bytes());
    }
    block
}

fn xp_keywords(text: &str) -> Vec<u8> {
    text.encode_utf16().flat_map(u16::to_le_bytes).collect()
}

fn exif_with(tag: u16, bytes: Vec<u8>) -> Metadata {
    let mut metadata = Metadata::new();
    metadata.set_tag(ExifTag::UnknownINT8U(bytes, tag, ExifTagGroup::GENERIC));
    metadata
}

struct Photo {
    _dir: tempfile::TempDir,
    path: std::path::PathBuf,
}

impl Photo {
    fn new(name: &str, bytes: &[u8]) -> Photo {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(name);
        std::fs::write(&path, bytes).unwrap();
        Photo { _dir: dir, path }
    }

    fn jpeg(packet: &str) -> Photo {
        let mut bytes = Cursor::new(Vec::new());
        image::DynamicImage::new_rgb8(8, 8)
            .write_to(&mut bytes, image::ImageFormat::Jpeg)
            .unwrap();
        let mut bytes = bytes.into_inner();
        assert!(embed_jpeg_xmp(&mut bytes, packet));
        Photo::new("source.jpg", &bytes)
    }

    fn tiff(metadata: &Metadata, packet: Option<&str>) -> Photo {
        let bytes = crate::metadata::tiff_metadata::encode_tiff_with_metadata(
            &image::DynamicImage::new_rgb8(8, 8),
            crate::metadata::tiff_metadata::TiffSamples::Eight,
            Some(metadata),
            packet,
            None,
            None,
        )
        .unwrap();
        Photo::new("source.tif", &bytes)
    }

    fn packet(&self, xmp: &ExportXmp) -> String {
        let privacy = ExportMetadataPrivacy::gps_only(false);
        export_xmp_packet(self.path.to_str().unwrap(), privacy, xmp).unwrap_or_default()
    }

    fn exif(&self, xmp: &ExportXmp) -> Metadata {
        let privacy = ExportMetadataPrivacy::gps_only(false);
        export_exif(self.path.to_str().unwrap(), privacy, None, true, xmp).unwrap()
    }
}

fn export_of(keywords: &[&[&str]], title: &str) -> ExportXmp {
    ExportXmp::from_metadata(&ImageMetadata {
        meta: crate::metadata::sidecar::Meta {
            keywords: keywords.iter().map(|path| strings(path)).collect(),
            title: title.to_string(),
            ..Default::default()
        },
        ..Default::default()
    })
}

type Paths<'a> = &'a [&'a [&'a str]];
/// Name, `.rrdata` keywords, private keywords, embedded parent and child, embedded fields.
type Case<'a> = (
    &'a str,
    Paths<'a>,
    Paths<'a>,
    (&'a str, &'a str),
    &'a [&'a str],
);

#[test]
fn private_keywords_embedded_in_the_source_are_not_exported() {
    let all: &[&str] = &[SUBJECT, HIERARCHY, COPIES];
    let family: Paths = &[&["Family"]];
    let anna: Paths = &[&["Family", "Anna"]];
    let renamed: Paths = &[&["Relatives", "Anna"]];
    let cases: &[Case] = &[
        ("in .rrdata", anna, family, ("Family", "Anna"), all),
        ("only embedded", &[], family, ("Family", "Anna"), all),
        ("other case", anna, family, ("family", "anna"), all),
        (
            "only embedded, other case",
            &[],
            family,
            ("FAMILY", "anna"),
            all,
        ),
        (
            "renamed",
            renamed,
            &[&["Relatives"]],
            ("Family", "Anna"),
            all,
        ),
        (
            "renamed, old one kept",
            renamed,
            &[&["Relatives"], &["Family"]],
            ("Family", "Anna"),
            all,
        ),
        ("private child", &[], anna, ("Family", "Anna"), all),
        (
            "private child, flat",
            &[],
            anna,
            ("Family", "Anna"),
            &[SUBJECT],
        ),
        (
            "private parent in another field",
            &[],
            family,
            ("Friends", "Anna"),
            &[
                SUBJECT,
                r#"<digiKam:TagsList xmlns:digiKam="http://www.digikam.org/ns/1.0/" digiKam:TagsList="Family/Anna"/>"#,
            ],
        ),
    ];
    for (case, keywords, private, (top, leaf), fields) in cases {
        let _rules = Rules::private(private);
        let photo = Photo::jpeg(&packet(top, leaf, fields));
        for title in ["", "A title"] {
            let output = photo.packet(&export_of(keywords, title)).to_lowercase();
            for name in ["family", "anna"] {
                assert!(!output.contains(name), "{case}, title {title:?}:\n{output}");
            }
        }
    }
}

#[test]
fn an_unreadable_keyword_list_takes_no_source_keywords() {
    let photo = Photo::jpeg(&packet("Family", "Anna", &[SUBJECT, HIERARCHY, COPIES]));
    for title in ["", "A title"] {
        let mut xmp = export_of(&[], title);
        xmp.withheld = None;
        let output = photo.packet(&xmp);
        assert!(
            !output.contains("Anna") && !output.contains("Beach"),
            "{output}"
        );
    }
}

#[test]
fn public_source_keywords_are_exported_without_the_copies_of_other_programs() {
    let private: [Paths; 3] = [&[], &[&["Family"]], &[&["Family", "Anna"]]];
    for private in private {
        let _rules = Rules::private(private);
        let photo = Photo::jpeg(&packet("Friends", "Anna", &[SUBJECT, HIERARCHY, COPIES]));
        for title in ["", "A title"] {
            let output = photo.packet(&export_of(&[], title));
            assert_eq!(xmp::extract_xmp_tags(&output), ["Friends", "Anna", "Beach"]);
            assert_eq!(
                xmp::extract_xmp_hierarchy(&output),
                ["Friends|Anna", "Beach"]
            );
            for copy in ["TagsList", "LastKeywordXMP", "CatalogSets"] {
                assert!(!output.contains(copy), "{copy}, title {title:?}:\n{output}");
            }
        }
    }
}

#[test]
fn windows_and_iptc_keywords_of_the_source_are_not_exported() {
    let has = |metadata: &Metadata, tag| metadata.get_tag_by_hex(tag, None).next().is_some();
    let _rules = Rules::private(&[&["Family"]]);
    let anna = export_of(&[&["Family", "Anna"]], "");
    let nothing = export_of(&[], "");

    let photo = Photo::tiff(&exif_with(0x9C9E, xp_keywords("Beach")), None);
    assert!(has(&Metadata::new_from_path(&photo.path).unwrap(), 0x9C9E));
    assert!(!has(&photo.exif(&nothing), 0x9C9E));

    for block in [0x83BB, 0x8649] {
        let public = Photo::tiff(&exif_with(block, iptc("Beach")), None);
        assert!(has(&public.exif(&nothing), block));
        assert!(!has(&public.exif(&anna), block));
        let private = Photo::tiff(&exif_with(block, iptc("family")), None);
        assert!(!has(&private.exif(&nothing), block));
    }

    let subject = packet("Friends", "Beach", &[SUBJECT]);
    for (tag, bytes) in [
        (0x9C9E, xp_keywords("Sea;Family")),
        (0x83BB, iptc("Family")),
    ] {
        let photo = Photo::tiff(&exif_with(tag, bytes), Some(&subject));
        assert!(!photo.packet(&nothing).contains("Beach"), "{tag:#x}");
    }
}
