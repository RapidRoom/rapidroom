use crate::decode::formats::is_raw_file;
use crate::library::tagging::{COLOR_TAG_PREFIX, USER_TAG_PREFIX};
use crate::metadata::exif_processing::{
    format_creation_datetime, read_focal_length_35mm_from_path, read_raw_metadata_from_path,
    read_rrexif_sidecar,
};
use crate::metadata::sidecar::ImageMetadata;
use crate::metadata::xmp;
use crate::metadata::xmp_dom;
use crate::render::color_space::working_icc_profile;
use image::ImageDecoder;
use little_exif::exif_tag::ExifTag;
use little_exif::filetype::FileExtension;
use little_exif::ifd::ExifTagGroup;
use little_exif::metadata::Metadata;
use little_exif::rational::{iR64, uR64};
use quick_xml::escape::escape;
use rawler::decoders::RawMetadata;
use rawler::exif::ExifGPS;
use serde::Serialize;
use std::borrow::Cow;
use std::collections::HashMap;
use std::io::Cursor;
use std::path::Path;

fn copy_full_exif_from_source(
    metadata: &mut Metadata,
    original_path: &Path,
    strip_gps: bool,
) -> bool {
    let Ok(source_metadata) = Metadata::new_from_path(original_path) else {
        return false;
    };

    let mut copied_any = false;
    for ifd in source_metadata.get_ifds() {
        if ifd.get_generic_ifd_nr() != 0 {
            continue;
        }
        if strip_gps && ifd.get_ifd_type() == ExifTagGroup::GPS {
            continue;
        }
        for tag in ifd.get_tags() {
            let is_resolution = matches!(tag.as_u16(), 0x011A | 0x011B | 0x0128);
            if !tag.is_writable()
                || (crate::metadata::tiff_metadata::is_structural_tag(tag.as_u16())
                    && !is_resolution)
            {
                continue;
            }
            metadata.set_tag(tag.clone());
            copied_any = true;
        }
    }
    copied_any
}

fn encode_user_comment(comment: &str) -> Vec<u8> {
    if comment.is_ascii() {
        let mut bytes = b"ASCII\0\0\0".to_vec();
        bytes.extend_from_slice(comment.as_bytes());
        bytes
    } else {
        let mut bytes = b"UNICODE\0".to_vec();
        bytes.extend(comment.encode_utf16().flat_map(u16::to_le_bytes));
        bytes
    }
}

/// `{year}` in the Copyright text becomes the photo's capture year in the exported file only.
fn expand_copyright_year(value: String, capture_year: Option<i32>) -> String {
    match capture_year {
        Some(year) => value.replace("{year}", &year.to_string()),
        None => value,
    }
}

fn apply_sidecar_field_overrides(
    metadata: &mut Metadata,
    map: &HashMap<String, String>,
    capture_year: Option<i32>,
) {
    let clean_s = |s: &String| s.replace('"', "").trim().to_string();
    let is_user_edit = |s: &str| !s.is_empty() && s != "...";

    match map.get("Artist").map(clean_s) {
        Some(val) => {
            if is_user_edit(&val) {
                metadata.set_tag(ExifTag::Artist(val));
            }
        }
        None => {
            metadata.remove_tag(ExifTag::Artist(String::new()));
        }
    }
    match map.get("Copyright").map(clean_s) {
        Some(val) => {
            if is_user_edit(&val) {
                let val = expand_copyright_year(val, capture_year);
                metadata.set_tag(ExifTag::Copyright(val));
            }
        }
        None => {
            metadata.remove_tag(ExifTag::Copyright(String::new()));
        }
    }
    match map.get("ImageDescription").map(clean_s) {
        Some(val) => {
            if is_user_edit(&val) {
                metadata.set_tag(ExifTag::ImageDescription(val));
            }
        }
        None => {
            metadata.remove_tag(ExifTag::ImageDescription(String::new()));
        }
    }
    match map.get("UserComment").map(clean_s) {
        Some(val) => {
            if is_user_edit(&val) && !val.starts_with("0x") {
                metadata.set_tag(ExifTag::UserComment(encode_user_comment(&val)));
            }
        }
        None => {
            metadata.remove_tag(ExifTag::UserComment(Vec::new()));
        }
    }
}

fn set_iso(
    metadata: &mut Metadata,
    iso: u32,
    sensitivity_type: Option<u16>,
    recommended_exposure_index: Option<u32>,
) {
    let effective = recommended_exposure_index.unwrap_or(iso);
    metadata.set_tag(ExifTag::ISO(vec![effective.min(u16::MAX as u32) as u16]));
    if let Some(sensitivity_type) = sensitivity_type {
        metadata.set_tag(ExifTag::SensitivityType(vec![sensitivity_type]));
    }
    if effective > u16::MAX as u32 || recommended_exposure_index.is_some() {
        metadata.set_tag(ExifTag::RecommendedExposureIndex(vec![effective]));
    }
    if iso > u16::MAX as u32 {
        metadata.set_tag(ExifTag::ISOSpeed(vec![iso]));
    }
}

fn apply_exif_from_rawler(metadata: &mut Metadata, meta: &RawMetadata) {
    if !meta.make.is_empty() {
        metadata.set_tag(ExifTag::Make(meta.make.clone()));
    }
    if !meta.model.is_empty() {
        metadata.set_tag(ExifTag::Model(meta.model.clone()));
    }
    let exif = &meta.exif;
    if let Some(artist) = &exif.artist {
        metadata.set_tag(ExifTag::Artist(artist.clone()));
    }
    if let Some(copyright) = &exif.copyright {
        metadata.set_tag(ExifTag::Copyright(copyright.clone()));
    }
    if let Some(dt) = &exif.modify_date {
        metadata.set_tag(ExifTag::ModifyDate(dt.clone()));
    }
    if let Some(dt) = &exif.date_time_original {
        metadata.set_tag(ExifTag::DateTimeOriginal(dt.clone()));
    }
    if let Some(dt) = &exif.create_date {
        metadata.set_tag(ExifTag::CreateDate(dt.clone()));
    }
    if let Some(offset) = &exif.offset_time {
        metadata.set_tag(ExifTag::OffsetTime(offset.clone()));
    }
    if let Some(offset) = &exif.offset_time_original {
        metadata.set_tag(ExifTag::OffsetTimeOriginal(offset.clone()));
    }
    if let Some(offset) = &exif.offset_time_digitized {
        metadata.set_tag(ExifTag::OffsetTimeDigitized(offset.clone()));
    }
    if let Some(sub_sec) = &exif.sub_sec_time {
        metadata.set_tag(ExifTag::SubSecTime(sub_sec.clone()));
    }
    if let Some(sub_sec) = &exif.sub_sec_time_original {
        metadata.set_tag(ExifTag::SubSecTimeOriginal(sub_sec.clone()));
    }
    if let Some(sub_sec) = &exif.sub_sec_time_digitized {
        metadata.set_tag(ExifTag::SubSecTimeDigitized(sub_sec.clone()));
    }
    if let Some(lens_make) = &exif.lens_make {
        metadata.set_tag(ExifTag::LensMake(lens_make.clone()));
    }
    if let Some(lens_model) = &exif.lens_model {
        metadata.set_tag(ExifTag::LensModel(lens_model.clone()));
    }
    if let Some(lens_spec) = exif.lens_spec {
        metadata.set_tag(ExifTag::LensInfo(lens_spec.map(rawler_to_ur64).to_vec()));
    }
    if let Some(f) = exif.fnumber {
        metadata.set_tag(ExifTag::FNumber(vec![rawler_to_ur64(f)]));
    }
    if let Some(a) = exif.aperture_value {
        metadata.set_tag(ExifTag::ApertureValue(vec![rawler_to_ur64(a)]));
    }
    if let Some(t) = exif.exposure_time {
        metadata.set_tag(ExifTag::ExposureTime(vec![rawler_to_ur64(t)]));
    }
    if let Some(s) = exif.shutter_speed_value {
        metadata.set_tag(ExifTag::ShutterSpeedValue(vec![rawler_to_ir64(s)]));
    }
    if let Some(fl) = exif.focal_length {
        metadata.set_tag(ExifTag::FocalLength(vec![rawler_to_ur64(fl)]));
    }
    if let Some(iso) = exif.iso_speed {
        set_iso(metadata, iso, None, None);
    } else if let Some(iso) = exif.iso_speed_ratings {
        set_iso(metadata, iso as u32, None, None);
    }
    if let Some(ev) = exif.exposure_bias {
        metadata.set_tag(ExifTag::ExposureCompensation(vec![rawler_to_ir64(ev)]));
    }
    if let Some(flash) = exif.flash {
        metadata.set_tag(ExifTag::Flash(vec![flash]));
    }
    if let Some(metering) = exif.metering_mode {
        metadata.set_tag(ExifTag::MeteringMode(vec![metering]));
    }
    if let Some(wb) = exif.white_balance {
        metadata.set_tag(ExifTag::WhiteBalance(vec![wb]));
    }
    if let Some(prog) = exif.exposure_program {
        metadata.set_tag(ExifTag::ExposureProgram(vec![prog]));
    }
}

