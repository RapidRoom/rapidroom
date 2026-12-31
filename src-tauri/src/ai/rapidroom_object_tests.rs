use super::*;
use std::cell::RefCell;

/// Photo pixels `x0, y0, x1, y1`.
type Area = (f64, f64, f64, f64);

/// Knows the things in the photo and answers like SAM: the thing at the points, on top of the
/// mask it is given.
#[derive(Default)]
struct Scene {
    things: Vec<Area>,
    known: Option<Region>,
    is_deaf: bool,
    /// Taken instead of the thing when the model sees only a part of the photo.
    wall: Option<Area>,
    encoded: RefCell<Vec<Region>>,
}

fn holds(area: &Area, p: Point) -> bool {
    p.0 >= area.0 && p.0 < area.2 && p.1 >= area.1 && p.1 < area.3
}

impl ObjectModel for Scene {
    type Features = ();

    fn known_region(&self, bounds: (Point, Point)) -> Option<Region> {
        self.known.filter(|region| region.contains(bounds))
    }

    fn encode(&self, _: &DynamicImage, region: Region) -> Result<()> {
        if self.known != Some(region) {
            self.encoded.borrow_mut().push(region);
        }
        Ok(())
    }

    fn decode(
        &self,
        _: &(),
        region: Region,
        prompt: &Prompt,
        prior: Option<&[f32]>,
    ) -> Result<Vec<Candidate>> {
        let (width, height) = region.fitted(MODEL_SIDE);
        let wall = self.wall.filter(|_| region.x > 0);
        let hit = |points: &[Point], p: Point| {
            if let Some(wall) = &wall {
                return !points.is_empty() && holds(wall, p);
            }
            !self.is_deaf
                && self
                    .things
                    .iter()
                    .any(|t| holds(t, p) && points.iter().any(|q| holds(t, *q)))
        };
        let logits = (0..width * height)
            .map(|i| {
                let at = |i: usize, start: u32, length: u32, count: usize| {
                    start as f64 + (i as f64 + 0.5) / count as f64 * length as f64
                };
                let (x, y) = (i % width, i / width);
                let p = (
                    at(x, region.x, region.width, width),
                    at(y, region.y, region.height, height),
                );
                let before = prior.is_some_and(|m| m[y / 4 * PRIOR_SIDE + x / 4] > 0.0);
                if (before || hit(&prompt.inside, p)) && !hit(&prompt.outside, p) {
                    9.0
                } else {
                    -9.0
                }
            })
            .collect();
        Ok(vec![Candidate {
            width,
            height,
            logits,
            score: 0.9,
        }])
    }
}

fn photo(width: u32, height: u32, things: &[Area]) -> DynamicImage {
    DynamicImage::ImageRgb8(image::RgbImage::from_fn(width, height, |x, y| {
        let p = (x as f64 + 0.5, y as f64 + 0.5);
        image::Rgb(
            [if things.iter().any(|t| holds(t, p)) {
                220
            } else {
                30
            }; 3],
        )
    }))
}

fn stroke(tool: StrokeTool, brush_size: f64, points: &[Point]) -> Stroke {
    Stroke {
        tool,
        brush_size,
        points: points
            .iter()
            .map(|p| StrokePoint { x: p.0, y: p.1 })
            .collect(),
    }
}

fn mask_of(width: u32, height: u32, things: &[Area]) -> GrayImage {
    GrayImage::from_fn(width, height, |x, y| {
        let p = (x as f64 + 0.5, y as f64 + 0.5);
        image::Luma([if things.iter().any(|t| holds(t, p)) {
            255
        } else {
            0
        }])
    })
}

fn at(mask: &GrayImage, x: u32, y: u32) -> u8 {
    mask.get_pixel(x, y)[0]
}

#[test]
fn a_small_object_gets_a_second_look_and_a_large_one_does_not() {
    let small = (1500.0, 900.0, 1560.0, 960.0);
    let scene = Scene {
        things: vec![small],
        ..Default::default()
    };
    let image = photo(3000, 2000, &scene.things);
    let point = Prompt::from_drag((1530.0, 930.0), (1530.0, 930.0));
    let mask = select(&scene, &image, &point).unwrap();
    let encoded = scene.encoded.borrow();
    assert_eq!(encoded.len(), 2);
    assert!(encoded[1].width < 400, "{:?}", encoded[1]);
    assert_eq!(mask.dimensions(), (3000, 2000));
    assert!(at(&mask, 1530, 930) > 250 && at(&mask, 1503, 903) > 200);
    assert_eq!((at(&mask, 1480, 930), at(&mask, 10, 10)), (0, 0));

    let large = Scene {
        things: vec![(100.0, 100.0, 2900.0, 1900.0)],
        ..Default::default()
    };
    let image = photo(3000, 2000, &large.things);
    select(&large, &image, &point).unwrap();
    assert_eq!(large.encoded.borrow().len(), 1);
}

