use super::*;
use crate::catalog::keywords::{Tree, fold};
use crate::library::sidecars::parse_virtual_path;
use crate::metadata::rapidroom_location::{FILE_GPS, same_place};
use crate::metadata::xmp_dom::{self, PhotoProperty};
use image::ImageFormat;
use std::fs::File;
use std::io::BufReader;
use tiff::decoder::{Decoder, Limits};
use tiff::tags::{Tag, Type, ValueBuffer};

const TIFF_XMP: u16 = 0x02BC;
const DUBLIN_CORE: &str = "http://purl.org/dc/elements/1.1/";
const XP_KEYWORDS: u16 = 0x9C9E;
pub const PHOTOSHOP_BLOCK: u16 = 0x8649;
const IPTC_BLOCKS: [u16; 2] = [0x83BB, PHOTOSHOP_BLOCK];
/// A JPEG segment is 65,535 bytes, with its own length and the `Exif` mark in it.
const MAX_JPEG_EXIF_BYTES: usize = u16::MAX as usize - 2 - 6;
/// A PNG holds the block as hex text, and Pillow refuses a PNG with more than 1 MB of text.
const MAX_PNG_EXIF_BYTES: usize = 500_000;

/// The `image` crate limits a TIFF tag to a 32nd of the size of the pixel data, which drops
/// the whole packet of a small photo.
pub fn read_tiff_xmp(path: &Path) -> Option<String> {
    tiff_xmp(path).unwrap_or_else(|error| {
        log::warn!("Could not use the XMP of {}: {error}", path.display());
        None
    })
}

fn tiff_xmp(path: &Path) -> Result<Option<String>, Box<dyn std::error::Error>> {
    let mut limits = Limits::default();
    limits.decoding_buffer_size = xmp_dom::MAX_BYTES;
    let mut decoder = Decoder::new(BufReader::new(File::open(path)?))?.with_limits(limits);
    let mut value = ValueBuffer::empty(Type::BYTE);
    let tag = Tag::Unknown(TIFF_XMP);
    if decoder.image_ifd().find_tag_buf(tag, &mut value)?.is_none() {
        return Ok(None);
    }
    let packet = std::str::from_utf8(value.as_bytes())?.trim_end_matches('\0');
    xmp_dom::validate(packet).map_err(|error| error.to_string())?;
    Ok(Some(packet.to_string()))
}

/// It is a structural tag upstream, but it holds the IPTC texts of the photo. It can also hold the
/// colour profile of the source, which some programs prefer to the profile of the export.
pub fn copy_photoshop_block(
    metadata: &mut Metadata,
    source: &Metadata,
    privacy: ExportMetadataPrivacy,
) -> bool {
    let block = source
        .get_ifd(ExifTagGroup::GENERIC, 0)
        .and_then(|ifd| {
            ifd.get_tags()
                .iter()
                .find(|tag| tag.as_u16() == PHOTOSHOP_BLOCK)
        })
        .filter(|_| !privacy.should_skip_exif_tag(PHOTOSHOP_BLOCK))
        .map(|tag| without_profile(&tag.value_as_u8_vec(&source.get_endian())))
        .filter(|block| (1..=MAX_COPIED_EXIF_BYTES).contains(&block.len()));
    let has_block = block.is_some();
    if let Some(block) = block {
        metadata.set_tag(ExifTag::UnknownINT8U(
            block,
            PHOTOSHOP_BLOCK,
            ExifTagGroup::GENERIC,
        ));
    }
    has_block
}

/// The block is a list of `8BIM`, number, name, length and data. Number 1039 is a colour profile.
fn without_profile(block: &[u8]) -> Vec<u8> {
    let (mut kept, mut rest) = (Vec::new(), block);
    while let Some(b"8BIM") = rest.get(..4) {
        let name = rest.get(6).map_or(0, |&length| usize::from(length));
        let data = 6 + (name + 2) / 2 * 2;
        let Some(size) = rest.get(data..data + 4) else {
            break;
        };
        let size = u32::from_be_bytes([size[0], size[1], size[2], size[3]]) as usize;
        let end = (data + 4)
            .saturating_add(size.next_multiple_of(2))
            .min(rest.len());
        if rest[4..6] != 1039u16.to_be_bytes() {
            kept.extend_from_slice(&rest[..end]);
        }
        rest = &rest[end..];
    }
    kept.extend_from_slice(rest);
    kept
}

