use super::*;

#[test]
fn shooting_info_setting_survives_save_and_old_settings_load() {
    let mut saved = serde_json::to_value(AppSettings::default()).unwrap();
    assert_eq!(saved["shootingInfoVisibility"], "always");
    saved
        .as_object_mut()
        .unwrap()
        .remove("shootingInfoVisibility");
    let old: AppSettings = serde_json::from_value(saved.clone()).unwrap();
    assert!(old.shooting_info_visibility.is_none());
    for mode in ["always", "hover", "off"] {
        saved["shootingInfoVisibility"] = serde_json::json!(mode);
        let loaded: AppSettings = serde_json::from_value(saved.clone()).unwrap();
        assert_eq!(loaded.shooting_info_visibility.as_deref(), Some(mode));
        assert_eq!(
            serde_json::to_value(loaded).unwrap()["shootingInfoVisibility"],
            mode
        );
    }
}

#[test]
fn a_partial_library_filter_does_not_block_saving_the_settings() {
    let mut saved = serde_json::to_value(AppSettings::default()).unwrap();
    for (key, value) in [
        ("sharpnessLevel", serde_json::json!("high")),
        ("denoiseStatus", serde_json::json!("marked")),
        ("dateMismatch", serde_json::json!(true)),
    ] {
        saved["filterCriteria"] = serde_json::json!({ key: value });
        let loaded: AppSettings = serde_json::from_value(saved.clone()).unwrap();
        let kept = serde_json::to_value(loaded).unwrap();
        assert_eq!(kept["filterCriteria"][key], value);
    }
}

#[test]
fn existing_preferences_do_not_enable_ai_control() {
    let mut saved = serde_json::to_value(AppSettings::default()).unwrap();
    saved.as_object_mut().unwrap().remove("mcpEnabled");
    saved["adjustmentDensity"] = serde_json::json!("compact");
    let settings: AppSettings = serde_json::from_value(saved).unwrap();
    assert!(!settings.mcp_enabled);
    assert_eq!(settings.adjustment_density.as_deref(), Some("compact"));
}

#[test]
fn adjustment_density_is_left_out_until_chosen() {
    let saved = serde_json::to_value(AppSettings::default()).unwrap();
    assert!(saved.get("adjustmentDensity").is_none());

    let reloaded: AppSettings = serde_json::from_value(saved).unwrap();
    assert!(reloaded.adjustment_density.is_none());
    let resaved = serde_json::to_value(reloaded).unwrap();
    assert!(resaved.get("adjustmentDensity").is_none());
}

#[test]
fn adjustment_density_round_trips() {
    let mut saved = serde_json::to_value(AppSettings::default()).unwrap();
    saved["adjustmentDensity"] = serde_json::json!("compact");

    let reloaded: AppSettings = serde_json::from_value(saved).unwrap();
    assert_eq!(reloaded.adjustment_density.as_deref(), Some("compact"));
}

#[test]
fn ticked_export_presets_round_trip_and_start_empty() {
    let mut saved = serde_json::to_value(AppSettings::default()).unwrap();
    saved.as_object_mut().unwrap().remove("tickedExportPresets");
    let old: AppSettings = serde_json::from_value(saved.clone()).unwrap();
    assert!(old.ticked_export_presets.is_empty());
    let ticks = serde_json::json!(["default-hq", "recipe-instagram-square"]);
    saved["tickedExportPresets"] = ticks.clone();
    let loaded: AppSettings = serde_json::from_value(saved).unwrap();
    assert_eq!(
        serde_json::to_value(loaded).unwrap()["tickedExportPresets"],
        ticks
    );
}

#[test]
fn editor_canvas_background_round_trips() {
    let mut saved = serde_json::to_value(AppSettings::default()).unwrap();
    saved["editorCanvasBackground"] = serde_json::json!("white");

    let reloaded: AppSettings = serde_json::from_value(saved).unwrap();
    assert_eq!(reloaded.editor_canvas_background.as_deref(), Some("white"));
    assert_eq!(
        serde_json::to_value(reloaded).unwrap()["editorCanvasBackground"],
        "white"
    );
}

