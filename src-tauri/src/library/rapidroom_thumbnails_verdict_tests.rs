
use super::*;

#[test]
fn a_result_from_before_an_edit_is_dropped_once() {
    assert_eq!(
        thumbnail_result_verdict(Some("a"), Some("a"), false),
        ThumbnailVerdict::Emit
    );
    assert_eq!(
        thumbnail_result_verdict(Some("a"), Some("b"), false),
        ThumbnailVerdict::Requeue
    );
    assert_eq!(
        thumbnail_result_verdict(Some("a"), None, false),
        ThumbnailVerdict::Requeue
    );
    assert_eq!(
        thumbnail_result_verdict(Some("a"), Some("b"), true),
        ThumbnailVerdict::Emit
    );
}
