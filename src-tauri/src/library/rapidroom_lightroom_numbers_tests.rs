use super::*;
use crate::library::preset_converter::convert_xmp_sidecar_to_preset_for_image;
use crate::library::preset_xmp::serialize;
use crate::library::presets::{Preset, PresetItem, parse_preset_file};

const TONE: &str = r#"crs:ProcessVersion="11.0" crs:Exposure2012="+1.00" crs:Contrast2012="+20" crs:Highlights2012="-60" crs:Shadows2012="+30" crs:Whites2012="+10" crs:Blacks2012="-40" crs:Clarity2012="+15" crs:Dehaze="-40" crs:Vibrance="+25" crs:Saturation="-10""#;

fn xmp(attributes: &str) -> String {
    format!(
        r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description xmlns:crs="http://ns.adobe.com/camera-raw-settings/1.0/" {attributes}/></rdf:RDF></x:xmpmeta>"#
    )
}

fn import(file: &str) -> Preset {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("preset.xmp");
    std::fs::write(&path, file).unwrap();
    match parse_preset_file(path.to_str().unwrap())
        .unwrap()
        .0
        .remove(0)
    {
        PresetItem::Preset(preset) => preset,
        PresetItem::Folder(mut folder) => folder.children.remove(0),
    }
}

fn preset(attributes: &str) -> Map<String, Value> {
    import(&xmp(attributes))
        .adjustments
        .as_object()
        .unwrap()
        .clone()
}

fn edit(attributes: &str, photo: &str) -> Map<String, Value> {
    let edit = convert_xmp_sidecar_to_preset_for_image(&xmp(attributes), Path::new(photo));
    edit.unwrap().adjustments.as_object().unwrap().clone()
}

fn assert_same(preset: &Map<String, Value>, edit: &Map<String, Value>, keys: &[&str]) {
    for key in keys {
        match (preset[*key].as_f64(), edit[*key].as_f64()) {
            (Some(preset), Some(edit)) => {
                assert!((preset - edit).abs() < 1e-9, "{key}: {preset} {edit}")
            }
            _ => assert_eq!(preset[*key], edit[*key], "{key}"),
        }
    }
}

const TONE_KEYS: [&str; 10] = [
    "exposure",
    "contrast",
    "highlights",
    "shadows",
    "whites",
    "blacks",
    "clarity",
    "dehaze",
    "vibrance",
    "saturation",
];

