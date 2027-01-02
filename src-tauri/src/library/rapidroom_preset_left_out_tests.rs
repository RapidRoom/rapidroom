use super::*;
use crate::library::preset_converter::convert_xmp_to_preset;
use crate::library::presets::{PresetFolder, parse_preset_file};
use serde_json::json;

fn xmp(attributes: &str, inside: &str) -> String {
    format!(
        r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description rdf:about="" xmlns:crs="http://ns.adobe.com/camera-raw-settings/1.0/" crs:PresetType="Normal" crs:HasSettings="True" crs:ProcessVersion="15.4" {attributes}><crs:Name><rdf:Alt><rdf:li xml:lang="x-default">P</rdf:li></rdf:Alt></crs:Name>{inside}</rdf:Description></rdf:RDF></x:xmpmeta>"#
    )
}

const ADOBE_COLOR: &str = r#"<crs:Look><rdf:Description crs:Name="Adobe Color" crs:Amount="1.000000"><crs:Parameters><rdf:Description crs:LookTable="E1"><crs:ToneCurvePV2012><rdf:Seq><rdf:li>0, 0</rdf:li><rdf:li>64, 56</rdf:li><rdf:li>255, 255</rdf:li></rdf:Seq></crs:ToneCurvePV2012></rdf:Description></crs:Parameters></rdf:Description></crs:Look>"#;

fn import(name: &str, content: &str) -> Preset {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(name);
    std::fs::write(&path, content).unwrap();
    let (mut items, _) = parse_preset_file(path.to_str().unwrap()).unwrap();
    match items.remove(0) {
        PresetItem::Preset(preset) => preset,
        PresetItem::Folder(PresetFolder { mut children, .. }) => children.remove(0),
    }
}

fn named(preset: &Preset) -> Vec<String> {
    preset
        .left_out
        .iter()
        .map(|item| match &item.name {
            Some(name) => format!("{}: {name}", item.key),
            None => item.key.clone(),
        })
        .collect()
}

