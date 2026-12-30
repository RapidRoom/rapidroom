//! Export metadata privacy filtering (issue #799).
//!
//! Idea adapted from `dpakkia/RapidRAW` commit `bef45fa8cc` (AGPL-3.0): when
//! exporting for sharing, camera/lens serial numbers, owner names, unique body
//! IDs, vendor MakerNotes and copied source XMP packets can identify the owner.
//! RapidRoom exposes this as a separate "Remove private metadata" switch next
//! to "Remove GPS Data" so Artist/Copyright and RapidRoom-written XMP fields
//! (ratings, color labels, keywords) can still be kept.

use crate::export::settings::ExportSettings;

/// Controls which privacy-sensitive metadata is stripped when exporting.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ExportMetadataPrivacy {
    pub strip_gps: bool,
    pub strip_private_metadata: bool,
}

impl ExportMetadataPrivacy {
    #[cfg(test)]
    pub const fn gps_only(strip_gps: bool) -> Self {
        Self {
            strip_gps,
            strip_private_metadata: false,
        }
    }

    pub const fn from_settings(settings: &ExportSettings) -> Self {
        Self {
            strip_gps: settings.strip_gps,
            strip_private_metadata: settings.strip_private_metadata,
        }
    }

    /// Returns true if a non-GPS EXIF/TIFF tag should be omitted from export.
    pub fn should_skip_exif_tag(self, tag: u16) -> bool {
        (self.strip_private_metadata && is_private_exif_tag(tag))
            // They can hold the city, and a copy of the EXIF and XMP of the source.
            || (self.strip_gps && matches!(tag, 0x83BB | 0x8649))
            || (!self.should_copy_source_xmp() && tag == TAG_TIFF_XML_PACKET)
    }

    /// Returns true when the source image's embedded XMP packet may be copied
    /// and merged into the export. When false, only RapidRoom-authored XMP
    /// fields (rating, label, keywords) are written to a fresh minimal packet.
    pub const fn should_copy_source_xmp(self) -> bool {
        !self.strip_gps && !self.strip_private_metadata
    }
}

/// TIFF IFD0 tag 700 (`XMLPacket` / `ApplicationNotes`) carrying embedded XMP.
const TAG_TIFF_XML_PACKET: u16 = 0x02BC;

