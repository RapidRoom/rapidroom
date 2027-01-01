//! What a stored listing keeps for an unchanged photo. An update that works one of these values out
//! differently has to raise `LISTED_VALUES`, or the old value stays (#1071).
use super::*;

const PLAIN: &str = r#"{"version":1,"adjustments":{"exposure":0.5}}"#;
const CAMERA_LOOK: &str =
    r#"{"version":1,"adjustments":{"exposure":0.5,"toneMapper":"agx","cameraMatch":true}}"#;
const RATED: &str = r#"{"version":1,"rating":4,"flag":"pick","tags":["color:red","user:Kyoto"],
    "adjustments":{"exposure":0.5,"aiDenoiseEnabled":true}}"#;

#[test]
fn stored_values_change_only_together_with_their_version() {
    let _catalog = index::rapidroom_tests::catalog_guard();
    index::set_edit_context(&AppSettings::default());
    let stamp = Stamp {
        size: 1000,
        mtime: 1_700_000_000_000_000_000,
    };
    let row = |name: &str, sidecar: Option<&str>| {
        let path = format!("/photos/{name}");
        let metadata = sidecar.map(|s| crate::metadata::sidecar::parse_sidecar(s).unwrap());
        let key = index::thumbnail_key(&path, stamp, metadata.as_ref());
        let facts = metadata
            .map(|m| index::sidecar_row(&m, Path::new(&path), Some(stamp)).facts)
            .unwrap_or_default();
        format!(
            "{name} {} {} {:?} {:?} {:?} {} {}",
            &key[..12],
            facts.rating,
            facts.flag,
            facts.label,
            facts.keywords,
            facts.edited,
            facts.ai_adjustments.is_some(),
        )
    };
    let values = [
        row("raw.ARW", None),
        row("raw.ARW", Some(PLAIN)),
        row("raw.ARW", Some(CAMERA_LOOK)),
        row("raw.ARW", Some(RATED)),
        row("photo.jpg", None),
        row("photo.png", None),
        row("photo.tif", None),
    ];
    let expected = [
        "raw.ARW 776c4b32d6f3 0 None None [] false false",
        "raw.ARW 5b8af800ee03 0 None None [] true false",
        "raw.ARW 795639ee8ff2 0 None None [] true false",
        r#"raw.ARW b098ac618885 4 Some(Pick) Some("red") [["Kyoto"]] true true"#,
        "photo.jpg 40ea2df605d9 0 None None [] false false",
        "photo.png 18bec8e691dc 0 None None [] false false",
        "photo.tif 48a6692943cf 0 None None [] false false",
    ];
    assert_eq!(
        (LISTED_VALUES, values.each_ref().map(String::as_str)),
        (2, expected),
        "raise LISTED_VALUES, then put the new values here"
    );
}