#[test]
fn a_lightroom_preset_keeps_what_can_be_used_and_names_the_rest() {
    let cases: [(&str, &str, &[&str]); 14] = [
        (r#"crs:CameraProfile="Adobe Standard""#, "", &[]),
        (
            r#"crs:CameraProfile="Camera Vivid""#,
            "",
            &["cameraProfile: Camera Vivid"],
        ),
        ("", ADOBE_COLOR, &["profileLook: Adobe Color"]),
        // What "Detail" holds when it was never touched.
        (
            r#"crs:Sharpness="40" crs:SharpenRadius="+1.0" crs:SharpenDetail="25" crs:SharpenEdgeMasking="0" crs:LuminanceSmoothing="0" crs:ColorNoiseReduction="25" crs:ColorNoiseReductionDetail="50" crs:ColorNoiseReductionSmoothness="50""#,
            "",
            &[],
        ),
        (
            r#"crs:Sharpness="40" crs:SharpenRadius="+1.4" crs:SharpenDetail="32""#,
            "",
            &["sharpening"],
        ),
        // No sharpening at all: its radius would not show.
        (r#"crs:Sharpness="0" crs:SharpenRadius="+1.4""#, "", &[]),
        (
            r#"crs:LuminanceSmoothing="30" crs:LuminanceNoiseReductionDetail="70" crs:PostCropVignetteAmount="-20" crs:PostCropVignetteHighlightContrast="15" crs:PostCropVignetteStyle="1""#,
            "",
            &["noise", "vignette"],
        ),
        (
            r#"crs:RedHue="0" crs:BlueSaturation="0" crs:PerspectiveScale="100" crs:PerspectiveUpright="0" crs:UprightVersion="151388160" crs:LensProfileEnable="0" crs:LensProfileSetup="LensDefaults" crs:VignetteAmount="0" crs:CropConstrainToWarp="0" crs:HDREditMode="0" crs:HDRMaxValue="+4.00" crs:CompatibleVersion="1""#,
            "",
            &[],
        ),
        (
            r#"crs:BlueSaturation="+39" crs:PerspectiveUpright="1" crs:LensProfileEnable="1" crs:AutoTone="True""#,
            "",
            &["calibration", "autoTone", "perspective", "lens"],
        ),
        (r#"crs:WhiteBalance="Auto""#, "", &["whiteBalance"]),
        (
            r#"crs:WhiteBalance="Custom" crs:IncrementalTemperature="0""#,
            "",
            &[],
        ),
        (r#"crs:IncrementalTemperature="10""#, "", &[]),
        (r#"crs:IncrementalTemperature="-10""#, "", &["whiteBalance"]),
        (r#"crs:NewThing="3""#, "", &["other: NewThing"]),
    ];
    for (attributes, inside, expected) in cases {
        let preset = import(
            "p.xmp",
            &xmp(&format!(r#"crs:Contrast2012="+12" {attributes}"#), inside),
        );
        assert_eq!(named(&preset), expected, "{attributes}");
        assert_eq!(preset.unavailable_reason, None, "{attributes}");
        assert_eq!(preset.adjustments["contrast"], 12, "{attributes}");
    }
}

#[test]
fn only_a_preset_without_any_use_stays_blocked() {
    let profile = r#"crs:CameraProfile="Camera Vivid" crs:ConvertToGrayscale="False""#;
    let preset = import("p.xmp", &xmp(profile, ""));
    assert_eq!(preset.unavailable_reason.as_deref(), Some(NOTHING_USABLE));
    assert_eq!(named(&preset), ["cameraProfile: Camera Vivid"]);

    // To set the white balance back is all that this one does.
    let preset = import("p.xmp", &xmp(r#"crs:WhiteBalance="As Shot""#, ""));
    assert_eq!(preset.unavailable_reason, None);
    assert!(named(&preset).is_empty());

    // The curve of a profile comes over, as in the edit of a photo.
    let preset = import("p.xmp", &xmp("", ADOBE_COLOR));
    assert_eq!(preset.unavailable_reason, None);
    assert!(preset.adjustments["nestedLookCurves"].is_array());
}

#[test]
fn an_lrtemplate_follows_the_same_rule() {
    let source = |settings: &str| {
        format!(
            r#"s = {{ id = "1", internalName = "P", title = "P", type = "Develop", value = {{ settings = {{ Contrast2012 = 12, {settings} }}, uuid = "1" }}, version = 0 }}"#
        )
    };
    for (settings, expected) in [
        (r#"CameraProfile = "Adobe Standard""#, &[][..]),
        (
            r#"CameraProfile = "Camera Vivid", SharpenRadius = 2, RetouchInfo = { "a" }"#,
            &["cameraProfile: Camera Vivid", "retouch", "sharpening"],
        ),
        (
            r#"LensProfileEnable = 1, PaintBasedCorrections = { { What = "Correction" } }"#,
            &["masks", "lens"],
        ),
    ] {
        let preset = import("p.lrtemplate", &source(settings));
        assert_eq!(named(&preset), expected, "{settings}");
        assert_eq!(preset.unavailable_reason, None);
        assert_eq!(preset.adjustments["contrast"], 12);
    }
}

#[test]
fn a_preset_that_an_older_version_blocked_becomes_usable() {
    let old = |reason: &str, adjustments: Value| {
        let mut preset: Preset = serde_json::from_value(json!({
            "id": "1", "name": "P", "adjustments": adjustments, "unavailableReason": reason
        }))
        .unwrap();
        release_old_block(&mut preset);
        preset
    };
    let preset = old(
        "Requires camera profile: Camera Vivid",
        json!({"contrast": 12}),
    );
    assert_eq!(preset.unavailable_reason, None);
    assert_eq!(
        named(&preset),
        ["cameraProfile: Camera Vivid", "olderImport"]
    );
    let preset = old(
        "Requires camera profile: Adobe Standard",
        json!({"contrast": 12}),
    );
    assert_eq!(named(&preset), ["olderImport"]);
    let preset = old(
        "Settings not supported: profileLook, unsupportedDevelopSettings, ColorVariance",
        json!({"contrast": 12}),
    );
    assert_eq!(
        named(&preset),
        [
            "profileLook",
            "fineSettings",
            "other: ColorVariance",
            "olderImport"
        ]
    );
    let preset = old("Settings not supported: masks", json!({}));
    assert_eq!(preset.unavailable_reason.as_deref(), Some(IMPORT_AGAIN));

    // Once released, it stays as it is.
    let mut again = preset.clone();
    release_old_block(&mut again);
    assert_eq!(again.unavailable_reason, preset.unavailable_reason);
    assert_eq!(again.left_out, preset.left_out);
}

#[test]
fn our_own_export_keeps_the_list_and_gives_lightroom_its_profile_back() {
    let preset = import(
        "p.xmp",
        &xmp(
            r#"crs:Contrast2012="+12" crs:CameraProfile="Camera &amp; Vivid" crs:BlueHue="+9""#,
            "",
        ),
    );
    let (exported, _) = crate::library::preset_xmp::serialize(&preset).unwrap();
    assert_eq!(
        convert_xmp_to_preset(&exported).unwrap().adjustments["contrast"],
        12.0
    );
    assert!(exported.contains(r#"crs:CameraProfile="Camera &amp; Vivid""#));
    let again = import("p.xmp", &exported);
    assert_eq!(again.left_out, preset.left_out);
    assert_eq!(again.adjustments, preset.adjustments);
}

#[test]
fn the_summary_counts_presets_once_and_each_missing_thing() {
    let mut summary = PresetImportSummary::default();
    for attributes in [
        r#"crs:Contrast2012="1""#,
        r#"crs:Contrast2012="1" crs:CameraProfile="Camera Vivid" crs:RedHue="3""#,
        r#"crs:Contrast2012="1" crs:CameraProfile="Camera Flat""#,
        r#"crs:CameraProfile="Camera Flat""#,
    ] {
        summary.count(&[PresetItem::Preset(import("p.xmp", &xmp(attributes, "")))]);
    }
    assert_eq!(
        summary,
        PresetImportSummary {
            imported: 4,
            partly: 2,
            blocked: 1,
            left_out: vec![("cameraProfile".into(), 2), ("calibration".into(), 1)],
        }
    );
}

#[test]
fn an_empty_look_is_no_loss_and_lens_blur_is_one_when_it_is_on() {
    for (inside, expected) in [
        (r#"<crs:Look crs:Name=""/>"#, &[][..]),
        (
            r#"<crs:Look><rdf:Description crs:Name=""/></crs:Look>"#,
            &[],
        ),
        (
            r#"<crs:LensBlur crs:Version="1" crs:Active="true" crs:BlurAmount="50"/>"#,
            &["other: LensBlur"],
        ),
        (
            r#"<crs:LensBlur rdf:parseType="Resource"><crs:Active>true</crs:Active></crs:LensBlur>"#,
            &["other: LensBlur"],
        ),
        (
            r#"<crs:LensBlur crs:Active="false" crs:BlurAmount="50"/>"#,
            &[],
        ),
        (
            r#"<crs:LensBlur><rdf:Description><crs:Active>false</crs:Active></rdf:Description></crs:LensBlur>"#,
            &[],
        ),
    ] {
        let preset = import("p.xmp", &xmp(r#"crs:Contrast2012="+12""#, inside));
        assert_eq!(named(&preset), expected, "{inside}");
    }
}
