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
    let (colors, shown) = undo_look(&targets, true, |colors| {
        Ok(colors.iter().copied().map(look).collect())
    })
    .unwrap();
    for ((target, color), shown) in targets.iter().zip(&colors).zip(&shown) {
        assert!(
            (*target - *shown).abs().max_element() < 1.0e-3,
            "{target} {shown}"
        );
        assert!((look(*color) - *target).abs().max_element() < 1.0e-3);
    }
}

#[test]
fn a_finished_picture_is_only_converted() {
    let calls = std::cell::Cell::new(0);
    let from_working = srgb_to_working().inverse();
    let (colors, _) = undo_look(&grid(9), false, |colors| {
        calls.set(calls.get() + 1);
        Ok(colors
            .iter()
            .map(|c| encode(from_working * decode(*c)))
            .collect())
    })
    .unwrap();
    assert!(calls.get() <= 2, "{}", calls.get());
    // (200, 130, 100) in sRGB is less saturated in the wide working space.
    let skin = encode(srgb_to_working() * decode(Vec3::new(200.0, 130.0, 100.0) / 255.0));
    assert!(skin.x * 255.0 < 185.0 && skin.z * 255.0 > 103.0, "{skin}");
    assert_eq!(colors[0], Vec3::ZERO);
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