/// Camera, lens, artist, copyright and location: these stay when a long comment has to go.
fn is_key_detail(group: ExifTagGroup, tag: u16) -> bool {
    group == ExifTagGroup::GPS
        || matches!(
            tag,
            0x010F | 0x0110 | 0x013B | 0x8298 | 0xA432 | 0xA433 | 0xA434
        )
}

/// With a longer block the file would not open, so the longest values are left out until it fits.
/// A key detail goes only when no other long value is left.
pub fn fit_metadata(metadata: &mut Metadata, file_type: FileExtension) -> Result<(), String> {
    let max_bytes = match file_type {
        FileExtension::JPEG => MAX_JPEG_EXIF_BYTES,
        FileExtension::PNG { .. } => MAX_PNG_EXIF_BYTES,
        _ => return Ok(()),
    };
    while metadata.encode().map_err(|e| e.to_string())?.len() > max_bytes {
        let endian = metadata.get_endian();
        let (group, number, tag, size) = metadata
            .get_ifds()
            .iter()
            .flat_map(|ifd| ifd.get_tags().iter().map(move |tag| (ifd, tag)))
            .map(|(ifd, tag)| {
                let size = tag.value_as_u8_vec(&endian).len();
                (
                    ifd.get_ifd_type(),
                    ifd.get_generic_ifd_nr(),
                    tag.as_u16(),
                    size,
                )
            })
            .max_by_key(|&(group, _, tag, size)| (size > 1024 && !is_key_detail(group, tag), size))
            .ok_or("The metadata doesn't fit into the file")?;
        log::warn!("Left metadata tag {tag:#06x} ({size} bytes) out of the file: too long");
        metadata.get_ifd_mut(group, number).remove_tag(tag);
    }
    Ok(())
}

fn is_tiff(path: &Path) -> bool {
    image::ImageReader::open(path)
        .and_then(|reader| reader.with_guessed_format())
        .is_ok_and(|reader| reader.format() == Some(ImageFormat::Tiff))
}

/// A TIFF can hold more XMP than one JPEG segment. Its title, caption, creator and copyright
/// still go into the shorter packet.
pub fn with_tiff_source_texts(xmp: &ExportXmp, source: &Path, packet: Option<&str>) -> ExportXmp {
    let mut xmp = xmp.clone();
    let Some(Ok(mut found)) = packet
        .filter(|_| is_tiff(source))
        .map(|packet| xmp_dom::photo_properties(packet, DUBLIN_CORE))
    else {
        return xmp;
    };
    let mut text = |name: &str| match found.remove(name)? {
        PhotoProperty::Scalar(text) => meta_text(&text),
        PhotoProperty::List(texts) => meta_text(&texts.join(", ")),
        PhotoProperty::Structured => None,
    };
    for (field, value, name) in [
        ("title", &mut xmp.title, "title"),
        ("caption", &mut xmp.caption, "description"),
        ("creator", &mut xmp.creator, "creator"),
        ("copyright", &mut xmp.copyright, "rights"),
    ] {
        if value.is_none() && !xmp.cleared.iter().any(|cleared| cleared == field) {
            *value = text(name);
        }
    }
    xmp
}

/// `{year}` in the Copyright text becomes the photo's capture year in the exported file only.
pub fn expand_copyright_year(value: String, capture_year: Option<i32>) -> String {
    match capture_year {
        Some(year) => value.replace("{year}", &year.to_string()),
        None => value,
    }
}

