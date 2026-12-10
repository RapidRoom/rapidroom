use super::*;
use serde_json::json;

#[test]
fn crs_audit_legacy_root_properties_stay_scoped_and_yield_to_rdf() {
    let fragment = r#"<root xmlns:a="http://ns.adobe.com/camera-raw-settings/1.0/" a:Exposure2012="1">
      <a:Contrast2012>12</a:Contrast2012>
      <a:Look><root a:Shadows2012="85" a:CameraModelRestriction="Nested"/></a:Look>
    </root>"#;
    let preset = convert_xmp_to_preset(fragment).unwrap();
    assert_eq!(preset.adjustments["exposure"], 1);
    assert_eq!(preset.adjustments["contrast"], 12);
    assert!(preset.adjustments.get("shadows").is_none());
    assert!(preset.camera_model_restriction.is_none());

    let document = r#"<root xmlns:a="http://ns.adobe.com/camera-raw-settings/1.0/"
      xmlns:r="http://www.w3.org/1999/02/22-rdf-syntax-ns#" a:Exposure2012="4">
      <a:Contrast2012>99</a:Contrast2012>
      <r:RDF><r:Description r:about="photo" a:Exposure2012="0.5"/></r:RDF>
    </root>"#;
    let preset = convert_xmp_to_preset(document).unwrap();
    assert_eq!(preset.adjustments["exposure"], 0.5);
    assert!(preset.adjustments.get("contrast").is_none());
}

#[test]
fn crs_audit_namespace_forms_and_subject_scope() {
    let xmp = r#"<r:RDF xmlns:r="http://www.w3.org/1999/02/22-rdf-syntax-ns#"
        xmlns:a="http://ns.adobe.com/camera-raw-settings/1.0/" xmlns:crs="urn:foreign">
        <r:Description r:about="photo" a:Exposure2012='+0.50' crs:Contrast2012="99">
          <a:Look><r:Description a:Highlights2012="90"><a:Shadows2012>85</a:Shadows2012></r:Description></a:Look>
          <a:Texture>12</a:Texture>
        </r:Description>
        <r:Description r:about="photo" a:Exposure2012="4"><a:Contrast2012>20</a:Contrast2012></r:Description>
        <r:Description r:about="other" a:Blacks2012="75"/>
    </r:RDF>"#;
    let preset = convert_xmp_to_preset(xmp).unwrap();
    assert_eq!(preset.adjustments["exposure"], 0.5);
    assert_eq!(preset.adjustments["structure"], 12);
    assert_eq!(preset.adjustments["contrast"], 20);
    for key in ["highlights", "shadows", "blacks"] {
        assert!(preset.adjustments.get(key).is_none(), "{key}");
    }
}

#[test]
fn crs_audit_qualified_values_lists_and_default_language_name() {
    let xmp = r#"<r:RDF xmlns:r="http://www.w3.org/1999/02/22-rdf-syntax-ns#"
        xmlns:a="http://ns.adobe.com/camera-raw-settings/1.0/">
      <r:Description r:about="">
        <a:Exposure2012 r:parseType="Resource"><r:value>+1.25</r:value></a:Exposure2012>
        <a:Texture><r:Description><r:value>+15</r:value></r:Description></a:Texture>
        <a:Name><r:Alt><r:li xml:lang="fr">Autre</r:li><r:li xml:lang="x-default">Warm &amp; &#x2600;</r:li></r:Alt></a:Name>
        <a:ToneCurvePV2012><r:Bag><r:li>0, 0</r:li><r:li> 128 , 144 </r:li><r:li>255, 255</r:li></r:Bag></a:ToneCurvePV2012>
        <a:Look><r:Description a:CameraProfile="Nested profile" a:CameraModelRestriction="Nested camera"/></a:Look>
      </r:Description>
    </r:RDF>"#;
    let preset = convert_xmp_to_preset(xmp).unwrap();
    assert_eq!(preset.adjustments["exposure"], 1.25);
    assert_eq!(preset.adjustments["structure"], 15);
    assert_eq!(
        preset.adjustments["curves"]["luma"],
        json!([
            {"x":0,"y":0},{"x":128,"y":144},{"x":255,"y":255}
        ])
    );
    assert_eq!(preset.name, "Warm & ☀");
    assert!(preset.camera_model_restriction.is_none());
    assert!(preset.unavailable_reason.is_none());
}

#[test]
fn crs_audit_invalid_curve_is_not_partially_imported() {
    let xmp = r#"<rdf:Description xmlns:crs="http://ns.adobe.com/camera-raw-settings/1.0/">
        <crs:ToneCurvePV2012><rdf:Seq><rdf:li>0, 0</rdf:li><rdf:li>broken</rdf:li><rdf:li>255, 255</rdf:li></rdf:Seq></crs:ToneCurvePV2012>
    </rdf:Description>"#;
    assert!(
        convert_xmp_to_preset(xmp)
            .unwrap()
            .adjustments
            .get("curves")
            .is_none()
    );
}

