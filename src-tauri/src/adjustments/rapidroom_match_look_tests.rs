use super::*;

/// A picture with every level up to `top`, in a light of this colour, and a few strong colours.
fn scene(top: f32, light: [f32; 3], strong: f32) -> Vec<Vec3> {
    (0..4000)
        .map(|i| {
            let grey = top * (i % 200) as f32 / 199.0;
            let paint = match i % 5 {
                0 => Vec3::new(1.0, 1.0 - strong, 1.0 - strong),
                1 => Vec3::new(1.0 - strong, 1.0 - strong * 0.5, 1.0),
                2 => Vec3::new(1.0 - strong, 1.0, 1.0 - strong),
                _ => Vec3::ONE,
            };
            (paint * Vec3::from_array(light) * grey).clamp(Vec3::ZERO, Vec3::ONE)
        })
        .collect()
}

const WHITE: [f32; 3] = [1.0, 1.0, 1.0];

/// Every pair of: day, night, dim, orange light, blue light, green light, nearly grey, all black,
/// all white, one strong colour.
fn pictures() -> Vec<Vec<Vec3>> {
    vec![
        scene(1.0, WHITE, 0.4),
        scene(0.25, WHITE, 0.4),
        scene(0.6, [1.0, 0.9, 0.8], 0.2),
        scene(0.9, [1.0, 0.6, 0.2], 0.3),
        scene(0.8, [0.4, 0.7, 1.0], 0.3),
        scene(0.8, [0.5, 1.0, 0.5], 0.3),
        scene(1.0, WHITE, 0.01),
        vec![Vec3::ZERO; 4000],
        vec![Vec3::ONE; 4000],
        vec![Vec3::new(0.9, 0.05, 0.02); 4000],
    ]
}

fn mean(picture: &[Vec3]) -> Vec3 {
    picture.iter().copied().sum::<Vec3>() / picture.len() as f32
}

#[test]
fn every_look_is_calm_whatever_the_two_pictures_are() {
    for (a, photo) in pictures().iter().enumerate() {
        for (b, reference) in pictures().iter().enumerate() {
            let look = match_look(photo, reference, true);
            for points in [&look.luma, &look.rgb[0], &look.rgb[1], &look.rgb[2]] {
                assert_eq!(points[0], (0.0, 0.0), "{a} {b}: black stays black");
                assert_eq!(points[8], (255.0, 255.0), "{a} {b}: white stays white");
                assert!(
                    points.windows(2).all(|p| p[0].1 < p[1].1),
                    "{a} {b}: rising {points:?}"
                );
            }
            let steepest = (1..256)
                .map(|x| curve_at(&look.luma, x as f32) - curve_at(&look.luma, x as f32 - 1.0))
                .fold(0.0, f32::max);
            assert!(steepest <= 3.0, "{a} {b}: steep {steepest}");
            assert!(look.keeps_skin(), "{a} {b}: skin");
            for i in 0..KNOTS.len() {
                let shift = Vec3::from_array(look.rgb.map(|points| points[i].1 - points[i].0));
                assert!(
                    shift.abs().max_element() <= COLOR_LIMIT + 0.5,
                    "{a} {b}: {shift}"
                );
                assert!(shift.dot(LUMA).abs() <= 3.0, "{a} {b}: brighter {shift}");
            }
            assert!((-80.0..=0.0).contains(&look.saturation), "{a} {b}");
        }
    }
}

#[test]
fn the_same_picture_changes_nothing() {
    for photo in &pictures()[..7] {
        let look = match_look(photo, photo, true);
        for points in [&look.luma, &look.rgb[0], &look.rgb[1], &look.rgb[2]] {
            assert!(
                points.iter().all(|(x, y)| (x - y).abs() <= 1.0),
                "{points:?}"
            );
        }
        assert!(look.saturation.abs() <= 1.0, "{}", look.saturation);
    }
}

#[test]
fn light_and_colour_go_towards_the_reference() {
    let day = scene(0.8, WHITE, 0.3);
    let night = scene(0.3, WHITE, 0.3);
    let warm = scene(0.8, [1.0, 0.8, 0.55], 0.3);
    let darker = match_look(&day, &night, true).apply_all(&day);
    assert!(mean(&darker).y < mean(&day).y - 0.08);
    let brighter = match_look(&night, &day, true).apply_all(&night);
    assert!(mean(&brighter).y > mean(&night).y + 0.05);
    let (before, after) = (
        mean(&day),
        mean(&match_look(&day, &warm, true).apply_all(&day)),
    );
    assert!(after.x - after.z > before.x - before.z + 0.02, "{after}");
}

#[test]
fn a_black_and_white_reference_takes_most_of_the_colour() {
    let photo = scene(0.9, WHITE, 0.5);
    let grey = scene(0.9, WHITE, 0.0);
    assert!(match_look(&photo, &grey, true).saturation <= -40.0);
    let dull = scene(0.9, WHITE, 0.15);
    assert!(match_look(&photo, &dull, true).saturation >= -10.0);
}

#[test]
fn a_black_and_white_photo_gets_only_the_light() {
    let look = match_look(&scene(0.9, WHITE, 0.0), &pictures()[3], false);
    assert_eq!(look.rgb, [STRAIGHT; 3]);
    assert_eq!(look.saturation, 0.0);
    assert_ne!(look.luma, STRAIGHT);
}

#[test]
fn a_strongly_coloured_thing_is_not_the_light() {
    let photo = scene(0.8, WHITE, 0.1);
    let mut sign = photo.clone();
    for color in sign.iter_mut().step_by(4) {
        *color = Vec3::new(0.95, 0.05, 0.05);
    }
    let look = match_look(&photo, &sign, true);
    let furthest = look.rgb[0].iter().map(|(x, y)| y - x).fold(0.0, f32::max);
    assert!(furthest <= 8.0, "{:?}", look.rgb[0]);
}
