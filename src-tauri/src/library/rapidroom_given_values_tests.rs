use super::*;
use crate::metadata::rapidroom_sidecar::{apply_user_flag, apply_user_rating};
use crate::metadata::sidecar::ImageFlag;

fn photo(rating: u8, flag: Option<ImageFlag>, label: &str) -> ImageMetadata {
    let mut photo = ImageMetadata::default();
    apply_user_rating(&mut photo, rating);
    apply_user_flag(&mut photo, flag);
    photo.set_legacy_tags(vec![format!("color:{label}"), "user:Sea".into()]);
    photo
}

fn after_import(path: &str) -> (u8, Option<ImageFlag>, Vec<String>) {
    let mut imported = photo(3, Some(ImageFlag::Reject), "blue");
    keep(path, &photo(5, Some(ImageFlag::Pick), "red"), &mut imported);
    let tags = imported.legacy_tags().unwrap();
    (imported.rating, imported.flag, tags)
}

#[test]
fn only_what_is_given_during_an_import_wins_over_it() {
    let paths = |name: &str| [format!("/given/{name}")];
    let tags = |label: &str| vec![format!("color:{label}"), "user:Sea".to_string()];
    let (pick, reject) = (Some(ImageFlag::Pick), Some(ImageFlag::Reject));
    let sorted = |(rating, flag, mut tags): (u8, Option<ImageFlag>, Vec<String>)| {
        tags.sort();
        (rating, flag, tags)
    };

    note(Value::Rating, &paths("before"));
    let import = import_begins();
    note(Value::Rating, &paths("rated"));
    note(Value::Flag, &paths("flagged"));
    note(Value::Label, &paths("labelled"));
    for (name, kept) in [
        ("before", (3, reject, tags("blue"))),
        ("untouched", (3, reject, tags("blue"))),
        ("rated", (5, pick, tags("blue"))),
        ("flagged", (3, pick, tags("blue"))),
        ("labelled", (3, reject, tags("red"))),
    ] {
        assert_eq!(
            sorted(after_import(&format!("/given/{name}"))),
            kept,
            "{name}"
        );
    }

    // The photo gets another name before the import comes to it.
    crate::library::rapidroom_moved_photos::note(&[("/given/rated".into(), "/given/new".into())]);
    assert_eq!(after_import("/given/new").0, 5);
    assert_eq!(after_import("/given/rated").0, 3);
    drop(import);
}
