
use super::*;
use serde_json::json;

fn metadata(adjustments: Value) -> ImageMetadata {
    ImageMetadata {
        adjustments,
        ..Default::default()
    }
}

#[test]
fn legacy_rating_is_removed_from_adjustments() {
    let mut meta = metadata(json!({ "baselineExposure": true, "rating": 3, "exposure": 0.5 }));
    assert!(remove_legacy_rating(&mut meta));
    assert_eq!(
        meta.adjustments,
        json!({ "baselineExposure": true, "exposure": 0.5 })
    );

    let mut rating_only = metadata(json!({ "rating": 4 }));
    assert!(remove_legacy_rating(&mut rating_only));
    assert!(rating_only.adjustments.is_null());

    let mut untouched = metadata(json!({ "exposure": 0.5 }));
    assert!(!remove_legacy_rating(&mut untouched));
    assert!(!remove_legacy_rating(&mut metadata(Value::Null)));
}