fn apply_gps_from_kamadak(metadata: &mut Metadata, original_path: &Path) {
    let Ok(file) = std::fs::File::open(original_path) else {
        return;
    };
    let mut bufreader = std::io::BufReader::new(&file);
    let exifreader = exif::Reader::new();
    let Ok(exif_obj) = exifreader.read_from_container(&mut bufreader) else {
        return;
    };

    let get_string_val = |field: &exif::Field| -> String {
        match &field.value {
            exif::Value::Ascii(vec) => vec
                .iter()
                .map(|v| {
                    String::from_utf8_lossy(v)
                        .trim_matches(char::from(0))
                        .to_string()
                })
                .collect::<Vec<String>>()
                .join(" "),
            _ => field
                .display_value()
                .to_string()
                .replace("\"", "")
                .trim()
                .to_string(),
        }
    };

    if let Some(f) = exif_obj.get_field(exif::Tag::GPSLatitude, exif::In::PRIMARY)
        && let exif::Value::Rational(v) = &f.value
        && v.len() >= 3
    {
        metadata.set_tag(ExifTag::GPSLatitude(vec![
            to_ur64(&v[0]),
            to_ur64(&v[1]),
            to_ur64(&v[2]),
        ]));
    }
    if let Some(f) = exif_obj.get_field(exif::Tag::GPSLatitudeRef, exif::In::PRIMARY) {
        metadata.set_tag(ExifTag::GPSLatitudeRef(get_string_val(f)));
    }
    if let Some(f) = exif_obj.get_field(exif::Tag::GPSLongitude, exif::In::PRIMARY)
        && let exif::Value::Rational(v) = &f.value
        && v.len() >= 3
    {
        metadata.set_tag(ExifTag::GPSLongitude(vec![
            to_ur64(&v[0]),
            to_ur64(&v[1]),
            to_ur64(&v[2]),
        ]));
    }
    if let Some(f) = exif_obj.get_field(exif::Tag::GPSLongitudeRef, exif::In::PRIMARY) {
        metadata.set_tag(ExifTag::GPSLongitudeRef(get_string_val(f)));
    }
    if let Some(f) = exif_obj.get_field(exif::Tag::GPSAltitude, exif::In::PRIMARY)
        && let exif::Value::Rational(v) = &f.value
        && !v.is_empty()
    {
        metadata.set_tag(ExifTag::GPSAltitude(vec![to_ur64(&v[0])]));
    }
    if let Some(f) = exif_obj.get_field(exif::Tag::GPSAltitudeRef, exif::In::PRIMARY)
        && let Some(val) = f.value.get_uint(0)
    {
        metadata.set_tag(ExifTag::GPSAltitudeRef(vec![val as u8]));
    }
}

fn apply_gps_from_rawler(metadata: &mut Metadata, gps: ExifGPS) {
    if let Some(lat) = gps.gps_latitude {
        metadata.set_tag(ExifTag::GPSLatitude(lat.map(rawler_to_ur64).to_vec()));
    }
    if let Some(lat_ref) = gps.gps_latitude_ref {
        metadata.set_tag(ExifTag::GPSLatitudeRef(lat_ref));
    }
    if let Some(lon) = gps.gps_longitude {
        metadata.set_tag(ExifTag::GPSLongitude(lon.map(rawler_to_ur64).to_vec()));
    }
    if let Some(lon_ref) = gps.gps_longitude_ref {
        metadata.set_tag(ExifTag::GPSLongitudeRef(lon_ref));
    }
    if let Some(alt) = gps.gps_altitude {
        metadata.set_tag(ExifTag::GPSAltitude(vec![rawler_to_ur64(alt)]));
    }
    if let Some(alt_ref) = gps.gps_altitude_ref {
        metadata.set_tag(ExifTag::GPSAltitudeRef(vec![alt_ref]));
    }
}

pub fn write_image_with_metadata(
    image_bytes: &mut Vec<u8>,
    original_path_str: &str,
    output_format: &str,
    strip_gps: bool,
    xmp: &ExportXmp,
    dpi: Option<u16>,
    is_srgb: bool,
) -> Result<(), String> {
    let file_type = match output_format.to_lowercase().as_str() {
        "jpg" | "jpeg" => FileExtension::JPEG,
        "png" => FileExtension::PNG {
            as_zTXt_chunk: true,
        },
        "webp" => FileExtension::WEBP,
        "jxl" => FileExtension::JXL,
        _ => return Ok(()),
    };

    if file_type == FileExtension::WEBP {
        convert_webp_to_extended(image_bytes);
    }
    write_exif_metadata(
        image_bytes,
        original_path_str,
        file_type,
        strip_gps,
        dpi,
        is_srgb,
    )?;
    embed_xmp(image_bytes, original_path_str, file_type, strip_gps, xmp);

    Ok(())
}

