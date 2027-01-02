use super::*;
use serde_json::json;

/// A photo for one test only: they run at the same time and share the list.
fn photo() -> (String, PathBuf) {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let number = NEXT.fetch_add(1, Ordering::Relaxed);
    let path = format!("/photos/arrived-{number}.ARW");
    let sidecar = crate::library::sidecars::parse_virtual_path(&path).1;
    (path, sidecar)
}

/// What a save writes that was sent with `own`, when Auto changed the photo before its turn.
fn saved(own: Value, before: Value, after: Value) -> Value {
    let (path, sidecar) = photo();
    let save = ArrivedSave::new(&path, None);
    note_written(&sidecar, &before, &after);
    let mut own = own;
    save.take_written(&mut own);
    own
}

#[test]
fn a_save_keeps_its_own_edit_and_takes_what_auto_wrote() {
    assert_eq!(
        saved(
            json!({"exposure": 1, "contrast": 20, "highlights": 0}),
            json!({"exposure": 1.0, "contrast": 0}),
            json!({"exposure": 0.5, "contrast": 8, "highlights": -30}),
        ),
        json!({"exposure": 0.5, "contrast": 20, "highlights": -30})
    );
}

#[test]
fn a_photo_without_a_recipe_had_the_default_values() {
    assert_eq!(
        saved(
            json!({"exposure": 0, "contrast": 20}),
            Value::Null,
            json!({"exposure": 0.5, "contrast": 8}),
        ),
        json!({"exposure": 0.5, "contrast": 20})
    );
}

#[test]
fn the_frame_stays_together() {
    let before = json!({"rotation": 0, "crop": null, "exposure": 0});
    let after = json!({"rotation": 3, "crop": {"x": 5}, "exposure": 0});
    let turned = json!({"rotation": 0, "crop": null, "flipHorizontal": true, "exposure": 1});
    assert_eq!(saved(turned.clone(), before.clone(), after.clone()), turned);
    let lighter = json!({"rotation": 0, "crop": null, "exposure": 1});
    assert_eq!(
        saved(lighter, before, after),
        json!({"rotation": 3, "crop": {"x": 5}, "exposure": 1})
    );
}

/// The save is newer than Auto, also when it only takes something away. Auto wrote a brighter photo
/// and a straightened frame; both masks are in the file that it read.
#[test]
fn what_the_user_removed_while_auto_worked_stays_removed() {
    let crop = json!({"x": 5, "y": 5, "width": 50, "height": 40, "unit": "%"});
    let before = json!({
        "exposure": 1.5, "contrast": 20, "rotation": 2, "crop": crop,
        "masks": [{"id": "sky"}, {"id": "face"}],
    });
    let mut after = before.clone();
    after["exposure"] = json!(0.5);
    after["contrast"] = json!(8);
    after["rotation"] = json!(3);
    after["crop"] = json!({"x": 9, "y": 9, "width": 40, "height": 30, "unit": "px"});
    for (key, removed) in [
        ("contrast", json!(0)),
        ("masks", json!([{"id": "sky"}])),
        ("masks", json!([])),
        ("crop", Value::Null),
        ("rotation", json!(0)),
    ] {
        let mut own = before.clone();
        own[key] = removed.clone();
        let saved = saved(own, before.clone(), after.clone());
        assert_eq!(saved[key], removed, "{key}");
        assert_eq!(saved["exposure"], 0.5, "{key}");
    }
}

#[test]
fn a_tool_that_the_user_switched_off_stays_off() {
    assert_eq!(
        saved(
            json!({"activeTools": {"basic": false, "colorPresence": false}}),
            json!({"activeTools": {"basic": false, "colorPresence": true}}),
            json!({"activeTools": {"basic": true, "colorPresence": true}}),
        ),
        json!({"activeTools": {"basic": true, "colorPresence": false}})
    );
}

#[test]
fn only_a_waiting_save_of_this_photo_takes_it() {
    let own = json!({"exposure": 1});
    let (path, sidecar) = photo();
    let note = || note_written(&sidecar, &own, &json!({"exposure": 2}));
    let other = ArrivedSave::new(&photo().0, None);
    let ended = ArrivedSave::new(&path, None);
    let id = ended.0;
    drop(ended);
    note();
    let later = ArrivedSave::new(&path, None);
    for save in [&other, &later] {
        let mut sent = own.clone();
        save.take_written(&mut sent);
        assert_eq!(sent, own);
    }
    assert!(entries().iter().all(|entry| entry.id != id));
}

#[test]
fn a_save_with_a_reset_in_it_stays_as_it_is() {
    let (path, sidecar) = photo();
    let save = ArrivedSave::new(&path, Some(true));
    let before = json!({"exposure": 1, "contrast": 0});
    note_written(&sidecar, &before, &json!({"exposure": 2, "contrast": 8}));
    let mut own = json!({"exposure": 0, "contrast": 0});
    save.take_written(&mut own);
    assert_eq!(own, json!({"exposure": 0, "contrast": 0}));
}

/// Auto can have thousands of photos before it, each with masks of megabytes.
#[test]
fn a_photo_that_auto_has_not_reached_keeps_no_large_masks_here() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.ARW").to_string_lossy().into_owned();
    let sidecar = crate::library::sidecars::parse_virtual_path(&path).1;
    let mask = json!([{"id": "sky", "maskData": "x".repeat(1_000_000)}]);
    let recipe = json!({"exposure": 0.5, "masks": mask});
    std::fs::write(&sidecar, json!({"adjustments": recipe}).to_string()).unwrap();
    let auto = AutoCommand::new(std::slice::from_ref(&path));
    note_newer(&sidecar, None).unwrap();
    note_given(&sidecar, Some(vec!["exposure".into()]), &recipe);
    let running = running();
    let photo = &running.iter().find(|one| one.id == auto.0).unwrap().photos[&sidecar];
    let kept = [photo.before.as_ref().unwrap(), &photo.given[0].recipe];
    assert!(kept.iter().all(|recipe| recipe.to_string().len() < 1000));
    drop(running);
}
