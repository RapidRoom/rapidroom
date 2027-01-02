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
                iso: 100.0,
                f_number: None,
                detection: map_pixels(&image, 1, |p, o| o[0] = p[0]),
                preview: image,
                width,
                height,
            }
        })
        .collect();
    let (mut frames, sources, reference, unaligned) = align_frames(loaded, EXPOSURES.to_vec());
    let mut retune = Retune::new(&frames, sources);
    let (merge, merged_preview) = retune.merge(&mut frames, reference, width);
    HdrSession {
        frames,
        reference,
        merge,
        rendition: Rendition::Scene {
            exposure: 0.0,
            agx: true,
        },
        look: None,
        matched: false,
        width,
        height,
        unaligned,
        name_source: String::new(),
        merged_preview,
        retune,
    }
}

/// Brightness in the middle of the places the object was at in each photo.
fn at_objects(session: &HdrSession) -> [f32; 3] {
    OBJECT_AT.map(|x| session.merged_preview.get(x + 20, 120, 1))
}

fn near(value: f32, expected: f32) -> bool {
    (value / expected - 1.0).abs() < 0.1
}

#[test]
fn medium_is_upstreams_merge_and_high_the_default() {
    // Upstream's constants: Medium stays the result of earlier versions.
    let upstream = GhostTuning {
        threshold: 0.25,
        spread: 4,
        follow: true,
    };
    assert_eq!(Deghost::Medium.tuning(), Some(upstream));
    assert_eq!(Deghost::default(), Deghost::High);
}

#[test]
fn a_strength_gives_the_same_merge_also_after_other_choices() {
    let automatic = bracket();
    let mut session = bracket();
    session.retune(Deghost::Medium);
    assert_ne!(session.merged_preview.data, automatic.merged_preview.data);
    session.retune(Deghost::default());
    assert_eq!(session.merged_preview.data, automatic.merged_preview.data);
    assert_eq!(
        session.ghost_areas().unwrap().data,
        automatic.ghost_areas().unwrap().data
    );
}

#[test]
fn off_doubles_a_moving_object_and_high_takes_it_from_one_photo() {
    let mut session = bracket();
    session.retune(Deghost::Off);
    assert!(session.ghost_areas().is_none());
    let [_, middle, bright] = at_objects(&session);
    assert!(middle < 0.7 * OBJECT, "the object is see-through: {middle}");
    assert!(bright > 1.3 * BACKGROUND, "and shows twice: {bright}");

    session.retune(Deghost::High);
    let [dark, middle, bright] = at_objects(&session);
    assert!(near(middle, OBJECT), "{middle}");
    assert!(near(dark, 0.042) && near(bright, 0.042), "{dark} {bright}");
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

/// A pure ISO bracket: every photo collected the same light, so every photo
/// counts the same and three of them average the noise of three.
#[test]
fn photos_count_by_the_light_they_collected_not_by_iso() {
    let (width, height) = (64, 64);
    let isos = [100.0, 400.0, 1600.0];
    let mut accumulator = Accumulator::new(width, height);
    let frames: Vec<Frame> = (0..3)
        .map(|index| {
            let exposure = EXPOSURES[index];
            // One photo at a time is off by the same share of the scene.
            let level = 0.03 * exposure as f32;
            let data = (0..width * height)
                .flat_map(|i| [level * if i % 3 == index { 1.3 } else { 1.0 }; 3])
                .collect();
            Frame {
                path: String::new(),
                exposure,
                iso: isos[index],
                transform: Matrix3::identity(),
                flow: None,
                preview: Raster::from_data(width, height, 3, data),
                valid: vec![1.0; width * height],
            }
        })
        .collect();
    for (index, frame) in frames.iter().enumerate() {
        accumulator.add(
            1.0,
            frame_role(&frames, 1, index),
            &frame.preview,
            &frame.valid,
            None,
        );
    }
    let merged = accumulator.finish();
    for i in 0..3 {
        let share = merged.data[i * 3] / 0.03;
        assert!((share - 1.1).abs() < 1e-3, "photo {i}: {share}");
    }
}

/// Two photos with the same light, one at a quarter of the ISO, and a movement in
/// the shadows. The low ISO makes that photo darker, not noisier.
#[test]
fn movement_in_the_shadows_is_seen_in_a_photo_with_low_iso() {
    const SIDE: usize = 48;
    let photo = |exposure: f32, moved: f32| {
        let data = (0..SIDE * SIDE)
            .flat_map(|i| {
                let inside = (16..32).contains(&(i % SIDE)) && (16..32).contains(&(i / SIDE));
                [exposure * if inside { moved } else { 0.01 }; 3]
            })
            .collect();
        Raster::from_data(SIDE, SIDE, 3, data)
    };
    let (dark, middle) = (photo(0.25, 0.015), photo(1.0, 0.01));
    let valid = vec![1.0; SIDE * SIDE];
    let role = |exposure: f32, light: f32| FrameRole {
        exposure,
        light,
        darkest: exposure < 1.0,
        reference: exposure == 1.0,
    };
    let left_out = |light: f32| {
        let frames =
            [(&dark, role(0.25, light)), (&middle, role(1.0, 1.0))].map(|(image, role)| {
                PreviewFrame {
                    image,
                    valid: &valid,
                    role,
                }
            });
        let (masks, _) = ghost_masks(1.0, &frames, 1, Deghost::Medium.tuning(), &mut |_| None);
        masks[0].as_ref().unwrap().get(SIDE / 2, SIDE / 2, 0)
    };
    assert!(
        left_out(1.0) > 0.9,
        "same light, low ISO: {}",
        left_out(1.0)
    );
    // A short shutter really is noisier: such a small difference stays in.
    assert_eq!(left_out(0.25), 0.0);
}
