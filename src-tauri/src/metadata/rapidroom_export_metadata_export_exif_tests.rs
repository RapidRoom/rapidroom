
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