pub fn set_iso(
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

pub fn build_minimal_export_xmp(xmp: &ExportXmp, source_xmp: Option<&str>) -> Option<String> {
    build_export_xmp_with_merge(xmp, source_xmp, false)
}

/// Copies of the keywords by digiKam, Windows and Media Pro. Exports leave them out.
pub fn is_keyword_copy(name: &str) -> bool {
    matches!(
        name.rsplit(':').next(),
        Some("TagsList" | "LastKeywordXMP" | "CatalogSets")
    )
}

/// Fields of the source with keywords or the names of people in the photo, in any namespace.
fn has_keywords_or_people(name: &str) -> bool {
    is_keyword_copy(name)
        || !name.starts_with("xmlns:")
            && matches!(
                name.rsplit(':').next(),
                Some(
                    "subject"
                        | "hierarchicalSubject"
                        | "weightedFlatSubject"
                        | "LastKeywordIPTC"
                        | "Keywords"
                        | "keywords"
                        | "keyword"
                        | "categories"
                        | "Category"
                        | "SupplementalCategories"
                        | "TagStructure"
                        | "Regions"
                        | "RegionInfo"
                        | "ImageRegion"
                        | "PersonInImage"
                        | "PersonInImageWDetails"
                        | "PersonHeard"
                        | "AddlModelInfo"
                        | "People"
                        | "person"
                        | "Personality"
                        | "PatientName"
                )
            )
}

pub fn without_keywords_and_people(packet: &str) -> Option<String> {
    let mut reader = Reader::from_str(packet);
    let mut writer = Writer::new(Vec::new());
    let kept = |element: &BytesStart| {
        let mut kept = BytesStart::new(element.name().as_ref().to_owned());
        for attribute in element.attributes().with_checks(false).flatten() {
            if !has_keywords_or_people(attribute.key.as_ref()) {
                kept.push_attribute(attribute);
            }
        }
        kept
    };
    loop {
        let event = match reader.read_event().ok()? {
            Event::Eof => break,
            Event::Start(e) if has_keywords_or_people(e.name().as_ref()) => {
                reader.read_to_end(e.name()).ok()?;
                continue;
            }
            Event::Empty(e) if has_keywords_or_people(e.name().as_ref()) => continue,
            Event::Start(e) => Event::Start(kept(&e)),
            Event::Empty(e) => Event::Empty(kept(&e)),
            event => event,
        };
        writer.write_event(event).ok()?;
    }
    String::from_utf8(writer.into_inner()).ok()
}

/// The source can hold private keywords that the `.rrdata` doesn't have.
pub fn may_take_source_keywords(xmp: &ExportXmp, source: &Path) -> bool {
    let Some(rules) = export_keywords::rules() else {
        return false;
    };
    if xmp.withheld.as_ref().is_none_or(|found| !found.is_empty()) {
        return false;
    }
    if !rules.nodes.values().any(|node| node.flags.private) {
        return true;
    }
    // A packet that can't be read may name a private keyword.
    if is_tiff(source) && tiff_xmp(source).is_err() {
        return false;
    }
    let (mut paths, mut names) = (Vec::new(), Vec::new());
    if let Some(packet) = read_source_xmp(source) {
        let hierarchy = xmp::extract_xmp_hierarchy(&packet);
        let copies = field_texts(&packet, is_keyword_copy);
        paths.extend(hierarchy.iter().map(|path| split_path(path, '|')));
        paths.extend(copies.iter().map(|path| split_path(path, '|')));
        paths.extend(copies.iter().map(|path| split_path(path, '/')));
        paths.retain(|path| path.len() > 1);
        names.extend(xmp::extract_xmp_tags(&packet));
        names.extend(hierarchy);
        names.extend(field_texts(&packet, has_keywords_or_people));
    }
    if let Ok(exif) = Metadata::new_from_path(source) {
        let blocks = |id| {
            exif.get_tag_by_hex(id, None)
                .map(|tag| tag.value_as_u8_vec(&exif.get_endian()))
        };
        for text in blocks(XP_KEYWORDS) {
            let units: Vec<u16> = text
                .as_chunks::<2>()
                .0
                .iter()
                .map(|pair| u16::from_le_bytes(*pair))
                .collect();
            let text = String::from_utf16_lossy(&units);
            names.extend(text.split([';', '\0']).map(str::to_string));
        }
        for block in IPTC_BLOCKS.into_iter().flat_map(blocks) {
            names.extend(iptc_keywords(&block));
        }
    }
    !has_private(&paths, &names, &rules)
}

fn split_path(path: &str, separator: char) -> Vec<String> {
    path.split(separator)
        .map(|name| name.trim().to_string())
        .collect()
}

fn has_private(paths: &[Vec<String>], names: &[String], rules: &Tree) -> bool {
    let private = |path: &[String]| export_keywords::is_private(path, rules);
    let known: Vec<String> = paths.iter().flatten().map(|name| fold(name)).collect();
    // Some programs keep all keywords in one text, separated by commas or semicolons.
    let each = |name: &str| -> Vec<String> {
        let parts = name.split([',', ';']).map(str::to_string);
        std::iter::once(name.to_string()).chain(parts).collect()
    };
    names.iter().flat_map(|name| each(name)).any(|name| {
        let folded = fold(name.trim());
        // A name without its parents counts as every keyword it could be.
        ['|', '/', '.']
            .iter()
            .any(|separator| private(&split_path(&name, *separator)))
            || !known.contains(&folded)
                && rules.nodes.values().any(|node| {
                    (fold(&node.name) == folded
                        || node.synonyms.iter().any(|s| fold(s.trim()) == folded))
                        && private(&node.path)
                })
    })
}

fn field_texts(packet: &str, wanted: fn(&str) -> bool) -> Vec<String> {
    let mut reader = Reader::from_str(packet);
    let mut found = Vec::new();
    let mut add = |text: &str| {
        let text = unescape(text).unwrap_or(Cow::Borrowed(text));
        // Names are texts or attributes, and ACDSee keeps escaped XML in a text.
        for marks in [&['<', '>'][..], &['<', '>', '"', '\'']] {
            found.extend(text.split(marks).map(str::to_string));
        }
    };
    while let Ok(event) = reader.read_event() {
        match event {
            Event::Eof => break,
            Event::Start(e) if wanted(e.name().as_ref()) => {
                let Ok(text) = reader.read_text(e.name()) else {
                    break;
                };
                e.attributes()
                    .with_checks(false)
                    .flatten()
                    .for_each(|attribute| add(&attribute.value));
                add(&text);
            }
            Event::Empty(e) if wanted(e.name().as_ref()) => e
                .attributes()
                .with_checks(false)
                .flatten()
                .for_each(|attribute| add(&attribute.value)),
            Event::Start(e) | Event::Empty(e) => e
                .attributes()
                .with_checks(false)
                .flatten()
                .filter(|attribute| wanted(attribute.key.as_ref()))
                .for_each(|attribute| add(&attribute.value)),
            _ => {}
        }
    }
    found
}

fn iptc_keywords(block: &[u8]) -> Vec<String> {
    (0..block.len().saturating_sub(5))
        // Supplemental categories and keywords.
        .filter(|&at| matches!(block[at..at + 3], [0x1C, 2, 20 | 25]))
        .filter_map(|at| {
            let length = u16::from_be_bytes([block[at + 3], block[at + 4]]) as usize;
            block.get(at + 5..at + 5 + length)
        })
        .map(|text| match std::str::from_utf8(text) {
            Ok(text) => text.to_string(),
            Err(_) => text.iter().map(|&byte| byte as char).collect(),
        })
        .collect()
}

pub fn exif_place(metadata: &Metadata) -> Option<(f64, f64)> {
    let axis = |value: &ExifTag, side: &ExifTag, negative: &str| {
        let (ExifTag::GPSLatitude(parts) | ExifTag::GPSLongitude(parts)) =
            metadata.get_tag(value).next()?
        else {
            return None;
        };
        let (ExifTag::GPSLatitudeRef(side) | ExifTag::GPSLongitudeRef(side)) =
            metadata.get_tag(side).next()?
        else {
            return None;
        };
        let degrees: f64 = parts
            .iter()
            .zip([1.0, 60.0, 3600.0])
            .map(|(part, share)| f64::from(part.nominator) / f64::from(part.denominator) / share)
            .sum();
        Some(if side.starts_with(negative) {
            -degrees
        } else {
            degrees
        })
    };
    Some((
        axis(
            &ExifTag::GPSLatitude(Vec::new()),
            &ExifTag::GPSLatitudeRef(String::new()),
            "S",
        )?,
        axis(
            &ExifTag::GPSLongitude(Vec::new()),
            &ExifTag::GPSLongitudeRef(String::new()),
            "W",
        )?,
    ))
}

/// Whether what the source says about `place` belongs to another place than the photo's.
fn is_old_place(place: Option<(f64, f64)>, xmp: &ExportXmp) -> bool {
    xmp.gps.as_ref().map_or_else(
        || xmp.cleared.iter().any(|name| name == FILE_GPS),
        |gps| place.is_none_or(|place| !same_place(place, (gps.lat, gps.lon))),
    )
}

/// The GPS block of the source leaves as a whole when the photo has another location or none:
/// its altitude, direction and destination belong to the old place.
pub fn apply_location(metadata: &mut Metadata, xmp: &ExportXmp) {
    let has_gps = metadata
        .get_ifd(ExifTagGroup::GPS, 0)
        .is_some_and(|ifd| !ifd.get_tags().is_empty());
    let is_removed = xmp.cleared.iter().any(|name| name == FILE_GPS);
    if (has_gps || is_removed) && is_old_place(exif_place(metadata), xmp) {
        let mut kept = Metadata::new();
        for ifd in metadata.get_ifds() {
            if ifd.get_ifd_type() == ExifTagGroup::GPS {
                continue;
            }
            // The Photoshop block can hold a copy of the EXIF and XMP of the source.
            for tag in ifd.get_tags().iter().filter(|tag| tag.as_u16() != 0x8649) {
                kept.get_ifd_mut(ifd.get_ifd_type(), ifd.get_generic_ifd_nr())
                    .set_tag(tag.clone());
            }
        }
        *metadata = kept;
    }
    xmp.apply_gps(metadata);
}

/// In any namespace: every drone maker has its own.
fn is_place(local: &str) -> bool {
    let name = local.to_ascii_lowercase();
    [
        "gps",
        "latitude",
        "longitude",
        "longtitude",
        "altitude",
        "lrftarget",
    ]
    .iter()
    .any(|part| name.contains(part))
        || matches!(local, "LocationCreated" | "LocationShown")
}

/// A converted image is a new file. The place that is no longer the photo's must not get into it.
pub fn with_shown_location(mut metadata: Metadata, source: &str) -> Metadata {
    let (source, sidecar) = parse_virtual_path(source);
    let shown = xmp::load_shown(&source, &sidecar, false);
    apply_location(&mut metadata, &ExportXmp::from_metadata(&shown));
    metadata
}

/// The source's XMP without the place that is no longer the photo's. `None` when the packet
/// can't be read, because the place could still be in it.
pub fn without_old_location(packet: String, source: &Path, xmp: &ExportXmp) -> Option<String> {
    let is_removed = xmp.cleared.iter().any(|name| name == FILE_GPS);
    if xmp.gps.is_none() && !is_removed {
        return Some(packet);
    }
    let packet = packet.trim_end_matches('\0');
    let found = xmp_dom::photo_properties(packet, "http://ns.adobe.com/exif/1.0/").ok()?;
    let axis = |name: &str| match found.get(name)? {
        PhotoProperty::Scalar(value) => xmp::fields::parse_coord(value),
        _ => None,
    };
    let has_place = found.contains_key("GPSLatitude") || found.contains_key("GPSLongitude");
    let exif = Metadata::new_from_path(source)
        .ok()
        .and_then(|metadata| exif_place(&metadata));
    let is_old = is_removed
        || (has_place && is_old_place(axis("GPSLatitude").zip(axis("GPSLongitude")), xmp))
        || (exif.is_some() && is_old_place(exif, xmp));
    if !is_old {
        return Some(packet.to_string());
    }
    xmp_dom::without_properties_anywhere(packet, |_, _, local| is_place(local))
        .inspect_err(|error| log::warn!("Left the source's XMP out of an export: {error}"))
        .ok()
}

pub fn drop_source_keywords(metadata: &mut Metadata, source: &Path, xmp: &ExportXmp) {
    let has_iptc = IPTC_BLOCKS
        .iter()
        .any(|id| metadata.get_tag_by_hex(*id, None).next().is_some());
    let mut dropped = vec![XP_KEYWORDS];
    if has_iptc && !may_take_source_keywords(xmp, source) {
        dropped.extend(IPTC_BLOCKS);
    }
    for id in dropped {
        metadata
            .get_ifd_mut(ExifTagGroup::GENERIC, 0)
            .remove_tag(id);
    }
}

#[cfg(test)]
pub fn find_png_chunk(bytes: &[u8], wanted: &[u8; 4]) -> Option<usize> {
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
