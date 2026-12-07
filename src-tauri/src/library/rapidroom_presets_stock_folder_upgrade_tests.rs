
use super::*;

// Sanitized older-converter values, not an export of a user's library.
const OLDER: &[u8] =
    include_bytes!("../../../rapidroom/validation/fixtures/presets-stock-older.json");

fn upgraded_library(path: &Path) {
    fs::write(path, OLDER).unwrap();
    fs::write(path.with_file_name(".rapidroom-styles-v1"), "1\n").unwrap();
    fs::write(
        path.with_file_name(".rapidroom-styles-replacement-v1"),
        "1\n",
    )
    .unwrap();
}

#[test]
fn saving_backs_up_a_preset_library_that_no_longer_parses() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("presets.json");
    let original = br#"[{"preset":{"id":1}}]"#;
    fs::write(&path, original).unwrap();

    save_presets_at(&path, &[]).unwrap();

    let backups: Vec<_> = fs::read_dir(dir.path())
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("presets.json.bak-")
        })
        .collect();
    assert_eq!(backups.len(), 1);
    assert_eq!(fs::read(&backups[0]).unwrap(), original);
    assert_eq!(
        serde_json::from_slice::<Value>(&fs::read(&path).unwrap()).unwrap(),
        serde_json::json!([])
    );
}

#[test]
fn older_library_upgrade_backs_up_exact_bytes_and_keeps_user_items_on_disk() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("presets.json");
    upgraded_library(&path);
    let first_backup = path.with_file_name(format!(
        "presets.json.bak-{}",
        Utc::now().format("%Y-%m-%d")
    ));
    fs::write(&first_backup, b"earlier backup").unwrap();
    let older: Vec<Value> = serde_json::from_slice(OLDER).unwrap();
    load_presets_at(&path).unwrap();
    let expected = &older[3..];
    let actual: Vec<Value> = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(
        actual, expected,
        "mixed/moved/renamed/user items and unknown fields survive"
    );
    assert_eq!(fs::read(&first_backup).unwrap(), b"earlier backup");
    let backups: Vec<_> = fs::read_dir(dir.path())
        .unwrap()
        .map(|p| p.unwrap().path())
        .filter(|p| {
            p.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("presets.json.bak-")
        })
        .collect();
    assert_eq!(backups.len(), 2);
    assert!(backups.iter().any(|p| fs::read(p).unwrap() == OLDER));
    assert!(
        path.with_file_name(".rapidroom-styles-replacement-v2")
            .is_file()
    );
    let migrated = fs::read(&path).unwrap();
    load_presets_at(&path).unwrap();
    assert_eq!(fs::read(&path).unwrap(), migrated);
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 6);
    fs::remove_file(&path).unwrap();
    assert!(
        load_presets_at(&path).unwrap().is_empty(),
        "deleted Styles stay deleted"
    );
}

#[test]
fn first_upgrade_keeps_mixed_items_and_seeds_only_twenty_colour_styles() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("presets.json");
    fs::write(&path, OLDER).unwrap();
    let loaded = load_presets_at(&path).unwrap();
    let older: Vec<Value> = serde_json::from_slice(OLDER).unwrap();
    let saved: Vec<Value> = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    // The fixture's renamed Style has a deliberately older ID, so the
    // complete current pack is seeded ahead of the five retained items.
    assert_eq!(loaded.len(), 25);
    assert_eq!(&saved[20..], &older[3..]);
    assert!(saved[..20].iter().all(|item| item.get("preset").is_some()));
    assert!(loaded[..20].iter().all(|item| match item {
        PresetItem::Preset(p) => p.adjustments.get("monochrome") != Some(&Value::Bool(true)),
        _ => false,
    }));
}

#[test]
fn user_uuid_named_cool_keeps_the_whole_original_color_folder() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("presets.json");
    upgraded_library(&path);
    let mut older: Vec<Value> = serde_json::from_slice(OLDER).unwrap();
    // Same ID shape and name as the GUI's addPreset("Cool", stockColor).
    older[1]["folder"]["children"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!({
            "id": "8f9ab237-4a89-49a2-9baa-c84c482f65c3", "name": "Cool",
            "adjustments": {"contrast": 42}, "favorite": true
        }));
    let bytes = serde_json::to_vec_pretty(&older).unwrap();
    fs::write(&path, &bytes).unwrap();
    load_presets_at(&path).unwrap();
    let saved: Vec<Value> = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let mut expected = vec![older[1].clone()];
    expected.extend_from_slice(&older[3..]);
    assert_eq!(
        saved, expected,
        "same-name user preset and all stock siblings survive"
    );
    assert!(
        fs::read_dir(dir.path())
            .unwrap()
            .map(|p| p.unwrap().path())
            .filter(|p| p
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("presets.json.bak-"))
            .any(|p| fs::read(p).unwrap() == bytes)
    );
}

#[test]
fn stock_moved_between_original_groups_is_retained() {
    let mut library: Vec<Value> = serde_json::from_slice(OLDER).unwrap();
    library[2]["folder"]["children"][0]["id"] =
        Value::String("rapidroom-starter:Curve/Lighten.xmp".into());
    library[2]["folder"]["children"][0]["name"] = Value::String("Light".into());
    let moved = library[2].clone();
    crate::library::starter_presets::retire_legacy_stock_folders(&mut library).unwrap();
    assert!(library.contains(&moved));
}

#[test]
fn malformed_library_is_neither_backed_up_nor_marked_complete() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("presets.json");
    fs::write(&path, b"[broken").unwrap();
    assert!(load_presets_at(&path).is_err());
    assert_eq!(fs::read(&path).unwrap(), b"[broken");
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[cfg(unix)]
#[test]
fn failed_backup_leaves_library_and_markers_unchanged() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("presets.json");
    upgraded_library(&path);
    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o500)).unwrap();
    let result = load_presets_at(&path);
    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
    assert!(result.is_err());
    assert_eq!(fs::read(&path).unwrap(), OLDER);
    assert!(
        !path
            .with_file_name(".rapidroom-styles-replacement-v2")
            .exists()
    );
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 3);
}