#[test]
fn baseline_exposure_is_on_by_default_but_keeps_a_saved_choice() {
    assert!(AppSettings::default().enable_baseline_exposure);

    let mut saved = serde_json::to_value(AppSettings::default()).unwrap();
    let object = saved.as_object_mut().unwrap();
    object.remove("enableBaselineExposure");
    let missing: AppSettings = serde_json::from_value(saved.clone()).unwrap();
    assert!(missing.enable_baseline_exposure);

    saved["enableBaselineExposure"] = serde_json::json!(false);
    let turned_off: AppSettings = serde_json::from_value(saved).unwrap();
    assert!(!turned_off.enable_baseline_exposure);
}

/// Defaults would be saved over the settings (#1193).
#[test]
fn settings_that_cannot_be_read_are_an_error() {
    let dir = tempfile::tempdir().unwrap();
    assert!(read_settings_file(&dir.path().join("settings.json")).is_ok());
    assert!(read_settings_file(dir.path()).is_err());
}

#[test]
fn malformed_settings_are_preserved_and_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    let original = br#"{"theme":"dark",}"#;
    fs::write(&path, original).unwrap();

    let error = read_settings_file(&path).unwrap_err();
    let backups: Vec<_> = fs::read_dir(dir.path())
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.file_name()
                .unwrap()
                .to_string_lossy()
                .contains(".corrupt-")
        })
        .collect();
    assert_eq!(backups.len(), 1);
    assert_eq!(fs::read(&backups[0]).unwrap(), original);
    assert!(error.contains(backups[0].to_string_lossy().as_ref()));
    assert_eq!(fs::read(&path).unwrap(), original);

    // Every later read of the same broken file reuses that backup.
    for _ in 0..3 {
        read_settings_file(&path).unwrap_err();
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    let count = fs::read_dir(dir.path())
        .unwrap()
        .filter(|entry| {
            entry
                .as_ref()
                .unwrap()
                .file_name()
                .to_string_lossy()
                .contains(".corrupt-")
        })
        .count();
    assert_eq!(count, 1);
}

/// The names of the fields serde reads into a struct.
struct FieldNames<'a>(&'a mut &'static [&'static str]);

impl<'de> serde::Deserializer<'de> for FieldNames<'_> {
    type Error = serde::de::value::Error;

    fn deserialize_any<V: serde::de::Visitor<'de>>(self, _: V) -> Result<V::Value, Self::Error> {
        Err(serde::de::Error::custom("only the names are read"))
    }

    fn deserialize_struct<V: serde::de::Visitor<'de>>(
        self,
        _: &'static str,
        fields: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        *self.0 = fields;
        self.deserialize_any(visitor)
    }

    serde::forward_to_deserialize_any! {
        bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string bytes byte_buf
        option unit unit_struct newtype_struct seq tuple tuple_struct map enum identifier
        ignored_any
    }
}

fn setting_names() -> Vec<&'static str> {
    let mut names: &'static [&'static str] = &[];
    let _ = <AppSettings as serde::Deserialize>::deserialize(FieldNames(&mut names));
    assert!(names.len() > 100);
    // serde lists the old name of `aiConnectorAddress` too.
    let names = names.iter().copied();
    names.filter(|name| *name != "comfyuiAddress").collect()
}

/// What a save of `sent` over the settings on disk leaves to be loaded.
fn saved_and_loaded(sent: Value, disk: &AppSettings) -> Value {
    let settings = rapidroom_settings_repair::from_frontend(sent, Some(disk)).unwrap();
    let (loaded, _) = settings_from_disk_json(&settings_to_disk_json(&settings).unwrap());
    let mut loaded = serde_json::to_value(loaded).unwrap();
    // These lists are sets, written in no fixed order.
    for list in ["includedAdjustments", "knownAdjustments"] {
        if let Some(items) = loaded.pointer_mut(&format!("/copyPasteSettings/{list}")) {
            items.as_array_mut().unwrap().sort_by_key(Value::to_string);
        }
    }
    loaded
}