fn write_exif_metadata(
    image_bytes: &mut Vec<u8>,
    original_path_str: &str,
    file_type: FileExtension,
    strip_gps: bool,
    dpi: Option<u16>,
    is_srgb: bool,
) -> Result<(), String> {
    let dimensions = if matches!(file_type, FileExtension::JXL) {
        jxl_oxide::JxlImage::builder()
            .read(Cursor::new(image_bytes.as_slice()))
            .ok()
            .map(|jxl| (jxl.width(), jxl.height()))
    } else {
        image::ImageReader::new(Cursor::new(image_bytes.as_slice()))
            .with_guessed_format()
            .ok()
            .and_then(|reader| reader.into_dimensions().ok())
    };

    let Some(mut metadata) =
        collect_metadata_from_source(original_path_str, strip_gps, dimensions, is_srgb)
    else {
        return Ok(());
    };

    if matches!(file_type, FileExtension::JPEG) {
        metadata.set_tag(ExifTag::ComponentsConfiguration(vec![1, 2, 3, 0]));
    }

    if matches!(file_type, FileExtension::JPEG | FileExtension::PNG { .. })
        && let Some(dpi) = dpi
    {
        let resolution = vec![uR64 {
            nominator: dpi.into(),
            denominator: 1,
        }];
        metadata.set_tag(ExifTag::XResolution(resolution.clone()));
        metadata.set_tag(ExifTag::YResolution(resolution));
        metadata.set_tag(ExifTag::ResolutionUnit(vec![2u16]));
    }

    if let Err(e) = metadata.write_to_vec(image_bytes, file_type) {
        log::warn!("Failed to write metadata: {}", e);
    }

    Ok(())
}

pub fn collect_metadata_from_source(
    original_path_str: &str,
    strip_gps: bool,
    dimensions: Option<(u32, u32)>,
    is_srgb: bool,
) -> Option<Metadata> {
    let original_path = Path::new(original_path_str);
    let capture_year = crate::library::capture_dates::name_capture_year(original_path);
    if !original_path.exists() {
        return None;
    }

    let mut metadata = Metadata::new();

    let full_exif_copied = !is_raw_file(original_path_str)
        && copy_full_exif_from_source(&mut metadata, original_path, strip_gps);
    let mut source_read_success = full_exif_copied;

    let raw_metadata = if is_raw_file(original_path_str) {
        read_raw_metadata_from_path(original_path_str)
    } else {
        None
    };
    if let Some(meta) = &raw_metadata {
        apply_exif_from_rawler(&mut metadata, meta);
    }

    if !source_read_success && let Some(map) = read_rrexif_sidecar(original_path) {
        source_read_success = true;

        let clean_s = |s: &String| s.replace('"', "").trim().to_string();

        let parse_ur64 = |s: &str| -> Option<uR64> {
            let cleaned_string = s
                .replace("f/", "")
                .replace(" s", "")
                .replace(" mm", "")
                .replace("\"", "");

            let val = cleaned_string.trim();

            if val.contains('/') {
                let parts: Vec<&str> = val.split('/').collect();
                if parts.len() == 2
                    && let (Ok(n), Ok(d)) = (parts[0].parse::<u32>(), parts[1].parse::<u32>())
                {
                    return Some(uR64 {
                        nominator: n,
                        denominator: d,
                    });
                }
            } else if let Ok(f) = val.parse::<f32>() {
                return Some(uR64 {
                    nominator: (f * 1000.0) as u32,
                    denominator: 1000,
                });
            }
            None
        };
        if let Some(val) = map.get("Make") {
            metadata.set_tag(ExifTag::Make(clean_s(val)));
        }
        if let Some(val) = map.get("Model") {
            metadata.set_tag(ExifTag::Model(clean_s(val)));
        }
        if let Some(val) = map.get("LensMake") {
            metadata.set_tag(ExifTag::LensMake(clean_s(val)));
        }
        if let Some(val) = map.get("LensModel") {
            metadata.set_tag(ExifTag::LensModel(clean_s(val)));
        }
        if let Some(val) = map.get("Artist") {
            metadata.set_tag(ExifTag::Artist(clean_s(val)));
        }
        if let Some(val) = map.get("Copyright") {
            metadata.set_tag(ExifTag::Copyright(expand_copyright_year(
                clean_s(val),
                capture_year,
            )));
        }
        if let Some(val) = map.get("UserComment") {
            metadata.set_tag(ExifTag::UserComment(encode_user_comment(&clean_s(val))));
        }
        if let Some(val) = map.get("ImageDescription") {
            metadata.set_tag(ExifTag::ImageDescription(clean_s(val)));
        }
        if let Some(val) = map.get("DateTimeOriginal") {
            metadata.set_tag(ExifTag::DateTimeOriginal(format_creation_datetime(
                val,
                EXIF_DATETIME_FORMAT,
            )));
        }
        if let Some(val) = map.get("CreateDate") {
            metadata.set_tag(ExifTag::CreateDate(format_creation_datetime(
                val,
                EXIF_DATETIME_FORMAT,
            )));
        }
        if let Some(val) = map.get("FNumber")
            && let Some(ur) = parse_ur64(val)
        {
            metadata.set_tag(ExifTag::FNumber(vec![ur]));
        }
        if let Some(val) = map.get("ExposureTime")
            && let Some(ur) = parse_ur64(val)
        {
            metadata.set_tag(ExifTag::ExposureTime(vec![ur]));
        }
        if let Some(val) = map.get("FocalLength")
            && let Some(ur) = parse_ur64(val)
        {
            metadata.set_tag(ExifTag::FocalLength(vec![ur]));
        }
        let equivalent_focal_length = if is_raw_file(original_path_str) {
            read_focal_length_35mm_from_path(original_path).map(|value| value.round() as u16)
        } else {
            map.get("FocalLengthIn35mmFilm").and_then(|value| {
                value
                    .replace(" mm", "")
                    .replace('"', "")
                    .trim()
                    .parse::<f32>()
                    .ok()
                    .map(|value| value.round() as u16)
            })
        };
        if let Some(value) = equivalent_focal_length {
            metadata.set_tag(ExifTag::FocalLengthIn35mmFormat(vec![value]));
        }
        if let Some(val) = map.get("ISOSpeed").or(map.get("PhotographicSensitivity"))
            && let Ok(iso) = val.replace('"', "").trim().parse::<u32>()
        {
            let sensitivity_type = map
                .get("SensitivityType")
                .and_then(|value| value.replace('"', "").trim().parse::<u16>().ok());
            let recommended = map
                .get("RecommendedExposureIndex")
                .and_then(|value| value.replace('"', "").trim().parse::<u32>().ok());
            set_iso(&mut metadata, iso, sensitivity_type, recommended);
        }
    }

    if !source_read_success && let Ok(file) = std::fs::File::open(original_path) {
        let mut bufreader = std::io::BufReader::new(&file);
        let exifreader = exif::Reader::new();

        if let Ok(exif_obj) = exifreader.read_from_container(&mut bufreader) {
            let get_string_val = |field: &exif::Field| -> String {
                match &field.value {
                    exif::Value::Ascii(vec) => vec
                        .iter()
                        .map(|v| {
                            String::from_utf8_lossy(v)
                                .trim_matches(char::from(0))
                                .to_string()
                        })
                        .collect::<Vec<String>>()
                        .join(" "),
                    _ => field
                        .display_value()
                        .to_string()
                        .replace("\"", "")
                        .trim()
                        .to_string(),
                }
            };

            if let Some(f) = exif_obj.get_field(exif::Tag::Make, exif::In::PRIMARY) {
                metadata.set_tag(ExifTag::Make(get_string_val(f)));
            }
            if let Some(f) = exif_obj.get_field(exif::Tag::Model, exif::In::PRIMARY) {
                metadata.set_tag(ExifTag::Model(get_string_val(f)));
            }
            if let Some(f) = exif_obj.get_field(exif::Tag::LensMake, exif::In::PRIMARY) {
                metadata.set_tag(ExifTag::LensMake(get_string_val(f)));
            }
            if let Some(f) = exif_obj.get_field(exif::Tag::LensModel, exif::In::PRIMARY) {
                metadata.set_tag(ExifTag::LensModel(get_string_val(f)));
            }
            if let Some(f) = exif_obj.get_field(exif::Tag::Artist, exif::In::PRIMARY) {
                metadata.set_tag(ExifTag::Artist(get_string_val(f)));
            }
            if let Some(f) = exif_obj.get_field(exif::Tag::Copyright, exif::In::PRIMARY) {
                metadata.set_tag(ExifTag::Copyright(get_string_val(f)));
            }
            if let Some(f) = exif_obj.get_field(exif::Tag::DateTimeOriginal, exif::In::PRIMARY) {
                metadata.set_tag(ExifTag::DateTimeOriginal(get_string_val(f)));
            }
            if let Some(f) = exif_obj.get_field(exif::Tag::DateTime, exif::In::PRIMARY) {
                metadata.set_tag(ExifTag::CreateDate(get_string_val(f)));
            }
            if let Some(f) = exif_obj.get_field(exif::Tag::FNumber, exif::In::PRIMARY)
                && let exif::Value::Rational(v) = &f.value
                && !v.is_empty()
            {
                metadata.set_tag(ExifTag::FNumber(vec![to_ur64(&v[0])]));
            }
            if let Some(f) = exif_obj.get_field(exif::Tag::ExposureTime, exif::In::PRIMARY)
                && let exif::Value::Rational(v) = &f.value
                && !v.is_empty()
            {
                metadata.set_tag(ExifTag::ExposureTime(vec![to_ur64(&v[0])]));
            }
            if let Some(f) = exif_obj.get_field(exif::Tag::FocalLength, exif::In::PRIMARY)
                && let exif::Value::Rational(v) = &f.value
                && !v.is_empty()
            {
                metadata.set_tag(ExifTag::FocalLength(vec![to_ur64(&v[0])]));
            }
            if let Some(f) = exif_obj.get_field(exif::Tag::ExposureBiasValue, exif::In::PRIMARY) {
                match &f.value {
                    exif::Value::SRational(v) if !v.is_empty() => {
                        metadata.set_tag(ExifTag::ExposureCompensation(vec![to_ir64(&v[0])]));
                    }
                    exif::Value::Rational(v) if !v.is_empty() => {
                        metadata.set_tag(ExifTag::ExposureCompensation(vec![iR64 {
                            nominator: v[0].num as i32,
                            denominator: v[0].denom as i32,
                        }]));
                    }
                    _ => {}
                }
            }
            let iso_value = |tag| {
                exif_obj
                    .get_field(tag, exif::In::PRIMARY)
                    .and_then(|field| field.value.get_uint(0))
            };
            let sensitivity_type =
                iso_value(exif::Tag::SensitivityType).and_then(|value| u16::try_from(value).ok());
            let recommended = iso_value(exif::Tag::RecommendedExposureIndex);
            if let Some(iso) = iso_value(exif::Tag::PhotographicSensitivity)
                .or_else(|| iso_value(exif::Tag::ISOSpeed))
                .or(recommended)
            {
                set_iso(&mut metadata, iso, sensitivity_type, recommended);
            }
            if let Some(f) = exif_obj.get_field(exif::Tag::FocalLengthIn35mmFilm, exif::In::PRIMARY)
                && let Some(val) = f.value.get_uint(0)
            {
                metadata.set_tag(ExifTag::FocalLengthIn35mmFormat(vec![val as u16]));
            }
        }
    }

    if !strip_gps {
        if is_raw_file(original_path_str) {
            if let Some(gps) = raw_metadata.and_then(|meta| meta.exif.gps) {
                apply_gps_from_rawler(&mut metadata, gps);
            }
        } else {
            apply_gps_from_kamadak(&mut metadata, original_path);
        }
    }

    if full_exif_copied && let Some(map) = read_rrexif_sidecar(original_path) {
        apply_sidecar_field_overrides(&mut metadata, &map, capture_year);
    }

    metadata.set_tag(ExifTag::Software("RapidRAW".to_string()));
    metadata.set_tag(ExifTag::Orientation(vec![1u16]));
    metadata.set_tag(ExifTag::ColorSpace(vec![if is_srgb {
        EXIF_COLOR_SPACE_SRGB
    } else {
        EXIF_COLOR_SPACE_UNCALIBRATED
    }]));
    metadata.set_tag(ExifTag::ExifVersion(b"0232".to_vec()));
    metadata.set_tag(ExifTag::FlashpixVersion(b"0100".to_vec()));

    if let Some((width, height)) = dimensions {
        metadata.set_tag(ExifTag::ExifImageWidth(vec![width]));
        metadata.set_tag(ExifTag::ExifImageHeight(vec![height]));
    }

    Some(metadata)
}

