use image::{Rgb, Rgb32FImage};

use super::*;

const SIZE: (u32, u32) = (1760, 1172);
const F16: Optics = Optics {
    aperture: 16.0,
    sensor_mm: Some(36.0),
};

/// An evening sky with a little noise. `shade` gives the share of light left at each pixel.
fn sky(size: (u32, u32), shade: impl Fn(f32, f32) -> [f32; 3]) -> DynamicImage {
    let mut seed = 1u32;
    let mut noise = || {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        1.0 + 0.01 * ((seed >> 16) as f32 / 65_536.0 - 0.5)
    };
    DynamicImage::ImageRgb32F(Rgb32FImage::from_fn(size.0, size.1, |x, y| {
        let light = 0.2 + 0.2 * y as f32 / size.1 as f32;
        let shade = shade(x as f32, y as f32);
        let colour = [0.7, 0.9, 1.2];
        Rgb([0, 1, 2].map(|c| light * colour[c] * shade[c] * noise()))
    }))
}

fn shadow(x: f32, y: f32, dust: &[(f32, f32)], sigma: f32, dip: f32) -> f32 {
    dust.iter()
        .map(|(dx, dy)| {
            1.0 - dip * (-((x - dx).powi(2) + (y - dy).powi(2)) / (2.0 * sigma * sigma)).exp()
        })
        .product()
}

fn found(image: &DynamicImage, optics: &Optics) -> Vec<Dust> {
    let mut dust = find_dust(&SmallPhoto::new(image, true), optics, &SEARCH);
    dust.sort_by(|a, b| a.x.total_cmp(&b.x));
    dust
}

#[test]
fn finds_soft_round_shadows_and_leaves_everything_else() {
    let dust = [(300.0, 200.0), (820.0, 640.0), (1500.0, 420.0)];
    let photo = sky(SIZE, |x, y| {
        let shade = shadow(x, y, &dust, 2.6, 0.06);
        let bird = (y - 300.0).abs() < 2.0 && (x - 600.0).abs() < 9.0;
        let boat = (x - 1000.0).hypot(y - 250.0) < 4.0;
        let windows = (200.0..320.0).contains(&x) && (700.0..820.0).contains(&y);
        let window = windows && (x % 15.0 - 7.0).hypot(y % 15.0 - 7.0) < 3.0;
        let red_lamp = shadow(x, y, &[(1300.0, 800.0)], 2.6, 0.08);
        let star = 1.0 + 0.3 * (1.0 - shadow(x, y, &[(1200.0, 150.0)], 1.5, 1.0));
        let grey = shade * star * if bird || boat || window { 0.4 } else { 1.0 };
        [grey, grey * red_lamp, grey * red_lamp]
    });
    let places: Vec<_> = found(&photo, &F16).iter().map(|d| (d.x, d.y)).collect();
    assert_eq!(places.len(), dust.len(), "{places:?}");
    for ((x, y), (dx, dy)) in places.iter().zip(dust) {
        assert!((x - dx as f64).hypot(y - dy as f64) < 1.5, "{places:?}");
    }
}

#[test]
fn stronger_marks_on_the_ground_do_not_hide_the_dust_in_the_sky() {
    let photo = sky(SIZE, |x, y| {
        let dust = shadow(x, y, &[(400.0, 200.0), (1300.0, 350.0)], 2.0, 0.06);
        if y < 552.0 {
            return [dust; 3];
        }
        let (column, row) = ((x / 24.0).floor(), (y / 24.0).floor());
        let shift = |a: f32, b: f32| (column * a + row * b) % 5.0 - 2.0;
        let stone = (
            column * 24.0 + 12.0 + shift(3.0, 7.0),
            row * 24.0 + 12.0 + shift(7.0, 3.0),
        );
        [shadow(x, y, &[stone], 2.4, 0.4); 3]
    });
    let f22 = Optics {
        aperture: 22.0,
        ..F16
    };
    let places: Vec<_> = found(&photo, &f22)
        .iter()
        .map(|d| (d.x.round(), d.y.round()))
        .collect();
    assert_eq!(places.len(), 2, "{places:?}");
    assert!(places.iter().all(|(_, y)| *y < 400.0), "{places:?}");
}

