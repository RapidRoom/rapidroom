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