#[derive(Serialize)]
pub struct ExportXmp {
    keywords: Vec<String>,
    /// Hierarchical keywords (`Places|Europe|Paris`) for `lr:hierarchicalSubject`.
    hierarchy: Vec<String>,
    rating: Option<String>,
    label: Option<String>,
}

impl ExportXmp {
    pub fn from_metadata(metadata: &ImageMetadata) -> Self {
        let tags = metadata.tags.as_deref().unwrap_or_default();
        let mut keywords = Vec::new();
        let mut hierarchy = Vec::new();
        for tag in tags.iter().filter(|t| !t.starts_with(COLOR_TAG_PREFIX)) {
            let keyword = tag.strip_prefix(USER_TAG_PREFIX).unwrap_or(tag);
            if tag.starts_with(USER_TAG_PREFIX) && keyword.contains('|') {
                // As Lightroom exports a hierarchical keyword: its names in
                // `dc:subject`, the whole path in `lr:hierarchicalSubject`.
                for name in keyword.split('|') {
                    push_keyword(&mut keywords, name);
                }
                push_keyword(&mut hierarchy, keyword);
            } else {
                push_keyword(&mut keywords, keyword);
            }
        }
        Self {
            keywords,
            hierarchy,
            rating: (metadata.rating > 0
                || metadata.rating_is_explicit
                || metadata.flag.is_some()
                || metadata.flag_is_explicit)
                .then(|| xmp::xmp_rating(metadata)),
            label: xmp::xmp_label(tags),
        }
    }
}

fn push_keyword(keywords: &mut Vec<String>, keyword: &str) {
    let keyword = keyword.trim();
    if !keyword.is_empty() && !keywords.iter().any(|k| k == keyword) {
        keywords.push(keyword.to_string());
    }
}

