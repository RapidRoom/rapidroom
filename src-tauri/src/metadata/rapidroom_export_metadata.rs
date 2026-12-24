use super::*;
use crate::catalog::keywords::{Tree, fold};
use crate::metadata::xmp_dom::{self, PhotoProperty};
use image::ImageFormat;
use std::fs::File;
use std::io::BufReader;
use tiff::decoder::{Decoder, Limits};
use tiff::tags::{Tag, Type, ValueBuffer};

const TIFF_XMP: u16 = 0x02BC;
const DUBLIN_CORE: &str = "http://purl.org/dc/elements/1.1/";
const XP_KEYWORDS: u16 = 0x9C9E;
const IPTC_BLOCKS: [u16; 2] = [0x83BB, 0x8649];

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
