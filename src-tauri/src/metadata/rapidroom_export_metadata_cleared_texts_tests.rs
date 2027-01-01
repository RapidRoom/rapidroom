use super::*;
use crate::catalog::iptc::{load_meta_for_paths, set_meta_for_paths};
use crate::library::file_ops::card_mode_test_support::CardMode;
use crate::metadata::rapidroom_cleared_texts::cleared_texts;
use crate::metadata::sidecar::{
    get_primary_sidecar_path, load_sidecar, update_sidecar, update_sidecar_file,
};

const FIELDS: [(&str, &str); 4] = [
    ("title", "Harbour at dawn"),
    ("caption", "Boats before the wind"),
    ("creator", "Sam Sample"),
    ("copyright", "Example Press"),
];
const XMP: &str = r#"<dc:title><rdf:Alt><rdf:li xml:lang="x-default">Harbour at dawn</rdf:li></rdf:Alt></dc:title><dc:description><rdf:Alt><rdf:li xml:lang="x-default">Boats before the wind</rdf:li></rdf:Alt></dc:description><dc:creator><rdf:Seq><rdf:li>Sam Sample</rdf:li></rdf:Seq></dc:creator><dc:rights><rdf:Alt><rdf:li xml:lang="x-default">Example Press</rdf:li></rdf:Alt></dc:rights><photoshop:City xmlns:photoshop="http://ns.adobe.com/photoshop/1.0/">Hilo</photoshop:City>"#;

fn windows_text(tag: u16, text: &str) -> ExifTag {
    ExifTag::UnknownINT8U(xp_keywords(text), tag, ExifTagGroup::GENERIC)
}

fn source_exif() -> Metadata {
    let [title, caption, creator, copyright] = FIELDS.map(|(_, text)| text);
    let mut exif = exif_with(
        0x83BB,
        [title, caption, creator, copyright].concat().into_bytes(),
    );
    exif.set_tag(ExifTag::ImageDescription(caption.to_string()));
    exif.set_tag(ExifTag::UserComment(encode_user_comment(caption)));
    exif.set_tag(ExifTag::Artist(creator.to_string()));
    exif.set_tag(ExifTag::Copyright(copyright.to_string()));
    exif.set_tag(ExifTag::Make("Sony".to_string()));
    exif.set_tag(windows_text(0x9C9B, title));
    exif.set_tag(windows_text(0x9C9C, caption));
    exif.set_tag(windows_text(0x9C9D, creator));
    exif.set_tag(windows_text(0x9C9F, caption));
    for (tag, text) in [(0xA436, title), (0xA437, creator)] {
        exif.set_tag(ExifTag::UnknownINT8U(
            text.as_bytes().to_vec(),
            tag,
            ExifTagGroup::EXIF,
        ));
    }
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

/// What the metadata panel sends.
fn patch(photo: &Photo, patch: serde_json::Value) {
    let path = photo.path.to_str().unwrap().to_string();
    set_meta_for_paths(vec![path], serde_json::from_value(patch).unwrap()).unwrap();
}

fn saved(photo: &Photo) -> ImageMetadata {
    load_sidecar(&get_primary_sidecar_path(&photo.path))
}

fn cleared(names: &[&str]) -> ExportXmp {
    let mut metadata = ImageMetadata::default();
    metadata.meta.cleared = strings(names);
    ExportXmp::from_metadata(&metadata)
}

/// Every text in the EXIF tags and in the XMP of an export, in all five formats.
fn exported(photo: &Photo) -> Vec<(&'static str, String)> {
    let settings = serde_json::from_value(serde_json::json!({
        "jpegQuality": 90, "keepMetadata": true, "stripGps": false,
        "resize": null, "filenameTemplate": null, "watermark": null,
    }))
    .unwrap();
    [
        ("jpg", FileExtension::JPEG),
        ("tiff", FileExtension::TIFF),
        (
            "png",
            FileExtension::PNG {
                as_zTXt_chunk: true,
            },
        ),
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
            &ExportXmp::from_metadata(&saved(photo)),
            &settings,
        )
        .unwrap();
        let bytes = std::fs::read(&output).unwrap();
        std::fs::remove_file(&output).unwrap();
        let exif = Metadata::new_from_vec(&bytes, file_type).unwrap();
        let mut found = bytes;
        for tag in exif.get_ifds().iter().flat_map(|ifd| ifd.get_tags()) {
            found.extend(tag.value_as_u8_vec(&exif.get_endian()));
        }
        // Without the zero bytes, the UTF-16 of the Windows tags reads as text.
        let text = String::from_utf8_lossy(&found).replace('\0', "");
        (format, text)
    })
    .collect()
}