fn embed_xmp(
    image_bytes: &mut Vec<u8>,
    original_path_str: &str,
    file_type: FileExtension,
    strip_gps: bool,
    xmp: &ExportXmp,
) {
    let source_xmp = if strip_gps || is_raw_file(original_path_str) {
        None
    } else {
        read_source_xmp(Path::new(original_path_str))
    };
    let Some(packet) = build_export_xmp(xmp, source_xmp.as_deref()) else {
        return;
    };

    match file_type {
        FileExtension::JPEG => {
            if !embed_jpeg_xmp(image_bytes, &packet)
                && let Some(fallback) = build_minimal_export_xmp(xmp, source_xmp.as_deref())
                && fallback != packet
            {
                embed_jpeg_xmp(image_bytes, &fallback);
            }
        }
        FileExtension::PNG { .. } => embed_png_xmp(image_bytes, &packet),
        FileExtension::WEBP => embed_webp_xmp(image_bytes, &packet),
        FileExtension::JXL => embed_jxl_xmp(image_bytes, &packet),
        _ => {}
    }
}

fn read_source_xmp(path: &Path) -> Option<String> {
    let mut decoder = image::ImageReader::open(path)
        .ok()?
        .with_guessed_format()
        .ok()?
        .into_decoder()
        .ok()?;
    String::from_utf8(decoder.xmp_metadata().ok()??).ok()
}

fn build_export_xmp(xmp: &ExportXmp, source_xmp: Option<&str>) -> Option<String> {
    build_export_xmp_with_merge(xmp, source_xmp, true)
}

fn build_minimal_export_xmp(xmp: &ExportXmp, source_xmp: Option<&str>) -> Option<String> {
    build_export_xmp_with_merge(xmp, source_xmp, false)
}

fn build_export_xmp_with_merge(
    xmp: &ExportXmp,
    source_xmp: Option<&str>,
    merge_source: bool,
) -> Option<String> {
    let mut keywords = xmp.keywords.clone();
    for tag in source_xmp.map(xmp::extract_xmp_tags).unwrap_or_default() {
        push_keyword(&mut keywords, &tag);
    }

    let description = export_xmp_description(xmp, &keywords, &xmp.hierarchy);
    if merge_source
        && let Some(merged) = source_xmp.and_then(|source| merge_source_xmp(source, &keywords, xmp))
    {
        return Some(merged);
    }
    if description.is_empty() {
        return None;
    }

    Some(format!(
        "<?xpacket begin=\"\u{feff}\" id=\"W5M0MpCehiHzreSzNTczkc9d\"?>\n\
<x:xmpmeta xmlns:x=\"adobe:ns:meta/\" x:xmptk=\"RapidRAW\">\n \
<rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">\n\
{} </rdf:RDF>\n\
</x:xmpmeta>\n\
<?xpacket end=\"w\"?>",
        description
    ))
}

fn export_xmp_description(xmp: &ExportXmp, keywords: &[String], hierarchy: &[String]) -> String {
    let mut properties = String::new();
    if let Some(rating) = &xmp.rating {
        properties.push_str(&format!("   <xmp:Rating>{}</xmp:Rating>\n", rating));
    }
    if let Some(label) = &xmp.label {
        properties.push_str(&format!(
            "   <xmp:Label>{}</xmp:Label>\n",
            escape(label.as_str())
        ));
    }
    if !keywords.is_empty() {
        let escaped: Vec<Cow<str>> = keywords.iter().map(|k| escape(k.as_str())).collect();
        properties.push_str(&format!("   {}\n", xmp::xmp_subject_bag(&escaped)));
    }
    if !hierarchy.is_empty() {
        properties.push_str("   <lr:hierarchicalSubject>\n    <rdf:Bag>\n");
        for path in hierarchy {
            properties.push_str(&format!(
                "     <rdf:li>{}</rdf:li>\n",
                escape(path.as_str())
            ));
        }
        properties.push_str("    </rdf:Bag>\n   </lr:hierarchicalSubject>\n");
    }
    if properties.is_empty() {
        return properties;
    }

    format!(
        "  <rdf:Description rdf:about=\"\"\n    xmlns:xmp=\"http://ns.adobe.com/xap/1.0/\"\n    xmlns:dc=\"http://purl.org/dc/elements/1.1/\"{}>\n{}  </rdf:Description>\n",
        if hierarchy.is_empty() {
            ""
        } else {
            "\n    xmlns:lr=\"http://ns.adobe.com/lightroom/1.0/\""
        },
        properties
    )
}

fn merge_source_xmp(source: &str, keywords: &[String], xmp: &ExportXmp) -> Option<String> {
    xmp_dom::update_export(
        source,
        xmp.rating.as_deref().and_then(|rating| rating.parse().ok()),
        xmp.label.as_deref(),
        keywords,
        &xmp.hierarchy,
    )
    .ok()
}

fn embed_jpeg_xmp(image_bytes: &mut Vec<u8>, packet: &str) -> bool {
    const XMP_NAMESPACE: &[u8] = b"http://ns.adobe.com/xap/1.0/\0";

    if !image_bytes.starts_with(&[0xFF, 0xD8]) {
        return false;
    }
    let Ok(segment_len) = u16::try_from(2 + XMP_NAMESPACE.len() + packet.len()) else {
        log::warn!("Merged XMP packet exceeds JPEG segment size");
        return false;
    };

    let mut insert_at = 2;
    while insert_at + 4 <= image_bytes.len()
        && image_bytes[insert_at] == 0xFF
        && (0xE0..=0xEF).contains(&image_bytes[insert_at + 1])
    {
        let len = u16::from_be_bytes([image_bytes[insert_at + 2], image_bytes[insert_at + 3]]);
        insert_at += 2 + len as usize;
    }
    if insert_at > image_bytes.len() {
        return false;
    }

    let mut segment = Vec::with_capacity(2 + segment_len as usize);
    segment.extend_from_slice(&[0xFF, 0xE1]);
    segment.extend_from_slice(&segment_len.to_be_bytes());
    segment.extend_from_slice(XMP_NAMESPACE);
    segment.extend_from_slice(packet.as_bytes());
    image_bytes.splice(insert_at..insert_at, segment);
    true
}

fn embed_png_xmp(image_bytes: &mut Vec<u8>, packet: &str) {
    let mut data = b"XML:com.adobe.xmp\0\0\0\0\0".to_vec();
    data.extend_from_slice(packet.as_bytes());
    insert_png_chunk(image_bytes, b"iTXt", &data);
}

pub fn insert_png_chunk(image_bytes: &mut Vec<u8>, chunk_type: &[u8; 4], data: &[u8]) {
    const IHDR_END: usize = 33;

    if image_bytes.len() < IHDR_END
        || &image_bytes[..8] != b"\x89PNG\r\n\x1a\n"
        || &image_bytes[12..16] != b"IHDR"
    {
        return;
    }

    let mut crc = crc32fast::Hasher::new();
    crc.update(chunk_type);
    crc.update(data);

    let mut chunk = Vec::with_capacity(data.len() + 12);
    chunk.extend_from_slice(&(data.len() as u32).to_be_bytes());
    chunk.extend_from_slice(chunk_type);
    chunk.extend_from_slice(data);
    chunk.extend_from_slice(&crc.finalize().to_be_bytes());
    image_bytes.splice(IHDR_END..IHDR_END, chunk);
}

