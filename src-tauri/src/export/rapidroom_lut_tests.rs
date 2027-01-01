use super::*;

/// Stands in for a raw's look: a matrix, then a curve that reaches white early.
fn look(color: Vec3) -> Vec3 {
    let mixed = Mat3::from_cols(
        Vec3::new(0.9, 0.05, 0.02),
        Vec3::new(0.08, 0.9, 0.08),
        Vec3::new(0.02, 0.05, 0.9),
    ) * decode(color);
    Vec3::from(
        mixed
            .to_array()
            .map(|v| srgb_encode((2.2 * v / (1.0 + v)).min(1.0))),
    )
}

#[test]
fn the_look_of_a_raw_is_undone() {
    let targets: Vec<Vec3> = grid(9).into_iter().map(look).collect();
    let (colors, _) = undo_look(&targets, true, |colors| {
        Ok(colors.iter().copied().map(look).collect())
    })
    .unwrap();
    for (target, color) in targets.iter().zip(colors) {
        let shown = look(color);
        assert!(
            (shown - *target).abs().max_element() < 1.0e-3,
            "{target} {shown}"
        );
    }
}

#[test]
fn a_finished_picture_stays_as_it_is() {
    let calls = std::cell::Cell::new(0);
    let (colors, _) = undo_look(&grid(9), false, |colors| {
        calls.set(calls.get() + 1);
        Ok(colors.to_vec())
    })
    .unwrap();
    assert_eq!(calls.get(), 1);
    assert_eq!(colors, grid(9));
}

#[test]
fn colours_a_raw_never_shows_are_filled_in() {
    let wanted = grid(5);
    let raised: Vec<Vec3> = wanted.iter().map(|c| c.max(Vec3::splat(0.04))).collect();
    let mut unedited = raised.clone();
    add_missing(&wanted, &raised, &mut unedited);
    for (wanted, got) in wanted.iter().zip(&unedited) {
        assert!((*wanted - *got).abs().max_element() < 1.0e-4);
    }
    let mut grey: Vec<Vec3> = raised.iter().map(|c| Vec3::splat(c.y)).collect();
    add_missing(&wanted, &raised, &mut grey);
    for color in &grey {
        assert!(
            color.max_element() - color.min_element() < 1.0e-4,
            "{color}"
        );
    }
}

#[test]
fn patches_keep_their_colour_and_place() {
    let colors = grid(5);
    for patch in [1, PATCH] {
        let back = patch_colors(&patches(&colors, patch, false), patch, colors.len());
        for (color, back) in colors.iter().zip(back) {
            assert!((*color - back).abs().max_element() < 1.0e-3);
        }
    }
    let cube = String::from_utf8(convert_colors_to_cube_lut(&grid(2), 2)).unwrap();
    // Red changes fastest.
    assert_eq!(cube.lines().nth(4), Some("1.000000 0.000000 0.000000"));
}
