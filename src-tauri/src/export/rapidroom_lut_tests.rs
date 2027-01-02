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
fn a_blue_sky_is_found_past_the_flat_end_of_the_look() {
    // A phone's look: blue takes so much red away that red starts at black.
    let look = |color: Vec3| {
        let mixed = Mat3::from_cols(
            Vec3::new(1.57, 0.14, 0.11),
            Vec3::new(-0.12, 1.46, 0.13),
            Vec3::new(-0.45, -0.6, 0.76),
        ) * decode(color);
        encode(mixed.clamp(Vec3::ZERO, Vec3::ONE))
    };
    let (deep, pale) = (Vec3::new(0.09, 0.17, 0.42), Vec3::new(0.72, 0.80, 0.92));
    let sources = [0.3, 0.5, 0.9]
        .into_iter()
        .flat_map(|light| (0..33).map(move |i| encode(deep.lerp(pale, i as f32 / 32.0) * light)));
    let targets: Vec<Vec3> = sources.map(look).collect();
    let (_, shown) = undo_look(&targets, true, |colors| {
        Ok(colors.iter().copied().map(look).collect())
    })
    .unwrap();
    let missed = targets
        .iter()
        .zip(shown)
        .filter(|(target, shown)| (*shown - **target).abs().max_element() > 1.0 / 255.0)
        .count();
    // 32 of the 99 when the search starts from the strong colour itself.
    assert!(missed <= 3, "{missed}");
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

/// The renderer's part, for an edit that turns the tones round. The raw's look never gives a dark
/// or a very strong colour.
fn stand_in(
    json: &Value,
    source: &RenderSource,
    adjustments: AllAdjustments,
) -> Result<DynamicImage, String> {
    let edited = json.get("curves").is_some();
    let space = match edited {
        true => OutputColorSpace::Srgb,
        false => OutputColorSpace::Rec2020,
    };
    let output = crate::render::color_space::OutputTransform::fitted(space, None);
    let mut image = source.image().unwrap().to_rgb32f();
    for pixel in image.pixels_mut() {
        let mut color = Vec3::from(pixel.0);
        if adjustments.global.is_raw_image == 1 {
            color = look(encode(color)).max(Vec3::splat(0.1));
        }
        if edited {
            color = Vec3::ONE - color;
        }
        pixel.0 = output
            .apply_srgb_encoded(color.to_array())
            .map(|v| output.curve.encode(srgb_decode(v)));
    }
    Ok(DynamicImage::ImageRgb32F(image))
}

#[test]
fn colours_a_raw_never_shows_get_the_edit_too() {
    let json = serde_json::json!({"curves": {"luma": [{"x": 0, "y": 255}, {"x": 255, "y": 0}]}});
    let lut = |is_raw| {
        lut_colors(
            &json,
            is_raw,
            AsShot::reference(),
            Default::default(),
            PhotoTone([0.0; 4]),
            stand_in,
        )
        .unwrap()
    };
    for (i, (raw, finished)) in lut(true).iter().zip(lut(false)).enumerate() {
        assert!(
            (*raw - finished).abs().max_element() < 2.0 / 255.0,
            "{i}: {raw} {finished}"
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
