use super::*;
use crate::render::uniforms::MAX_MASKS;

/// The photo itself is rendered with the first 32 masks. Exporting the masks one by one went on
/// past them and ended the export.
#[test]
fn masks_past_the_last_one_that_is_rendered_end_the_export_of_masks() {
    let all = AllAdjustments {
        mask_count: MAX_MASKS as u32,
        ..Default::default()
    };
    let last = build_single_mask_adjustments(&all, MAX_MASKS - 1).unwrap();
    assert_eq!(last.mask_count, 1);
    assert!(build_single_mask_adjustments(&all, MAX_MASKS).is_none());
}