fn embed_webp_xmp(image_bytes: &mut Vec<u8>, packet: &str) {
    const VP8X_FLAGS: usize = 20;
    const XMP_FLAG: u8 = 0x04;

    if image_bytes.len() <= VP8X_FLAGS
        || &image_bytes[0..4] != b"RIFF"
        || &image_bytes[12..16] != b"VP8X"
    {
        return;
    }

    image_bytes[VP8X_FLAGS] |= XMP_FLAG;
    image_bytes.extend_from_slice(b"XMP ");
    image_bytes.extend_from_slice(&(packet.len() as u32).to_le_bytes());
    image_bytes.extend_from_slice(packet.as_bytes());
    if !packet.len().is_multiple_of(2) {
        image_bytes.push(0);
    }
    update_riff_size(image_bytes);
}

pub fn embed_webp_icc(image_bytes: &mut Vec<u8>, icc: &[u8]) {
    const VP8X_FLAGS: usize = 20;
    const VP8X_END: usize = 30;
    const ICC_FLAG: u8 = 0x20;

    convert_webp_to_extended(image_bytes);
    if image_bytes.len() < VP8X_END
        || &image_bytes[0..4] != b"RIFF"
        || &image_bytes[12..16] != b"VP8X"
    {
        return;
    }

    let mut chunk = Vec::with_capacity(icc.len() + 9);
    chunk.extend_from_slice(b"ICCP");
    chunk.extend_from_slice(&(icc.len() as u32).to_le_bytes());
    chunk.extend_from_slice(icc);
    if !icc.len().is_multiple_of(2) {
        chunk.push(0);
    }
    image_bytes[VP8X_FLAGS] |= ICC_FLAG;
    image_bytes.splice(VP8X_END..VP8X_END, chunk);
    update_riff_size(image_bytes);
}

fn embed_jxl_xmp(image_bytes: &mut Vec<u8>, packet: &str) {
    if jxl_encoder::container::is_bare_codestream(image_bytes) {
        *image_bytes =
            jxl_encoder::container::wrap_in_container(image_bytes, None, Some(packet.as_bytes()));
        return;
    }

    if !jxl_encoder::container::is_container(image_bytes) {
        return;
    }

    let Ok(box_size) = u32::try_from(8 + packet.len()) else {
        log::warn!("Skipping XMP metadata: packet exceeds JXL box size");
        return;
    };

    image_bytes.extend_from_slice(&box_size.to_be_bytes());
    image_bytes.extend_from_slice(b"xml ");
    image_bytes.extend_from_slice(packet.as_bytes());
}

/// Turns a simple-format WebP (a lone VP8 or VP8L chunk, plus any trailing
/// chunks) into the extended format by inserting a VP8X header chunk.
fn convert_webp_to_extended(image_bytes: &mut Vec<u8>) -> bool {
    if image_bytes.len() < 30 || &image_bytes[0..4] != b"RIFF" || &image_bytes[8..12] != b"WEBP" {
        return false;
    }
    if &image_bytes[12..16] == b"VP8X" {
        return true;
    }
    let payload = &image_bytes[20..];
    let (width, height, has_alpha) = match &image_bytes[12..16] {
        b"VP8 " if payload[3..6] == [0x9D, 0x01, 0x2A] => (
            (u16::from_le_bytes([payload[6], payload[7]]) & 0x3FFF) as u32,
            (u16::from_le_bytes([payload[8], payload[9]]) & 0x3FFF) as u32,
            false,
        ),
        b"VP8L" if payload[0] == 0x2F => {
            let bits = u32::from_le_bytes([payload[1], payload[2], payload[3], payload[4]]);
            (
                (bits & 0x3FFF) + 1,
                ((bits >> 14) & 0x3FFF) + 1,
                (bits >> 28) & 1 == 1,
            )
        }
        _ => return false,
    };
    if width == 0 || height == 0 {
        return false;
    }

    let mut flags = if has_alpha { 0x10u8 } else { 0 };
    let mut pos = 12usize;
    while pos + 8 <= image_bytes.len() {
        let size = u32::from_le_bytes(image_bytes[pos + 4..pos + 8].try_into().unwrap()) as usize;
        if &image_bytes[pos..pos + 4] == b"EXIF" {
            flags |= 0x08;
        }
        pos += 8 + size + (size % 2);
    }

    let mut chunk = Vec::with_capacity(18);
    chunk.extend_from_slice(b"VP8X");
    chunk.extend_from_slice(&10u32.to_le_bytes());
    chunk.extend_from_slice(&[flags, 0, 0, 0]);
    chunk.extend_from_slice(&(width - 1).to_le_bytes()[..3]);
    chunk.extend_from_slice(&(height - 1).to_le_bytes()[..3]);

    let riff_size = u32::from_le_bytes(image_bytes[4..8].try_into().unwrap());
    image_bytes[4..8].copy_from_slice(&(riff_size + chunk.len() as u32).to_le_bytes());
    image_bytes.splice(12..12, chunk);
    true
}

fn update_riff_size(image_bytes: &mut [u8]) {
    let riff_size = (image_bytes.len() - 8) as u32;
    image_bytes[4..8].copy_from_slice(&riff_size.to_le_bytes());
}

pub fn encode_converted_image(
    image: &image::DynamicImage,
    extension: &str,
    source_path_str: &str,
) -> Result<Vec<u8>, String> {
    let dimensions = image::GenericImageView::dimensions(image);
    let metadata = collect_metadata_from_source(source_path_str, false, Some(dimensions), false);

    match extension.to_lowercase().as_str() {
        "tif" | "tiff" => {
            let samples = match image {
                image::DynamicImage::ImageRgb32F(_) | image::DynamicImage::ImageRgba32F(_) => {
                    crate::metadata::tiff_metadata::TiffSamples::ThirtyTwoFloat
                }
                image::DynamicImage::ImageRgb16(_)
                | image::DynamicImage::ImageRgba16(_)
                | image::DynamicImage::ImageLuma16(_)
                | image::DynamicImage::ImageLumaA16(_) => {
                    crate::metadata::tiff_metadata::TiffSamples::Sixteen
                }
                _ => crate::metadata::tiff_metadata::TiffSamples::Eight,
            };
            crate::metadata::tiff_metadata::encode_tiff_with_metadata(
                image,
                samples,
                metadata.as_ref(),
                Some(working_icc_profile()),
                None,
            )
        }
        "png" => {
            let mut bytes = Vec::new();
            let mut encoder = image::codecs::png::PngEncoder::new(&mut bytes);
            image::ImageEncoder::set_icc_profile(&mut encoder, working_icc_profile().to_vec())
                .map_err(|e| format!("Failed to embed color profile: {}", e))?;
            image
                .write_with_encoder(encoder)
                .map_err(|e| format!("Failed to encode image: {}", e))?;

            if let Some(metadata) = metadata
                && let Err(e) = metadata.write_to_vec(
                    &mut bytes,
                    FileExtension::PNG {
                        as_zTXt_chunk: true,
                    },
                )
            {
                log::warn!("Failed to write metadata: {}", e);
            }
            Ok(bytes)
        }
        other => Err(format!(
            "Unsupported format for a converted image: '{}'",
            other
        )),
    }
}