/// Settings with a value of their own for every key that is saved.
fn filled_settings() -> Value {
    let default = serde_json::to_value(AppSettings::default()).unwrap();
    let samples = [
        serde_json::json!(true),
        serde_json::json!(7),
        serde_json::json!("sample"),
        serde_json::json!(["sample"]),
        serde_json::json!({ "sample": 7 }),
        serde_json::json!({ "key": "name", "order": "asc" }),
        serde_json::json!({ "rating": 3 }),
        serde_json::json!({ "expandedFolders": ["/photos"] }),
        serde_json::json!([{ "maker": "Maker", "model": "Model" }]),
        serde_json::json!({ "sample": ["sample"] }),
        serde_json::json!([{ "name": "App", "path": "/usr/bin/app" }]),
        default["workspace"].clone(),
    ];
    let mut filled = default.clone();
    for name in setting_names() {
        if !filled[name].is_null() {
            continue;
        }
        for sample in &samples {
            let mut tried = filled.clone();
            tried[name] = sample.clone();
            let Ok(read) = <AppSettings as serde::Deserialize>::deserialize(&tried) else {
                continue;
            };
            let written = serde_json::to_value(read).unwrap();
            if written.get(name).is_some_and(|value| !value.is_null()) {
                filled = written;
                break;
            }
        }
    }
    // Only read from old files, and never written again.
    let never_written = [
        "groupAssociatedFiles",
        "groupPreferredType",
        "autoLensCorrectionOnNewRaws",
    ];
    for name in setting_names() {
        assert!(
            never_written.contains(&name) || !filled[name].is_null(),
            "no sample value for {name}"
        );
    }
    filled
}

// #959: a wrong value in one key leaves every other key as it was.
#[test]
fn one_unreadable_setting_costs_only_itself() {
    let filled = filled_settings();
    let disk: AppSettings = serde_json::from_value(filled.clone()).unwrap();
    let expected = saved_and_loaded(filled.clone(), &disk);
    let wrong = [
        Some(serde_json::json!("wrong")),
        Some(serde_json::json!(12.5)),
        Some(Value::Null),
        None,
    ];
    let names = setting_names();
    for &name in &names {
        for value in &wrong {
            let mut sent = filled.clone();
            match value {
                Some(value) => sent[name] = value.clone(),
                None => {
                    sent.as_object_mut().unwrap().remove(name);
                }
            }
            let saved = saved_and_loaded(sent, &disk);
            for &other in names.iter().filter(|&&other| other != name) {
                assert_eq!(
                    saved.get(other),
                    expected.get(other),
                    "{other} after {name} = {value:?}"
                );
            }
            // Text is either read as it is, or the value on disk stays.
            if value == &wrong[0] && saved.get(name) != value.as_ref() {
                assert_eq!(saved.get(name), expected.get(name), "{name}");
            }
        }
    }
}

#[test]
fn both_names_of_the_ai_server_address_keep_the_other_settings() {
    let file = serde_json::json!({
        "theme": "grey",
        "aiConnectorAddress": "new:8188",
        "comfyuiAddress": "old:8188",
    });
    let (loaded, _) = settings_from_disk_json(&file.to_string());
    assert_eq!(loaded.theme.as_deref(), Some("grey"));
    assert_eq!(loaded.ai_connector_address.as_deref(), Some("new:8188"));
}

fn own_preset(id: &str) -> Value {
    let mut preset = serde_json::to_value(&default_export_presets()[0]).unwrap();
    preset["id"] = id.into();
    preset["name"] = id.into();
    preset
}

#[test]
fn a_bad_export_preset_entry_keeps_the_others() {
    let mut on_disk = serde_json::to_value(AppSettings::default()).unwrap();
    on_disk["exportPresets"] = serde_json::json!([own_preset("first"), own_preset("second")]);
    let disk: AppSettings = serde_json::from_value(on_disk.clone()).unwrap();

    // A field of a saved preset keeps its value on disk; the rest of the change is written.
    let mut sent = on_disk.clone();
    sent["exportPresets"][0]["jpegQuality"] = "high".into();
    sent["exportPresets"][0]["name"] = "Renamed".into();
    sent["exportPresets"][1]["jpegQuality"] = serde_json::json!(90.5);
    let saved = saved_and_loaded(sent, &disk);
    let quality = &on_disk["exportPresets"][0]["jpegQuality"];
    assert_eq!(saved["exportPresets"][0]["jpegQuality"], *quality);
    assert_eq!(saved["exportPresets"][0]["name"], "Renamed");
    assert_eq!(saved["exportPresets"][1]["jpegQuality"], 91);

    // A new entry that can't be read is the only one left out, at any place in the list.
    let mut new = own_preset("new");
    new["jpegQuality"] = "high".into();
    let mut sent = on_disk.clone();
    sent["exportPresets"] =
        serde_json::json!([new, null, own_preset("first"), 3, own_preset("second")]);
    let saved = saved_and_loaded(sent, &disk);
    assert_eq!(saved["exportPresets"], on_disk["exportPresets"]);

    // The same when the file is loaded.
    let mut file = on_disk.clone();
    file["exportPresets"] =
        serde_json::json!([own_preset("first"), { "id": "broken" }, own_preset("second")]);
    let loaded = serde_json::to_value(settings_from_disk_json(&file.to_string()).0).unwrap();
    assert_eq!(loaded["exportPresets"], on_disk["exportPresets"]);
}

