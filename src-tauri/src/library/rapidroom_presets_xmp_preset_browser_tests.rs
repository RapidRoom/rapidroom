use super::*;

#[test]
fn xmp_groups_merge_and_keep_profile_compatibility() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("preset.xmp");
    fs::write(&path, r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description xmlns:crs="http://ns.adobe.com/camera-raw-settings/1.0/" crs:Exposure2012="1" crs:CameraModelRestriction="Sony" crs:CameraProfile="Adobe Standard"><crs:Group><rdf:Alt><rdf:li>Color &amp; Tone</rdf:li></rdf:Alt></crs:Group><crs:Name><rdf:Alt><rdf:li>Warm</rdf:li></rdf:Alt></crs:Name></rdf:Description></rdf:RDF></x:xmpmeta>"#).unwrap();
    let (items, _) = parse_preset_file(path.to_str().unwrap()).unwrap();
    let mut library = Vec::new();
    let mut names = HashSet::new();
    merge_imported_items(&mut library, &mut names, items.clone());
    merge_imported_items(&mut library, &mut names, items);
    assert_eq!(library.len(), 1);
    let PresetItem::Folder(group) = &library[0] else {
        panic!("missing group")
    };
    assert_eq!(group.name, "Color & Tone");
    assert_eq!(group.children.len(), 2);
    assert_ne!(group.children[0].id, group.children[1].id);
    assert_eq!(group.children[1].name, "Warm (1)");
    assert_eq!(
        group.children[0].camera_model_restriction.as_deref(),
        Some("Sony")
    );
    assert_eq!(group.children[0].unavailable_reason, None);
}

#[test]
fn presets_show_individual_ignored_fields_and_approximations() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("preset.xmp");
    fs::write(&path, r#"<root crs:Sharpness="0" crs:SharpenRadius="1"/>"#).unwrap();
    let (_, warnings) = parse_preset_file(path.to_str().unwrap()).unwrap();
    assert!(
        warnings
            .iter()
            .any(|w| w.contains("SharpenRadius: ignored") && w.contains("radius/detail"))
    );
    assert!(
        warnings
            .iter()
            .any(|w| w.contains("Sharpness: approximated") && w.contains("0-150"))
    );
}

#[test]
fn own_xmp_export_reimports_exact_sparse_adjustments_and_applicability() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("preset.xmp");
    let mut preset =
        preset_converter::convert_xmp_to_preset(r#"<rdf:Description crs:Exposure2012="1.25"/>"#)
            .unwrap();
    preset.adjustments = serde_json::json!({"exposure":1.25,"brightness":8,"cameraExposureCompensation":true,"hsl":{"reds":{"hue":17}}});
    preset.camera_model_restriction = Some("Sony & Fujifilm".into());
    preset.left_out = serde_json::from_str(
        r#"[{"key":"cameraProfile","name":"Camera Portrait"},{"key":"masks"}]"#,
    )
    .unwrap();
    let (xml, missing) = crate::library::preset_xmp::serialize(&preset).unwrap();
    assert!(missing.contains(&"brightness".to_string()));
    // One unit of Exposure is 1.25 steps of light here and 1 in Lightroom.
    assert!(xml.contains(" crs:Exposure2012=\"1.5625\""), "{xml}");
    assert!(xml.contains("crs:CameraModelRestriction=\"Sony &amp; Fujifilm\""));
    assert!(xml.contains("crs:CameraProfile=\"Camera Portrait\""));
    fs::write(&path, xml).unwrap();
    let (items, warnings) = parse_preset_file(path.to_str().unwrap()).unwrap();
    let PresetItem::Folder(group) = &items[0] else {
        panic!("missing group")
    };
    assert_eq!(group.children[0].adjustments, preset.adjustments);
    assert_eq!(
        group.children[0].camera_model_restriction,
        preset.camera_model_restriction
    );
    assert_eq!(
        group.children[0].unavailable_reason,
        preset.unavailable_reason
    );
    assert_eq!(group.children[0].left_out, preset.left_out);
    assert!(warnings.is_empty());
    preset.unavailable_reason = Some("importAgain".into());
    let (xml, missing) = crate::library::preset_xmp::serialize(&preset).unwrap();
    assert!(missing.contains(&"unavailableReason".to_string()));
    fs::write(&path, xml).unwrap();
    let (items, _) = parse_preset_file(path.to_str().unwrap()).unwrap();
    let PresetItem::Folder(group) = &items[0] else {
        panic!("missing group")
    };
    assert_eq!(
        group.children[0].unavailable_reason,
        preset.unavailable_reason
    );
    assert_eq!(
        group.children[0].camera_model_restriction,
        preset.camera_model_restriction
    );
}

#[test]
fn a_saved_look_from_before_the_amount_brings_all_of_the_match() {
    let items = serde_json::from_value(serde_json::json!([
        {"preset": {"id": "a", "name": "A", "adjustments": {"cameraMatch": true}}},
        {"preset": {"id": "b", "name": "B", "presetType": "tool", "adjustments": {"cameraMatch": true}}},
        {"preset": {"id": "c", "name": "C", "adjustments": {"cameraMatch": true, "cameraMatchAmount": 40}}},
        {"preset": {"id": "d", "name": "D", "adjustments": {"cameraMatch": false}}},
        {"preset": {"id": "e", "name": "E", "adjustments": {"exposure": 1}}},
    ]))
    .unwrap();
    let amounts: Vec<Option<i64>> = complete_base_looks(items)
        .iter()
        .map(|item| match item {
            PresetItem::Preset(preset) => preset.adjustments["cameraMatchAmount"].as_i64(),
            PresetItem::Folder(_) => None,
        })
        .collect();
    assert_eq!(amounts, [Some(100), Some(100), Some(40), None, None]);
}

#[test]
fn a_preset_without_a_name_inside_gets_the_name_of_its_file() {
    let dir = tempfile::tempdir().unwrap();
    let import = |file: &str, name: &str| {
        let path = dir.path().join(file);
        fs::write(&path, format!(r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description xmlns:crs="http://ns.adobe.com/camera-raw-settings/1.0/" crs:Exposure2012="1">{name}</rdf:Description></rdf:RDF></x:xmpmeta>"#)).unwrap();
        let (items, _) = parse_preset_file(path.to_str().unwrap()).unwrap();
        let PresetItem::Preset(preset) = &items[0] else {
            panic!("missing preset")
        };
        preset.name.clone()
    };
    assert_eq!(import("Warm 2.5 Fade.xmp", ""), "Warm 2.5 Fade");
    assert_eq!(
        import(
            "file.xmp",
            "<crs:Name><rdf:Alt><rdf:li>Soft</rdf:li></rdf:Alt></crs:Name>"
        ),
        "Soft"
    );
}