fn to_ur64(val: &exif::Rational) -> uR64 {
    uR64 {
        nominator: val.num,
        denominator: val.denom,
    }
}

fn to_ir64(val: &exif::SRational) -> iR64 {
    iR64 {
        nominator: val.num,
        denominator: val.denom,
    }
}

fn rawler_to_ur64(val: rawler::formats::tiff::Rational) -> uR64 {
    uR64 {
        nominator: val.n,
        denominator: val.d,
    }
}

fn rawler_to_ir64(val: rawler::formats::tiff::SRational) -> iR64 {
    iR64 {
        nominator: val.n,
        denominator: val.d,
    }
}

const EXIF_DATETIME_FORMAT: &str = "%Y:%m:%d %H:%M:%S";
const EXIF_COLOR_SPACE_SRGB: u16 = 1;
const EXIF_COLOR_SPACE_UNCALIBRATED: u16 = 0xFFFF;

#[cfg(test)]
fn find_png_chunk(bytes: &[u8], wanted: &[u8; 4]) -> Option<usize> {
    let mut pos = 8usize;
    while pos + 8 <= bytes.len() {
        let length = u32::from_be_bytes(bytes[pos..pos + 4].try_into().ok()?) as usize;
        let chunk_type = &bytes[pos + 4..pos + 8];
        if chunk_type == wanted {
            return Some(pos);
        }
        pos += 8 + length + 4;
    }
    None
}

#[cfg(test)]
mod export_exif_tests {
    use super::*;

    #[test]
    fn iso_export_uses_the_standard_long_value_encoding() {
        let mut ordinary = Metadata::new();
        set_iso(&mut ordinary, 800, None, None);
        assert!(matches!(
            ordinary.get_tag(&ExifTag::ISO(Vec::new())).next(),
            Some(ExifTag::ISO(values)) if values == &[800]
        ));
        assert!(
            ordinary
                .get_tag(&ExifTag::ISOSpeed(Vec::new()))
                .next()
                .is_none()
        );
        assert!(
            ordinary
                .get_tag(&ExifTag::RecommendedExposureIndex(Vec::new()))
                .next()
                .is_none()
        );

        let mut high = Metadata::new();
        set_iso(&mut high, 102400, None, None);
        assert!(matches!(
            high.get_tag(&ExifTag::ISO(Vec::new())).next(),
            Some(ExifTag::ISO(values)) if values == &[u16::MAX]
        ));
        assert!(matches!(
            high.get_tag(&ExifTag::ISOSpeed(Vec::new())).next(),
            Some(ExifTag::ISOSpeed(values)) if values == &[102400]
        ));
        assert!(matches!(
            high.get_tag(&ExifTag::RecommendedExposureIndex(Vec::new())).next(),
            Some(ExifTag::RecommendedExposureIndex(values)) if values == &[102400]
        ));

        let mut standard = Metadata::new();
        set_iso(&mut standard, u16::MAX as u32, Some(2), Some(102400));
        assert!(matches!(
            standard.get_tag(&ExifTag::SensitivityType(Vec::new())).next(),
            Some(ExifTag::SensitivityType(values)) if values == &[2]
        ));
        assert!(matches!(
            standard.get_tag(&ExifTag::RecommendedExposureIndex(Vec::new())).next(),
            Some(ExifTag::RecommendedExposureIndex(values)) if values == &[102400]
        ));
    }
}

#[cfg(test)]
mod export_xmp_merge_tests {
    use super::*;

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
            rating: 3,
            tags: Some(vec!["user:a".into()]),
            ..ImageMetadata::default()
        });
        let mut jpeg = vec![0xff, 0xd8, 0xff, 0xd9];
        embed_xmp(
            &mut jpeg,
            source_path.to_str().unwrap(),
            FileExtension::JPEG,
            false,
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
                    rating_is_explicit: true,
                    ..Default::default()
                },
            ),
            (
                "<xmp:Rating>-1</xmp:Rating>",
                ImageMetadata {
                    flag_is_explicit: true,
                    ..Default::default()
                },
            ),
        ] {
            let output =
                build_export_xmp(&ExportXmp::from_metadata(&metadata), Some(&source(body)))
                    .unwrap();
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
}

#[cfg(test)]
mod xmp_keyword_tests {
    use super::*;
    use image::{DynamicImage, ImageFormat, RgbImage};
    use std::fs;

    fn tags(values: &[&str]) -> Vec<String> {
        values.iter().map(|s| s.to_string()).collect()
    }

    fn encode(format: &str) -> Vec<u8> {
        let image = DynamicImage::ImageRgb8(RgbImage::from_pixel(16, 8, image::Rgb([200, 80, 40])));
        if format == "webp" {
            return webp::Encoder::from_image(&image)
                .unwrap()
                .encode(90.0)
                .to_vec();
        }
        let image_format = if format == "png" {
            ImageFormat::Png
        } else {
            ImageFormat::Jpeg
        };
        let mut cursor = Cursor::new(Vec::new());
        image.write_to(&mut cursor, image_format).unwrap();
        cursor.into_inner()
    }

    fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
        haystack.windows(needle.len()).position(|w| w == needle)
    }

    fn render_jxl_pixels(bytes: &[u8]) -> (u32, u32, Vec<f32>) {
        let image = jxl_oxide::JxlImage::builder()
            .read(Cursor::new(bytes))
            .unwrap();
        let render = image.render_frame(0).unwrap();
        let mut stream = render.stream();
        let width = stream.width();
        let height = stream.height();
        let mut pixels = vec![0.0; (width * height * stream.channels()) as usize];
        assert_eq!(stream.write_to_buffer(&mut pixels), pixels.len());
        (width, height, pixels)
    }

    fn export_with_keywords(format: &str) -> Vec<u8> {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source.png");
        fs::write(&source, encode("png")).unwrap();
        let mut bytes = encode(format);
        let keywords = tags(&["Beach", "Tom & Jerry"]);
        write_image_with_metadata(
            &mut bytes,
            source.to_str().unwrap(),
            format,
            false,
            &ExportXmp::from_metadata(&ImageMetadata {
                tags: Some(keywords),
                ..ImageMetadata::default()
            }),
            None,
            true,
        )
        .unwrap();
        bytes
    }

    #[test]
    fn keywords_drop_color_labels_and_user_prefix() {
        let keywords = ExportXmp::from_metadata(&ImageMetadata {
            tags: Some(tags(&[
                "color:red",
                "user:Beach",
                "Beach",
                "sunset",
                "user: ",
            ])),
            ..ImageMetadata::default()
        })
        .keywords;
        assert_eq!(keywords, tags(&["Beach", "sunset"]));
    }

    #[test]
    fn packet_escapes_xml() {
        let xmp = ExportXmp::from_metadata(&ImageMetadata {
            tags: Some(tags(&["Tom & Jerry", "<b>"])),
            ..ImageMetadata::default()
        });
        let packet = build_export_xmp(&xmp, None).unwrap();
        assert!(packet.contains("<rdf:li>Tom &amp; Jerry</rdf:li>"));
        assert!(packet.contains("<rdf:li>&lt;b&gt;</rdf:li>"));
    }

    #[test]
    fn jpeg_export_carries_keywords_after_jfif_and_exif() {
        let bytes = export_with_keywords("jpg");
        let xmp_pos = find(&bytes, b"http://ns.adobe.com/xap/1.0/\0").unwrap();
        if let Some(exif_pos) = find(&bytes, b"Exif\0\0") {
            assert!(exif_pos < xmp_pos);
        }
        assert!(find(&bytes, b"<rdf:li>Tom &amp; Jerry</rdf:li>").is_some());
        image::load_from_memory_with_format(&bytes, ImageFormat::Jpeg).unwrap();
    }

    #[test]
    fn jxl_export_preserves_source_exif_in_container() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source.jpg");
        let mut source_bytes = encode("jpg");
        let mut source_metadata = Metadata::new();
        source_metadata.set_tag(ExifTag::Make("Sony".to_string()));
        source_metadata.set_tag(ExifTag::ExifImageWidth(vec![16]));
        source_metadata.set_tag(ExifTag::ExifImageHeight(vec![8]));
        source_metadata.set_tag(ExifTag::GPSLatitudeRef("N".to_string()));
        source_metadata
            .write_to_vec(&mut source_bytes, FileExtension::JPEG)
            .unwrap();
        fs::write(&source, source_bytes).unwrap();

        let jxl_bytes = jxl_encoder::LosslessConfig::new()
            .encode(&[200, 80, 40], 1, 1, jxl_encoder::PixelLayout::Rgb8)
            .unwrap();
        let xmp = ExportXmp::from_metadata(&ImageMetadata::default());

        let mut output = jxl_bytes.clone();
        write_image_with_metadata(
            &mut output,
            source.to_str().unwrap(),
            "jxl",
            false,
            &xmp,
            None,
            true,
        )
        .unwrap();

        let output_metadata = Metadata::new_from_vec(&output, FileExtension::JXL).unwrap();
        assert!(matches!(
            output_metadata
                .get_tag(&ExifTag::Make(String::new()))
                .next(),
            Some(ExifTag::Make(make)) if make == "Sony"
        ));
        assert!(matches!(
            output_metadata
                .get_tag(&ExifTag::ExifImageWidth(Vec::new()))
                .next(),
            Some(ExifTag::ExifImageWidth(width)) if width == &vec![1u32]
        ));
        assert!(matches!(
            output_metadata
                .get_tag(&ExifTag::ExifImageHeight(Vec::new()))
                .next(),
            Some(ExifTag::ExifImageHeight(height)) if height == &vec![1u32]
        ));
        assert!(
            output_metadata
                .get_tag(&ExifTag::GPSLatitudeRef(String::new()))
                .next()
                .is_some()
        );

        let jxlc_type = find(&output, b"jxlc").unwrap();
        let codestream_start = jxlc_type + b"jxlc".len();
        assert_eq!(
            &output[codestream_start..codestream_start + jxl_bytes.len()],
            jxl_bytes.as_slice()
        );
        assert_eq!(render_jxl_pixels(&output), render_jxl_pixels(&jxl_bytes));

        let mut without_gps = jxl_bytes;
        write_image_with_metadata(
            &mut without_gps,
            source.to_str().unwrap(),
            "jxl",
            true,
            &xmp,
            None,
            true,
        )
        .unwrap();
        let stripped_metadata = Metadata::new_from_vec(&without_gps, FileExtension::JXL).unwrap();
        assert!(
            stripped_metadata
                .get_tag(&ExifTag::GPSLatitudeRef(String::new()))
                .next()
                .is_none()
        );
        let decoded = jxl_oxide::JxlImage::builder()
            .read(Cursor::new(output.as_slice()))
            .unwrap();
        assert_eq!(decoded.num_loaded_keyframes(), 1);
        decoded.render_frame(0).unwrap();
    }

    #[test]
    fn png_export_carries_keywords() {
        let bytes = export_with_keywords("png");
        let xmp_pos = find(&bytes, b"iTXtXML:com.adobe.xmp").unwrap();
        assert!(xmp_pos < find_png_chunk(&bytes, b"IDAT").unwrap());
        assert!(find(&bytes, b"<rdf:li>Beach</rdf:li>").is_some());
        // The png decoder verifies chunk CRCs.
        image::load_from_memory_with_format(&bytes, ImageFormat::Png).unwrap();
    }

    #[test]
    fn webp_export_carries_keywords_with_vp8x_flag() {
        let mut simple = encode("webp");
        assert_eq!(&simple[12..16], b"VP8 ");
        assert!(convert_webp_to_extended(&mut simple));
        let xmp = ExportXmp::from_metadata(&ImageMetadata {
            tags: Some(tags(&["Beach"])),
            ..ImageMetadata::default()
        });
        embed_xmp(
            &mut simple,
            "unused-source.webp",
            FileExtension::WEBP,
            true,
            &xmp,
        );
        assert_eq!(&simple[12..16], b"VP8X");
        assert_eq!(&simple[24..30], &[15, 0, 0, 7, 0, 0]);

        let bytes = export_with_keywords("webp");
        assert_eq!(&bytes[12..16], b"VP8X");
        assert_ne!(bytes[20] & 0x04, 0);
        let riff_size = u32::from_le_bytes(bytes[4..8].try_into().unwrap()) as usize;
        assert_eq!(riff_size + 8, bytes.len());
        assert!(find(&bytes, b"XMP ").is_some());
        image::load_from_memory_with_format(&bytes, ImageFormat::WebP).unwrap();
    }

    #[test]
    fn exports_write_hierarchical_keywords_as_lightroom_does() {
        let metadata = ImageMetadata {
            tags: Some(vec!["user:Places|Europe|Paris".into(), "user:beach".into()]),
            ..Default::default()
        };
        let packet = build_export_xmp(&ExportXmp::from_metadata(&metadata), None).unwrap();
        let parsed = crate::metadata::xmp_dom::metadata(&packet);
        assert_eq!(parsed.tags, ["Places", "Europe", "Paris", "beach"]);
        assert_eq!(parsed.hierarchy, ["Places|Europe|Paris"]);
    }
}

#[cfg(test)]
mod copyright_year_tests {
    use super::*;

    fn copyright(year: Option<i32>) -> (HashMap<String, String>, Metadata) {
        let map = HashMap::from([("Copyright".into(), "© {year} Archive".into())]);
        let mut metadata = Metadata::new();
        apply_sidecar_field_overrides(&mut metadata, &map, year);
        (map, metadata)
    }

    #[test]
    fn copyright_year_is_expanded_only_in_the_export_value() {
        let (map, metadata) = copyright(Some(2025));
        assert_eq!(map["Copyright"], "© {year} Archive");
        assert!(matches!(
            metadata
                .get_tag(&ExifTag::Copyright(String::new()))
                .next(),
            Some(ExifTag::Copyright(value)) if value == "© 2025 Archive"
        ));
        let (_, metadata) = copyright(None);
        assert!(matches!(
            metadata
                .get_tag(&ExifTag::Copyright(String::new()))
                .next(),
            Some(ExifTag::Copyright(value)) if value == "© {year} Archive"
        ));
    }
}