// The two cases of #959: a dock dragged to the top of an odd window, and a typed quality.
#[test]
fn decimals_for_whole_numbers_are_rounded() {
    let disk = AppSettings::default();
    let mut sent = serde_json::to_value(&disk).unwrap();
    sent["theme"] = "grey".into();
    sent["workspace"]["bottomDockHeight"] = serde_json::json!(765.85);
    sent["exportPresets"][0]["jpegQuality"] = serde_json::json!(90.5);
    sent["exportPresets"][0]["resizeValue"] = serde_json::json!(2048.0);
    sent["folderCaptureTimeShiftMinutes"] = serde_json::json!({ "/a": 89.6, "/b": "late" });
    let saved = saved_and_loaded(sent, &disk);
    assert_eq!(saved["theme"], "grey");
    assert_eq!(saved["workspace"]["bottomDockHeight"], 766);
    assert_eq!(saved["exportPresets"][0]["jpegQuality"], 91);
    assert_eq!(saved["exportPresets"][0]["resizeValue"], 2048);
    assert_eq!(
        saved["folderCaptureTimeShiftMinutes"],
        serde_json::json!({ "/a": 90 })
    );
}

/// Every value of `old` is still there; a later version may have added keys to an object.
fn keeps(old: &Value, new: &Value) -> bool {
    match (old, new) {
        (Value::Object(old), Value::Object(new)) => old
            .iter()
            .all(|(key, value)| new.get(key).is_some_and(|new| keeps(value, new))),
        (Value::Array(old), Value::Array(new)) => {
            old.len() == new.len() && old.iter().zip(new).all(|(old, new)| keeps(old, new))
        }
        _ => old == new,
    }
}

// #959: written by the 2.6.0 release, with made-up paths.
#[test]
fn a_settings_file_from_2_6_0_loads_and_saves_unchanged() {
    let file = include_str!("rapidroom_settings_2.6.0.json");
    let old: Value = serde_json::from_str(file).unwrap();
    // Read as it is, without any repair.
    let settings = <AppSettings as serde::Deserialize>::deserialize(&old);
    assert!(settings.is_ok(), "{:?}", settings.err());

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    fs::write(&path, file).unwrap();
    let loaded = read_settings_from_path(&path).unwrap();
    let sent = serde_json::to_value(&loaded).unwrap();
    let saved: Value = serde_json::from_str(
        &settings_to_disk_json(
            &rapidroom_settings_repair::from_frontend(sent, Some(&loaded)).unwrap(),
        )
        .unwrap(),
    )
    .unwrap();
    for (key, value) in old.as_object().unwrap() {
        // Tools added since 2.6.0 join the ticked and the known ones.
        if key != "copyPasteSettings" {
            assert!(
                keeps(value, &saved[key]),
                "{key}: {value} -> {}",
                saved[key]
            );
        }
    }
    for list in ["includedAdjustments", "knownAdjustments"] {
        let now = saved["copyPasteSettings"][list].as_array().unwrap();
        for entry in old["copyPasteSettings"][list].as_array().unwrap() {
            assert!(now.contains(entry), "{list}: {entry}");
        }
    }
    assert_eq!(
        saved["copyPasteSettings"]["mode"],
        old["copyPasteSettings"]["mode"]
    );
}

#[test]
fn a_bad_value_deep_in_a_workspace_or_keyword_set_costs_only_itself() {
    let mut on_disk = serde_json::to_value(AppSettings::default()).unwrap();
    on_disk["workspace"]["leftPanelWidth"] = 300.into();
    on_disk["keywordSets"] = serde_json::json!([
        { "name": "First", "keywords": [["a"], ["b"], ["c"]] },
        { "name": "Second", "keywords": [["d"]] },
    ]);
    let disk: AppSettings = serde_json::from_value(on_disk.clone()).unwrap();
    let mut sent = on_disk.clone();
    sent["workspace"]["leftPanelWidth"] = "wide".into();
    sent["workspace"]["rightPanelWidth"] = 410.into();
    sent["keywordSets"][0]["keywords"][1] = 5.into();
    sent["keywordSets"][1]["name"] = Value::Null;
    let saved = saved_and_loaded(sent, &disk);
    assert_eq!(saved["workspace"]["leftPanelWidth"], 300);
    assert_eq!(saved["workspace"]["rightPanelWidth"], 410);
    // Every slot stays at its place.
    assert_eq!(saved["keywordSets"], on_disk["keywordSets"]);
}