#[test]
fn a_text_cleared_in_the_panel_is_missing_from_every_format_and_the_others_stay() {
    let _mode = CardMode::off();
    for source in [jpeg_source, tiff_source] {
        for (field, old) in FIELDS {
            let photo = source();
            patch(&photo, serde_json::json!({ field: "" }));
            for (format, output) in exported(&photo) {
                assert!(!output.contains(old), "{field} in {format}");
                for (other, text) in FIELDS.iter().filter(|(other, _)| *other != field) {
                    assert!(output.contains(text), "{other} without {field}, {format}");
                }
                assert!(
                    output.contains("Hilo") && output.contains("Sony"),
                    "{format}"
                );
            }
            patch(&photo, serde_json::json!({ field: "Filled again" }));
            for (format, output) in exported(&photo) {
                assert!(output.contains("Filled again"), "{field} in {format}");
            }
        }
    }
}

/// Guard: an empty field alone is no clear, whichever version wrote the `.rrdata`.
#[test]
fn texts_nobody_touched_stay_in_every_format() {
    let _mode = CardMode::off();
    let from_2_6 = r#"{"version":1,"rating":3,"rating_is_explicit":true,"title":"","tags":["user:Sea"],"adjustments":null}"#;
    for source in [jpeg_source, tiff_source] {
        for sidecar in [None, Some(from_2_6)] {
            let photo = source();
            if let Some(sidecar) = sidecar {
                std::fs::write(get_primary_sidecar_path(&photo.path), sidecar).unwrap();
                patch(
                    &photo,
                    serde_json::json!({ "location": { "city": "Kona" } }),
                );
            }
            for (format, output) in exported(&photo) {
                for (field, text) in FIELDS {
                    assert!(output.contains(text), "{field} in {format}, {sidecar:?}");
                }
            }
            let block = photo.exif(&ExportXmp::from_metadata(&saved(&photo)));
            assert!(block.get_tag_by_hex(0x83BB, None).next().is_some());
        }
    }
}

