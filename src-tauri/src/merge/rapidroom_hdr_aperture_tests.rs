use super::*;
use little_exif::{exif_tag::ExifTag, filetype::FileExtension, metadata::Metadata, rational::uR64};

const SIZE: (usize, usize) = (320, 240);
/// The bright strip at the top. Only the darkest photo of a bracket holds it.
const LAMP: f32 = 3.0;
const WALL: f32 = 0.04;
const LAMP_AT: (usize, usize) = (160, 10);
const WALL_AT: (usize, usize) = (160, 120);

#[derive(Clone, Copy)]
struct Shot {
    seconds: f64,
    f_number: Option<f64>,
    /// How much light the photo really got, where 1 puts the wall at `WALL`.
    light: f32,
}

fn shot(seconds: f64, f_number: impl Into<Option<f64>>, light: f32) -> Shot {
    Shot {
        seconds,
        f_number: f_number.into(),
        light,
    }
}

fn load(shots: &[Shot]) -> Vec<Loaded> {
    let (width, height) = SIZE;
    let photo = |(index, shot): (usize, &Shot)| {
        let mut image = Raster::new(width, height, 3);
        for y in 0..height {
            for x in 0..width {
                let texture = ((x * 7 + y * 13) % 11) as f32 * 0.0005;
                let radiance = if y < 24 { LAMP } else { WALL + texture };
                let value = (radiance * shot.light).min(1.0);
                image.data[(y * width + x) * 3..][..3].fill(value);
            }
        }
        Loaded {
            path: format!("/photos/{index}.arw"),
            exif_exposure: Some(shot.seconds * 100.0),
            iso: 100.0,
            f_number: shot.f_number,
            detection: map_pixels(&image, 1, |p, o| o[0] = p[0]),
            preview: image,
            width,
            height,
        }
    };
    shots.iter().enumerate().map(photo).collect()
}

struct Merged {
    /// Of each photo, darkest first, compared with the middle one.
    exposures: Vec<f64>,
    picture: Raster,
}

fn merge(shots: &[Shot]) -> Merged {
    let mut loaded = load(shots);
    let exposures = starting_exposures(&mut loaded);
    let (mut frames, sources, reference, _) = align_frames(loaded, exposures);
    let (_, picture) = Retune::new(&frames, sources).merge(&mut frames, reference, SIZE.0);
    Merged {
        exposures: frames.iter().map(|f| f.exposure).collect(),
        picture,
    }
}

fn near(value: f64, expected: f64) -> bool {
    (value / expected - 1.0).abs() < 0.02
}

#[test]
fn a_bracket_made_by_aperture_merges_like_one_made_by_shutter_time() {
    let by_time = merge(&[
        shot(0.0025, 8.0, 0.25),
        shot(0.01, 8.0, 1.0),
        shot(0.04, 8.0, 4.0),
    ]);
    let by_aperture = merge(&[
        shot(0.01, 16.0, 0.25),
        shot(0.01, 8.0, 1.0),
        shot(0.01, 4.0, 4.0),
    ]);
    for (exposure, expected) in by_aperture.exposures.iter().zip([0.25, 1.0, 4.0]) {
        assert!(near(*exposure, expected), "{:?}", by_aperture.exposures);
    }
    let lamp = by_aperture.picture.get(LAMP_AT.0, LAMP_AT.1, 1) as f64;
    assert!(near(lamp, LAMP as f64), "the lamp keeps its light: {lamp}");
    assert_eq!(by_aperture.picture.data, by_time.picture.data);
}

#[test]
fn apertures_that_outweigh_the_shutter_times_put_the_photos_in_order() {
    // The longer time got less light: 4x the time, 1/16 of the aperture.
    let merged = merge(&[shot(0.04, 16.0, 0.25), shot(0.01, 4.0, 1.0)]);
    assert!(near(merged.exposures[1] / merged.exposures[0], 4.0));
    let wall = merged.picture.get(WALL_AT.0, WALL_AT.1, 1) as f64;
    // The darker of two photos is the reference.
    assert!((0.01..0.012).contains(&wall), "{wall}");
}

#[test]
fn whole_stops_that_cameras_round_end_at_the_measured_light() {
    // f/5.6 is really 5.657: the EXIF says 1.96 and 2.04 times the light.
    let merged = merge(&[
        shot(0.01, 8.0, 0.5),
        shot(0.01, 5.6, 1.0),
        shot(0.01, 4.0, 2.0),
    ]);
    for (exposure, expected) in merged.exposures.iter().zip([0.5, 1.0, 2.0]) {
        assert!(
            (exposure / expected - 1.0).abs() < 1e-3,
            "{:?}",
            merged.exposures
        );
    }
}

#[test]
fn the_same_aperture_changes_no_bit() {
    // Times as cameras store them: the light is a little off their ratio.
    let times = [(1.0f32 / 80.0, 0.3), (1.0 / 25.0, 1.0), (0.125, 3.3)];
    let with = |f_number: Option<f64>| {
        merge(&times.map(|(seconds, light)| shot(seconds as f64, f_number, light)))
    };
    let before = with(None);
    for f_number in [0.95f32, 1.8, 3.5, 5.6, 6.3, 7.1, 11.0] {
        let merged = with(Some(f_number as f64));
        assert_eq!(merged.exposures, before.exposures, "f/{f_number}");
        assert_eq!(merged.picture.data, before.picture.data, "f/{f_number}");
    }
}

#[test]
fn an_aperture_that_only_some_photos_have_does_not_count() {
    let exposures = |f_numbers: [Option<f64>; 3]| {
        let shots = [0.0025, 0.01, 0.04].map(|seconds| shot(seconds, None, 1.0));
        let mut loaded = load(&shots);
        for (photo, f_number) in loaded.iter_mut().zip(f_numbers) {
            photo.f_number = f_number;
        }
        starting_exposures(&mut loaded)
    };
    let by_time = exposures([None; 3]);
    assert_eq!(exposures([None, Some(8.0), Some(8.0)]), by_time);
    assert_eq!(exposures([Some(16.0), Some(4.0), None]), by_time);
    assert_ne!(exposures([Some(16.0), Some(4.0), Some(4.0)]), by_time);
}

#[test]
fn a_lens_without_an_aperture_in_its_exif_has_none() {
    let read = |name: &str, f_number: Option<(u32, u32)>| {
        let mut image = std::io::Cursor::new(Vec::new());
        image::DynamicImage::new_rgb8(16, 16)
            .write_to(&mut image, image::ImageFormat::Jpeg)
            .unwrap();
        let mut bytes = image.into_inner();
        let mut metadata = Metadata::new();
        let rational = |nominator, denominator| {
            vec![uR64 {
                nominator,
                denominator,
            }]
        };
        metadata.set_tag(ExifTag::ExposureTime(rational(1, 100)));
        if let Some((nominator, denominator)) = f_number {
            metadata.set_tag(ExifTag::FNumber(rational(nominator, denominator)));
        }
        metadata
            .write_to_vec(&mut bytes, FileExtension::JPEG)
            .unwrap();
        exif_f_number(&read_exposure_settings(name, &bytes))
    };
    // A raw name takes the other reader, on the same EXIF block.
    for name in ["photo.jpg", "photo.arw"] {
        assert_eq!(read(name, Some((56, 10))), Some(5.6f32 as f64), "{name}");
        for none in [None, Some((0, 1)), Some((0, 10)), Some((0, 0))] {
            assert_eq!(read(name, none), None, "{name} {none:?}");
        }
    }
}
