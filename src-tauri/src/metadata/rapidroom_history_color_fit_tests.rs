//! The mark for how strong colours are made to fit (#1172) goes back and forth with History.
use super::*;
use crate::adjustments::develop_defaults::with_factory_settings;
use crate::render::adjustment_utils::default_adjustments;
use crate::render::rapidroom_color_fit::{COLOR_FIT_VERSION, color_fit_version};
use serde_json::json;

const RAW: &str = "/photos/a.ARW";

fn step(before: &Value, after: &Value) -> Step {
    Step {
        id: "h1".into(),
        version: SIDECAR_VERSION,
        changes: diff(Path::new(RAW), before, after),
        ..Default::default()
    }
}

#[test]
fn undoing_the_reset_of_an_older_edit_brings_its_picture_back() {
    let test = || {
        let older = json!({ "baselineExposure": true, "exposure": 1.0 });
        let reset = Value::Null;
        assert_eq!(color_fit_version(&older), 0);
        assert_eq!(color_fit_version(&reset), COLOR_FIT_VERSION);
        let steps = [step(&older, &reset)];
        let back = state_after(&reset, &steps, &Blobs::new(), ORIGIN).unwrap();
        assert_eq!(back["exposure"], 1.0);
        assert_eq!(color_fit_version(&back), 0);
    };
    test();
    with_factory_settings(test);
}

#[test]
fn going_back_to_the_start_keeps_a_new_photo_new() {
    let test = || {
        let mut edited = default_adjustments(Path::new(RAW));
        edited["exposure"] = json!(1.0);
        let steps = [step(&Value::Null, &edited)];
        let start = state_after(&edited, &steps, &Blobs::new(), ORIGIN).unwrap();
        assert_eq!(color_fit_version(&start), COLOR_FIT_VERSION);
        assert_eq!(
            color_fit_version(&state_after(&edited, &steps, &Blobs::new(), "h1").unwrap()),
            COLOR_FIT_VERSION
        );
    };
    test();
    with_factory_settings(test);
}

#[test]
fn an_edit_of_an_older_photo_never_changes_the_mark() {
    let before = json!({ "baselineExposure": true, "exposure": 1.0 });
    let after = json!({ "baselineExposure": true, "exposure": 0.5 });
    let steps = [step(&before, &after)];
    assert_eq!(steps[0].changes.len(), 1);
    let back = state_after(&after, &steps, &Blobs::new(), ORIGIN).unwrap();
    assert_eq!(back, before);
}
