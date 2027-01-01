use super::*;
use crate::merge::frame_order_tests::{assert_same_in_any_order, photos};

#[test]
fn a_focus_stack_is_the_same_whichever_photo_is_ready_first() {
    let dir = tempfile::tempdir().unwrap();
    let paths = photos(dir.path());
    assert_same_in_any_order(|context| {
        let mut session = build_session(&paths, context).unwrap();
        session
            .render(&serde_json::json!({ "method": "detail" }), context)
            .unwrap()
            .image
    });
}