#[test]
fn a_close_up_that_is_cut_off_is_not_used() {
    let window = (1500.0, 900.0, 1560.0, 960.0);
    let scene = Scene {
        things: vec![window],
        wall: Some((600.0, 200.0, 2600.0, 1800.0)),
        ..Default::default()
    };
    let image = photo(3000, 2000, &scene.things);
    let point = Prompt::from_drag((1530.0, 930.0), (1530.0, 930.0));
    let mask = select(&scene, &image, &point).unwrap();
    assert_eq!(scene.encoded.borrow().len(), 3);
    assert_eq!((at(&mask, 1470, 930), at(&mask, 1530, 1000)), (0, 0));
    assert!(at(&mask, 1530, 930) > 200);
}

#[test]
fn a_correction_changes_only_what_the_stroke_is_about() {
    let (body, handle, far) = (
        (400.0, 400.0, 700.0, 700.0),
        (700.0, 500.0, 780.0, 560.0),
        (60.0, 60.0, 90.0, 90.0),
    );
    // `far` is in the mask although the model never proposes it, like a part painted earlier.
    let before = mask_of(1200, 900, &[body, far]);
    let scene = Scene {
        things: vec![body, handle],
        ..Default::default()
    };
    let image = photo(1200, 900, &[body, handle, far]);

    let line = [(720.0, 530.0), (760.0, 530.0)];
    let added = correct(
        &scene,
        &image,
        &before,
        &stroke(StrokeTool::Brush, 20.0, &line),
        &[],
    )
    .unwrap();
    assert!(at(&added, 740, 530) > 200);
    assert!(before.iter().zip(added.iter()).all(|(old, new)| new >= old));

    let removed = correct(
        &scene,
        &image,
        &added,
        &stroke(StrokeTool::Eraser, 20.0, &line),
        &[],
    )
    .unwrap();
    assert!(at(&removed, 750, 530) < 50);
    assert_eq!((at(&removed, 550, 550), at(&removed, 75, 75)), (255, 255));
    assert!(
        added
            .iter()
            .zip(removed.iter())
            .all(|(old, new)| new <= old)
    );
}

#[test]
fn a_correction_reuses_the_encoded_square() {
    let body = (400.0, 400.0, 700.0, 700.0);
    let region = Region {
        x: 300,
        y: 300,
        width: 500,
        height: 500,
    };
    let scene = Scene {
        things: vec![body],
        known: Some(region),
        ..Default::default()
    };
    let image = photo(1200, 900, &[body]);
    let before = mask_of(1200, 900, &[(400.0, 400.0, 550.0, 700.0)]);
    let inside = stroke(StrokeTool::Brush, 20.0, &[(600.0, 500.0), (640.0, 640.0)]);
    let mask = correct(&scene, &image, &before, &inside, &[]).unwrap();
    assert!(at(&mask, 650, 450) > 200);
    assert!(scene.encoded.borrow().is_empty());

    // Outside of that square the model has to look again.
    let outside = stroke(StrokeTool::Brush, 20.0, &[(900.0, 500.0), (940.0, 500.0)]);
    correct(&scene, &image, &before, &outside, &[]).unwrap();
    assert_eq!(scene.encoded.borrow().len(), 1);
}

#[test]
fn a_stroke_the_model_ignores_is_painted() {
    let body = (100.0, 100.0, 400.0, 400.0);
    let scene = Scene {
        is_deaf: true,
        ..Default::default()
    };
    let image = photo(800, 600, &[body]);
    let before = mask_of(800, 600, &[body]);
    let add = stroke(StrokeTool::Brush, 40.0, &[(500.0, 300.0), (600.0, 300.0)]);
    let added = correct(&scene, &image, &before, &add, &[]).unwrap();
    assert_eq!((at(&added, 550, 310), at(&added, 550, 330)), (255, 0));

    let remove = stroke(StrokeTool::Eraser, 40.0, &[(200.0, 200.0)]);
    let removed = correct(&scene, &image, &before, &remove, &[]).unwrap();
    assert_eq!((at(&removed, 200, 210), at(&removed, 200, 230)), (0, 255));
}

#[test]
fn the_first_stroke_selects_and_a_first_removal_does_nothing() {
    let thing = (300.0, 200.0, 420.0, 320.0);
    let scene = Scene {
        things: vec![thing],
        ..Default::default()
    };
    let image = photo(900, 600, &[thing]);
    let empty = GrayImage::new(900, 600);
    let line = [(330.0, 250.0), (390.0, 260.0)];
    let mask = correct(
        &scene,
        &image,
        &empty,
        &stroke(StrokeTool::Brush, 20.0, &line),
        &[],
    )
    .unwrap();
    assert!(at(&mask, 310, 310) > 200 && at(&mask, 500, 250) == 0);
    let none = correct(
        &scene,
        &image,
        &empty,
        &stroke(StrokeTool::Eraser, 20.0, &line),
        &[],
    )
    .unwrap();
    assert!(none.iter().all(|v| *v == 0));
}

