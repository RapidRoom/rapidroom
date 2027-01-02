use super::*;
use serde_json::json;

const PHOTO: &str = "/photos/arrived.ARW";

fn sidecar() -> PathBuf {
    crate::library::sidecars::parse_virtual_path(PHOTO).1
}

/// What a save writes that was sent with `own`, when Auto changed the photo before its turn.
fn saved(own: Value, before: Value, after: Value) -> Value {
    let save = ArrivedSave::new(PHOTO, None);
    note_written(&sidecar(), &before, &after);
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
    let note = || note_written(&sidecar(), &own, &json!({"exposure": 2}));
    let other = ArrivedSave::new("/photos/arrived-other.ARW", None);
    let ended = ArrivedSave::new(PHOTO, None);
    let id = ended.0;
    drop(ended);
    note();
    let later = ArrivedSave::new(PHOTO, None);
    for save in [&other, &later] {
        let mut sent = own.clone();
        save.take_written(&mut sent);
        assert_eq!(sent, own);
    }
    assert!(entries().iter().all(|entry| entry.id != id));
}

#[test]
fn a_save_with_a_reset_in_it_stays_as_it_is() {
    let save = ArrivedSave::new(PHOTO, Some(true));
    let before = json!({"exposure": 1, "contrast": 0});
    note_written(&sidecar(), &before, &json!({"exposure": 2, "contrast": 8}));
    let mut own = json!({"exposure": 0, "contrast": 0});
    save.take_written(&mut own);
    assert_eq!(own, json!({"exposure": 0, "contrast": 0}));
}