#[test]
fn a_strong_shadow_is_found_in_its_middle() {
    let photo = sky(SIZE, |x, y| [shadow(x, y, &[(700.0, 300.0)], 4.0, 0.09); 3]);
    let f11 = Optics {
        aperture: 11.0,
        ..F16
    };
    let dust = found(&photo, &f11);
    assert_eq!(dust.len(), 1, "{dust:?}");
    assert!(
        (dust[0].x - 700.0).hypot(dust[0].y - 300.0) < 1.5,
        "{dust:?}"
    );
    assert!(dust[0].radius > 6.0, "{dust:?}");
}

#[test]
fn finds_nothing_at_an_open_aperture() {
    let photo = sky(SIZE, |x, y| {
        [shadow(x, y, &[(300.0, 200.0), (820.0, 640.0)], 2.6, 0.06); 3]
    });
    let open = Optics {
        aperture: 2.8,
        ..F16
    };
    assert_eq!(found(&photo, &F16).len(), 2);
    assert!(found(&photo, &open).is_empty());
}

/// Each heal spot must lie on its shadow in the decoded photo, cover it, and copy from clean sky.
fn assert_heals(spots: &[Value], photo: &Photo, dust: &[(f64, f64)], sigma: f64) {
    assert_eq!(spots.len(), dust.len(), "{spots:?}");
    for spot in spots {
        let sub_mask = &spot["subMasks"][0];
        let (x, y, radius) = strokes(sub_mask).next().unwrap();
        let place = photo.places.to_photo((x, y)).unwrap();
        let away = |p: (f64, f64), d: &(f64, f64)| (p.0 - d.0).hypot(p.1 - d.1);
        let miss = dust.iter().map(|d| away(place, d)).fold(f64::MAX, f64::min);
        assert!(miss < 1.5, "{miss} pixels beside the shadow");
        let healed = radius * (1.0 - FEATHER) / photo.places.scale_at(place).unwrap();
        assert!((1.6 * sigma..5.0 * sigma).contains(&healed), "{healed}");
        let source = |key: &str| sub_mask["parameters"][key].as_f64().unwrap();
        let source = (source("sourceX"), source("sourceY"));
        let source = photo.places.to_photo(source).unwrap();
        assert!(dust.iter().all(|d| away(source, d) > 3.0 * sigma));
    }
}

fn to_upright(orientation: Orientation, (x, y): (f64, f64)) -> (f64, f64) {
    match orientation {
        Orientation::Rotate90 => (-y, x),
        Orientation::Rotate270 => (y, -x),
        _ => off_upright(orientation, (x, y)),
    }
}

impl Exposure {
    fn on_photo(&self, sensor: (f64, f64)) -> (f64, f64) {
        let (dx, dy) = to_upright(self.orientation, sensor);
        (self.size.0 as f64 / 2.0 + dx, self.size.1 as f64 / 2.0 + dy)
    }
}

fn exposure(size: (u32, u32), orientation: Orientation) -> Exposure {
    Exposure {
        size,
        orientation,
        sensor_mm: Some(36.0),
    }
}

fn camera() -> Camera {
    let exif = [
        ("Make", "SONY"),
        ("Model", "ILCE-7CM2"),
        ("FNumber", "f/16"),
    ];
    Camera::from_exif(&exif.map(|(k, v)| (k.to_string(), v.to_string())).into())
}