#[test]
fn crs_audit_legacy_recovery_classifier_matches_conversion() {
    assert!(is_mapped_xmp_scalar("HighlightRecovery"));
    assert!(!is_mapped_xmp_scalar("Recovery"));
    let preset = convert_xmp_to_preset(r#"<rdf:Description crs:HighlightRecovery="30"/>"#).unwrap();
    assert_eq!(preset.adjustments["highlights"], -30.0);
}

#[test]
fn crs_audit_refuses_doctype_and_preserves_foreign_writer_bytes() {
    assert!(
        convert_xmp_to_preset(
            r#"<!DOCTYPE root [<!ENTITY x SYSTEM "file:///etc/passwd">]><root>&x;</root>"#
        )
        .is_err()
    );
    let foreign =
        r#"<a:Exposure2012>+0.50</a:Exposure2012><!--foreign--><z:data><![CDATA[a&b]]></z:data>"#;
    let xmp = format!(
        r#"<r:RDF xmlns:r="http://www.w3.org/1999/02/22-rdf-syntax-ns#" xmlns:a="http://ns.adobe.com/camera-raw-settings/1.0/" xmlns:z="urn:foreign"><r:Description r:about="photo">{foreign}</r:Description></r:RDF>"#
    );
    let updated = crate::metadata::xmp_dom::update(&xmp, 3, None, &[]).unwrap();
    assert!(updated.contains(foreign));
    assert_eq!(
        convert_xmp_to_preset(&updated).unwrap().adjustments["exposure"],
        0.5
    );
}

#[test]
fn crs_audit_look_parameters_keep_their_own_namespace_and_scope() {
    let xmp = r#"<r:RDF xmlns:r="http://www.w3.org/1999/02/22-rdf-syntax-ns#"
      xmlns:a="http://ns.adobe.com/camera-raw-settings/1.0/" xmlns:crs="urn:foreign">
      <r:Description r:about="photo" a:Exposure2012="0.5">
        <crs:Look><r:Description crs:Amount="2"><crs:ToneCurvePV2012><r:Seq><r:li>0, 0</r:li><r:li>255, 0</r:li></r:Seq></crs:ToneCurvePV2012></r:Description></crs:Look>
        <a:Look><r:Description a:Amount="0.5"><a:Parameters><r:Description a:Exposure2012="4">
          <a:ToneCurvePV2012><r:Seq><r:li>0, 0</r:li><r:li>255, 128</r:li></r:Seq></a:ToneCurvePV2012>
        </r:Description></a:Parameters></r:Description></a:Look>
      </r:Description>
      <r:Description r:about="other"><a:Look><r:Description><a:ToneCurvePV2012><r:Seq><r:li>0, 0</r:li><r:li>255, 0</r:li></r:Seq></a:ToneCurvePV2012></r:Description></a:Look></r:Description>
    </r:RDF>"#;
    let preset = convert_xmp_to_preset(xmp).unwrap();
    assert_eq!(preset.adjustments["exposure"], 0.5);
    assert_eq!(luma_at(&preset, 85), 64);
    assert!(lightroom_settings_not_transferred(xmp, &preset).contains(&"profileLook"));
}

#[test]
fn crs_audit_legacy_root_look_curve_and_report_stay_scoped() {
    let look = r#"<a:Look><r:Description a:Amount="0.5"><a:Parameters><r:Description a:Exposure2012="4">
      <a:ToneCurvePV2012><r:Seq><r:li>0, 0</r:li><r:li>255, 128</r:li></r:Seq></a:ToneCurvePV2012>
    </r:Description></a:Parameters></r:Description></a:Look>"#;
    let root = format!(
        r#"<root xmlns:a="http://ns.adobe.com/camera-raw-settings/1.0/"
          xmlns:r="http://www.w3.org/1999/02/22-rdf-syntax-ns#" xmlns:f="urn:foreign"
          a:Exposure2012="0.5">{look}<nested>{look}</nested>{foreign}</root>"#,
        foreign = look.replace("a:", "f:")
    );
    let preset = convert_xmp_to_preset(&root).unwrap();
    assert_eq!(preset.adjustments["exposure"], 0.5);
    assert_eq!(luma_at(&preset, 85), 64);
    assert_eq!(
        crate::metadata::xmp_dom::photo_looks(&root).unwrap().len(),
        1
    );
    assert!(lightroom_settings_not_transferred(&root, &preset).contains(&"profileLook"));

    let rdf_subject = root.replace(
        "</root>",
        r#"<r:RDF><r:Description r:about="photo" a:Exposure2012="1"/></r:RDF></root>"#,
    );
    let preset = convert_xmp_to_preset(&rdf_subject).unwrap();
    assert_eq!(preset.adjustments["exposure"], 1);
    assert!(preset.adjustments.get("curves").is_none());
    assert!(
        crate::metadata::xmp_dom::photo_looks(&rdf_subject)
            .unwrap()
            .is_empty()
    );
    assert!(!lightroom_settings_not_transferred(&rdf_subject, &preset).contains(&"profileLook"));
}

#[test]
fn crs_audit_namespace_declarations_cannot_be_adjustment_attributes() {
    let xmp = r#"<rdf:Description xmlns:xmlns="http://ns.adobe.com/camera-raw-settings/1.0/"
        xmlns:Exposure2012="4" xmlns:a="http://ns.adobe.com/camera-raw-settings/1.0/"
        a:Contrast2012="10"/>"#;
    let preset = convert_xmp_to_preset(xmp).unwrap();
    assert!(preset.adjustments.get("exposure").is_none());
    assert_eq!(preset.adjustments["contrast"], 10);
}

#[test]
fn crs_audit_unknown_namespace_never_matches_unqualified_fields() {
    let fields = crate::metadata::xmp_dom::photo_properties(
        "<rdf:Description><Exposure2012>4</Exposure2012></rdf:Description>",
        "urn:unknown",
    )
    .unwrap();
    assert!(fields.is_empty());
}

#[test]
fn photo_sidecar_defaults_are_source_aware_and_keep_explicit_values() {
    let raw = convert_xmp_sidecar_to_preset_for_image(
        r#"<rdf:Description crs:HasSettings="True" crs:ProcessVersion="11.0" crs:Contrast2012="0" />"#,
        Path::new("photo.DNG"),
    )
    .unwrap();
    assert_eq!(raw.adjustments["sharpness"], json!(40.0 / 150.0 * 100.0));
    assert_eq!(raw.adjustments["colorNoiseReduction"], json!(25.0));
    assert_eq!(raw.adjustments["grainSize"], json!(25.0));
    assert_eq!(raw.adjustments["grainRoughness"], json!(50.0));
    assert_eq!(raw.adjustments["vignetteMidpoint"], json!(50.0));
    assert_eq!(raw.adjustments["vignetteFeather"], json!(50.0));
    assert_eq!(raw.adjustments["contrast"], json!(0));

    let rendered = convert_xmp_sidecar_to_preset_for_image(
        r#"<rdf:Description crs:HasSettings="True" crs:ProcessVersion="15.4" crs:Sharpness="0" />"#,
        Path::new("photo.jpg"),
    )
    .unwrap();
    assert_eq!(rendered.adjustments["sharpness"], json!(0.0));
    assert_eq!(rendered.adjustments["colorNoiseReduction"], json!(0.0));
    assert_eq!(rendered.adjustments["grainSize"], json!(25.0));

    let raw_zero = convert_xmp_sidecar_to_preset_for_image(
        r#"<rdf:Description crs:HasSettings="True" crs:ProcessVersion="15.4" crs:ColorNoiseReduction="0" />"#,
        Path::new("photo.ARW"),
    )
    .unwrap();
    assert_eq!(raw_zero.adjustments["colorNoiseReduction"], json!(0));

    let graded = convert_xmp_sidecar_to_preset_for_image(
        r#"<rdf:Description crs:HasSettings="True" crs:ProcessVersion="15.4" crs:ColorGradeMidtoneHue="180" />"#,
        Path::new("photo.ARW"),
    )
    .unwrap();
    assert_eq!(graded.adjustments["colorGrading"]["blending"], json!(50.0));

    let explicit_zero = convert_xmp_sidecar_to_preset_for_image(
        r#"<rdf:Description crs:HasSettings="True" crs:ProcessVersion="15.4" crs:ColorGradeMidtoneHue="180" crs:ColorGradeBlending="0" />"#,
        Path::new("photo.ARW"),
    )
    .unwrap();
    assert_eq!(
        explicit_zero.adjustments["colorGrading"]["blending"],
        json!(0)
    );

    let curve_only = convert_xmp_sidecar_to_preset_for_image(
        r#"<rdf:Description crs:ProcessVersion="15.4"><crs:ToneCurvePV2012><rdf:Seq><rdf:li>0, 0</rdf:li><rdf:li>255, 255</rdf:li></rdf:Seq></crs:ToneCurvePV2012></rdf:Description>"#,
        Path::new("photo.ARW"),
    )
    .unwrap();
    assert_eq!(
        curve_only.adjustments["sharpness"],
        json!(40.0 / 150.0 * 100.0)
    );
}

#[test]
fn defaults_do_not_turn_sparse_presets_or_metadata_into_photo_edits() {
    let xmp = r#"<rdf:Description crs:Version="15.0" crs:ProcessVersion="11.0" />"#;
    let preset = convert_xmp_to_preset(xmp).unwrap();
    assert!(preset.adjustments.get("sharpness").is_none());
    assert!(preset.adjustments.get("colorNoiseReduction").is_none());

    let metadata = convert_xmp_sidecar_to_preset_for_image(xmp, Path::new("photo.ARW")).unwrap();
    assert!(metadata.adjustments.as_object().unwrap().is_empty());

    let explicitly_empty = convert_xmp_sidecar_to_preset_for_image(
        r#"<rdf:Description crs:HasSettings="False" crs:Contrast2012="0" />"#,
        Path::new("photo.ARW"),
    )
    .unwrap();
    assert_eq!(explicitly_empty.adjustments["contrast"], json!(0));
    assert!(explicitly_empty.adjustments.get("sharpness").is_none());

    let unknown_process = convert_xmp_sidecar_to_preset_for_image(
        r#"<rdf:Description crs:HasSettings="True" crs:ProcessVersion="99.0" crs:Contrast2012="0" />"#,
        Path::new("photo.ARW"),
    )
    .unwrap();
    assert_eq!(unknown_process.adjustments["contrast"], json!(0));
    assert!(unknown_process.adjustments.get("sharpness").is_none());
    assert!(
        lightroom_settings_not_transferred(
            r#"<rdf:Description crs:HasSettings="True" crs:ProcessVersion="99.0" crs:Contrast2012="0" />"#,
            &unknown_process,
        )
        .contains(&"unsupportedProcessVersion")
    );

    let missing_process = convert_xmp_sidecar_to_preset_for_image(
        r#"<rdf:Description crs:HasSettings="True" crs:Contrast2012="0" />"#,
        Path::new("photo.ARW"),
    )
    .unwrap();
    assert!(missing_process.adjustments.get("sharpness").is_none());
    assert!(
        lightroom_settings_not_transferred(
            r#"<rdf:Description crs:HasSettings="True" crs:Contrast2012="0" />"#,
            &missing_process,
        )
        .contains(&"unsupportedProcessVersion")
    );
}

#[test]
fn crs_audit_preset_group_ignores_nested_profile_metadata() {
    let xmp = r#"<r:RDF xmlns:r="http://www.w3.org/1999/02/22-rdf-syntax-ns#" xmlns:a="http://ns.adobe.com/camera-raw-settings/1.0/">
      <r:Description a:Group="Photo &amp; presets"><a:Look><r:Description><a:Group>Nested profile</a:Group></r:Description></a:Look></r:Description>
    </r:RDF>"#;
    assert_eq!(
        crate::library::preset_xmp::group_name(xmp).as_deref(),
        Some("Photo & presets")
    );
    assert!(
        crate::library::preset_xmp::group_name(&xmp.replace("a:Group=\"Photo &amp; presets\"", ""))
            .is_none()
    );
}

#[test]
fn already_applied_policy_uses_the_image_subject_namespace() {
    let xml = r#"<r:RDF xmlns:r="http://www.w3.org/1999/02/22-rdf-syntax-ns#" xmlns:a="http://ns.adobe.com/camera-raw-settings/1.0/" xmlns:crs="urn:foreign">
      <r:Description r:about="photo" a:Exposure2012="1.25" crs:AlreadyApplied="True">
      <a:Look><r:Description a:AlreadyApplied="True"/></a:Look></r:Description>
      <r:Description r:about="other" a:AlreadyApplied="True"/></r:RDF>"#;
    assert!(!adobe_camera_raw_already_applied(xml).unwrap());
    assert_eq!(
        convert_xmp_sidecar_to_preset_for_image(xml, Path::new("photo.DNG"))
            .unwrap()
            .adjustments["exposure"],
        1.0
    );
    let baked = xml.replace(
        "a:Exposure2012=\"1.25\"",
        "a:Exposure2012=\"1.25\" a:AlreadyApplied=\"True\"",
    );
    assert!(adobe_camera_raw_already_applied(&baked).unwrap());
    assert_eq!(
        convert_xmp_sidecar_to_preset_for_image(&baked, Path::new("photo.DNG"))
            .unwrap()
            .adjustments,
        json!({})
    );
    assert_eq!(
        convert_xmp_to_preset(&baked).unwrap().adjustments["exposure"],
        1.25
    );
}

#[test]
fn already_applied_photo_settings_are_skipped_but_presets_stay_reusable() {
    let xml = r#"<rdf:Description crs:AlreadyApplied="True" crs:Exposure2012="1.25"
      crs:Contrast2012="20" crs:HasCrop="True" crs:CameraProfile="Adobe Color">
      <crs:ToneCurvePV2012><rdf:Seq><rdf:li>0, 0</rdf:li><rdf:li>255, 220</rdf:li></rdf:Seq></crs:ToneCurvePV2012>
    </rdf:Description>"#;
    for extension in ["NEF", "DNG", "jpg", "tiff"] {
        let path = format!("missing-photo.{extension}");
        let photo = convert_xmp_sidecar_to_preset_for_image(xml, Path::new(&path)).unwrap();
        assert_eq!(photo.adjustments, json!({}), "{extension}");
        assert!(lightroom_settings_not_transferred(xml, &photo).is_empty());
        for ordinary in [
            xml.replace("AlreadyApplied=\"True\"", "AlreadyApplied=\"False\""),
            xml.replace("crs:AlreadyApplied=\"True\"", ""),
        ] {
            let photo =
                convert_xmp_sidecar_to_preset_for_image(&ordinary, Path::new(&path)).unwrap();
            assert!(photo.adjustments["exposure"].is_number(), "{extension}");
            assert!(photo.adjustments["curves"].is_object(), "{extension}");
        }
    }
    let preset = convert_xmp_to_preset(xml).unwrap();
    assert_eq!(preset.adjustments["exposure"], 1.25);
    assert!(preset.adjustments["curves"].is_object());
}

#[test]
fn imported_crops_and_masks_follow_image_pixels_in_all_exif_orientations() {
    use crate::integrations::lightroom_masks::tests::sidecar_with_corrections;
    use crate::render::geometry::apply_orientation;
    use image::{DynamicImage, Rgba, RgbaImage};
    use rawler::decoders::Orientation;

    let marker = Rgba([255, 0, 0, 255]);
    let mut image = RgbaImage::new(8, 4);
    image.put_pixel(1, 0, marker);
    let corrections = r#"<rdf:li crs:What="Correction" crs:CorrectionAmount="1"
        crs:CorrectionActive="true" crs:LocalExposure2012="0.1">
        <crs:CorrectionMasks><rdf:Seq><rdf:li crs:What="Mask/CircularGradient"
        crs:MaskActive="true" crs:MaskBlendMode="0" crs:MaskInverted="false"
        crs:MaskValue="1" crs:Left="0.125" crs:Right="0.25"
        crs:Top="0" crs:Bottom="0.25" crs:Angle="0"
        crs:Feather="0" crs:Flipped="true"/></rdf:Seq></crs:CorrectionMasks></rdf:li>"#;

    for orientation in 1..=8 {
        let oriented = apply_orientation(
            DynamicImage::ImageRgba8(image.clone()),
            Orientation::from_u16(orientation).unwrap_or(Orientation::Normal),
        )
        .to_rgba8();
        let (x, y, _) = oriented
            .enumerate_pixels()
            .find(|(_, _, pixel)| **pixel == marker)
            .unwrap();
        let attributes = format!(
            r#"tiff:Orientation="{orientation}" crs:HasCrop="True"
            crs:CropLeft="0.125" crs:CropRight="0.25"
            crs:CropTop="0" crs:CropBottom="0.25""#
        );
        let xmp = sidecar_with_corrections(&attributes, corrections)
            .replace(r#"tiff:ImageWidth="6000""#, r#"tiff:ImageWidth="8""#)
            .replace(r#"tiff:ImageLength="4000""#, r#"tiff:ImageLength="4""#);
        let preset = convert_xmp_sidecar_to_preset(&xmp).unwrap();
        let crop = &preset.adjustments["crop"];
        for (key, expected) in [
            ("x", f64::from(x)),
            ("y", f64::from(y)),
            ("width", 1.0),
            ("height", 1.0),
        ] {
            assert!(
                (crop[key].as_f64().unwrap() - expected).abs() < 1e-6,
                "orientation {orientation}, crop {key}: {crop}"
            );
        }
        let mask = &preset.adjustments["masks"][0]["subMasks"][0]["parameters"];
        for (key, expected) in [
            ("centerX", f64::from(x) + 0.5),
            ("centerY", f64::from(y) + 0.5),
        ] {
            assert!(
                (mask[key].as_f64().unwrap() - expected).abs() < 1e-6,
                "orientation {orientation}, mask {key}: {mask}"
            );
        }
    }
}

#[test]
fn converts_attribute_based_xmp_adjustments() {
    let preset = convert_xmp_to_preset(
        r#"<rdf:Description crs:Exposure2012="+0.50" crs:Contrast2012="25" />"#,
    )
    .unwrap();

    assert_eq!(preset.adjustments["exposure"], json!(0.5));
    assert_eq!(preset.adjustments["contrast"], json!(25));
}

#[test]
fn preserves_shadows_2012_value_one_to_one() {
    let preset = convert_adobe_camera_raw_xmp_to_preset(
        r#"<rdf:Description crs:Shadows2012="+46" />"#,
        XmpImageKind::RenderedJpeg,
    )
    .unwrap();

    assert_eq!(preset.adjustments["shadows"], json!(46.0));
}

#[test]
fn applies_calibrated_pv2012_policy_to_rendered_jpeg_sources() {
    let preset = convert_adobe_camera_raw_xmp_to_preset(
        r#"<rdf:Description
            crs:ProcessVersion="15.4"
            crs:Exposure2012="+0.80"
            crs:Contrast2012="-5"
            crs:Highlights2012="-46"
            crs:Shadows2012="+46"
            crs:Whites2012="+12"
            crs:Blacks2012="+1"
            crs:Vibrance="+38"
            crs:Saturation="+14"
            crs:IncrementalTemperature="+7"
            crs:IncrementalTint="+13" />"#,
        XmpImageKind::RenderedJpeg,
    )
    .unwrap();

    assert_eq!(preset.adjustments["toneMapper"], json!("basic"));
    assert_eq!(preset.adjustments["exposure"], json!(0.0));
    assert_eq!(preset.adjustments["brightness"], json!(0.8));
    assert_eq!(preset.adjustments["contrast"], json!(-5.0));
    assert_eq!(preset.adjustments["shadows"], json!(46.0));
    assert_eq!(preset.adjustments["whites"], json!(12.0));
    assert!(
        (preset.adjustments["highlights"].as_f64().unwrap() + 25.619_930_850_889_27).abs() < 1e-12
    );
    assert!(
        (preset.adjustments["blacks"].as_f64().unwrap() + 20.719_192_729_216_786).abs() < 1e-12
    );
    assert!(
        (preset.adjustments["vibrance"].as_f64().unwrap() - 15.952_888_888_888_89).abs() < 1e-12
    );
    assert!(
        (preset.adjustments["saturation"].as_f64().unwrap() - 27.620_444_444_444_446).abs() < 1e-12
    );
    assert!((preset.adjustments["temperature"].as_f64().unwrap() - 5.6).abs() < 1e-12);
    assert!((preset.adjustments["tint"].as_f64().unwrap() - 7.8).abs() < 1e-12);
}

#[test]
fn image_aware_sidecar_import_selects_rendered_jpeg_calibration() {
    let preset = convert_xmp_sidecar_to_preset_for_image(
        r#"<rdf:Description crs:Exposure2012="+0.80" crs:Contrast2012="-5" />"#,
        Path::new("/photos/IMG_0598.JPG"),
    )
    .unwrap();

    assert_eq!(preset.adjustments["toneMapper"], json!("basic"));
    assert_eq!(preset.adjustments["exposure"], json!(0.0));
    assert_eq!(preset.adjustments["brightness"], json!(0.8));
}

#[test]
fn applies_calibrated_blacks_tail_only_to_rendered_jpegs() {
    let preset = convert_adobe_camera_raw_xmp_to_preset(
        r#"<rdf:Description
            crs:ProcessVersion="15.4"
            crs:Contrast2012="0"
            crs:Shadows2012="-8"
            crs:Blacks2012="-89" />"#,
        XmpImageKind::RenderedJpeg,
    )
    .unwrap();

    assert_eq!(preset.adjustments["toneMapper"], json!("basic"));
    assert_eq!(preset.adjustments["blacks"], json!(-100.0));
    assert_eq!(preset.adjustments["shadows"], json!(-83.0));
    assert!((preset.adjustments["contrast"].as_f64().unwrap() - 30.552).abs() < 1e-12);

    let boundary = map_rendered_pv2012_blacks_tail(-50.0);
    assert!((boundary.0 + 45.322_159_850_307_4).abs() < 1e-12);
    assert_eq!((boundary.1, boundary.2), (0.0, 0.0));

    let transition = map_rendered_pv2012_blacks_tail(-54.0);
    assert!((transition.0 + 55.691_515_637_530_074).abs() < 1e-12);
    assert!((transition.1 + 3.936).abs() < 1e-12);
    assert!((transition.2 + 0.245_76).abs() < 1e-12);

    let raw = convert_adobe_camera_raw_xmp_to_preset(
        r#"<rdf:Description
            crs:Contrast2012="0"
            crs:Shadows2012="-8"
            crs:Blacks2012="-89" />"#,
        XmpImageKind::Raw,
    )
    .unwrap();
    assert_eq!(raw.adjustments["blacks"], json!(-89));
    assert_eq!(raw.adjustments["shadows"], json!(-8));
    assert_eq!(raw.adjustments["contrast"], json!(0));
}

#[test]
fn applies_continuous_pv2012_blacks_clarity_contrast_interaction() {
    assert_eq!(
        map_rendered_pv2012_blacks_clarity_contrast_residual(-50.0, 11.0),
        13.2
    );
    assert_eq!(
        map_rendered_pv2012_blacks_clarity_contrast_residual(-25.0, 11.0),
        2.75
    );
    assert_eq!(
        map_rendered_pv2012_blacks_clarity_contrast_residual(-52.5, 11.0),
        6.6
    );
    for (blacks, clarity) in [(0.0, 11.0), (-55.0, 11.0), (-50.0, 0.0), (-50.0, -11.0)] {
        assert_eq!(
            map_rendered_pv2012_blacks_clarity_contrast_residual(blacks, clarity),
            0.0
        );
    }

    let preset = convert_adobe_camera_raw_xmp_to_preset(
        r#"<rdf:Description
            crs:ProcessVersion="6.7"
            crs:Contrast2012="0"
            crs:Blacks2012="-50"
            crs:Clarity2012="11" />"#,
        XmpImageKind::RenderedJpeg,
    )
    .unwrap();
    assert_eq!(preset.adjustments["contrast"], json!(13.2));

    let raw = convert_adobe_camera_raw_xmp_to_preset(
        r#"<rdf:Description
            crs:ProcessVersion="6.7"
            crs:Contrast2012="0"
            crs:Blacks2012="-50"
            crs:Clarity2012="11" />"#,
        XmpImageKind::Raw,
    )
    .unwrap();
    assert_eq!(raw.adjustments["contrast"], json!(0));
}

#[test]
fn maps_rendered_jpeg_color_response_axes_and_interaction() {
    let vibrance_cases = [
        (-100.0, 5.0),
        (-75.0, 16.0),
        (-50.0, 10.0),
        (-25.0, -4.0),
        (-12.5, -2.0),
        (0.0, 0.0),
        (25.0, 20.0),
        (50.0, 42.0),
        (75.0, 70.0),
        (100.0, 100.0),
    ];
    for (adobe_value, expected) in vibrance_cases {
        assert!((map_rendered_pv2012_vibrance(adobe_value) - expected).abs() < 1e-12);
    }

    assert!((map_rendered_pv2012_saturation(25.0) - 21.666_666_666_666_668).abs() < 1e-12);
    assert!((map_rendered_pv2012_saturation(50.0) - 43.333_333_333_333_336).abs() < 1e-12);
    assert!((map_rendered_pv2012_saturation(75.0) - 65.0).abs() < 1e-12);
    assert!((map_rendered_pv2012_saturation(100.0) - 86.666_666_666_666_67).abs() < 1e-12);
    assert_eq!(map_rendered_pv2012_saturation(-50.0), -50.0);

    let (saturation, vibrance) = map_rendered_pv2012_color_response(Some(25.0), Some(75.0));
    assert!((saturation.unwrap() - 52.233_333_333_333_334).abs() < 1e-12);
    assert!((vibrance.unwrap() - 39.433_333_333_333_34).abs() < 1e-12);

    let (saturation, vibrance) = map_rendered_pv2012_color_response(Some(0.0), Some(15.0));
    assert_eq!(saturation, Some(4.0));
    assert_eq!(vibrance, Some(12.0));

    let (saturation, vibrance) = map_rendered_pv2012_color_response(None, Some(3.0));
    assert_eq!(saturation, Some(2.0));
    assert!((vibrance.unwrap() - 2.4).abs() < 1e-12);

    let (saturation, vibrance) = map_rendered_pv2012_color_response(Some(0.0), Some(17.5));
    assert_eq!(saturation, Some(2.0));
    assert_eq!(vibrance, Some(14.0));

    let (saturation, vibrance) = map_rendered_pv2012_color_response(Some(0.0), Some(18.0));
    assert_eq!(saturation, Some(0.0));
    assert!((vibrance.unwrap() - 14.4).abs() < 1e-12);

    let (saturation, vibrance) = map_rendered_pv2012_color_response(None, Some(-50.0));
    assert_eq!(saturation.unwrap(), -51.0);
    assert_eq!(vibrance.unwrap(), 10.0);
    let preset = convert_adobe_camera_raw_xmp_to_preset(
        r#"<rdf:Description crs:Exposure2012="0" crs:Vibrance="-50" />"#,
        XmpImageKind::RenderedJpeg,
    )
    .unwrap();
    assert_eq!(preset.adjustments["saturation"], json!(-51.0));
    assert_eq!(preset.adjustments["vibrance"], json!(10.0));

    let (saturation, vibrance) = map_rendered_pv2012_color_response(Some(-50.0), Some(-50.0));
    assert!((saturation.unwrap() + 74.142_805_331_399_05).abs() < 1e-12);
    assert!((vibrance.unwrap() + 13.5).abs() < 1e-12);

    let (saturation, vibrance) = map_rendered_pv2012_color_response(Some(50.0), Some(-50.0));
    assert!((saturation.unwrap() + 7.666_666_666_666_664).abs() < 1e-12);
    assert!((vibrance.unwrap() + 46.0).abs() < 1e-12);
}

#[test]
fn keeps_raw_pv2012_mapping_unchanged() {
    let preset = convert_adobe_camera_raw_xmp_to_preset(
        r#"<rdf:Description
            crs:Exposure2012="+0.80"
            crs:Highlights2012="-46"
            crs:Blacks2012="+1"
            crs:Vibrance="+38"
            crs:Saturation="+14"
            crs:IncrementalTemperature="+7"
            crs:IncrementalTint="+13" />"#,
        XmpImageKind::Raw,
    )
    .unwrap();

    // Lightroom EV in RapidRoom exposure units (1.25 EV per unit).
    assert_eq!(preset.adjustments["exposure"], json!(0.64));
    assert_eq!(preset.adjustments["highlights"], json!(-46));
    assert_eq!(preset.adjustments["blacks"], json!(1));
    assert_eq!(preset.adjustments["vibrance"], json!(38));
    assert_eq!(preset.adjustments["saturation"], json!(14));
    assert!(preset.adjustments.get("brightness").is_none());
    assert!(preset.adjustments.get("toneMapper").is_none());
    assert!(preset.adjustments.get("temperature").is_none());
    assert!(preset.adjustments.get("tint").is_none());
}

#[test]
fn keeps_non_jpeg_rendered_pv2012_mapping_unchanged() {
    let preset = convert_adobe_camera_raw_xmp_to_preset(
        r#"<rdf:Description
            crs:Exposure2012="+0.80"
            crs:Highlights2012="-46"
            crs:Blacks2012="+1"
            crs:Vibrance="+38"
            crs:Saturation="+14"
            crs:IncrementalTemperature="+7"
            crs:IncrementalTint="+13" />"#,
        XmpImageKind::Rendered,
    )
    .unwrap();

    assert_eq!(preset.adjustments["exposure"], json!(0.8));
    assert_eq!(preset.adjustments["highlights"], json!(-46));
    assert_eq!(preset.adjustments["blacks"], json!(1));
    assert_eq!(preset.adjustments["vibrance"], json!(38));
    assert_eq!(preset.adjustments["saturation"], json!(14));
    assert!(preset.adjustments.get("brightness").is_none());
    assert!(preset.adjustments.get("toneMapper").is_none());
    assert!(preset.adjustments.get("temperature").is_none());
    assert!(preset.adjustments.get("tint").is_none());
}

#[test]
fn imports_grayscale_mixer_and_applies_rendered_jpeg_policy() {
    let preset = convert_adobe_camera_raw_xmp_to_preset(
        r#"<rdf:Description
            crs:ConvertToGrayscale="True"
            crs:Saturation="25"
            crs:Exposure2012="+0.80"
            crs:Highlights2012="-46"
            crs:Blacks2012="+1"
            crs:HueAdjustmentRed="+40"
            crs:SaturationAdjustmentRed="+20"
            crs:LuminanceAdjustmentRed="+30"
            crs:GrayMixerRed="-10"
            crs:GrayMixerOrange="-19"
            crs:GrayMixerYellow="-23"
            crs:GrayMixerGreen="-27"
            crs:GrayMixerAqua="-17"
            crs:GrayMixerBlue="+12"
            crs:GrayMixerPurple="+17"
            crs:GrayMixerMagenta="+4" />"#,
        XmpImageKind::RenderedJpeg,
    )
    .unwrap();

    assert_eq!(preset.adjustments["monochromeEnabled"], json!(true));
    assert_eq!(
        preset.adjustments["saturation"],
        json!(21.666_666_666_666_668)
    );
    assert_eq!(preset.adjustments["toneMapper"], json!("basic"));
    assert_eq!(preset.adjustments["exposure"], json!(0.0));
    assert_eq!(preset.adjustments["brightness"], json!(0.8));
    assert!(
        (preset.adjustments["highlights"].as_f64().unwrap() + 25.619_930_850_889_27).abs() < 1e-12
    );
    assert!(
        (preset.adjustments["blacks"].as_f64().unwrap() + 20.719_192_729_216_786).abs() < 1e-12
    );

    let expected_mix = [
        ("reds", -10.0),
        ("oranges", -19.0),
        ("yellows", -23.0),
        ("greens", -27.0),
        ("aquas", -17.0),
        ("blues", 12.0),
        ("purples", 17.0),
        ("magentas", 4.0),
    ];
    for (color, luminance) in expected_mix {
        assert_eq!(preset.adjustments["monochromeMix"][color], json!(luminance));
    }
    assert_eq!(preset.adjustments["hsl"]["reds"]["hue"], json!(30.0));
}

#[test]
fn numeric_true_grayscale_flag_enables_monochrome() {
    let preset = convert_adobe_camera_raw_xmp_to_preset(
        r#"<rdf:Description crs:ConvertToGrayscale="1" crs:GrayMixerRed="-10" />"#,
        XmpImageKind::RenderedJpeg,
    )
    .unwrap();
    assert_eq!(preset.adjustments["monochromeEnabled"], json!(true));
    assert_eq!(preset.adjustments["monochromeMix"]["reds"], json!(-10.0));
}

#[test]
fn scales_hsl_hue_and_preserves_tone_curve_values() {
    let preset = convert_adobe_camera_raw_xmp_to_preset(
        r#"<rdf:Description crs:HueAdjustmentRed="+40">
          <crs:ToneCurvePV2012>
            <rdf:Seq>
              <rdf:li>0, 0</rdf:li>
              <rdf:li>16, 32</rdf:li>
              <rdf:li>255, 255</rdf:li>
            </rdf:Seq>
          </crs:ToneCurvePV2012>
        </rdf:Description>"#,
        XmpImageKind::RenderedJpeg,
    )
    .unwrap();

    assert_eq!(preset.adjustments["hsl"]["reds"]["hue"], json!(30.0));
    assert_eq!(
        preset.adjustments["curves"]["luma"],
        json!([
            { "x": 0, "y": 0 },
            { "x": 16, "y": 32 },
            { "x": 255, "y": 255 }
        ])
    );
}

#[test]
fn converts_element_based_xmp_adjustments() {
    let preset = convert_xmp_to_preset(
        r#"
        <rdf:Description>
          <crs:Exposure2012>+0.50</crs:Exposure2012>
          <crs:Contrast2012>25</crs:Contrast2012>
        </rdf:Description>
        "#,
    )
    .unwrap();

    assert_eq!(preset.adjustments["exposure"], json!(0.5));
    assert_eq!(preset.adjustments["contrast"], json!(25));
}

#[test]
fn converts_legacy_process_adjustments_and_tone_curve() {
    let preset = convert_xmp_sidecar_to_preset(
        r#"<rdf:Description
            crs:ProcessVersion="5.7"
            crs:Exposure="0.00"
            crs:HighlightRecovery="20"
            crs:FillLight="0"
            crs:Shadows="5"
            crs:Brightness="+50"
            crs:Contrast="+25"
            crs:Clarity="0">
          <crs:ToneCurve>
            <rdf:Seq>
              <rdf:li>0, 0</rdf:li>
              <rdf:li>32, 16</rdf:li>
              <rdf:li>64, 50</rdf:li>
              <rdf:li>128, 128</rdf:li>
              <rdf:li>192, 202</rdf:li>
              <rdf:li>255, 255</rdf:li>
            </rdf:Seq>
          </crs:ToneCurve>
        </rdf:Description>"#,
    )
    .unwrap();

    assert_eq!(preset.adjustments["exposure"], json!(0.0));
    assert_eq!(preset.adjustments["highlights"], json!(-20.0));
    assert_eq!(preset.adjustments["shadows"], json!(0.0));
    assert_eq!(preset.adjustments["blacks"], json!(0.0));
    assert_eq!(preset.adjustments["brightness"], json!(0.0));
    assert_eq!(preset.adjustments["contrast"], json!(0.0));
    assert_eq!(preset.adjustments["clarity"], json!(0.0));
    assert_eq!(
        preset.adjustments["curves"]["luma"],
        json!([
            { "x": 0, "y": 0 },
            { "x": 32, "y": 16 },
            { "x": 64, "y": 50 },
            { "x": 128, "y": 128 },
            { "x": 192, "y": 202 },
            { "x": 255, "y": 255 }
        ])
    );
}

#[test]
fn scales_legacy_brightness_conservatively_for_rendered_jpegs() {
    let zero = convert_adobe_camera_raw_xmp_to_preset(
        r#"<rdf:Description
            crs:ProcessVersion="5.7"
            crs:Exposure="0.00"
            crs:Brightness="0" />"#,
        XmpImageKind::RenderedJpeg,
    )
    .unwrap();
    let raised = convert_adobe_camera_raw_xmp_to_preset(
        r#"<rdf:Description
            crs:ProcessVersion="5.7"
            crs:Exposure="+0.50"
            crs:Brightness="+57" />"#,
        XmpImageKind::RenderedJpeg,
    )
    .unwrap();

    assert_eq!(zero.adjustments["exposure"], json!(0.0));
    assert_eq!(zero.adjustments["brightness"], json!(-0.55));
    assert_eq!(raised.adjustments["exposure"], json!(0.25));
    assert!((raised.adjustments["brightness"].as_f64().unwrap() - 0.07).abs() < 1e-12);
    assert_eq!(zero.adjustments["toneMapper"], json!("basic"));
}

#[test]
fn applies_calibrated_pv5_axes_and_color_interactions_to_rendered_jpegs() {
    let snow = convert_adobe_camera_raw_xmp_to_preset(
        r#"<rdf:Description
            crs:ProcessVersion="5.0"
            crs:Exposure="0"
            crs:Brightness="0"
            crs:Contrast="0"
            crs:Shadows="0"
            crs:Clarity="31"
            crs:Saturation="2"
            crs:Vibrance="33" />"#,
        XmpImageKind::RenderedJpeg,
    )
    .unwrap();
    assert_eq!(snow.adjustments["exposure"], json!(0.0));
    assert_eq!(snow.adjustments["brightness"], json!(-0.15));
    assert_eq!(snow.adjustments["contrast"], json!(-10.0));
    assert_eq!(snow.adjustments["blacks"], json!(48.0));
    assert_eq!(snow.adjustments["clarity"], json!(42.0));
    assert_eq!(snow.adjustments["saturation"], json!(13.0));
    assert_eq!(snow.adjustments["vibrance"], json!(9.0));

    let positive_tone = convert_adobe_camera_raw_xmp_to_preset(
        r#"<rdf:Description
            crs:ProcessVersion="5.7"
            crs:Exposure="+0.50"
            crs:Brightness="+57"
            crs:Contrast="+68"
            crs:Shadows="2"
            crs:Clarity="+52"
            crs:Saturation="+18"
            crs:Vibrance="0" />"#,
        XmpImageKind::RenderedJpeg,
    )
    .unwrap();
    assert_eq!(positive_tone.adjustments["exposure"], json!(0.25));
    assert!((positive_tone.adjustments["brightness"].as_f64().unwrap() - 0.07).abs() < 1e-12);
    assert_eq!(positive_tone.adjustments["contrast"], json!(14.0));
    assert_eq!(positive_tone.adjustments["blacks"], json!(20.0));
    assert_eq!(positive_tone.adjustments["clarity"], json!(42.0));
    assert_eq!(positive_tone.adjustments["saturation"], json!(18.0));
    assert_eq!(positive_tone.adjustments["vibrance"], json!(0.0));

    let strong_color = map_rendered_pv5_color_response(Some(68.0), Some(58.0));
    assert_eq!(strong_color.0, Some(80.0));
    assert!((strong_color.1.unwrap() - 30.0).abs() < 1e-12);
}

#[test]
fn limits_calibrated_pv5_policy_to_pv5_rendered_jpegs() {
    let xmp = r#"<rdf:Description
        crs:ProcessVersion="5.7"
        crs:Exposure="+0.50"
        crs:Brightness="0"
        crs:Contrast="0"
        crs:Shadows="0"
        crs:Clarity="31"
        crs:Saturation="2"
        crs:Vibrance="33" />"#;
    let raw = convert_adobe_camera_raw_xmp_to_preset(xmp, XmpImageKind::Raw).unwrap();
    assert_eq!(raw.adjustments["exposure"], json!(0.4));
    assert_eq!(raw.adjustments["brightness"], json!(-5.0));
    assert_eq!(raw.adjustments["contrast"], json!(-25.0));
    assert_eq!(raw.adjustments["blacks"], json!(5.0));
    assert_eq!(raw.adjustments["clarity"], json!(31.0));
    assert_eq!(raw.adjustments["saturation"], json!(2));
    assert_eq!(raw.adjustments["vibrance"], json!(33));
    assert!(raw.adjustments.get("toneMapper").is_none());

    let pv67 = convert_adobe_camera_raw_xmp_to_preset(
        &xmp.replace("5.7", "6.7"),
        XmpImageKind::RenderedJpeg,
    )
    .unwrap();
    assert_eq!(pv67.adjustments["exposure"], json!(0.5));
    assert_eq!(pv67.adjustments["brightness"], json!(-0.5));
    assert_eq!(pv67.adjustments["contrast"], json!(-25.0));
    assert_eq!(pv67.adjustments["blacks"], json!(5.0));
    assert_eq!(pv67.adjustments["clarity"], json!(31.0));
    assert_eq!(pv67.adjustments["saturation"], json!(2));
    assert_eq!(pv67.adjustments["vibrance"], json!(33));
    assert!(pv67.adjustments.get("toneMapper").is_none());
}

#[test]
fn scales_only_negative_dehaze_for_raw_sidecars() {
    let xmp = r#"<rdf:Description
        crs:Dehaze="-40" crs:Clarity2012="-20" crs:Texture="-20" />"#;
    let raw = convert_adobe_camera_raw_xmp_to_preset(xmp, XmpImageKind::Raw).unwrap();
    assert_eq!(raw.adjustments["dehaze"], json!(-10.0));
    assert_eq!(raw.adjustments["clarity"], json!(-20));
    assert_eq!(raw.adjustments["structure"], json!(-20));

    let positive = convert_adobe_camera_raw_xmp_to_preset(
        &xmp.replace("Dehaze=\"-40\"", "Dehaze=\"+40\""),
        XmpImageKind::Raw,
    )
    .unwrap();
    assert_eq!(positive.adjustments["dehaze"], json!(40));

    let preset = convert_xmp_to_preset(xmp).unwrap();
    assert_eq!(preset.adjustments["dehaze"], json!(-40));
    let rendered = convert_adobe_camera_raw_xmp_to_preset(xmp, XmpImageKind::RenderedJpeg).unwrap();
    assert_eq!(rendered.adjustments["dehaze"], json!(-40));
}

#[test]
fn scales_negative_dehaze_through_raw_sidecar_entry_point() {
    let preset = convert_xmp_sidecar_to_preset_for_image(
        r#"<rdf:Description crs:Dehaze="-40" />"#,
        Path::new("photo.ARW"),
    )
    .unwrap();

    assert_eq!(preset.adjustments["dehaze"], json!(-10.0));
}

#[test]
fn prefers_pv2012_values_and_curves_over_legacy_fallbacks() {
    let preset = convert_xmp_to_preset(
        r#"<rdf:Description
            crs:Exposure2012="+0.50"
            crs:Exposure="+2.00">
          <crs:ToneCurvePV2012>
            <rdf:Seq>
              <rdf:li>0, 0</rdf:li>
              <rdf:li>255, 255</rdf:li>
            </rdf:Seq>
          </crs:ToneCurvePV2012>
          <crs:ToneCurve>
            <rdf:Seq>
              <rdf:li>0, 10</rdf:li>
              <rdf:li>255, 245</rdf:li>
            </rdf:Seq>
          </crs:ToneCurve>
        </rdf:Description>"#,
    )
    .unwrap();

    assert_eq!(preset.adjustments["exposure"], json!(0.5));
    assert_eq!(
        preset.adjustments["curves"]["luma"],
        json!([{ "x": 0, "y": 0 }, { "x": 255, "y": 255 }])
    );
}

#[test]
fn ignores_adjustment_attributes_in_nested_lightroom_look() {
    let preset = convert_xmp_sidecar_to_preset(
        r#"<rdf:Description crs:Exposure2012="+0.50" crs:ProcessVersion="11.0">
          <crs:Look>
            <rdf:Description crs:Exposure2012="+2.00" crs:ProcessVersion="15.4" />
          </crs:Look>
        </rdf:Description>"#,
    )
    .unwrap();

    assert_eq!(preset.adjustments["exposure"], json!(0.5));
}

#[test]
fn converts_sidecar_crop_to_rapidraw_pixels() {
    let preset = convert_xmp_sidecar_to_preset(
        r#"<rdf:Description
            tiff:ImageWidth="6000"
            tiff:ImageLength="4000"
            tiff:Orientation="1"
            crs:CropTop="0.078"
            crs:CropLeft="0"
            crs:CropBottom="0.922"
            crs:CropRight="1"
            crs:CropAngle="0"
            crs:HasCrop="True"
            crs:AlreadyApplied="False" />"#,
    )
    .unwrap();

    assert_eq!(
        preset.adjustments["crop"],
        json!({ "x": 0.0, "y": 312.0, "width": 6000.0, "height": 3376.0 })
    );
    assert_eq!(preset.adjustments["aspectRatio"], json!(6000.0 / 3376.0));
}

#[test]
fn converts_crop_with_image_dimension_fallback() {
    let preset = convert_xmp_to_preset_with_crop(
        r#"<rdf:Description
            crs:CropTop="0.078"
            crs:CropLeft="0"
            crs:CropBottom="0.922"
            crs:CropRight="1"
            crs:CropAngle="0"
            crs:HasCrop="True"
            crs:AlreadyApplied="False" />"#,
        true,
        None,
        Some(XmpImageKind::Raw),
        Some((6000.0, 4000.0)),
        None,
        None,
    )
    .unwrap();

    assert_eq!(
        preset.adjustments["crop"],
        json!({ "x": 0.0, "y": 312.0, "width": 6000.0, "height": 3376.0 })
    );
    assert_eq!(preset.adjustments["aspectRatio"], json!(6000.0 / 3376.0));
}

#[test]
fn transforms_sidecar_crop_for_exif_orientation() {
    let preset = convert_xmp_sidecar_to_preset(
        r#"<rdf:Description
            tiff:ImageWidth="6000"
            tiff:ImageLength="4000"
            tiff:Orientation="8"
            crs:CropTop="0.078"
            crs:CropLeft="0"
            crs:CropBottom="0.922"
            crs:CropRight="1"
            crs:HasCrop="True" />"#,
    )
    .unwrap();

    assert_eq!(
        preset.adjustments["crop"],
        json!({ "x": 312.0, "y": 0.0, "width": 3376.0, "height": 6000.0 })
    );
}

#[test]
fn imports_element_based_crop_and_rotation() {
    let preset = convert_xmp_sidecar_to_preset(
        r#"<rdf:Description>
            <tiff:ImageWidth>6000</tiff:ImageWidth>
            <tiff:ImageLength>4000</tiff:ImageLength>
            <crs:CropTop>0.1</crs:CropTop>
            <crs:CropLeft>0.2</crs:CropLeft>
            <crs:CropBottom>0.9</crs:CropBottom>
            <crs:CropRight>0.8</crs:CropRight>
            <crs:CropAngle>2.05755</crs:CropAngle>
            <crs:HasCrop>True</crs:HasCrop>
        </rdf:Description>"#,
    )
    .unwrap();

    assert_eq!(
        preset.adjustments["crop"],
        json!({ "x": 1144.0, "y": 466.0, "width": 3713.0, "height": 3069.0 })
    );
    assert_eq!(preset.adjustments["rotation"], json!(-2.05755));
}

#[test]
fn converts_rotated_lightroom_crop_to_post_rotation_coordinates() {
    let preset = convert_xmp_sidecar_to_preset(
        r#"<rdf:Description
            tiff:ImageWidth="6000"
            tiff:ImageLength="4000"
            tiff:Orientation="1"
            crs:CropTop="0.020203"
            crs:CropLeft="0.028736"
            crs:CropBottom="0.916557"
            crs:CropRight="0.971264"
            crs:CropAngle="3.01"
            crs:HasCrop="True"
            crs:AlreadyApplied="False" />"#,
    )
    .unwrap();

    assert_eq!(
        preset.adjustments["crop"],
        json!({ "x": 76.0, "y": 232.0, "width": 5836.0, "height": 3284.0 })
    );
    assert_eq!(preset.adjustments["aspectRatio"], json!(5836.0 / 3284.0));
    assert_eq!(preset.adjustments["rotation"], json!(-3.01));
}

#[test]
fn imports_issue_185_orientation_8_opposing_corners() {
    let preset = convert_xmp_sidecar_to_preset(
        r#"<rdf:Description
            tiff:ImageWidth="6000" tiff:ImageLength="4000"
            tiff:Orientation="8" crs:CropAngle="3"
            crs:CropLeft="0.1" crs:CropTop="0.2"
            crs:CropRight="0.9" crs:CropBottom="0.8"
            crs:HasCrop="True" crs:AlreadyApplied="False" />"#,
    )
    .unwrap();
    assert_eq!(
        preset.adjustments["crop"],
        json!({ "x": 927.0, "y": 540.0, "width": 2145.0, "height": 4919.0 })
    );
    assert_eq!(preset.adjustments["rotation"], json!(-3.0));
}

#[test]
fn preserves_rotated_crop_corner_pairing_for_all_exif_orientations() {
    // Independent pixel-coordinate expectations for an off-centre crop.
    let cases = [
        (
            3.0,
            [
                [688, 869, 4263, 2530],
                [1206, 634, 3975, 2962],
                [1049, 600, 4263, 2530],
                [819, 404, 3975, 2962],
                [634, 819, 2962, 3975],
                [600, 688, 2530, 4263],
                [404, 1206, 2962, 3975],
                [869, 1049, 2530, 4263],
            ],
        ),
        (
            -3.0,
            [
                [819, 634, 3975, 2962],
                [1049, 869, 4263, 2530],
                [1206, 404, 3975, 2962],
                [688, 600, 4263, 2530],
                [869, 688, 2530, 4263],
                [404, 819, 2962, 3975],
                [600, 1049, 2530, 4263],
                [634, 1206, 2962, 3975],
            ],
        ),
        (
            0.0,
            [
                [750, 750, 4125, 2750],
                [1125, 750, 4125, 2750],
                [1125, 500, 4125, 2750],
                [750, 500, 4125, 2750],
                [750, 750, 2750, 4125],
                [500, 750, 2750, 4125],
                [500, 1125, 2750, 4125],
                [750, 1125, 2750, 4125],
            ],
        ),
    ];
    for (angle, crops) in cases {
        for (index, [x, y, width, height]) in crops.into_iter().enumerate() {
            let orientation = index + 1;
            let xmp = format!(
                r#"<rdf:Description
                tiff:ImageWidth="6000" tiff:ImageLength="4000"
                tiff:Orientation="{orientation}" crs:CropAngle="{angle}"
                crs:CropLeft="0.125" crs:CropTop="0.1875"
                crs:CropRight="0.8125" crs:CropBottom="0.875"
                crs:HasCrop="True" crs:AlreadyApplied="False" />"#
            );
            let preset = convert_xmp_sidecar_to_preset(&xmp).unwrap();
            assert_eq!(
                preset.adjustments["crop"],
                json!({"x": x as f64, "y": y as f64,
                       "width": width as f64, "height": height as f64}),
                "orientation={orientation}, angle={angle}"
            );
            assert_eq!(
                preset.adjustments["aspectRatio"],
                json!(width as f64 / height as f64)
            );
            if angle == 0.0 {
                assert!(
                    !preset
                        .adjustments
                        .as_object()
                        .unwrap()
                        .contains_key("rotation")
                );
            } else {
                assert_eq!(preset.adjustments["rotation"], json!(-angle));
            }
        }
    }
}

#[test]
fn clamps_rotated_crops_to_the_oriented_image() {
    for orientation in 1..=8 {
        for angle in [-15, 15] {
            let xmp = format!(
                r#"<rdf:Description
                tiff:ImageWidth="6000" tiff:ImageLength="4000"
                tiff:Orientation="{orientation}" crs:CropAngle="{angle}"
                crs:CropLeft="0" crs:CropTop="0"
                crs:CropRight="1" crs:CropBottom="1"
                crs:HasCrop="True" />"#
            );
            let preset = convert_xmp_sidecar_to_preset(&xmp).unwrap();
            let crop = &preset.adjustments["crop"];
            let (w, h) = if orientation >= 5 {
                (4000.0, 6000.0)
            } else {
                (6000.0, 4000.0)
            };
            assert!(crop["x"].as_f64().unwrap() >= 0.0);
            assert!(crop["y"].as_f64().unwrap() >= 0.0);
            assert!(crop["width"].as_f64().unwrap() >= 1.0);
            assert!(crop["height"].as_f64().unwrap() >= 1.0);
            assert!(crop["x"].as_f64().unwrap() + crop["width"].as_f64().unwrap() <= w);
            assert!(crop["y"].as_f64().unwrap() + crop["height"].as_f64().unwrap() <= h);
        }
    }
}

#[test]
fn keeps_crop_out_of_reusable_xmp_presets() {
    let preset = convert_xmp_to_preset(
        r#"<rdf:Description
            tiff:ImageWidth="6000"
            tiff:ImageLength="4000"
            crs:CropTop="0.1"
            crs:CropLeft="0.2"
            crs:CropBottom="0.9"
            crs:CropRight="0.8"
            crs:HasCrop="True" />"#,
    )
    .unwrap();

    assert!(preset.adjustments.as_object().unwrap().is_empty());
    assert_eq!(preset.include_crop_transform, Some(false));
}

#[test]
fn converts_custom_white_balance_relative_to_raw_as_shot_values() {
    let xmp = r#"<rdf:Description
            crs:WhiteBalance="Custom"
            crs:Temperature="5068"
            crs:AsShotTemperature="4440"
            crs:Tint="-11"
            crs:AsShotTint="-5" />"#;
    let preset = convert_xmp_sidecar_to_preset(xmp).unwrap();

    assert!((preset.adjustments["temperature"].as_f64().unwrap() - 18.6).abs() < 0.1);
    assert!((preset.adjustments["tint"].as_f64().unwrap() + 4.0).abs() < 0.01);
    assert_eq!(preset.adjustments["whiteBalance"], Value::Null);
}

#[test]
fn resets_sidecar_as_shot_white_balance_and_keeps_presets_unchanged() {
    let xmp = r#"<rdf:Description
            crs:WhiteBalance="As Shot"
            crs:Temperature="6800"
            crs:Tint="+38" />"#;
    let sidecar = convert_xmp_sidecar_to_preset(xmp).unwrap();

    assert_eq!(sidecar.adjustments["temperature"], json!(0.0));
    assert_eq!(sidecar.adjustments["tint"], json!(0.0));
    assert_eq!(sidecar.adjustments["whiteBalance"], Value::Null);

    let preset = convert_xmp_to_preset(xmp).unwrap();
    assert!(preset.adjustments.get("temperature").is_none());
    assert!(preset.adjustments.get("tint").is_none());
    assert!(preset.adjustments.get("whiteBalance").is_none());
}

#[test]
fn omits_and_reports_custom_temperature_without_tint() {
    let xmp = r#"<rdf:Description crs:WhiteBalance="Custom" crs:Temperature="5068" />"#;
    let preset = convert_xmp_sidecar_to_preset(xmp).unwrap();

    assert!(preset.adjustments.get("temperature").is_none());
    assert!(preset.adjustments.get("whiteBalance").is_none());
    assert!(not_transferred(xmp).contains(&"whiteBalance"));
}

#[test]
fn imports_absolute_sidecar_white_balance_without_as_shot_baseline() {
    let preset = convert_xmp_sidecar_to_preset(
        r#"<rdf:Description
            crs:WhiteBalance="Custom"
            crs:Temperature="6190"
            crs:Tint="+12" />"#,
    )
    .unwrap();

    assert_eq!(preset.adjustments["temperature"], json!(0.0));
    assert_eq!(preset.adjustments["tint"], json!(0.0));
    assert_eq!(
        preset.adjustments["whiteBalance"],
        json!({"temperature": 6190.0, "tint": 12.0})
    );
}

#[test]
fn named_preset_fixture_matches_absolute_sidecar_conversion() {
    let fixtures: Value = serde_json::from_str(include_str!(
        "../../../src/utils/rapidroom/lightroomWhiteBalancePresets.fixture.json"
    ))
    .unwrap();
    for (name, fixture) in fixtures["presets"].as_object().unwrap() {
        let source = &fixture["xmp"];
        let expected = &fixture["adjustments"];
        let xmp = format!(
            r#"<rdf:Description crs:WhiteBalance="{}" crs:Temperature="{}" crs:Tint="{:+}" />"#,
            source["whiteBalance"].as_str().unwrap(),
            source["temperature"].as_i64().unwrap(),
            source["tint"].as_i64().unwrap(),
        );
        let preset = convert_xmp_sidecar_to_preset(&xmp).unwrap();
        for key in ["temperature", "tint", "whiteBalance"] {
            assert_eq!(preset.adjustments[key], expected[key], "{name}: {key}");
        }
    }
}

#[test]
fn clamps_absolute_sidecar_white_balance_to_renderer_limits() {
    for (temperature, tint, expected_k, expected_tint) in [
        ("1000", "-200", MIN_TEMPERATURE, -MAX_TINT),
        ("100000", "200", MAX_TEMPERATURE, MAX_TINT),
    ] {
        let xmp = format!(
            r#"<rdf:Description crs:WhiteBalance="Custom"
                crs:Temperature="{temperature}" crs:Tint="{tint}" />"#
        );
        let preset = convert_xmp_sidecar_to_preset(&xmp).unwrap();
        assert_eq!(
            preset.adjustments["whiteBalance"],
            json!({"temperature": expected_k, "tint": expected_tint})
        );
        assert!(!not_transferred(&xmp).contains(&"whiteBalance"));
    }
}

#[test]
fn rejects_nonfinite_absolute_white_balance_and_reports_it() {
    let xmp = r#"<rdf:Description crs:WhiteBalance="Custom"
        crs:Temperature="NaN" crs:Tint="12" />"#;
    let preset = convert_xmp_sidecar_to_preset(xmp).unwrap();
    assert!(preset.adjustments.get("whiteBalance").is_none());
    assert!(not_transferred(xmp).contains(&"whiteBalance"));
}

#[test]
fn clears_absolute_target_and_reports_partial_relative_white_balance() {
    for (xmp, temperature_imported, tint_imported) in [
        (
            r#"<rdf:Description crs:WhiteBalance="Custom" crs:Temperature="5068"
                crs:AsShotTemperature="4440" crs:Tint="-11" />"#,
            true,
            false,
        ),
        (
            r#"<rdf:Description crs:WhiteBalance="Custom" crs:Temperature="5068"
                crs:Tint="-11" crs:AsShotTint="-5" />"#,
            false,
            true,
        ),
    ] {
        let preset = convert_xmp_sidecar_to_preset(xmp).unwrap();
        assert_eq!(
            preset.adjustments.get("temperature").is_some(),
            temperature_imported
        );
        assert_eq!(preset.adjustments.get("tint").is_some(), tint_imported);
        assert_eq!(preset.adjustments["whiteBalance"], Value::Null);
        assert!(not_transferred(xmp).contains(&"whiteBalance"));
    }
}

#[test]
fn omits_camera_raw_white_balance_for_rendered_jpeg_sources() {
    let preset = convert_adobe_camera_raw_xmp_to_preset(
        r#"<rdf:Description
            crs:WhiteBalance="Custom"
            crs:Temperature="5068"
            crs:AsShotTemperature="4440"
            crs:Tint="-11"
            crs:AsShotTint="-5"
            crs:Exposure2012="+0.25" />"#,
        XmpImageKind::RenderedJpeg,
    )
    .unwrap();

    assert!(preset.adjustments.get("temperature").is_none());
    assert!(preset.adjustments.get("tint").is_none());
    assert!(preset.adjustments.get("whiteBalance").is_none());
    assert_eq!(preset.adjustments["exposure"], json!(0.0));
    assert_eq!(preset.adjustments["brightness"], json!(0.25));
    assert_eq!(preset.adjustments["toneMapper"], json!("basic"));
}

#[test]
fn ignores_negative_incremental_temperature_and_incremental_tint() {
    let preset = convert_adobe_camera_raw_xmp_to_preset(
        r#"<rdf:Description
            crs:Exposure2012="0"
            crs:IncrementalTemperature="-9"
            crs:IncrementalTint="-15" />"#,
        XmpImageKind::RenderedJpeg,
    )
    .unwrap();

    assert!(preset.adjustments.get("temperature").is_none());
    assert!(preset.adjustments.get("tint").is_none());
}

#[test]
fn maps_positive_incremental_tint_without_mapping_negative_temperature() {
    let preset = convert_adobe_camera_raw_xmp_to_preset(
        r#"<rdf:Description
            crs:Exposure2012="0"
            crs:IncrementalTemperature="-3"
            crs:IncrementalTint="+17" />"#,
        XmpImageKind::RenderedJpeg,
    )
    .unwrap();

    assert!(preset.adjustments.get("temperature").is_none());
    assert!((preset.adjustments["tint"].as_f64().unwrap() - 10.2).abs() < 1e-12);
}

#[test]
fn maps_modest_positive_temperature_only_edits_with_the_holdout_scale() {
    let preset = convert_adobe_camera_raw_xmp_to_preset(
        r#"<rdf:Description
            crs:Exposure2012="0"
            crs:IncrementalTemperature="+11"
            crs:IncrementalTint="0" />"#,
        XmpImageKind::RenderedJpeg,
    )
    .unwrap();

    assert!((preset.adjustments["temperature"].as_f64().unwrap() - 14.3).abs() < 1e-12);
    assert!(preset.adjustments.get("tint").is_none());
}

#[test]
fn adds_tint_assist_to_low_vibrance_temperature_only_edits() {
    let preset = convert_adobe_camera_raw_xmp_to_preset(
        r#"<rdf:Description
            crs:Exposure2012="0"
            crs:Saturation="0"
            crs:Vibrance="+15"
            crs:IncrementalTemperature="+11"
            crs:IncrementalTint="0" />"#,
        XmpImageKind::RenderedJpeg,
    )
    .unwrap();

    assert!((preset.adjustments["temperature"].as_f64().unwrap() - 14.3).abs() < 1e-12);
    assert_eq!(preset.adjustments["tint"], json!(4.5));
}

#[test]
fn omits_temperature_only_tint_assist_at_mid_vibrance() {
    let preset = convert_adobe_camera_raw_xmp_to_preset(
        r#"<rdf:Description
            crs:Exposure2012="0"
            crs:Saturation="0"
            crs:Vibrance="+18"
            crs:IncrementalTemperature="+10"
            crs:IncrementalTint="0" />"#,
        XmpImageKind::RenderedJpeg,
    )
    .unwrap();

    assert!(preset.adjustments.get("tint").is_none());
}

#[test]
fn tapers_large_positive_temperature_only_edits_to_identity() {
    let preset = convert_adobe_camera_raw_xmp_to_preset(
        r#"<rdf:Description
            crs:Exposure2012="0"
            crs:IncrementalTemperature="+21" />"#,
        XmpImageKind::RenderedJpeg,
    )
    .unwrap();

    assert_eq!(preset.adjustments["temperature"], json!(21.0));
}

#[test]
fn keeps_positive_temperature_half_scaled_when_incremental_tint_is_negative() {
    let preset = convert_adobe_camera_raw_xmp_to_preset(
        r#"<rdf:Description
            crs:Exposure2012="0"
            crs:IncrementalTemperature="+20"
            crs:IncrementalTint="-39" />"#,
        XmpImageKind::RenderedJpeg,
    )
    .unwrap();

    assert_eq!(preset.adjustments["temperature"], json!(10.0));
    assert!(preset.adjustments.get("tint").is_none());
}

#[test]
fn detects_already_applied_camera_raw_metadata() {
    assert!(
        adobe_camera_raw_already_applied(r#"<rdf:Description crs:AlreadyApplied="True" />"#)
            .unwrap()
    );
    assert!(
        !adobe_camera_raw_already_applied(r#"<rdf:Description crs:AlreadyApplied="False" />"#)
            .unwrap()
    );
}

/// Four-point synthetic look curve, not Adobe's Adobe Color profile curve.
const SYNTHETIC_LOOK_CURVE: &str = r#"<crs:Look>
            <rdf:Description crs:Name="synthetic look" crs:Amount="1">
              <crs:Parameters>
                <rdf:Description crs:ProcessVersion="11.0" crs:LookTable="0000">
                  <crs:ToneCurvePV2012>
                    <rdf:Seq>
                      <rdf:li>0, 0</rdf:li>
                      <rdf:li>64, 48</rdf:li>
                      <rdf:li>192, 208</rdf:li>
                      <rdf:li>255, 255</rdf:li>
                    </rdf:Seq>
                  </crs:ToneCurvePV2012>
                </rdf:Description>
              </crs:Parameters>
            </rdf:Description>
          </crs:Look>"#;

fn luma_at(preset: &Preset, x: u64) -> u64 {
    preset.adjustments["curves"]["luma"]
        .as_array()
        .unwrap()
        .iter()
        .find(|point| point["x"].as_u64() == Some(x))
        .and_then(|point| point["y"].as_u64())
        .unwrap()
}

#[test]
fn evaluates_curves_like_the_shader() {
    let curve = [(0.0, 0.0), (64.0, 48.0), (192.0, 208.0), (255.0, 255.0)];
    assert_eq!(evaluate_rapidraw_curve(&curve, 0.0), 0.0);
    assert_eq!(evaluate_rapidraw_curve(&curve, 64.0), 48.0);
    assert_eq!(evaluate_rapidraw_curve(&curve, 255.0), 255.0);
    let identity = [(0.0, 0.0), (255.0, 255.0)];
    assert!((evaluate_rapidraw_curve(&identity, 100.0) - 100.0).abs() < 1e-9);
    let mid = evaluate_rapidraw_curve(&curve, 128.0);
    assert!(mid > 120.0 && mid < 136.0, "{mid}");
}

#[test]
fn composes_nested_look_tone_curve_into_luma() {
    let look_only = convert_xmp_sidecar_to_preset(&format!(
        r#"<rdf:Description crs:Exposure2012="0">{SYNTHETIC_LOOK_CURVE}</rdf:Description>"#
    ))
    .unwrap();
    let luma = look_only.adjustments["curves"]["luma"].as_array().unwrap();
    assert_eq!(
        look_only.adjustments["nestedLookCurves"][0]["amount"],
        json!(1.0)
    );
    assert_eq!(
        look_only.adjustments["nestedLookCurves"][0]["points"],
        json!([
            { "x": 0.0, "y": 0.0 },
            { "x": 64.0, "y": 48.0 },
            { "x": 192.0, "y": 208.0 },
            { "x": 255.0, "y": 255.0 }
        ])
    );
    assert_eq!(luma.len(), MAX_RAPIDRAW_CURVE_POINTS);
    assert_eq!(luma_at(&look_only, 0), 0);
    assert_eq!(luma_at(&look_only, 255), 255);
    assert!(luma_at(&look_only, 51) < 51);
    assert!(luma_at(&look_only, 204) > 204);

    let look_with_explicit_zero = convert_xmp_sidecar_to_preset(&format!(
        r#"<rdf:Description crs:HasSettings="True" crs:ParametricShadows="0">
          <crs:ToneCurvePV2012><rdf:Seq>
            <rdf:li>0, 0</rdf:li><rdf:li>255, 255</rdf:li>
          </rdf:Seq></crs:ToneCurvePV2012>
          {SYNTHETIC_LOOK_CURVE}
        </rdf:Description>"#
    ))
    .unwrap();
    assert_eq!(
        look_with_explicit_zero.adjustments["curveMode"],
        json!("parametric")
    );
    assert_eq!(
        look_with_explicit_zero.adjustments["nestedLookCurves"],
        look_only.adjustments["nestedLookCurves"]
    );
    assert_eq!(
        look_with_explicit_zero.adjustments["pointCurves"],
        json!({ "luma": [{ "x": 0, "y": 0 }, { "x": 255, "y": 255 }] })
    );
    assert_eq!(
        look_with_explicit_zero.adjustments["curves"]["luma"],
        look_only.adjustments["curves"]["luma"]
    );

    // The user's curve applies on top of the look: here it inverts it.
    let with_user_curve = convert_xmp_sidecar_to_preset(&format!(
        r#"<rdf:Description crs:Exposure2012="0">
          <crs:ToneCurvePV2012>
            <rdf:Seq>
              <rdf:li>0, 255</rdf:li>
              <rdf:li>255, 0</rdf:li>
            </rdf:Seq>
          </crs:ToneCurvePV2012>
          {SYNTHETIC_LOOK_CURVE}
        </rdf:Description>"#
    ))
    .unwrap();
    for x in [0, 51, 102, 153, 204, 255] {
        assert_eq!(
            luma_at(&with_user_curve, x),
            255 - luma_at(&look_only, x),
            "{x}"
        );
    }
}

#[test]
fn reads_outer_curve_even_when_the_look_comes_first() {
    let preset = convert_xmp_sidecar_to_preset(&format!(
        r#"<rdf:Description crs:Exposure2012="0">
          {}
          <crs:ToneCurvePV2012>
            <rdf:Seq>
              <rdf:li>0, 0</rdf:li>
              <rdf:li>255, 255</rdf:li>
            </rdf:Seq>
          </crs:ToneCurvePV2012>
        </rdf:Description>"#,
        SYNTHETIC_LOOK_CURVE.replace("crs:Amount=\"1\"", "crs:Amount=\"0\"")
    ))
    .unwrap();

    assert_eq!(
        preset.adjustments["curves"]["luma"],
        json!([{ "x": 0, "y": 0 }, { "x": 255, "y": 255 }])
    );
}

#[test]
fn scales_nested_look_curve_by_its_amount() {
    let full = convert_xmp_sidecar_to_preset(&format!(
        r#"<rdf:Description crs:Exposure2012="0">{SYNTHETIC_LOOK_CURVE}</rdf:Description>"#
    ))
    .unwrap();
    let half = convert_xmp_sidecar_to_preset(&format!(
        r#"<rdf:Description crs:Exposure2012="0">{}</rdf:Description>"#,
        SYNTHETIC_LOOK_CURVE.replace("crs:Amount=\"1\"", "crs:Amount=\"0.5\"")
    ))
    .unwrap();

    let full_shift = 204 - luma_at(&full, 204) as i64;
    let half_shift = 204 - luma_at(&half, 204) as i64;
    assert!(
        (full_shift - 2 * half_shift).abs() <= 1,
        "{full_shift} {half_shift}"
    );
}

fn not_transferred(xmp: &str) -> Vec<&'static str> {
    let preset = convert_xmp_sidecar_to_preset(xmp).unwrap();
    lightroom_settings_not_transferred(xmp, &preset)
}

#[test]
fn broad_import_categories_respect_namespace_subject_and_blank_values() {
    let xmp = r#"<r:RDF xmlns:r="http://www.w3.org/1999/02/22-rdf-syntax-ns#"
        xmlns:a="http://ns.adobe.com/camera-raw-settings/1.0/" xmlns:crs="urn:foreign">
      <r:Description r:about="photo" a:WhiteBalance=" ">
        <crs:PointColors><r:Seq><r:li>foreign</r:li></r:Seq></crs:PointColors>
        <a:Look><r:Description a:Amount="0"><a:PointColors><r:Seq><r:li>nested</r:li></r:Seq></a:PointColors>
          <a:PaintBasedCorrections><r:Seq><r:li>nested</r:li></r:Seq></a:PaintBasedCorrections></r:Description></a:Look>
      </r:Description><r:Description r:about="other"><a:PointColors><r:Seq><r:li>other</r:li></r:Seq></a:PointColors></r:Description>
    </r:RDF>"#;
    assert!(not_transferred(xmp).is_empty());
    let aliased = r#"<root xmlns:a="http://ns.adobe.com/camera-raw-settings/1.0/"
      xmlns:r="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
      <a:PointColors><r:Seq><r:li>unsupported</r:li></r:Seq></a:PointColors>
      <a:PaintBasedCorrections><r:Seq><r:li>unsupported</r:li></r:Seq></a:PaintBasedCorrections>
    </root>"#;
    assert_eq!(not_transferred(aliased), vec!["masks", "pointColor"]);
}

#[test]
fn reports_lightroom_settings_that_were_not_transferred() {
    let xmp = format!(
        r#"<rdf:Description
            crs:WhiteBalance="Custom"
            crs:Temperature="5600"
            crs:Tint="+10"
            crs:SharpenRadius="2.0"
            crs:EnhanceDenoiseVersion="1"
            crs:EnhanceDenoiseLumaAmount="50">
          {SYNTHETIC_LOOK_CURVE}
          <crs:MaskGroupBasedCorrections>
            <rdf:Seq>
              <rdf:li><rdf:Description crs:What="Correction" crs:LocalExposure2012="0.5" /></rdf:li>
            </rdf:Seq>
          </crs:MaskGroupBasedCorrections>
          <crs:PointColors>
            <rdf:Seq>
              <rdf:li>3.5, 0.6, 0.5, 0, 0, 0, 0</rdf:li>
            </rdf:Seq>
          </crs:PointColors>
        </rdf:Description>"#
    );

    assert_eq!(
        not_transferred(&xmp),
        vec![
            "profileLook",
            "aiDenoise",
            "masks",
            "pointColor",
            "unsupportedDevelopSettings"
        ]
    );
}

#[test]
fn reports_nothing_for_a_fully_transferred_sidecar() {
    for xmp in [
        r#"<rdf:Description crs:WhiteBalance="As Shot" crs:Exposure2012="+0.5" />"#,
        r#"<rdf:Description
            crs:WhiteBalance="Custom"
            crs:Temperature="5068"
            crs:AsShotTemperature="4440" />"#,
        r#"<rdf:Description
            crs:Exposure2012="+0.5"
            crs:EnhanceDenoiseAlreadyApplied="True"
            crs:EnhanceDenoiseLumaAmount="50">
          <crs:MaskGroupBasedCorrections>
            <rdf:Seq />
          </crs:MaskGroupBasedCorrections>
        </rdf:Description>"#,
        r#"<rdf:Description crs:PostCropVignetteStyle="0" />"#,
    ] {
        assert!(not_transferred(xmp).is_empty(), "{xmp}");
    }
}

#[test]
fn reports_legacy_local_corrections_as_masks() {
    let xmp = r#"<rdf:Description crs:Exposure2012="0">
          <crs:GradientBasedCorrections>
            <rdf:Seq>
              <rdf:li><rdf:Description crs:What="Correction" /></rdf:li>
            </rdf:Seq>
          </crs:GradientBasedCorrections>
        </rdf:Description>"#;
    assert_eq!(not_transferred(xmp), vec!["masks"]);
}

#[test]
fn maps_sharpen_masking_and_drops_keys_nothing_reads() {
    let preset = convert_adobe_camera_raw_xmp_to_preset(
        r#"<rdf:Description
            crs:Sharpness="40"
            crs:SharpenRadius="+1.0"
            crs:SharpenDetail="25"
            crs:SharpenEdgeMasking="50"
            crs:LuminanceSmoothing="10"
            crs:ColorNoiseReduction="25"
            crs:ColorNoiseReductionDetail="50"
            crs:ColorNoiseReductionSmoothness="50" />"#,
        XmpImageKind::Raw,
    )
    .unwrap();

    assert_eq!(preset.adjustments["sharpnessThreshold"], json!(40.0));
    assert_eq!(preset.adjustments["lumaNoiseReduction"], json!(10));
    assert_eq!(preset.adjustments["colorNoiseReduction"], json!(25));
    for dead_key in [
        "sharpenRadius",
        "sharpenDetail",
        "sharpenMasking",
        "colorNoiseDetail",
        "colorNoiseSmoothness",
    ] {
        assert!(preset.adjustments.get(dead_key).is_none(), "{dead_key}");
    }
}

#[test]
fn scales_raw_sidecar_exposure_but_keeps_presets_one_to_one() {
    let xmp = r#"<rdf:Description crs:Exposure2012="+1.25" />"#;
    let raw = convert_adobe_camera_raw_xmp_to_preset(xmp, XmpImageKind::Raw).unwrap();
    assert_eq!(raw.adjustments["exposure"], json!(1.0));

    let preset = convert_xmp_to_preset(xmp).unwrap();
    assert_eq!(preset.adjustments["exposure"], json!(1.25));
}

#[test]
fn scales_lightroom_ev_to_rapidraw_exposure_units_when_enabled() {
    let mut adjustments = Map::new();
    adjustments.insert("exposure".to_string(), json!(1.25));
    scale_lightroom_exposure(&mut adjustments, true);
    assert_eq!(adjustments["exposure"], json!(1.0));

    let mut legacy = Map::new();
    legacy.insert("exposure".to_string(), json!(-0.5));
    scale_lightroom_exposure(&mut legacy, true);
    assert_eq!(legacy["exposure"], json!(-0.4));

    let mut unchanged = Map::new();
    unchanged.insert("exposure".to_string(), json!(1.25));
    scale_lightroom_exposure(&mut unchanged, false);
    assert_eq!(unchanged["exposure"], json!(1.25));
}

#[test]
fn enables_automatic_lens_correction_for_lightroom_lens_profile() {
    let preset = convert_xmp_sidecar_to_preset(
        r#"<rdf:Description
            crs:LensProfileEnable="1"
            crs:LensProfileDistortionScale="100"
            crs:LensProfileVignettingScale="80"
            crs:AutoLateralCA="0" />"#,
    )
    .unwrap();

    assert_eq!(preset.adjustments["lensCorrectionMode"], json!("auto"));
    assert_eq!(preset.adjustments["lensDistortionEnabled"], json!(true));
    assert_eq!(preset.adjustments["lensVignetteEnabled"], json!(true));
    assert_eq!(preset.adjustments["lensTcaEnabled"], json!(false));
    assert_eq!(preset.adjustments["lensDistortionAmount"], json!(100.0));
    assert_eq!(preset.adjustments["lensVignetteAmount"], json!(80.0));
}

#[test]
fn leaves_lens_correction_alone_without_lightroom_lens_profile() {
    for xmp in [
        r#"<rdf:Description crs:LensProfileEnable="0" crs:Exposure2012="+0.50" />"#,
        r#"<rdf:Description crs:Exposure2012="+0.50" />"#,
    ] {
        let preset = convert_xmp_sidecar_to_preset(xmp).unwrap();
        assert!(preset.adjustments.get("lensCorrectionMode").is_none());
    }

    let reusable =
        convert_xmp_to_preset(r#"<rdf:Description crs:LensProfileEnable="1" />"#).unwrap();
    assert!(reusable.adjustments.get("lensCorrectionMode").is_none());
}

#[test]
fn vignette_roundness_follows_lightroom_direction() {
    let imported = |roundness: &str| {
        convert_xmp_to_preset(&format!(
            r#"<rdf:Description crs:PostCropVignetteAmount="-30" crs:PostCropVignetteRoundness="{roundness}"/>"#
        ))
        .unwrap()
        .adjustments["vignetteRoundness"]
            .clone()
    };
    // Lightroom 0 follows the frame (RapidRoom +100); Lightroom +100 is a circle (RapidRoom 0).
    assert_eq!(imported("0"), json!(100));
    assert_eq!(imported("+100"), json!(0));
    assert_eq!(imported("+30"), json!(70));
    assert_eq!(imported("12.5"), json!(87.5));
    // Negative values square the shape in both programs and pass through.
    assert_eq!(imported("-40"), json!(-40));
    assert_eq!(imported("-100"), json!(-100));
    // Out-of-range input is clamped instead of running off the scale.
    assert_eq!(imported("150"), json!(0));
    // A photo sidecar that omits roundness is at Lightroom's default 0, the frame oval. A sparse
    // preset patch without the key leaves the control alone.
    let sidecar = convert_xmp_sidecar_to_preset_for_image(
        r#"<rdf:Description crs:HasSettings="True" crs:ProcessVersion="11.0" crs:PostCropVignetteAmount="-30"/>"#,
        Path::new("photo.DNG"),
    )
    .unwrap();
    assert_eq!(sidecar.adjustments["vignetteRoundness"], json!(100));
    let patch =
        convert_xmp_to_preset(r#"<rdf:Description crs:PostCropVignetteAmount="-30"/>"#).unwrap();
    assert!(patch.adjustments.get("vignetteRoundness").is_none());
}

#[test]
fn roundness_mapping_is_its_own_inverse_on_the_whole_scale() {
    for step in -1000..=1000 {
        let value = step as f64 / 10.0;
        let there = rapidroom_roundness_to_lightroom(value);
        assert_eq!(lightroom_roundness_to_rapidroom(there), value, "{value}");
        let back = lightroom_roundness_to_rapidroom(value);
        assert_eq!(rapidroom_roundness_to_lightroom(back), value, "{value}");
    }
    assert_eq!(
        lightroom_roundness_to_rapidroom(-0.0).to_bits(),
        100f64.to_bits()
    );
}

#[test]
fn vignette_roundness_exports_in_lightroom_units_and_round_trips() {
    for roundness in -100..=100 {
        let mut preset = crate::library::preset_converter::convert_xmp_to_preset(
            r#"<rdf:Description crs:Exposure2012="1"/>"#,
        )
        .unwrap();
        preset.adjustments =
            serde_json::json!({"vignetteAmount": -30, "vignetteRoundness": roundness});
        let (xml, _) = crate::library::preset_xmp::serialize(&preset).unwrap();
        let lightroom = if roundness >= 0 {
            100 - roundness
        } else {
            roundness
        };
        assert!(
            xml.contains(&format!("crs:PostCropVignetteRoundness=\"{lightroom}\"")),
            "{roundness}: {xml}"
        );
        let start = xml.find("<rr:Adjustments>").unwrap();
        let end = xml.find("</rr:Adjustments>").unwrap() + "</rr:Adjustments>".len();
        let crs_only = format!("{}{}", &xml[..start], &xml[end..]);
        let imported = crate::library::preset_converter::convert_xmp_to_preset(&crs_only).unwrap();
        assert_eq!(imported.adjustments["vignetteRoundness"], roundness);
    }
}