#[test]
fn a_saved_value_that_is_itself_unreadable_does_not_stop_the_save() {
    let mut file = serde_json::to_value(AppSettings::default()).unwrap();
    let mut endless = own_preset("endless");
    endless["watermarkScale"] = serde_json::json!(1e300);
    file["exportPresets"] = serde_json::json!([own_preset("first"), endless]);
    let (disk, _) = settings_from_disk_json(&file.to_string());
    let mut sent = serde_json::to_value(&disk).unwrap();
    assert!(sent["exportPresets"][1]["watermarkScale"].is_null());
    sent["theme"] = "grey".into();
    let saved = saved_and_loaded(sent, &disk);
    assert_eq!(saved["theme"], "grey");
    assert_eq!(
        saved["exportPresets"],
        serde_json::json!([own_preset("first")])
    );
}

#[test]
fn very_many_bad_entries_cost_only_their_own_list() {
    let mut file = serde_json::to_value(AppSettings::default()).unwrap();
    file["theme"] = "grey".into();
    file["exportPresets"] = serde_json::json!([own_preset("first")]);
    file["customAiTags"] = vec![Value::from(5); 12_000].into();
    let (loaded, _) = settings_from_disk_json(&file.to_string());
    assert_eq!(loaded.theme.as_deref(), Some("grey"));
    assert_eq!(loaded.export_presets[0].id, "first");
}

#[test]
fn a_missing_field_of_a_preset_keeps_the_other_changes_to_it() {
    let mut on_disk = serde_json::to_value(AppSettings::default()).unwrap();
    on_disk["exportPresets"] = serde_json::json!([own_preset("first")]);
    on_disk["exportPresets"][0]["stripGps"] = true.into();
    let disk: AppSettings = serde_json::from_value(on_disk.clone()).unwrap();
    let mut sent = on_disk;
    let preset = sent["exportPresets"][0].as_object_mut().unwrap();
    preset.remove("stripGps");
    preset.insert("name".to_string(), "Renamed".into());
    let saved = saved_and_loaded(sent, &disk);
    assert_eq!(saved["exportPresets"][0]["stripGps"], true);
    assert_eq!(saved["exportPresets"][0]["name"], "Renamed");
}

// #959: what loading has to drop is still in a copy of the file.
#[test]
fn a_file_that_loses_a_value_when_loading_is_copied_once() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    let copies = || {
        let mut copies: Vec<String> = fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|file| file != &path)
            .map(|file| fs::read_to_string(file).unwrap())
            .collect();
        copies.sort();
        copies
    };

    let mut file = serde_json::to_value(AppSettings::default()).unwrap();
    file["exportPresets"] = serde_json::json!([own_preset("first")]);
    for untouched in [file.to_string(), r#"{"theme":"grey"}"#.to_string()] {
        fs::write(&path, untouched).unwrap();
        read_settings_file(&path).unwrap();
        assert_eq!(copies(), Vec::<String>::new());
    }

    for (key, value) in [("jpegQuality", "high".into()), ("jpegQuality", 90.5.into())] {
        file["exportPresets"][0][key] = Value::clone(&value);
        let before = copies().len();
        fs::write(&path, file.to_string()).unwrap();
        read_settings_file(&path).unwrap();
        read_settings_file(&path).unwrap();
        assert_eq!(copies().len(), before + 1);
        assert!(copies().contains(&file.to_string()));
    }
}

