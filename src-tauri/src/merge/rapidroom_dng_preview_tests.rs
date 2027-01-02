use super::*;
use crate::decode::camera_match::ColorMatch;
use crate::decode::image_loader::embedded_raw_preview;
use crate::decode::raw_processing::{develop_raw_image, read_camera_match};
use crate::render::color_space::srgb_transfer;

/// Colourful patches from deep shadow to near white, different everywhere.
fn scene() -> Raster {
    let (width, height) = (960, 640);
    let mut image = Raster::new(width, height, 3);
    for (i, pixel) in image.data.as_chunks_mut::<3>().0.iter_mut().enumerate() {
        let (x, y) = ((i % width) / 40, (i / width) / 40);
        let noise =
            |salt: usize| ((x * 73 + y * 151 + x * y * 37 + salt * 59) % 101) as f32 / 100.0;
        let level = (-6.0 * noise(0)).exp2() * 0.8;
        for (c, value) in pixel.iter_mut().enumerate() {
            *value = level * (0.35 + 0.65 * noise(c + 1));
        }
    }
    image
}

/// A camera with stronger, slightly turned colours and its own tone curve.
fn look() -> CameraMatch {
    let color = ColorMatch {
        exposure: 0.4,
        matrix: [[1.12, -0.06, 0.0], [-0.08, 1.14, -0.1], [-0.04, -0.08, 1.1]],
    };
    CameraMatch {
        basic: color,
        agx: color,
        curve: std::array::from_fn(|knot| {
            let scene = (knot as f32 - 11.0).exp2();
            srgb_transfer().encode((1.15 * scene.powf(1.05)).min(1.0))
        }),
    }
}

fn dng(image: &Raster, preview: Option<&DngPreview>) -> Vec<u8> {
    let description = DngDescription {
        make: "Test",
        model: "Camera",
        baseline_exposure: 0.0,
        preview,
        lens: None,
        white_balance: None,
    };
    encode_linear_dng(image, &description).unwrap()
}

#[test]
fn a_merged_dng_opens_with_the_look_of_its_reference_photo() {
    let (image, look) = (scene(), look());
    let bytes = dng(&image, Some(&DngPreview::new(&image, &look).unwrap()));
    let matched = read_camera_match(&bytes).expect("the preview gives a look");
    let (wanted, shown) = (
        camera_rendering(&image, &look),
        camera_rendering(&image, &matched),
    );
    let mut differences: Vec<u8> = wanted
        .iter()
        .zip(&shown)
        .map(|(&a, &b)| a.abs_diff(b))
        .collect();
    differences.sort_unstable();
    let share = |part: f64| differences[(differences.len() as f64 * part) as usize];
    assert!(share(0.5) <= 1, "median {}", share(0.5));
    assert!(share(0.95) <= 5, "95 % {}", share(0.95));
}

#[test]
fn the_preview_leaves_the_photo_itself_alone() {
    let (image, look) = (scene(), look());
    let preview = DngPreview::new(&image, &look).unwrap();
    let (with, without) = (dng(&image, Some(&preview)), dng(&image, None));
    let develop = |bytes: &[u8]| {
        develop_raw_image(bytes, false, 0.0, 0.0, false, None, false, None)
            .unwrap()
            .image
            .into_rgb32f()
    };
    assert_eq!(develop(&with), develop(&without));

    let shown = embedded_raw_preview(&with, "merge.dng", 480).unwrap();
    assert_eq!((shown.width(), shown.height()), (960, 640));
    // A DNG merged before has no preview and keeps its look.
    assert!(embedded_raw_preview(&without, "merge.dng", 480).is_none());
    assert!(read_camera_match(&without).is_none());
}

/// It holds working colours under the camera's name, so the camera's profiles are not for it.
#[test]
fn a_merged_dng_takes_no_camera_profile() {
    let as_shot = crate::decode::raw_processing::read_as_shot(&dng(&scene(), None)).unwrap();
    assert!(as_shot.camera.is_none());
}