#[test]
fn loose_bits_go_and_pinholes_close_but_real_gaps_stay() {
    let mut mask = mask_of(
        512,
        512,
        &[(100.0, 100.0, 300.0, 300.0), (400.0, 400.0, 460.0, 460.0)],
    );
    let clear = |mask: &mut GrayImage, x0: u32, y0: u32, side: u32| {
        for (x, y) in (0..side).flat_map(|x| (0..side).map(move |y| (x0 + x, y0 + y))) {
            mask.put_pixel(x, y, image::Luma([0]));
        }
    };
    clear(&mut mask, 150, 150, 8);
    clear(&mut mask, 200, 200, 60);
    let clean = without_loose_bits(&mask, &[(120, 120)]);
    assert_eq!((at(&clean, 153, 153), at(&clean, 230, 230)), (255, 0));
    assert_eq!((at(&clean, 430, 430), at(&clean, 120, 120)), (0, 255));
    // A point on each of two things keeps both.
    let both = without_loose_bits(&mask, &[(120, 120), (430, 430)]);
    assert_eq!((at(&both, 430, 430), at(&both, 120, 120)), (255, 255));
}

#[test]
fn points_and_the_first_look_outweigh_the_models_own_estimate() {
    let region = Region::whole((8, 8));
    let candidate = |inside: std::ops::Range<usize>, score| Candidate {
        width: 8,
        height: 8,
        logits: (0..64)
            .map(|i| if inside.contains(&i) { 9.0 } else { -9.0 })
            .collect(),
        score,
    };
    let candidates = [candidate(17..23, 0.95), candidate(33..39, 0.9)];
    let prompt = Prompt {
        inside: vec![(3.5, 4.5)],
        ..Default::default()
    };
    let best = best_candidate(&candidates, region, &prompt, None).unwrap();
    assert_eq!(best.score, 0.9);

    // Without a point there, what the first look found decides, but not against a clear lead.
    let first: Vec<bool> = (0..64).map(|i| (33..39).contains(&i)).collect();
    let nowhere = Prompt::default();
    let best = |candidates: &[Candidate]| {
        best_candidate(candidates, region, &nowhere, Some(&first))
            .unwrap()
            .score
    };
    assert_eq!(best(&candidates), 0.9);
    assert_eq!(
        best(&[candidate(17..23, 0.95), candidate(33..39, 0.7)]),
        0.95
    );
}

#[test]
fn encoded_squares_of_another_photo_are_not_used() {
    let square = |x: u32, side: u32| Region {
        x,
        y: 0,
        width: side,
        height: side,
    };
    let features = |key: &str| {
        Arc::new(ImageEmbeddings {
            path_hash: key.into(),
            embeddings: Array::zeros((1, 1)).into_dyn(),
            original_size: (1, 1),
        })
    };
    let mut cache = RegionCache::default();
    cache.insert(square(0, 1000), features("a"));
    cache.insert(square(100, 600), features("a"));
    cache.insert(square(100, 400), features("b"));
    let object = ((150.0, 50.0), (450.0, 350.0));
    assert_eq!(cache.closest("a", object), Some(square(100, 600)));
    assert_eq!(cache.closest("b", object), Some(square(100, 400)));
    assert_eq!(cache.closest("c", object), None);
    assert!(cache.get("b", square(0, 1000)).is_none());
    // Two thirds of the square are other things: too small to correct in.
    assert_eq!(
        cache.closest("a", ((150.0, 50.0), (160.0, 60.0))),
        Some(square(100, 600))
    );
    cache.insert(square(0, 5000), features("d"));
    assert_eq!(cache.closest("d", object), None);
}

#[test]
fn a_removal_tells_the_model_what_stays_and_overrules_older_strokes() {
    let body = (400.0, 400.0, 700.0, 700.0);
    let region = Region {
        x: 300,
        y: 300,
        width: 500,
        height: 500,
    };
    let mask = mask_of(500, 500, &[(100.0, 100.0, 400.0, 400.0)]);
    let remove = stroke(StrokeTool::Eraser, 20.0, &[(550.0, 550.0)]);
    let earlier = [
        stroke(StrokeTool::Brush, 20.0, &[(552.0, 548.0)]),
        stroke(StrokeTool::Brush, 20.0, &[(690.0, 690.0)]),
        stroke(StrokeTool::Eraser, 20.0, &[(720.0, 500.0)]),
    ];
    let known = known_points(&mask, region, &remove);
    assert_eq!(known.len(), 3);
    for p in &known {
        assert!(holds(&body, *p), "{p:?}");
        assert!((p.0 - 550.0).hypot(p.1 - 550.0) > 20.0, "{p:?}");
    }
    let prompt = Prompt::correction(&remove, &earlier, known.clone());
    assert_eq!(prompt.outside, [(550.0, 550.0), (720.0, 500.0)]);
    assert_eq!(prompt.inside[0], (690.0, 690.0));
    assert_eq!(prompt.inside[1..], known);
}

