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

const PRIVATE_FIELDS: &str = r#"<lr:weightedFlatSubject xmlns:lr="http://ns.adobe.com/lightroom/1.0/"><rdf:Bag><rdf:li>Anna</rdf:li></rdf:Bag></lr:weightedFlatSubject>
<MicrosoftPhoto:LastKeywordIPTC xmlns:MicrosoftPhoto="http://ns.microsoft.com/photo/1.0/"><rdf:Bag><rdf:li>Anna</rdf:li></rdf:Bag></MicrosoftPhoto:LastKeywordIPTC>
<mwg-kw:Keywords xmlns:mwg-kw="http://www.metadataworkinggroup.com/schemas/keywords/" rdf:parseType="Resource"><mwg-kw:Hierarchy><rdf:Bag><rdf:li rdf:parseType="Resource"><mwg-kw:Keyword>Anna</mwg-kw:Keyword></rdf:li></rdf:Bag></mwg-kw:Hierarchy></mwg-kw:Keywords>
<pdf:Keywords xmlns:pdf="http://ns.adobe.com/pdf/1.3/">Anna</pdf:Keywords>
<pdf:Keywords xmlns:pdf="http://ns.adobe.com/pdf/1.3/">Sea, Anna, Sun</pdf:Keywords>
<xmp:Keywords xmlns:xmp="http://ns.adobe.com/xap/1.0/">Sea; Family/Anna</xmp:Keywords>
<lr:weightedFlatSubject xmlns:lr="http://ns.adobe.com/lightroom/1.0/"><rdf:Bag><rdf:li>Family.Anna</rdf:li></rdf:Bag></lr:weightedFlatSubject>
<acdsee:categories xmlns:acdsee="http://ns.acdsee.com/iptc/1.0/">&lt;Categories&gt;&lt;Category Assigned="1"&gt;Anna&lt;/Category&gt;&lt;/Categories&gt;</acdsee:categories>
<photoshop:SupplementalCategories xmlns:photoshop="http://ns.adobe.com/photoshop/1.0/"><rdf:Bag><rdf:li>Anna</rdf:li></rdf:Bag></photoshop:SupplementalCategories>
<ics:TagStructure xmlns:ics="http://ns.idimager.com/ics/1.0/"><rdf:Bag><rdf:li ics:LabelName="Anna"/></rdf:Bag></ics:TagStructure>
<mwg-rs:Regions xmlns:mwg-rs="http://www.metadataworkinggroup.com/schemas/regions/" rdf:parseType="Resource"><mwg-rs:RegionList><rdf:Bag><rdf:li><rdf:Description mwg-rs:Name="Anna" mwg-rs:Type="Face"/></rdf:li></rdf:Bag></mwg-rs:RegionList></mwg-rs:Regions>
<MP:RegionInfo xmlns:MP="http://ns.microsoft.com/photo/1.2/" xmlns:MPRI="http://ns.microsoft.com/photo/1.2/t/RegionInfo#" xmlns:MPReg="http://ns.microsoft.com/photo/1.2/t/Region#" rdf:parseType="Resource"><MPRI:Regions><rdf:Bag><rdf:li MPReg:PersonDisplayName="Anna" MPReg:Rectangle="0.1, 0.1, 0.2, 0.2"/></rdf:Bag></MPRI:Regions></MP:RegionInfo>
<iptcExt:PersonInImage xmlns:iptcExt="http://iptc.org/std/Iptc4xmpExt/2008-02-29/"><rdf:Bag><rdf:li>Anna</rdf:li></rdf:Bag></iptcExt:PersonInImage>
<iptcExt:PersonInImageWDetails xmlns:iptcExt="http://iptc.org/std/Iptc4xmpExt/2008-02-29/"><rdf:Bag><rdf:li rdf:parseType="Resource"><iptcExt:PersonName><rdf:Alt><rdf:li xml:lang="x-default">Anna</rdf:li></rdf:Alt></iptcExt:PersonName></rdf:li></rdf:Bag></iptcExt:PersonInImageWDetails>
<iptcExt:ImageRegion xmlns:iptcExt="http://iptc.org/std/Iptc4xmpExt/2008-02-29/"><rdf:Bag><rdf:li rdf:parseType="Resource"><iptcExt:Name>Anna</iptcExt:Name></rdf:li></rdf:Bag></iptcExt:ImageRegion>
<mediapro:People xmlns:mediapro="http://ns.iview-multimedia.com/mediapro/1.0/"><rdf:Bag><rdf:li>Anna</rdf:li></rdf:Bag></mediapro:People>
<prism:person xmlns:prism="http://prismstandard.org/namespaces/basic/2.0/">Anna</prism:person>
<xmpMM:Pantry xmlns:xmpMM="http://ns.adobe.com/xap/1.0/mm/"><rdf:Bag><rdf:li><rdf:Description><dc:subject><rdf:Bag><rdf:li>Anna</rdf:li></rdf:Bag></dc:subject></rdf:Description></rdf:li></rdf:Bag></xmpMM:Pantry>"#;
const CAPTIONS: &str = r#"<dc:description><rdf:Alt><rdf:li xml:lang="x-default">Anna at sea</rdf:li></rdf:Alt></dc:description><photoshop:Headline xmlns:photoshop="http://ns.adobe.com/photoshop/1.0/">Anna sails</photoshop:Headline>"#;