#[test]
fn cleared_texts_leave_the_source_packet_however_it_is_written() {
    let aliased = XMP
        .replace("<dc:", "<core:")
        .replace("</dc:", "</core:")
        .replace(
            "<core:title>",
            r#"<core:title xmlns:core="http://purl.org/dc/elements/1.1/">"#,
        )
        .replace(
            "<core:description>",
            r#"<core:description xmlns:core="http://purl.org/dc/elements/1.1/">"#,
        )
        .replace(
            "<core:creator>",
            r#"<core:creator xmlns:core="http://purl.org/dc/elements/1.1/">"#,
        )
        .replace(
            "<core:rights>",
            r#"<core:rights xmlns:core="http://purl.org/dc/elements/1.1/">"#,
        );
    let attributes = packet("", "", &[]).replace(
        r#"rdf:about="""#,
        r#"rdf:about="" xmlns:tiff="http://ns.adobe.com/tiff/1.0/" xmlns:exif="http://ns.adobe.com/exif/1.0/" xmlns:exifEX="http://cipa.jp/exif/1.0/" xmlns:acdsee="http://ns.acdsee.com/iptc/1.0/" dc:title="Harbour at dawn" exifEX:ImageTitle="Harbour at dawn" acdsee:caption="Harbour at dawn" acdsee:notes="Boats before the wind" exifEX:Photographer="Sam Sample" acdsee:author="Sam Sample" exif:UserComment="Boats before the wind" tiff:ImageDescription="Boats before the wind" tiff:Artist="Sam Sample" tiff:Copyright="Example Press""#,
    );
    let second_block = packet("", "", &[]).replace(
        "</rdf:RDF>",
        &format!(r#"<rdf:Description xmlns:dc="http://purl.org/dc/elements/1.1/">{XMP}</rdf:Description></rdf:RDF>"#),
    );
    for (case, written) in [
        ("elements", packet("", "", &[XMP])),
        ("another prefix", packet("", "", &[&aliased])),
        ("attributes and copies", attributes),
        ("second description", second_block),
        ("padded", format!("{}\0\0", packet("", "", &[XMP]))),
    ] {
        let photo = Photo::jpeg(&written);
        for (field, old) in FIELDS {
            for filled in [false, true] {
                let mut metadata = ImageMetadata::default();
                metadata.meta.cleared = strings(&[field]);
                if filled {
                    metadata.meta.location = Some(Location {
                        city: "Kona".to_string(),
                        ..Default::default()
                    });
                }
                let output = photo.packet(&ExportXmp::from_metadata(&metadata));
                assert!(!output.contains(old), "{field}, {case}:\n{output}");
                for (other, text) in FIELDS.iter().filter(|(other, _)| *other != field) {
                    assert!(output.contains(text), "{other}, {case}:\n{output}");
                }
                xmp_dom::validate(&output).unwrap();
            }
        }
    }
}

#[test]
fn cleared_texts_leave_the_exif_tags_with_their_windows_copies() {
    let photo = jpeg_source();
    let gone = |names: &[&str], ids: &[u16]| {
        let exif = photo.exif(&cleared(names));
        for id in [
            0x010E, 0x9286, 0x013B, 0x8298, 0x9C9B, 0x9C9C, 0x9C9D, 0x9C9F, 0xA436, 0xA437,
        ] {
            let found = exif.get_tag_by_hex(id, None).next().is_some();
            assert_eq!(found, !ids.contains(&id), "{names:?}, tag {id:#06x}");
        }
    };
    gone(&[], &[]);
    gone(&["title"], &[0x010E, 0x9C9B, 0xA436]);
    gone(&["caption"], &[0x010E, 0x9286, 0x9C9C, 0x9C9F]);
    gone(&["creator"], &[0x013B, 0x9C9D, 0xA437]);
    gone(&["copyright"], &[0x8298]);
    gone(&["location", "keywords"], &[]);

    let mut metadata = ImageMetadata::default();
    metadata.meta.cleared = strings(&["title"]);
    metadata.meta.caption = "Boats after the wind".to_string();
    let exif = photo.exif(&ExportXmp::from_metadata(&metadata));
    assert!(matches!(
        exif.get_tag(&ExifTag::ImageDescription(String::new())).next(),
        Some(ExifTag::ImageDescription(text)) if text.starts_with("Boats after the wind")
    ));
}

#[test]
fn a_clear_takes_the_iptc_blocks_of_the_source_out() {
    for block in [0x83BB, 0x8649] {
        let photo = Photo::tiff(&exif_with(block, iptc("Beach")), None);
        for (names, kept) in [(&[][..], true), (&["copyright"], false), (&["gps"], true)] {
            let exif = photo.exif(&cleared(names));
            let found = exif.get_tag_by_hex(block, None).next().is_some();
            assert_eq!(found, kept, "{block:#06x}, {names:?}");
        }
    }
}

#[test]
fn a_cleared_camera_artist_and_copyright_stay_out_of_a_raw_export() {
    let _mode = CardMode::off();
    let photo = Photo::new("photo.ARW", b"not a real raw file");
    std::fs::write(
        get_primary_sidecar_path(&photo.path),
        r#"{"version":1,"rating":0,"adjustments":null,"exif":{"Artist":"\"Sam Sample\"","Copyright":"\"Example Press\"","Make":"\"Sony\""}}"#,
    )
    .unwrap();
    let texts = || {
        let xmp = ExportXmp::from_metadata(&saved(&photo));
        let exif = photo.exif(&xmp);
        let tag = |id| exif.get_tag_by_hex(id, None).next().is_some();
        let packet = photo.packet(&xmp);
        [
            tag(0x013B),
            tag(0x8298),
            tag(0x010F),
            packet.contains("Sam Sample"),
            packet.contains("Example Press"),
        ]
    };
    assert_eq!(texts(), [true; 5]);
    patch(&photo, serde_json::json!({ "creator": "" }));
    assert_eq!(texts(), [false, true, true, false, true]);
    patch(&photo, serde_json::json!({ "copyright": "" }));
    assert_eq!(texts(), [false, false, true, false, false]);
}

#[test]
fn the_panel_shows_a_cleared_text_as_empty_and_later_edits_keep_it_cleared() {
    let _mode = CardMode::off();
    let photo = jpeg_source();
    let path = photo.path.to_str().unwrap().to_string();
    let sidecar = get_primary_sidecar_path(&photo.path);
    let exif = r#"{"version":1,"rating":0,"adjustments":null,"exif":{"Artist":"Sam Sample","Copyright":"Example Press"}}"#;
    std::fs::write(&sidecar, exif).unwrap();
    let shown = || {
        let metas = tauri::async_runtime::block_on(load_meta_for_paths(vec![path.clone()]));
        let meta = metas.unwrap().metas.remove(&path).unwrap();
        (meta.creator, meta.copyright)
    };
    assert_eq!(shown(), ("Sam Sample".into(), "Example Press".into()));
    patch(&photo, serde_json::json!({ "creator": "" }));
    assert_eq!(shown(), (String::new(), "Example Press".into()));

    update_sidecar(&sidecar, &photo.path, |metadata| metadata.meta.rating = 4).unwrap();
    update_sidecar(&sidecar, &photo.path, |metadata| metadata.meta.rating = 5).unwrap();
    assert_eq!(shown(), (String::new(), "Example Press".into()));
    for (format, output) in exported(&photo) {
        assert!(!output.contains("Sam Sample"), "{format}");
    }
}

/// Guard: undoing a first entry puts an empty text back, which is no clear.
#[test]
fn an_undone_entry_leaves_the_text_of_the_source_alone() {
    let _mode = CardMode::off();
    let photo = jpeg_source();
    patch(&photo, serde_json::json!({ "title": "Typed by mistake" }));
    let undo = serde_json::json!({ "title": "", "untouched": ["title"] });
    patch(&photo, undo);
    for (format, output) in exported(&photo) {
        assert!(output.contains("Harbour at dawn"), "{format}");
        assert!(!output.contains("Typed by mistake"), "{format}");
    }
}

struct XmpUpdates(#[allow(dead_code)] std::sync::MutexGuard<'static, ()>);

impl XmpUpdates {
    fn on() -> Self {
        let guard = crate::catalog::index::rapidroom_tests::catalog_guard();
        crate::metadata::xmp::configure(&crate::app::settings::AppSettings {
            enable_xmp_sync: Some(true),
            create_xmp_if_missing: Some(true),
            ..Default::default()
        });
        Self(guard)
    }
}

impl Drop for XmpUpdates {
    fn drop(&mut self) {
        crate::metadata::xmp::configure(&Default::default());
    }
}

#[test]
fn an_undone_entry_does_not_come_back_from_the_xmp() {
    let _updates = XmpUpdates::on();
    let _mode = CardMode::off();
    for (field, text) in FIELDS {
        let photo = jpeg_source();
        let send = |value: serde_json::Value| {
            patch(&photo, value);
            crate::metadata::xmp::flush_pending();
        };
        let xmp = || std::fs::read_to_string(photo.path.with_extension("xmp")).unwrap();
        send(serde_json::json!({ "location": { "city": "Hilo" }, field: "Typed by mistake" }));
        assert!(xmp().contains("Typed by mistake"), "{field}");
        patch(
            &photo,
            serde_json::json!({ field: "", "untouched": [field] }),
        );
        let sidecar = get_primary_sidecar_path(&photo.path);
        update_sidecar_file(&sidecar, |metadata| metadata.meta.rating = 3).unwrap();
        assert_eq!(cleared_texts(&saved(&photo).meta), strings(&[]), "{field}");
        crate::metadata::xmp::flush_pending();
        assert!(!xmp().contains("Typed by mistake"), "{field}");
        send(serde_json::json!({ "location": { "city": "Kona" } }));
        assert_eq!(cleared_texts(&saved(&photo).meta), strings(&[]), "{field}");
        for (format, output) in exported(&photo) {
            assert!(output.contains(text), "{field} {format}");
            assert!(!output.contains("Typed by mistake"), "{field} {format}");
        }

        send(serde_json::json!({ field: "" }));
        assert_eq!(cleared_texts(&saved(&photo).meta), strings(&[field]));
    }
}

/// Saves the EXIF of the photo in its `.rrdata`, as the app does.
fn with_saved_exif(photo: Photo) -> Photo {
    let sidecar = get_primary_sidecar_path(&photo.path);
    update_sidecar(&sidecar, &photo.path, |metadata| {
        crate::metadata::sidecar::fill_missing_exif(metadata, &photo.path).unwrap();
    })
    .unwrap();
    photo
}

fn shown(photo: &Photo) -> crate::metadata::sidecar::Meta {
    let path = photo.path.to_str().unwrap().to_string();
    let metas = tauri::async_runtime::block_on(load_meta_for_paths(vec![path.clone()]));
    metas.unwrap().metas.remove(&path).unwrap()
}

/// The panel shows ImageDescription as the title, so clearing the caption must not take it.
#[test]
fn a_cleared_caption_leaves_the_title_that_the_panel_shows() {
    let _mode = CardMode::off();
    let mut exif = Metadata::new();
    exif.set_tag(ExifTag::ImageDescription("Harbour at dawn".to_string()));
    exif.set_tag(ExifTag::UserComment(encode_user_comment("Comment")));
    let photo = with_saved_exif(Photo::tiff(&exif, None));
    assert_eq!(shown(&photo).title, "Harbour at dawn");
    assert_ne!(shown(&photo).caption, "");

    patch(&photo, serde_json::json!({ "caption": "" }));
    assert_eq!(shown(&photo).title, "Harbour at dawn");
    for (format, output) in exported(&photo) {
        assert!(output.contains("Harbour at dawn"), "{format}");
        assert!(!output.contains("Comment"), "{format}");
    }
    patch(&photo, serde_json::json!({ "title": "" }));
    for (format, output) in exported(&photo) {
        assert!(!output.contains("Harbour at dawn"), "{format}");
    }
}

/// Lightroom writes the caption to ImageDescription too, and the panel shows that as the title.
#[test]
fn a_cleared_title_takes_the_same_text_out_of_the_xmp_caption_unless_it_is_shown_there() {
    let _mode = CardMode::off();
    for (caption, kept) in [("", false), ("Boats before the wind", true)] {
        let mut exif = Metadata::new();
        exif.set_tag(ExifTag::ImageDescription(
            "Boats before the wind".to_string(),
        ));
        let photo = with_saved_exif(Photo::tiff(&exif, Some(&packet("", "", &[XMP]))));
        assert_eq!(shown(&photo).title, "Boats before the wind");
        if kept {
            patch(&photo, serde_json::json!({ "caption": caption }));
        }
        patch(&photo, serde_json::json!({ "title": "" }));
        for (format, output) in exported(&photo) {
            let found = output.contains("Boats before the wind");
            assert_eq!(found, kept, "{format}, caption {caption:?}");
            assert!(output.contains("Sam Sample"), "{format}");
        }
    }
}

/// A newer version lists more than this one knows, for example the location of the file.
#[test]
fn an_edit_keeps_the_names_a_newer_version_listed() {
    let _mode = CardMode::off();
    let photo = jpeg_source();
    let sidecar = get_primary_sidecar_path(&photo.path);
    let newer = r#"{"version":1,"rating":0,"adjustments":null,"title":"Typed","cleared":["title","caption","creator:untouched","file_gps"]}"#;
    std::fs::write(&sidecar, newer).unwrap();
    let names = |step: &str| {
        let cleared = saved(&photo).meta.cleared;
        let count = cleared.iter().filter(|name| *name == "file_gps").count();
        assert_eq!(count, 1, "{step}: {cleared:?}");
        assert!(cleared.contains(&"caption".to_string()), "{step}");
        for gone in ["title", "creator:untouched"] {
            assert!(!cleared.contains(&gone.to_string()), "{step}: {cleared:?}");
        }
    };
    update_sidecar_file(&sidecar, |metadata| metadata.meta.rating = 3).unwrap();
    names("rating");
    update_sidecar(&sidecar, &photo.path, |metadata| metadata.meta.rating = 5).unwrap();
    names("rating with .xmp");
    patch(
        &photo,
        serde_json::json!({ "location": { "city": "Hilo" } }),
    );
    names("metadata panel");
}

#[test]
fn a_hidden_character_in_a_text_stays_out_of_the_exported_packet() {
    let _mode = CardMode::off();
    for photo in [jpeg_source(), Photo::tiff(&Metadata::new(), None)] {
        patch(&photo, serde_json::json!({ "title": "Quay\u{2}side" }));
        let written = photo.packet(&ExportXmp::from_metadata(&saved(&photo)));
        assert!(written.contains("Quayside") && !written.contains('\u{2}'));
    }
}

fn exported_text(metadata: &Metadata, tag: &ExifTag) -> String {
    match metadata.get_tag(tag).next() {
        Some(
            ExifTag::Artist(text) | ExifTag::Copyright(text) | ExifTag::ImageDescription(text),
        ) => text.trim_end_matches('\0').to_string(),
        other => panic!("{other:?}"),
    }
}

/// The `.rrdata` has only the start and the end of a long text.
#[test]
fn an_untouched_text_of_the_source_is_exported_whole() {
    let _mode = CardMode::off();
    let caption = format!("{}The end", "Boats before the wind. ".repeat(40));
    let copyright = format!("{}Example Press", "All rights reserved. ".repeat(40));
    let creator = r#"Sam "Sunny" Sample"#;
    let mut exif = Metadata::new();
    exif.set_tag(ExifTag::ImageDescription(caption.clone()));
    exif.set_tag(ExifTag::Copyright(copyright.clone()));
    exif.set_tag(ExifTag::Artist(creator.to_string()));
    let jpeg = Photo::jpeg(&packet("", "", &[]));
    let mut bytes = std::fs::read(&jpeg.path).unwrap();
    exif.write_to_vec(&mut bytes, FileExtension::JPEG).unwrap();
    std::fs::write(&jpeg.path, bytes).unwrap();
    let mut png = Cursor::new(Vec::new());
    image::DynamicImage::new_rgb8(8, 8)
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    let mut png = png.into_inner();
    let as_png = FileExtension::PNG {
        as_zTXt_chunk: false,
    };
    exif.write_to_vec(&mut png, as_png).unwrap();
    let png = Photo::new("source.png", &png);
    for photo in [jpeg, png, Photo::tiff(&exif, None)] {
        let stored = crate::metadata::exif_processing::read_exif_data_from_bytes(
            photo.path.to_str().unwrap(),
            &std::fs::read(&photo.path).unwrap(),
        );
        assert!(stored["ImageDescription"].len() < 500);
        let sidecar = get_primary_sidecar_path(&photo.path);
        update_sidecar_file(&sidecar, |metadata| metadata.exif = Some(stored)).unwrap();
        let output = photo.exif(&ExportXmp::from_metadata(&saved(&photo)));
        for (tag, text) in [
            (ExifTag::ImageDescription(String::new()), caption.as_str()),
            (ExifTag::Copyright(String::new()), copyright.as_str()),
            (ExifTag::Artist(String::new()), creator),
        ] {
            assert_eq!(exported_text(&output, &tag), text);
        }
    }
}

#[test]
fn the_year_in_a_copyright_text_is_filled_in_everywhere() {
    let _mode = CardMode::off();
    let mut exif = source_exif();
    exif.set_tag(ExifTag::DateTimeOriginal("2025:03:04 10:00:00".into()));
    let photo = Photo::tiff(&exif, Some(&packet("", "", &[XMP])));
    patch(&photo, serde_json::json!({ "copyright": "{year} Archive" }));
    let xmp = ExportXmp::from_metadata(&saved(&photo));
    let output = photo.exif(&xmp);
    assert_eq!(
        exported_text(&output, &ExifTag::Copyright(String::new())),
        "2025 Archive"
    );
    let written = photo.packet(&xmp);
    assert!(written.contains("2025 Archive") && !written.contains("{year}"));
}

#[test]
fn an_undo_does_not_keep_the_shortened_text_of_the_source() {
    let _mode = CardMode::off();
    let long = format!("{}Example Press", "All rights reserved. ".repeat(40));
    let mut exif = Metadata::new();
    exif.set_tag(ExifTag::Copyright(long.clone()));
    exif.set_tag(ExifTag::Artist("Sam Sample".to_string()));
    let photo = with_saved_exif(Photo::tiff(&exif, None));
    let before = shown(&photo);
    assert!(before.copyright.len() < 500);
    let undo = serde_json::json!({ "copyright": before.copyright, "creator": before.creator });
    patch(
        &photo,
        serde_json::json!({ "copyright": "Mine", "creator": "Me" }),
    );
    patch(&photo, undo);
    let saved = saved(&photo);
    assert_eq!(saved.meta.copyright, "");
    assert_eq!(saved.meta.creator, "Sam Sample");
    let output = photo.exif(&ExportXmp::from_metadata(&saved));
    assert_eq!(
        exported_text(&output, &ExifTag::Copyright(String::new())),
        long
    );
}
