use super::*;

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

pub fn build_export_xmp_with_merge(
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