#[test]
fn a_raw_gets_what_the_import_of_the_same_edit_gives_it() {
    let attributes = format!(r#"{TONE} crs:Temperature="6500" crs:Tint="+12""#);
    let preset = preset(&attributes);
    assert_eq!(
        preset["exposure"], 1.0,
        "the preset keeps Lightroom's number"
    );
    let raw = for_photo(&preset, "raw");
    let edit = edit(&attributes, "a.arw");
    assert_same(&raw, &edit, &TONE_KEYS);
    assert_same(&raw, &edit, &["temperature", "tint", "whiteBalance"]);
    assert_eq!(raw["exposure"], 0.8);
    assert_eq!(raw["dehaze"], -10.0);
    assert_eq!(raw["whiteBalance"]["temperature"], 6500.0);
    assert!(!raw.contains_key(LIGHTROOM_NUMBERS_KEY));
}

#[test]
fn the_command_line_works_them_out_for_each_photo() {
    let preset = Value::Object(preset(TONE));
    for (photo, exposure, tone_mapper) in [
        ("a.ARW", 0.8, Value::Null),
        ("a.dng", 0.8, Value::Null),
        ("a.jpeg", 1.0, json!("basic")),
        ("a.png", 1.0, Value::Null),
    ] {
        let values = resolve(&preset, Path::new(photo));
        assert_eq!(values["exposure"], exposure, "{photo}");
        assert_eq!(values["toneMapper"], tone_mapper, "{photo}");
    }
}

#[test]
fn a_jpeg_gets_what_the_import_of_the_same_edit_gives_it() {
    let attributes = format!(r#"{TONE} crs:IncrementalTemperature="+10""#);
    let jpeg = for_photo(&preset(&attributes), "jpeg");
    let edit = edit(&attributes, "a.JPG");
    assert_same(&jpeg, &edit, &TONE_KEYS);
    assert_same(&jpeg, &edit, &["temperature", "toneMapper"]);
    assert!(!jpeg.contains_key("brightness"));

    let zero = r#"crs:Exposure2012="0" crs:Contrast2012="0" crs:Highlights2012="0" crs:Shadows2012="0" crs:Whites2012="0" crs:Blacks2012="0" crs:Clarity2012="0""#;
    let at_zero = for_photo(&preset(zero), "jpeg");
    assert!(
        at_zero
            .values()
            .all(|value| value.as_f64().unwrap_or(0.0) == 0.0),
        "{at_zero:?}"
    );
}

#[test]
fn other_photos_get_the_numbers_as_they_are_but_no_kelvin_value() {
    let preset = preset(&format!(r#"{TONE} crs:Temperature="6500" crs:Tint="+12""#));
    assert!(preset["temperature"].as_f64().unwrap() > 0.0);
    let other = for_photo(&preset, "other");
    assert_eq!(other["exposure"], 1.0);
    assert_eq!(other["dehaze"], -40.0);
    for key in ["temperature", "tint", "whiteBalance"] {
        assert!(!other.contains_key(key), "{key}");
    }
}

fn at(numbers: &Value, kind: &str, key: &str, amount: f64) -> f64 {
    let photo = &numbers["photo"][kind];
    let Some(points) = photo["amounts"][key].as_array() else {
        return photo["values"][key].as_f64().unwrap() * amount / 100.0;
    };
    let points: Vec<(f64, f64)> = points
        .iter()
        .map(|point| (point[0].as_f64().unwrap(), point[1].as_f64().unwrap()))
        .collect();
    let end = points
        .iter()
        .position(|point| point.0 >= amount)
        .unwrap()
        .max(1);
    let ((x0, y0), (x1, y1)) = (points[end - 1], points[end]);
    y0 + (y1 - y0) * (amount - x0) / (x1 - x0)
}

/// Lightroom's Amount makes its own numbers weaker, and the rules are no straight lines.
#[test]
fn half_the_amount_is_the_preset_with_half_the_numbers() {
    let full = preset(TONE);
    let half = preset(
        r#"crs:Exposure2012="+0.5" crs:Contrast2012="+10" crs:Highlights2012="-30" crs:Shadows2012="+15" crs:Whites2012="+5" crs:Blacks2012="-20" crs:Clarity2012="+7.5" crs:Dehaze="-20" crs:Vibrance="+12.5" crs:Saturation="-5""#,
    );
    for kind in ["raw", "jpeg", "other"] {
        let half = for_photo(&half, kind);
        for key in TONE_KEYS {
            let value = at(&full[LIGHTROOM_NUMBERS_KEY], kind, key, 50.0);
            let expected = half[key].as_f64().unwrap();
            assert!(
                (value - expected).abs() < 0.11,
                "{kind} {key}: {value} {expected}"
            );
        }
    }
    // Lightroom stops at 5 EV, which is 4 here.
    let strong = preset(r#"crs:Exposure2012="+3""#);
    let value = at(&strong[LIGHTROOM_NUMBERS_KEY], "raw", "exposure", 200.0);
    assert!((value - 4.0).abs() < 1e-9, "{value}");
}

#[test]
fn as_shot_sets_the_white_balance_back() {
    let preset = preset(r#"crs:WhiteBalance="As Shot" crs:Contrast2012="+5""#);
    assert!(!preset.contains_key("temperature"));
    for (kind, _) in KINDS {
        let values = for_photo(&preset, kind);
        assert_eq!(values["temperature"], 0.0, "{kind}");
        assert_eq!(values["tint"], 0.0, "{kind}");
        assert_eq!(values.get("whiteBalance"), Some(&Value::Null), "{kind}");
    }
}

/// Lightroom sets the value that a preset names, and the other one stays as the photo has it.
#[test]
fn one_value_of_the_white_balance_is_set_and_the_photo_keeps_the_other() {
    let own = crate::decode::white_balance::WhiteBalance::reference();
    for (setting, key, value, other, kept) in [
        (
            r#"crs:Temperature="4000""#,
            "temperature",
            4000.0,
            "tint",
            own.tint,
        ),
        (
            r#"crs:Tint="+10""#,
            "tint",
            10.0,
            "temperature",
            own.temperature,
        ),
    ] {
        let preset = preset(&format!(r#"{setting} crs:Contrast2012="+5""#));
        assert_eq!(
            named_white_balance(&preset, "raw"),
            Some(&json!({ key: value }))
        );
        // A distance, for where the photo's own white balance isn't known.
        assert_eq!(for_photo(&preset, "raw")[key], preset[key]);
        assert!(!for_photo(&preset, "raw").contains_key("whiteBalance"));

        let preset = Value::Object(preset);
        let raw = resolve(&preset, Path::new("/p/a.arw"));
        assert_eq!(raw["whiteBalance"], json!({ key: value, other: kept }));
        assert_eq!((&raw["temperature"], &raw["tint"]), (&json!(0), &json!(0)));
        for path in ["/p/a.jpg", "/p/a.tif"] {
            let values = resolve(&preset, Path::new(path));
            assert!(values.get(key).is_none() && values.get("whiteBalance").is_none());
        }
    }
    let both = preset(r#"crs:Temperature="4000" crs:Tint="+10""#);
    assert_eq!(
        named_white_balance(&both, "raw"),
        Some(&json!({ "temperature": 4000.0, "tint": 10.0 }))
    );
    assert_eq!(named_white_balance(&both, "jpeg"), None);
    let as_shot = preset(r#"crs:WhiteBalance="As Shot" crs:Temperature="4000""#);
    assert_eq!(named_white_balance(&as_shot, "raw"), None);
}

/// #1370
#[test]
fn a_photo_that_does_not_say_its_light_gets_the_distance_from_5500_kelvin() {
    use crate::merge::white_balance::tests::{merged_dng, raw_without_light};
    let dir = tempfile::tempdir().unwrap();
    let save = |name: &str, bytes: Vec<u8>| {
        let path = dir.path().join(name);
        std::fs::write(&path, bytes).unwrap();
        path
    };
    let light = crate::decode::white_balance::WhiteBalance {
        temperature: 3200.0,
        tint: 12.0,
    };
    let earlier = save("earlier.dng", merged_dng("SONY", None));
    let unknown = save("unknown.dng", raw_without_light());
    let now = save("now.dng", merged_dng("SONY", Some(light)));
    let unreadable = save("unreadable.arw", b"a camera that nobody knows".to_vec());

    let daylight = Value::Object(preset(r#"crs:Temperature="5500" crs:Tint="0""#));
    let both = r#"crs:Temperature="4000" crs:Tint="+15""#;
    let warm = Value::Object(preset(both));
    for path in [&earlier, &unknown, &unreadable] {
        let values = resolve(&daylight, path);
        assert_eq!(
            (&values["temperature"], &values["tint"]),
            (&json!(0.0), &json!(0.0))
        );
        assert_eq!(values["whiteBalance"], Value::Null);
        let values = resolve(&warm, path);
        for key in ["temperature", "tint"] {
            let (value, distance) = (values[key].as_f64(), warm[key].as_f64());
            assert!((value.unwrap() - distance.unwrap()).abs() < 1e-9, "{key}");
        }
    }
    assert_eq!(resolve(&warm, &now)["whiteBalance"]["temperature"], 4000.0);

    // An edit made in Lightroom on an earlier merge started from the same assumed value.
    // For a raw that can't be read yet, the value is right as soon as it can.
    let import = |path: &Path| edit(both, path.to_str().unwrap());
    for path in [&earlier, &now, &unreadable] {
        assert_eq!(import(path)["whiteBalance"]["temperature"], 4000.0);
        assert_eq!(import(path)["temperature"], 0.0);
    }
    assert_eq!(import(&unknown)["whiteBalance"], Value::Null);
    assert_eq!(
        import(&unknown)["temperature"],
        resolve(&warm, &unknown)["temperature"]
    );
}

#[test]
fn a_saved_preset_without_the_named_value_gets_it() {
    let preset = import(&xmp(r#"crs:Temperature="4000""#)).adjustments;
    let mut older = preset.clone();
    let raw = older[LIGHTROOM_NUMBERS_KEY]["photo"]["raw"].as_object_mut();
    raw.unwrap().remove("whiteBalance").unwrap();
    renew(&mut older);
    assert_eq!(older, preset);
}

#[test]
fn a_vignette_follows_the_frame_unless_the_file_says_otherwise() {
    let without = preset(r#"crs:PostCropVignetteAmount="-20""#);
    let with = preset(r#"crs:PostCropVignetteAmount="-20" crs:PostCropVignetteRoundness="+40""#);
    for kind in ["raw", "jpeg", "other"] {
        assert_eq!(for_photo(&without, kind)["vignetteRoundness"], 100);
        assert_eq!(
            for_photo(&with, kind)["vignetteRoundness"],
            with["vignetteRoundness"]
        );
    }
}

#[test]
fn lightroom_gets_its_own_numbers_back() {
    let attributes = format!(r#"{TONE} crs:Temperature="6500" crs:Tint="+12""#);
    let preset = import(&xmp(&attributes));
    let (file, unsupported) = serialize(&preset).unwrap();
    assert!(unsupported.is_empty(), "{unsupported:?}");
    for setting in attributes.split(' ') {
        assert_eq!(file.matches(setting).count(), 1, "{setting}");
    }
    // What only another program reads gives the same preset again, and so does our own part.
    let start = file.find("<rr:Adjustments>").unwrap();
    let end = file.find("</rr:Adjustments>").unwrap() + "</rr:Adjustments>".len();
    let foreign = format!("{}{}", &file[..start], &file[end..]);
    for file in [file.as_str(), foreign.as_str()] {
        assert_eq!(import(file).adjustments, preset.adjustments);
    }
}

#[test]
fn a_saved_preset_gets_the_rules_of_this_version_and_forgets_what_was_taken_out() {
    let preset = import(&xmp(TONE)).adjustments;
    let mut older = preset.clone();
    older[LIGHTROOM_NUMBERS_KEY]["photo"]["raw"]["values"]["exposure"] = json!(0.5);
    renew(&mut older);
    assert_eq!(older, preset);

    // As the interface saves it: nothing to do.
    let text = serde_json::to_string(&preset)
        .unwrap()
        .replace(".0,", ",")
        .replace(".0}", "}");
    let saved: Value = serde_json::from_str(&text).unwrap();
    let mut loaded = saved.clone();
    renew(&mut loaded);
    assert_eq!(loaded, saved);

    let mut without = preset.clone();
    without.as_object_mut().unwrap().remove("exposure");
    renew(&mut without);
    let settings = settings(without.as_object().unwrap()).unwrap();
    assert!(!settings.contains_key("Exposure2012"));
    for (kind, _) in KINDS {
        let values = for_photo(without.as_object().unwrap(), kind);
        assert!(!values.contains_key("exposure"));
    }
}

#[test]
fn a_preset_without_lightrooms_numbers_stays_as_it_is() {
    let own = json!({ "exposure": 1.0, "dehaze": -40, "temperature": 12 });
    let mut renewed = own.clone();
    renew(&mut renewed);
    assert_eq!(renewed, own);
    for (kind, _) in KINDS {
        assert_eq!(
            Value::Object(for_photo(own.as_object().unwrap(), kind)),
            own
        );
    }
    let preset = preset(r#"crs:WhiteBalance="Custom" crs:GrainAmount="20""#);
    assert!(!preset.contains_key(LIGHTROOM_NUMBERS_KEY));
}

#[test]
fn a_vignette_is_written_once_for_lightroom() {
    for attributes in [
        r#"crs:Exposure2012="+1.00" crs:PostCropVignetteAmount="-20""#,
        r#"crs:Exposure2012="+1.00" crs:PostCropVignetteAmount="-20" crs:PostCropVignetteRoundness="+40""#,
    ] {
        let preset = import(&xmp(attributes));
        let (file, unsupported) = serialize(&preset).unwrap();
        assert!(unsupported.is_empty(), "{unsupported:?}");
        for setting in attributes.split(' ') {
            assert_eq!(file.matches(setting).count(), 1, "{setting}");
        }
    }
}

/// An edit is complete, a preset only changes what it names.
#[test]
fn a_jpeg_keeps_the_sliders_that_the_preset_does_not_name() {
    for (attributes, unnamed) in [
        (r#"crs:Blacks2012="-80""#, ["shadows", "contrast"]),
        (
            r#"crs:Vibrance="-40" crs:Exposure2012="+1""#,
            ["saturation", "contrast"],
        ),
        (
            r#"crs:Saturation="+30" crs:Exposure2012="+1""#,
            ["vibrance", "brightness"],
        ),
        (
            r#"crs:Blacks2012="-30" crs:Clarity2012="+40""#,
            ["contrast", "shadows"],
        ),
        (
            r#"crs:IncrementalTemperature="+10" crs:Vibrance="+20" crs:Exposure2012="+1""#,
            ["saturation", "tint"],
        ),
        (
            r#"crs:IncrementalTint="+10" crs:Exposure2012="+1""#,
            ["saturation", "temperature"],
        ),
    ] {
        let jpeg = for_photo(&preset(attributes), "jpeg");
        for key in unnamed {
            assert!(!jpeg.contains_key(key), "{attributes}: {key} {jpeg:?}");
        }
    }
}

#[test]
fn as_shot_does_not_bring_back_what_was_taken_out() {
    let mut adjustments = import(&xmp(
        r#"crs:WhiteBalance="As Shot" crs:Exposure2012="0.00" crs:Contrast2012="+5""#,
    ))
    .adjustments;
    adjustments.as_object_mut().unwrap().remove("exposure");
    renew(&mut adjustments);
    let values = for_photo(adjustments.as_object().unwrap(), "raw");
    assert!(!values.contains_key("exposure"), "{values:?}");
    assert_eq!(values.get("whiteBalance"), Some(&Value::Null));
}