/// The settings of a newer version, after this one saved a theme.
fn saved_here(file: &Value, change: impl FnOnce(&mut Value)) -> Value {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    fs::write(&path, file.to_string()).unwrap();
    let read = || -> Value { serde_json::from_slice(&fs::read(&path).unwrap()).unwrap() };
    let settings = read_settings_from_path(&path).unwrap();
    let migrated = read();
    // The interface gets the settings without what is unknown, and sends them back so.
    let mut sent = serde_json::to_value(&settings).unwrap();
    sent["theme"] = "grey".into();
    change(&mut sent);
    let settings = rapidroom_settings_repair::from_frontend(sent, Some(&settings)).unwrap();
    fs::write(&path, settings_to_disk_json(&settings).unwrap()).unwrap();
    let saved = read();
    assert_eq!(saved["theme"], "grey");
    assert_eq!(migrated.get("futureWork"), file.get("futureWork"));
    saved
}

// #1434: each save dropped what this version doesn't know.
#[test]
fn settings_of_a_newer_version_stay_in_the_file() {
    let future = serde_json::json!({ "keep": [1, { "a": null }] });
    let mut file = serde_json::to_value(AppSettings::default()).unwrap();
    let mut presets = vec![own_preset("first"), own_preset("second")];
    presets[1]["futureFormat"] = future.clone();
    file["exportPresets"] = presets.into();
    file["futureWork"] = future.clone();
    file["workspace"]["futurePanel"] = future.clone();
    file["immich"]["futureAlbum"] = future.clone();
    file["keywordSetsMigratedV1"] = true.into();
    file["keywordSets"] = serde_json::json!([
        { "name": "a", "keywords": [], "futureColor": "red" },
        { "name": "b", "keywords": [], "futureColor": "blue" },
        { "name": "c", "keywords": [] },
    ]);

    let saved = saved_here(&file, |_| ());
    assert_eq!(saved["futureWork"], future);
    assert_eq!(saved["workspace"]["futurePanel"], future);
    assert_eq!(saved["immich"]["futureAlbum"], future);
    assert_eq!(saved["exportPresets"][1]["futureFormat"], future);
    assert!(saved["exportPresets"][0].get("futureFormat").is_none());
    assert_eq!(saved["keywordSets"], file["keywordSets"]);

    // Entries are found again in another order, and what was deleted does not come back.
    let saved = saved_here(&file, |sent| {
        sent["exportPresets"].as_array_mut().unwrap().swap(0, 1);
        sent["keywordSets"].as_array_mut().unwrap().reverse();
    });
    assert_eq!(saved["exportPresets"][0]["futureFormat"], future);
    assert!(saved["exportPresets"][1].get("futureFormat").is_none());
    let colors =
        |saved: &Value| [0, 1, 2].map(|at| saved["keywordSets"][at]["futureColor"].clone());
    assert_eq!(colors(&saved), [Value::Null, "blue".into(), "red".into()]);

    let saved = saved_here(&file, |sent| {
        sent["exportPresets"].as_array_mut().unwrap().remove(1);
        sent["keywordSets"][1]["name"] = "renamed".into();
    });
    assert_eq!(saved["exportPresets"].as_array().unwrap().len(), 1);
    assert!(!saved["exportPresets"].to_string().contains("future"));
    assert_eq!(colors(&saved), ["red".into(), "blue".into(), Value::Null]);

    // Also when something else in the file has to be repaired.
    file["thumbnailSize"] = serde_json::json!({ "not": "a text" });
    assert_eq!(saved_here(&file, |_| ())["futureWork"], future);
}

// #1434: these are not from a newer version.
#[test]
fn removed_settings_stay_removed() {
    use crate::app::rapidroom_settings_unknown::REMOVED;
    let names = setting_names();
    let mut file = serde_json::to_value(AppSettings::default()).unwrap();
    for name in REMOVED {
        assert!(!names.contains(&name), "{name} is a setting again");
        match name.split_once('.') {
            Some((parent, key)) => file[parent][key] = true.into(),
            None => file[name] = true.into(),
        }
    }
    file["comfyuiAddress"] = "127.0.0.1:8188".into();
    file.as_object_mut().unwrap().remove("aiConnectorAddress");
    file["autoLensCorrectionOnNewRaws"] = false.into();
    let saved = saved_here(&file, |_| ());
    for name in REMOVED {
        let pointer = format!("/{}", name.replace('.', "/"));
        assert!(saved.pointer(&pointer).is_none(), "{name}");
    }
    assert!(saved.get("comfyuiAddress").is_none());
    assert_eq!(saved["aiConnectorAddress"], "127.0.0.1:8188");
    assert!(saved.get("autoLensCorrectionOnNewRaws").is_none());
}