/// EXIF/TIFF/DNG tag IDs stripped by "Remove private metadata".
///
/// Includes the legacy IPTC-NAA (`0x83BB`) and Photoshop image resources
/// (`0x8649`) blocks that TIFF sources carry: they hold the By-line and
/// contact fields and often a second copy of the EXIF serials and a thumbnail,
/// and the copied source XMP is dropped for the same reason.
///
/// Keeps `Artist` (`0x013B`), `Copyright` (`0x8298`), camera make/model, lens
/// make/model, exposure parameters, timestamps and color/resolution tags.
/// Note that `MakerNote` (`0x927C`) is also in `tiff_metadata::is_structural_tag`
/// because copying raw MakerNote bytes breaks internal TIFF offsets; listing it
/// here enforces the privacy guarantee independently.
pub fn is_private_exif_tag(tag: u16) -> bool {
    matches!(
        tag,
        TAG_TIFF_XML_PACKET
            | 0x927C // MakerNote (vendor blob: internal serials, owner data, shutter count)
            | 0x9C9D // XPAuthor (Windows Author)
            | 0xA420 // ImageUniqueID (per-image/body tracking ID)
            | 0xA430 // CameraOwnerName (little_exif: OwnerName)
            | 0xA431 // BodySerialNumber (little_exif: SerialNumber)
            | 0xA435 // LensSerialNumber
            | 0xC62F // DNG CameraSerialNumber
            | 0xC65D // DNG RawDataUniqueID
            | 0x83BB // IPTC-NAA (TIFF sources: By-line, credit, source, contact)
            | 0x8649 // Photoshop image resources (TIFF sources: IPTC copy, EXIF copy, thumbnail)
            | 0xC634 // DNGPrivateData (vendor blob, can hold a MakerNote copy)
            | 0xC68B // DNG OriginalRawFileName
            | 0xC68C // DNG OriginalRawFileData (embedded original raw file)
            | 0xFDE8 // Adobe/Photoshop OwnerName
            | 0xFDE9 // Adobe/Photoshop SerialNumber
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::settings::{ExportPreset, default_export_presets};
    use crate::export::encode::save_image_with_metadata;
    use crate::export::export_recipes::{builtin_export_recipes, preset_to_export_settings};
    use crate::export::settings::ExportSettings;
    use crate::metadata::export_metadata::ExportXmp;
    use crate::metadata::sidecar::ImageMetadata;
    use image::{DynamicImage, ImageBuffer, ImageDecoder, ImageFormat, Rgb};
    use little_exif::exif_tag::ExifTag;
    use little_exif::filetype::FileExtension;
    use little_exif::ifd::ExifTagGroup;
    use little_exif::metadata::Metadata;
    use std::fs;
    use std::io::Cursor;

    const SOURCE_XMP: &str = r#"<?xpacket begin="" id="W5M0MpCehiHzreSzNTczkc9d"?>
<x:xmpmeta xmlns:x="adobe:ns:meta/">
 <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
  <rdf:Description rdf:about=""
    xmlns:aux="http://ns.adobe.com/exif/1.0/aux/"
    xmlns:xmpMM="http://ns.adobe.com/xap/1.0/mm/">
   <aux:SerialNumber>XMP-BODY-SN-777</aux:SerialNumber>
   <aux:LensSerialNumber>XMP-LENS-SN-888</aux:LensSerialNumber>
   <xmpMM:DocumentID>xmp.did:private-doc-id</xmpMM:DocumentID>
  </rdf:Description>
 </rdf:RDF>
</x:xmpmeta>
<?xpacket end="w"?>"#;

    const PRIVATE_TAGS_COPIED_WHEN_OFF: &[u16] = &[
        0x9C9D, // XPAuthor
        0xA420, // ImageUniqueID
        0xA430, // CameraOwnerName
        0xA431, // BodySerialNumber
        0xA435, // LensSerialNumber
        0xC62F, // DNG CameraSerialNumber
        0xC65D, // DNG RawDataUniqueID
        0xFDE8, // Adobe OwnerName
        0xFDE9, // Adobe SerialNumber
        0x83BB, // IPTC-NAA
        0xC634, // DNGPrivateData
        0xC68B, // DNG OriginalRawFileName
    ];

    fn sample_image() -> DynamicImage {
        DynamicImage::ImageRgb8(ImageBuffer::from_fn(8, 6, |x, y| {
            Rgb([(x * 29) as u8, (y * 37) as u8, ((x + y) * 19) as u8])
        }))
    }

    fn export_settings(strip_gps: bool, strip_private_metadata: bool) -> ExportSettings {
        serde_json::from_value(serde_json::json!({
            "jpegQuality": 90,
            "keepMetadata": true,
            "stripGps": strip_gps,
            "stripPrivateMetadata": strip_private_metadata,
            "resize": null,
            "filenameTemplate": null,
            "watermark": null,
        }))
        .unwrap()
    }

    fn insert_jpeg_xmp_segment(jpeg: &mut Vec<u8>, packet: &str) {
        const NS: &[u8] = b"http://ns.adobe.com/xap/1.0/\0";
        let seg_len = u16::try_from(2 + NS.len() + packet.len()).unwrap();
        let mut insert_at = 2;
        while insert_at + 4 <= jpeg.len()
            && jpeg[insert_at] == 0xFF
            && (0xE0..=0xEF).contains(&jpeg[insert_at + 1])
        {
            let len = u16::from_be_bytes([jpeg[insert_at + 2], jpeg[insert_at + 3]]);
            insert_at += 2 + len as usize;
        }
        let mut segment = Vec::with_capacity(2 + seg_len as usize);
        segment.extend_from_slice(&[0xFF, 0xE1]);
        segment.extend_from_slice(&seg_len.to_be_bytes());
        segment.extend_from_slice(NS);
        segment.extend_from_slice(packet.as_bytes());
        jpeg.splice(insert_at..insert_at, segment);
    }

    fn build_source_jpeg_with_private_metadata(path: &std::path::Path) {
        let mut bytes = Vec::new();
        sample_image()
            .write_to(&mut Cursor::new(&mut bytes), ImageFormat::Jpeg)
            .unwrap();

        let mut meta = Metadata::new();
        // Private tags
        meta.set_tag(ExifTag::MakerNote(
            b"VENDOR_MAKERNOTE_INTERNAL_SN_42".to_vec(),
        ));
        meta.set_tag(ExifTag::ImageUniqueID(
            "0123456789abcdef0123456789abcdef".into(),
        ));
        meta.set_tag(ExifTag::OwnerName("Jane Photographer".into()));
        meta.set_tag(ExifTag::SerialNumber("BODY-SN-12345".into()));
        meta.set_tag(ExifTag::LensSerialNumber("LENS-SN-67890".into()));
        meta.set_tag(ExifTag::UnknownSTRING(
            "DNG-BODY-SN".into(),
            0xC62F,
            ExifTagGroup::GENERIC,
        ));
        meta.set_tag(ExifTag::UnknownINT8U(
            vec![0xAB; 16],
            0xC65D,
            ExifTagGroup::GENERIC,
        ));
        meta.set_tag(ExifTag::UnknownSTRING(
            "Adobe Owner".into(),
            0xFDE8,
            ExifTagGroup::EXIF,
        ));
        meta.set_tag(ExifTag::UnknownSTRING(
            "ADOBE-SN-999".into(),
            0xFDE9,
            ExifTagGroup::EXIF,
        ));
        meta.set_tag(ExifTag::UnknownUNDEF(
            b"IPTC-BYLINE".to_vec(),
            0x83BB,
            ExifTagGroup::GENERIC,
        ));
        meta.set_tag(ExifTag::UnknownUNDEF(
            b"8BIM-PSIR".to_vec(),
            0x8649,
            ExifTagGroup::GENERIC,
        ));
        meta.set_tag(ExifTag::UnknownUNDEF(
            b"DNG-PRIVATE".to_vec(),
            0xC634,
            ExifTagGroup::GENERIC,
        ));
        meta.set_tag(ExifTag::UnknownSTRING(
            "ORIGINAL.ARW".into(),
            0xC68B,
            ExifTagGroup::GENERIC,
        ));

        meta.set_tag(ExifTag::UnknownINT8U(
            "Windows Author\0"
                .encode_utf16()
                .flat_map(u16::to_le_bytes)
                .collect(),
            0x9C9D,
            ExifTagGroup::GENERIC,
        ));

        // Non-private tags that must be preserved
        meta.set_tag(ExifTag::Artist("Studio Artist".into()));
        meta.set_tag(ExifTag::Copyright("Copyright 2026 Studio".into()));
        meta.set_tag(ExifTag::Make("Sony".into()));
        meta.set_tag(ExifTag::Model("ILCE-7CM2".into()));
        meta.set_tag(ExifTag::LensModel("FE 35mm F1.4 GM".into()));
        meta.set_tag(ExifTag::DateTimeOriginal("2026:10:16 12:34:56".into()));
        meta.set_tag(ExifTag::GPSLatitudeRef("N".into()));

        meta.write_to_vec(&mut bytes, FileExtension::JPEG).unwrap();
        insert_jpeg_xmp_segment(&mut bytes, SOURCE_XMP);
        fs::write(path, bytes).unwrap();
    }

    fn has_tag_id(metadata: &Metadata, target: u16) -> bool {
        metadata
            .get_ifds()
            .iter()
            .flat_map(|ifd| ifd.get_tags())
            .any(|tag| tag.as_u16() == target)
    }

    fn read_xmp_from_bytes(format: &str, bytes: &[u8]) -> Option<String> {
        if format == "jxl" {
            // Walk ISO BMFF boxes in the JXL container and return the `xml ` box payload.
            let mut pos = 0usize;
            while pos + 8 <= bytes.len() {
                let size = u32::from_be_bytes(bytes[pos..pos + 4].try_into().ok()?) as usize;
                let kind = &bytes[pos + 4..pos + 8];
                if size < 8 || pos + size > bytes.len() {
                    break;
                }
                if kind == b"xml " {
                    return String::from_utf8(bytes[pos + 8..pos + size].to_vec()).ok();
                }
                pos += size;
            }
            return None;
        }
        let mut decoder = image::ImageReader::new(Cursor::new(bytes))
            .with_guessed_format()
            .ok()?
            .into_decoder()
            .ok()?;
        String::from_utf8(decoder.xmp_metadata().ok()??).ok()
    }

    #[test]
    fn export_strips_private_tags_and_source_xmp_across_all_metadata_formats() {
        let _mode = crate::library::file_ops::card_mode_test_support::CardMode::off();
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source.jpg");
        build_source_jpeg_with_private_metadata(&source);

        let image = sample_image();
        let xmp = ExportXmp::from_metadata(&ImageMetadata {
            meta: crate::metadata::sidecar::Meta {
                rating: 4,
                rating_is_explicit: true,
                ..crate::metadata::sidecar::Meta::from_tags(vec!["user:Landscape".to_string()])
            },
            ..Default::default()
        });

        let formats: &[(&str, FileExtension, bool)] = &[
            ("jpg", FileExtension::JPEG, true),
            ("tiff", FileExtension::TIFF, false),
            (
                "png",
                FileExtension::PNG {
                    as_zTXt_chunk: true,
                },
                true,
            ),
            ("webp", FileExtension::WEBP, true),
            ("jxl", FileExtension::JXL, true),
        ];

        for &(ext, file_type, supports_xmp) in formats {
            // Option OFF (strip_gps=false, strip_private_metadata=false)
            let off_path = dir.path().join(format!("off.{ext}"));
            save_image_with_metadata(
                &image,
                None,
                &off_path,
                source.to_str().unwrap(),
                &xmp,
                &export_settings(false, false),
            )
            .unwrap();
            let off_bytes = fs::read(&off_path).unwrap();
            let off_meta = Metadata::new_from_vec(&off_bytes, file_type).unwrap();
            for &tag in PRIVATE_TAGS_COPIED_WHEN_OFF {
                assert!(
                    has_tag_id(&off_meta, tag),
                    "{ext} OFF: expected private tag {tag:#06x} to be preserved"
                );
            }
            assert!(
                !has_tag_id(&off_meta, 0x8649),
                "{ext}: Photoshop image resources are never copied"
            );
            assert!(matches!(
                off_meta.get_tag(&ExifTag::Artist(String::new())).next(),
                Some(ExifTag::Artist(v)) if v == "Studio Artist"
            ));
            assert!(matches!(
                off_meta.get_tag(&ExifTag::Copyright(String::new())).next(),
                Some(ExifTag::Copyright(v)) if v == "Copyright 2026 Studio"
            ));
            if supports_xmp {
                let packet = read_xmp_from_bytes(ext, &off_bytes)
                    .unwrap_or_else(|| panic!("{ext} OFF: expected XMP packet"));
                assert!(
                    packet.contains("XMP-BODY-SN-777"),
                    "{ext} OFF: expected copied source XMP serial"
                );
                assert!(
                    packet.contains("xmp.did:private-doc-id"),
                    "{ext} OFF: expected copied source XMP DocumentID"
                );
                assert_eq!(crate::metadata::xmp_dom::metadata(&packet).rating, Some(4));
                assert!(
                    crate::metadata::xmp::extract_xmp_tags(&packet)
                        .contains(&"Landscape".to_string())
                );
            }

            // Option ON (strip_gps=false, strip_private_metadata=true)
            let on_path = dir.path().join(format!("on.{ext}"));
            save_image_with_metadata(
                &image,
                None,
                &on_path,
                source.to_str().unwrap(),
                &xmp,
                &export_settings(false, true),
            )
            .unwrap();
            let on_bytes = fs::read(&on_path).unwrap();
            let on_meta = Metadata::new_from_vec(&on_bytes, file_type).unwrap();
            for &tag in PRIVATE_TAGS_COPIED_WHEN_OFF {
                assert!(
                    !has_tag_id(&on_meta, tag),
                    "{ext} ON: expected private tag {tag:#06x} to be stripped"
                );
            }
            assert!(
                !has_tag_id(&on_meta, 0x927C),
                "{ext} ON: expected MakerNote (0x927C) to be absent"
            );
            // Non-private metadata and GPS (since strip_gps=false) remain intact
            assert!(matches!(
                on_meta.get_tag(&ExifTag::Artist(String::new())).next(),
                Some(ExifTag::Artist(v)) if v == "Studio Artist"
            ));
            assert!(matches!(
                on_meta.get_tag(&ExifTag::Copyright(String::new())).next(),
                Some(ExifTag::Copyright(v)) if v == "Copyright 2026 Studio"
            ));
            assert!(matches!(
                on_meta.get_tag(&ExifTag::Make(String::new())).next(),
                Some(ExifTag::Make(v)) if v == "Sony"
            ));
            assert!(matches!(
                on_meta.get_tag(&ExifTag::Model(String::new())).next(),
                Some(ExifTag::Model(v)) if v == "ILCE-7CM2"
            ));
            assert!(matches!(
                on_meta.get_tag(&ExifTag::LensModel(String::new())).next(),
                Some(ExifTag::LensModel(v)) if v == "FE 35mm F1.4 GM"
            ));
            assert!(
                on_meta
                    .get_tag(&ExifTag::GPSLatitudeRef(String::new()))
                    .next()
                    .is_some(),
                "{ext} ON: strip_gps=false should retain GPS"
            );

            if supports_xmp {
                let packet = read_xmp_from_bytes(ext, &on_bytes)
                    .unwrap_or_else(|| panic!("{ext} ON: expected RapidRoom XMP packet"));
                assert!(
                    !packet.contains("XMP-BODY-SN-777"),
                    "{ext} ON: copied source XMP serial must be stripped"
                );
                assert!(
                    !packet.contains("xmp.did:private-doc-id"),
                    "{ext} ON: copied source XMP DocumentID must be stripped"
                );
                assert_eq!(crate::metadata::xmp_dom::metadata(&packet).rating, Some(4));
                assert_eq!(
                    crate::metadata::xmp::extract_xmp_tags(&packet),
                    vec!["Landscape"]
                );
            }
        }
    }

    #[test]
    fn tiff_source_embedded_xmp_tag_is_stripped_when_enabled() {
        let _mode = crate::library::file_ops::card_mode_test_support::CardMode::off();
        let dir = tempfile::tempdir().unwrap();
        // The TIFF reader refuses an XMP packet of more than 1/32 of the pixel data.
        let image = DynamicImage::ImageRgb8(image::RgbImage::new(128, 128));
        let source_tiff = dir.path().join("source.tiff");

        let mut source_meta = Metadata::new();
        source_meta.set_tag(ExifTag::Artist("Studio Artist".into()));
        source_meta.set_tag(ExifTag::Copyright("Copyright 2026".into()));
        let tiff_bytes = crate::metadata::tiff_metadata::encode_tiff_with_metadata(
            &image,
            crate::metadata::tiff_metadata::TiffSamples::Eight,
            Some(&source_meta),
            Some(SOURCE_XMP),
            None,
            None,
        )
        .unwrap();
        fs::write(&source_tiff, tiff_bytes).unwrap();

        let empty_xmp = ExportXmp::from_metadata(&ImageMetadata::default());
        for (ext, file_type) in [("tiff", FileExtension::TIFF), ("jpg", FileExtension::JPEG)] {
            let off_out = dir.path().join(format!("tiff_off.{ext}"));
            save_image_with_metadata(
                &image,
                None,
                &off_out,
                source_tiff.to_str().unwrap(),
                &empty_xmp,
                &export_settings(false, false),
            )
            .unwrap();
            let off_packet = read_xmp_from_bytes(ext, &fs::read(&off_out).unwrap());
            assert!(
                off_packet.is_some_and(|packet| packet.contains("XMP-BODY-SN-777")),
                "{ext} OFF: expected the source XMP packet to be preserved"
            );

            let on_out = dir.path().join(format!("tiff_on.{ext}"));
            save_image_with_metadata(
                &image,
                None,
                &on_out,
                source_tiff.to_str().unwrap(),
                &empty_xmp,
                &export_settings(false, true),
            )
            .unwrap();
            let on_meta = Metadata::new_from_vec(&fs::read(&on_out).unwrap(), file_type).unwrap();
            assert!(
                !has_tag_id(&on_meta, TAG_TIFF_XML_PACKET),
                "{ext} ON: expected TIFF 0x02BC XMLPacket to be stripped"
            );
            assert_eq!(
                read_xmp_from_bytes(ext, &fs::read(&on_out).unwrap()),
                None,
                "{ext} ON: expected no XMP packet"
            );
            assert!(matches!(
                on_meta.get_tag(&ExifTag::Artist(String::new())).next(),
                Some(ExifTag::Artist(v)) if v == "Studio Artist"
            ));
            assert!(matches!(
                on_meta.get_tag(&ExifTag::Copyright(String::new())).next(),
                Some(ExifTag::Copyright(v)) if v == "Copyright 2026"
            ));
        }
    }

    #[test]
    fn strip_private_metadata_omits_xmp_when_rapidroom_has_no_xmp_fields() {
        let _mode = crate::library::file_ops::card_mode_test_support::CardMode::off();
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source.jpg");
        build_source_jpeg_with_private_metadata(&source);
        let empty_xmp = ExportXmp::from_metadata(&ImageMetadata::default());

        for ext in ["jpg", "png", "webp", "jxl"] {
            let out = dir.path().join(format!("clean.{ext}"));
            save_image_with_metadata(
                &sample_image(),
                None,
                &out,
                source.to_str().unwrap(),
                &empty_xmp,
                &export_settings(false, true),
            )
            .unwrap();
            let bytes = fs::read(&out).unwrap();
            assert!(
                read_xmp_from_bytes(ext, &bytes).is_none(),
                "{ext}: expected no XMP packet when source XMP is dropped and RapidRoom has no XMP fields"
            );
        }
    }

    #[test]
    fn preset_and_export_settings_round_trip_strip_private_metadata() {
        for preset in default_export_presets()
            .into_iter()
            .chain(builtin_export_recipes())
        {
            assert_eq!(preset.strip_private_metadata, Some(true));
            assert!(
                preset_to_export_settings(&preset)
                    .unwrap()
                    .strip_private_metadata
            );
        }

        let preset = default_export_presets().remove(0);
        let saved = serde_json::to_vec(&preset).unwrap();
        let restored: ExportPreset = serde_json::from_slice(&saved).unwrap();
        assert_eq!(restored.strip_private_metadata, Some(true));
        assert!(
            preset_to_export_settings(&restored)
                .unwrap()
                .strip_private_metadata
        );

        let mut off = restored.clone();
        off.strip_private_metadata = Some(false);
        let restored_off: ExportPreset =
            serde_json::from_value(serde_json::to_value(off).unwrap()).unwrap();
        assert!(
            !preset_to_export_settings(&restored_off)
                .unwrap()
                .strip_private_metadata
        );

        let mut legacy = serde_json::to_value(&restored).unwrap();
        legacy
            .as_object_mut()
            .unwrap()
            .remove("stripPrivateMetadata");
        let restored_legacy: ExportPreset = serde_json::from_value(legacy).unwrap();
        assert_eq!(restored_legacy.strip_private_metadata, None);
        assert!(
            !preset_to_export_settings(&restored_legacy)
                .unwrap()
                .strip_private_metadata
        );

        let legacy_settings: ExportSettings = serde_json::from_value(serde_json::json!({
            "jpegQuality": 90,
            "keepMetadata": true,
            "stripGps": false,
            "resize": null,
            "filenameTemplate": null,
            "watermark": null,
        }))
        .unwrap();
        assert!(!legacy_settings.strip_private_metadata);
    }
}