#[test]
fn names_of_people_leave_with_private_keywords_and_stay_otherwise() {
    let family: Paths = &[&["Family", "Anna"]];
    let all = Photo::jpeg(&packet("Friends", "Beach", &[PRIVATE_FIELDS, CAPTIONS]));
    let names = |packet: &str| packet.matches("Anna").count();
    for title in ["", "A title"] {
        let mut unreadable = export_of(&[], title);
        let public = all.packet(&unreadable);
        for field in [
            "weightedFlatSubject",
            "Regions",
            "RegionInfo",
            "PersonInImage",
        ] {
            assert!(
                public.contains(field),
                "{field}, title {title:?}:\n{public}"
            );
        }
        assert!(public.contains(r#"mwg-rs:Name="Anna""#));
        unreadable.withheld = None;
        let unreadable = all.packet(&unreadable);

        let _rules = Rules::private(family);
        let embedded = all.packet(&export_of(&[], title));
        let in_rrdata = all.packet(&export_of(family, title));
        for output in [unreadable, embedded, in_rrdata] {
            assert_eq!(names(&output), 2, "title {title:?}:\n{output}");
            assert!(output.contains("Anna at sea") && output.contains("Anna sails"));
            assert!(
                !output.contains("Regions") && !output.contains("Face"),
                "{output}"
            );
            xmp_dom::validate(&output).unwrap();
        }
    }
}

#[test]
fn a_private_name_in_any_keyword_or_person_field_is_found() {
    let _rules = Rules::private(&[&["Family", "Anna"]]);
    let public = "<dc:subject><rdf:Bag><rdf:li>Beach</rdf:li></rdf:Bag></dc:subject>";
    for field in PRIVATE_FIELDS.lines() {
        let photo = Photo::jpeg(&packet("", "", &[public, field]));
        let output = photo.packet(&export_of(&[], ""));
        assert!(
            !output.contains("Anna") && !output.contains("Beach"),
            "{field}\n{output}"
        );
        let photo = Photo::jpeg(&packet("", "", &[public, &field.replace("Anna", "Tom")]));
        let output = photo.packet(&export_of(&[], ""));
        assert!(
            output.contains("Tom") && output.contains("Beach"),
            "{field}\n{output}"
        );
    }

    let flat = r#"<digiKam:TagsList xmlns:digiKam="http://www.digikam.org/ns/1.0/"><rdf:Seq><rdf:li>Anna</rdf:li></rdf:Seq></digiKam:TagsList>"#;
    let photo = Photo::jpeg(&packet("Beach", "Anna", &[SUBJECT, flat]));
    assert!(!photo.packet(&export_of(&[], "")).contains("Anna"));
}

/// A TIFF with its packet where and how a test wants it, which the encoders can't do.
struct RawTiff {
    big_endian: bool,
    kind: u16,
    after_pixels: bool,
}

const LITTLE: RawTiff = RawTiff {
    big_endian: false,
    kind: 1,
    after_pixels: false,
};

impl RawTiff {
    fn photo(&self, packet: &[u8]) -> Photo {
        const SIDE: u32 = 64;
        let short = |v: u16| match self.big_endian {
            true => v.to_be_bytes(),
            false => v.to_le_bytes(),
        };
        let long = |v: u32| match self.big_endian {
            true => v.to_be_bytes(),
            false => v.to_le_bytes(),
        };
        let pixels = [128u8; (SIDE * SIDE * 3) as usize];
        let mut bytes = if self.big_endian { b"MM" } else { b"II" }.to_vec();
        bytes.extend(short(42));
        bytes.extend(long(0));
        let mut blocks = [packet, &pixels[..]];
        if self.after_pixels {
            blocks.reverse();
        }
        let mut offsets = Vec::new();
        for block in blocks {
            offsets.push(bytes.len() as u32);
            bytes.extend(block);
            bytes.resize(bytes.len().next_multiple_of(2), 0);
        }
        if self.after_pixels {
            offsets.reverse();
        }
        let bits = bytes.len() as u32;
        bytes.extend([short(8), short(8), short(8)].concat());
        let directory = long(bytes.len() as u32);
        bytes[4..8].copy_from_slice(&directory);
        let entries = [
            (256, 4, 1, SIDE),
            (257, 4, 1, SIDE),
            (258, 3, 3, bits),
            (262, 3, 1, 2),
            (273, 4, 1, offsets[1]),
            (277, 3, 1, 3),
            (278, 4, 1, SIDE),
            (279, 4, 1, pixels.len() as u32),
            (700, self.kind, packet.len() as u32, offsets[0]),
        ];
        bytes.extend(short(entries.len() as u16));
        for (tag, kind, count, value) in entries {
            bytes.extend(short(tag));
            bytes.extend(short(kind));
            bytes.extend(long(count));
            if kind == 3 && count == 1 {
                bytes.extend([short(value as u16), [0, 0]].concat());
            } else {
                bytes.extend(long(value));
            }
        }
        bytes.extend(long(0));
        Photo::new("source.tif", &bytes)
    }
}

const TEXTS: &str = r#"<dc:title><rdf:Alt><rdf:li xml:lang="x-default">Harbour at dawn</rdf:li></rdf:Alt></dc:title><dc:description><rdf:Alt><rdf:li xml:lang="x-default">Boats before the wind</rdf:li></rdf:Alt></dc:description><dc:creator><rdf:Seq><rdf:li>Sam Sample</rdf:li></rdf:Seq></dc:creator>"#;
const KEPT_TEXTS: [&str; 3] = ["Harbour at dawn", "Boats before the wind", "Sam Sample"];

fn sized_packet(size: usize, fields: &[&str]) -> String {
    let history = format!(
        r#"<f:History xmlns:f="urn:foreign">{}</f:History>"#,
        "x".repeat(size)
    );
    packet("Family", "Anna", &[fields, &[history.as_str()]].concat())
}

/// The JPEG and the TIFF as an export writes them.
fn exports(source: &Photo, xmp: &ExportXmp) -> [(&'static str, String); 2] {
    let privacy = ExportMetadataPrivacy::gps_only(false);
    let path = source.path.to_str().unwrap();
    let image = image::DynamicImage::new_rgb8(16, 8);
    let mut jpeg = Cursor::new(Vec::new());
    image.write_to(&mut jpeg, image::ImageFormat::Jpeg).unwrap();
    let mut jpeg = jpeg.into_inner();
    write_image_with_metadata(&mut jpeg, path, "jpg", privacy, xmp, None, true).unwrap();
    let tiff = crate::metadata::tiff_metadata::encode_tiff_with_metadata(
        &image,
        crate::metadata::tiff_metadata::TiffSamples::Eight,
        export_exif(path, privacy, Some((16, 8)), true, xmp).as_ref(),
        export_xmp_packet(path, privacy, xmp).as_deref(),
        None,
        None,
    )
    .unwrap();
    [("JPEG", jpeg), ("TIFF", tiff)]
        .map(|(format, bytes)| (format, String::from_utf8_lossy(&bytes).into_owned()))
}

#[test]
fn a_large_tiff_packet_keeps_title_caption_and_creator() {
    for size in [6_000, 200_000] {
        let source = LITTLE.photo(sized_packet(size, &[TEXTS]).as_bytes());
        for (format, output) in exports(&source, &export_of(&[], "")) {
            for text in KEPT_TEXTS {
                assert!(output.contains(text), "{format}, {size} bytes: {text}");
            }
        }
    }
}

#[test]
fn tiff_packets_are_read_whatever_their_size_byte_order_type_and_place() {
    for size in [3_000, 5_000, 50_000, 200_000] {
        let written = sized_packet(size, &[TEXTS]);
        for big_endian in [false, true] {
            for kind in [1, 7] {
                for after_pixels in [false, true] {
                    let source = RawTiff {
                        big_endian,
                        kind,
                        after_pixels,
                    }
                    .photo(written.as_bytes());
                    assert!(
                        source
                            .packet(&export_of(&[], ""))
                            .contains("Harbour at dawn"),
                        "{size} bytes, big endian {big_endian}, type {kind}, after {after_pixels}"
                    );
                }
            }
        }
    }
}

#[test]
fn private_keywords_leave_a_large_tiff_packet_and_title_and_caption_stay() {
    let _rules = Rules::private(&[&["Family"]]);
    let person = r#"<iptcExt:PersonInImage xmlns:iptcExt="http://iptc.org/std/Iptc4xmpExt/2008-02-29/"><rdf:Bag><rdf:li>Anna</rdf:li></rdf:Bag></iptcExt:PersonInImage>"#;
    for size in [6_000, 200_000] {
        let written = sized_packet(size, &[TEXTS, SUBJECT, HIERARCHY, person]);
        let source = LITTLE.photo(written.as_bytes());
        for (format, output) in exports(&source, &export_of(&[], "")) {
            for text in KEPT_TEXTS {
                assert!(output.contains(text), "{format}, {size} bytes: {text}");
            }
            for name in ["Anna", "Family", "Beach", "PersonInImage"] {
                assert!(!output.contains(name), "{format}, {size} bytes: {name}");
            }
        }
    }
}

thread_local! {
    static WARNINGS: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
}

struct Warnings;

impl log::Log for Warnings {
    fn enabled(&self, metadata: &log::Metadata) -> bool {
        metadata.level() <= log::Level::Warn
    }

    fn log(&self, record: &log::Record) {
        if self.enabled(record.metadata()) {
            WARNINGS.with_borrow_mut(|warnings| warnings.push(record.args().to_string()));
        }
    }

    fn flush(&self) {}
}

fn warnings_of<T>(run: impl FnOnce() -> T) -> (T, Vec<String>) {
    static LOGGER: Warnings = Warnings;
    let _ = log::set_logger(&LOGGER);
    log::set_max_level(log::LevelFilter::Warn);
    WARNINGS.take();
    let result = run();
    (result, WARNINGS.take())
}

#[test]
fn an_unusable_tiff_packet_warns_and_is_left_out() {
    let damaged = sized_packet(6_000, &[TEXTS]).replace("</f:History>", "</f:Other>");
    let mut not_text = sized_packet(6_000, &[TEXTS]).into_bytes();
    not_text.push(0xFF);
    let too_large = sized_packet(xmp_dom::MAX_BYTES, &[TEXTS]);
    for (case, bytes) in [
        ("damaged", damaged.as_bytes()),
        ("not UTF-8", &not_text),
        ("over 16 MiB", too_large.as_bytes()),
    ] {
        let source = LITTLE.photo(bytes);
        let (outputs, warnings) = warnings_of(|| exports(&source, &export_of(&[], "")));
        for (format, output) in outputs {
            assert!(!output.contains("Harbour at dawn"), "{case}, {format}");
        }
        assert!(
            warnings
                .iter()
                .any(|warning| warning.contains("source.tif")),
            "{case}: {warnings:?}"
        );
    }
}

#[test]
fn an_unreadable_tiff_packet_takes_the_iptc_keywords_out() {
    let _rules = Rules::private(&[&["Family"]]);
    let packet = packet("Family", "Anna", &[SUBJECT, HIERARCHY]);
    let damaged = packet.replace("</rdf:RDF>", "\u{1}</rdf:RDF>");
    assert_ne!(damaged, packet);
    for (case, packet, kept) in [
        ("damaged", Some(damaged.as_str()), false),
        ("none", None, true),
    ] {
        let source = Photo::tiff(&exif_with(0x83BB, iptc("Beach")), packet);
        let exif = source.exif(&export_of(&[], ""));
        let found = exif.get_tag_by_hex(0x83BB, None).next().is_some();
        assert_eq!(found, kept, "{case}");
    }
}

#[test]
fn a_text_cleared_in_the_app_does_not_come_back_from_a_large_tiff_packet() {
    let source = LITTLE.photo(sized_packet(200_000, &[TEXTS]).as_bytes());
    let mut metadata = ImageMetadata::default();
    metadata.meta.cleared = strings(&["title", "creator"]);
    metadata.meta.caption = "Boats after the wind".to_string();
    let [(_, jpeg), _] = exports(&source, &ExportXmp::from_metadata(&metadata));
    for text in KEPT_TEXTS {
        assert!(!jpeg.contains(text), "{text}");
    }
    assert!(jpeg.contains("Boats after the wind"));
}

/// Guard: nothing to warn about without a packet, and NULs after one are padding.
#[test]
fn a_tiff_without_a_packet_or_with_a_padded_one_gives_no_warning() {
    let plain = Photo::tiff(&Metadata::new(), None);
    let padded = format!("{}\0\0\0", packet("", "", &[TEXTS]));
    let padded = Photo::tiff(&Metadata::new(), Some(&padded));
    let large = RawTiff {
        after_pixels: true,
        ..LITTLE
    }
    .photo(packet("", "", &[TEXTS]).as_bytes());
    for source in [plain, padded, large] {
        let (_, warnings) = warnings_of(|| exports(&source, &export_of(&[], "")));
        assert!(warnings.is_empty(), "{warnings:?}");
    }
}

#[path = "rapidroom_export_metadata_cleared_texts_tests.rs"]
mod cleared_texts_tests;

#[path = "rapidroom_export_metadata_location_tests.rs"]
mod location_tests;

#[path = "rapidroom_export_metadata_large_blocks_tests.rs"]
mod large_blocks_tests;

#[cfg(target_os = "linux")]
#[path = "rapidroom_export_metadata_layered_tiff_tests.rs"]
mod layered_tiff_tests;