#[test]
fn a_change_away_from_the_stroke_is_undone() {
    let (left, right) = ((20.0, 20.0, 60.0, 60.0), (140.0, 20.0, 180.0, 60.0));
    let line = [(40, 40)];
    let mut added = mask_of(200, 100, &[left, right]);
    keep_near(&mut added, &[false; 200 * 100], &line, 4.0, true);
    assert_eq!((at(&added, 30, 30), at(&added, 160, 40)), (255, 0));

    let mut removed = GrayImage::new(200, 100);
    let was: Vec<bool> = mask_of(200, 100, &[left, right])
        .iter()
        .map(|v| *v >= INSIDE)
        .collect();
    keep_near(&mut removed, &was, &line, 4.0, false);
    assert_eq!((at(&removed, 30, 30), at(&removed, 160, 40)), (0, 255));
}

#[test]
fn the_edge_stays_on_an_object_darker_than_its_background() {
    let thing = (300.0, 300.0, 700.0, 700.0);
    let mut image = photo(1000, 1000, &[thing]).to_rgb8();
    image.iter_mut().for_each(|v| *v = 255 - *v);
    // The model is a few pixels off, as it always is.
    let found = Found {
        region: Region::whole((1000, 1000)),
        mask: mask_of(1000, 1000, &[(303.0, 303.0, 703.0, 703.0)]),
        is_cut: false,
    };
    let mask = snapped(&DynamicImage::ImageRgb8(image), &found);
    let outline: Vec<_> = (280..720)
        .filter(|x| at(&mask, *x, 500) >= INSIDE)
        .collect();
    assert_eq!((outline[0], outline[outline.len() - 1]), (300, 699));
}

#[test]
fn a_removal_never_empties_the_mask() {
    let body = (100.0, 100.0, 500.0, 500.0);
    let scene = Scene {
        things: vec![body],
        ..Default::default()
    };
    let image = photo(800, 600, &[body]);
    let before = mask_of(800, 600, &[body]);
    // The scene knows the body only as one thing, so it takes all of it away.
    let remove = stroke(StrokeTool::Eraser, 40.0, &[(200.0, 300.0), (300.0, 300.0)]);
    let removed = correct(&scene, &image, &before, &remove, &[]).unwrap();
    assert_eq!((at(&removed, 250, 300), at(&removed, 250, 330)), (0, 255));
    assert_eq!(at(&removed, 450, 450), 255);
}

#[test]
fn a_part_that_was_taken_away_and_added_back_stays() {
    let body = (400.0, 400.0, 700.0, 700.0);
    let (back, next) = ((700.0, 400.0, 780.0, 550.0), (700.0, 550.0, 780.0, 700.0));
    let scene = Scene {
        things: vec![body, back, next],
        ..Default::default()
    };
    let image = photo(1200, 900, &scene.things);
    let mask = mask_of(1200, 900, &scene.things);
    let line = [(740.0, 440.0), (740.0, 500.0)];
    let earlier = [
        stroke(StrokeTool::Eraser, 20.0, &line),
        stroke(StrokeTool::Brush, 20.0, &line),
    ];
    let remove = stroke(StrokeTool::Eraser, 20.0, &[(740.0, 620.0), (740.0, 660.0)]);
    let removed = correct(&scene, &image, &mask, &remove, &earlier).unwrap();
    assert!(at(&removed, 740, 470) > 200 && at(&removed, 740, 640) < 50);
}

/// Version 2.9 keeps the strokes when an object is selected anew there.
#[test]
fn strokes_of_an_older_selection_do_not_change_this_one() {
    let (door, sign) = ((400.0, 400.0, 700.0, 700.0), (700.0, 500.0, 780.0, 600.0));
    let scene = Scene {
        things: vec![door, sign],
        ..Default::default()
    };
    let image = photo(1200, 900, &scene.things);
    let mask = mask_of(1200, 900, &[door, sign, (100.0, 100.0, 500.0, 390.0)]);
    let earlier = [stroke(
        StrokeTool::Eraser,
        20.0,
        &[(500.0, 500.0), (600.0, 600.0)],
    )];
    let remove = stroke(StrokeTool::Eraser, 20.0, &[(730.0, 550.0), (750.0, 560.0)]);
    let removed = correct(&scene, &image, &mask, &remove, &earlier).unwrap();
    assert!(at(&removed, 550, 450) > 200 && at(&removed, 740, 550) < 50);
}
