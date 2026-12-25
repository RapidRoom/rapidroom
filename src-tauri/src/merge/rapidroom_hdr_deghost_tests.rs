use super::*;

const SIZE: (usize, usize) = (320, 240);
const BACKGROUND: f32 = 0.04;
const OBJECT: f32 = 0.12;
/// Where the moving object is in each photo (left edge); its rows are the same.
const OBJECT_AT: [usize; 3] = [40, 140, 240];
const EXPOSURES: [f64; 3] = [0.25, 1.0, 4.0];

/// A bracket of three photos, 2 EV apart, with an object that moves between them.
fn bracket() -> HdrSession {
    let (width, height) = SIZE;
    let loaded = (0..3)
        .map(|index| {
            let mut image = Raster::new(width, height, 3);
            for y in 0..height {
                for x in 0..width {
                    let texture = ((x * 7 + y * 13) % 11) as f32 * 0.0005;
                    let radiance = if y < 12 {
                        5.0
                    } else if (100..140).contains(&y)
                        && (OBJECT_AT[index]..OBJECT_AT[index] + 40).contains(&x)
                    {
                        OBJECT
                    } else {
                        BACKGROUND + texture
                    };
                    let value = (radiance * EXPOSURES[index] as f32).min(1.0);
                    image.data[(y * width + x) * 3..][..3].fill(value);
                }
            }
            Loaded {
                path: format!("/photos/{index}.arw"),
                exif_exposure: Some(EXPOSURES[index]),
                detection: map_pixels(&image, 1, |p, o| o[0] = p[0]),
                preview: image,
                width,
                height,
            }
        })
        .collect();
    let (mut frames, sources, reference, unaligned) = align_frames(loaded, EXPOSURES.to_vec());
    let mut retune = Retune::new(&frames, sources, reference);
    let (merge, merged_preview) =
        retune.merge(&mut frames, reference, width, Deghost::default().tuning());
    HdrSession {
        frames,
        reference,
        merge,
        rendition: Rendition::Scene {
            exposure: 0.0,
            agx: true,
        },
        width,
        height,
        unaligned,
        name_source: String::new(),
        merged_preview,
        retune,
    }
}

fn set(session: &mut HdrSession, deghost: Deghost, reference: Option<usize>) {
    session.retune(&HdrSettings {
        deghost,
        reference: reference.map(|index| format!("/photos/{index}.arw")),
        ..Default::default()
    });
}

/// Brightness in the middle of the places the object was at in each photo.
fn at_objects(session: &HdrSession) -> [f32; 3] {
    OBJECT_AT.map(|x| session.merged_preview.get(x + 20, 120, 1))
}

fn near(value: f32, expected: f32) -> bool {
    (value / expected - 1.0).abs() < 0.1
}

#[test]
fn medium_is_the_automatic_merge_also_after_other_choices() {
    // Upstream's constants: changing them changes every default HDR merge.
    let upstream = GhostTuning {
        threshold: 0.25,
        spread: 4,
        follow: true,
    };
    assert_eq!(Deghost::default().tuning(), Some(upstream));

    let automatic = bracket();
    let mut session = bracket();
    set(&mut session, Deghost::High, Some(0));
    assert_ne!(session.merged_preview.data, automatic.merged_preview.data);
    set(&mut session, Deghost::Medium, None);
    assert_eq!(session.merged_preview.data, automatic.merged_preview.data);
    assert_eq!(
        session.ghost_areas().unwrap().data,
        automatic.ghost_areas().unwrap().data
    );
}

#[test]
fn off_doubles_a_moving_object_and_high_takes_it_from_one_photo() {
    let mut session = bracket();
    set(&mut session, Deghost::Off, None);
    assert!(session.ghost_areas().is_none());
    let [_, middle, bright] = at_objects(&session);
    assert!(middle < 0.7 * OBJECT, "the object is see-through: {middle}");
    assert!(bright > 1.3 * BACKGROUND, "and shows twice: {bright}");

    set(&mut session, Deghost::High, None);
    let [dark, middle, bright] = at_objects(&session);
    assert!(near(middle, OBJECT), "{middle}");
    assert!(near(dark, 0.042) && near(bright, 0.042), "{dark} {bright}");
}

#[test]
fn another_reference_photo_moves_the_object_but_keeps_the_brightness() {
    let mut session = bracket();
    set(&mut session, Deghost::High, Some(2));
    let [dark, middle, bright] = at_objects(&session);
    assert!(near(bright, OBJECT), "{bright}");
    assert!(near(dark, 0.042) && near(middle, 0.042), "{dark} {middle}");
    assert_eq!(session.bracket()[2].ev, 2.0);
}

#[test]
fn the_overlay_marks_exactly_the_masks() {
    let session = bracket();
    let Merge::Radiance { masks, .. } = &session.merge else {
        panic!("raws are merged as radiance")
    };
    let display = RgbImage::from_pixel(SIZE.0 as u32, SIZE.1 as u32, image::Rgb([0, 0, 0]));
    let shown = tinted(&display, &session.ghost_areas().unwrap());
    let mut marked = 0;
    for (i, pixel) in shown.pixels().enumerate() {
        let mask = masks.iter().flatten().fold(0.0f32, |m, k| m.max(k.data[i]));
        assert_eq!(pixel.0[0], (255.0 * OVERLAY_OPACITY * mask).round() as u8);
        marked += usize::from(mask > 0.5);
    }
    assert!(marked > 2 * 40 * 40, "both misplaced copies: {marked}");
}