#[test]
fn finds_the_same_dust_again_in_a_turned_cropped_and_corrected_photo() {
    let on_sensor = [(-500.0, -300.0), (120.0, 200.0), (640.0, -80.0)];
    let first = exposure(SIZE, Orientation::Normal);
    let upright = exposure((SIZE.1, SIZE.0), Orientation::Rotate90);
    let places = |exposure: Exposure| on_sensor.map(|place| exposure.on_photo(place));
    let picture = |exposure: Exposure, places: &[(f64, f64)]| {
        let places: Vec<_> = places.iter().map(|p| (p.0 as f32, p.1 as f32)).collect();
        sky(exposure.size, |x, y| {
            [shadow(x + 0.5, y + 0.5, &places, 2.6, 0.06); 3]
        })
    };

    let edit = json!({ "rotation": 4.0, "flipHorizontal": true });
    let image = picture(first, &places(first));
    let photo = Photo::new(&image, "first.ARW", &edit);
    let dust = photo.find(&F16, &SEARCH);
    let spots = photo.heal(&dust, &dust, "Dust");
    assert_heals(&spots, &photo, &places(first), 2.6);

    let mut edited = edit.clone();
    edited["aiPatches"] = Value::Array(spots);
    let map = DustMap {
        camera: camera(),
        exposure: first,
        places: heal_dabs(&edited)
            .into_iter()
            .map(|dab| first.on_sensor(photo.places.to_photo(dab).unwrap()))
            .collect(),
    };
    for (place, expected) in map.places.iter().zip(dust.iter().map(|d| (d.x, d.y))) {
        let expected = first.on_sensor(expected);
        assert!((place.0 - expected.0).hypot(place.1 - expected.1) < 0.5);
    }

    // Another speck, which the first photo does not have, stays.
    let mut second = places(upright).to_vec();
    second.push(upright.on_photo((-300.0, 250.0)));
    let image = picture(upright, &second);
    let edit = json!({
        "orientationSteps": 1,
        "rotation": -3.0,
        "transformDistortion": 25.0,
        "transformVertical": 10.0,
        "crop": { "x": 60.0, "y": 40.0, "width": 1600.0, "height": 1080.0 },
    });
    let photo = Photo::new(&image, "second.ARW", &edit);
    let all = photo.find(&F16, &EXPECTED);
    assert_eq!(all.len(), 4);
    let matched = map.matching(all.clone(), &upright);
    assert_heals(
        &photo.heal(&matched, &all, "Dust"),
        &photo,
        &places(upright),
        2.6,
    );

    // Without the dust on the sensor, nothing is healed.
    let clean = picture(upright, &[]);
    let photo = Photo::new(&clean, "clean.ARW", &edit);
    assert!(
        map.matching(photo.find(&F16, &EXPECTED), &upright)
            .is_empty()
    );
}

#[test]
fn skips_dust_that_is_cropped_away_or_already_healed() {
    let dust = [(300.0, 200.0), (820.0, 640.0), (1500.0, 420.0)];
    let image = sky(SIZE, |x, y| [shadow(x, y, &dust, 2.6, 0.06); 3]);
    let edit = json!({
        "crop": { "x": 500.0, "y": 0.0, "width": 1260.0, "height": 1172.0 },
        "aiPatches": [{ "visible": true, "subMasks": [{ "type": "clone", "parameters": {
            "lines": [{ "brushSize": 30.0, "points": [{ "x": 1495.0, "y": 422.0 }] }],
        } }] }],
    });
    let photo = Photo::new(&image, "photo.ARW", &edit);
    let open: Vec<Dust> = photo
        .find(&F16, &SEARCH)
        .into_iter()
        .filter(|dust| photo.is_open(dust))
        .collect();
    assert_eq!(open.len(), 1);
    assert!((open[0].x - 820.0).abs() < 1.5);
}

#[test]
fn a_crop_mode_keeps_the_pixels_and_a_small_raw_keeps_the_field() {
    let full = exposure((7008, 4672), Orientation::Normal);
    let small = exposure((4608, 3072), Orientation::Normal);
    let crop_mode = Exposure {
        sensor_mm: Some(23.8),
        ..small
    };
    assert_eq!(full.scale_to(&full), 1.0);
    assert_eq!(full.scale_to(&crop_mode), 1.0);
    assert!((full.scale_to(&small) - 4608.0 / 7008.0).abs() < 1e-9);
}

#[test]
fn leaves_out_another_body_of_the_same_model_and_open_apertures_before_decoding() {
    let body = |serial: &str, aperture: &str| {
        let exif = [
            ("Make", "NIKON CORPORATION"),
            ("Model", "NIKON Z 8"),
            ("BodySerialNumber", serial),
            ("FNumber", aperture),
        ];
        Camera::from_exif(&exif.map(|(k, v)| (k.to_string(), v.to_string())).into())
    };
    let map = DustMap {
        camera: body("6000388", "f/16"),
        exposure: exposure(SIZE, Orientation::Normal),
        places: Vec::new(),
    };
    assert_eq!(map.fit(&body("6000388", "f/11")), Fit::Good);
    assert_eq!(map.fit(&body("6000389", "f/11")), Fit::OtherCamera);
    assert_eq!(map.fit(&body("6000388", "f/2.8")), Fit::TooOpen);
    assert_eq!(map.fit(&camera()), Fit::OtherCamera);
    assert_eq!(map.fit(&Camera::from_exif(&HashMap::new())), Fit::Unknown);
}
