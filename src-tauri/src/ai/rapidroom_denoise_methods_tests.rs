use super::*;
use rawler::{
    cfa::CFA,
    decoders::{Camera, RawMetadata},
    pixarray::PixU16,
    rawimage::{BlackLevel, CFAConfig, RawImage, RawPhotometricInterpretation, WhiteLevel},
};

const XTRANS: &str = "GBGGRGRGRBGBGBGGRGGRGGBGBGBRGRGRGGBG";

/// A small DNG: a mosaic, or three colours per pixel without one.
fn dng(path: &Path, pattern: Option<&str>, iso: Option<u32>) {
    const SIDE: usize = 264;
    let mut camera = Camera::new();
    camera.clean_make = "RapidRoom".into();
    camera.clean_model = "Test".into();
    camera.cfa = CFA::new(pattern.unwrap_or("RGGB"));
    camera.color_matrix.insert(
        rawler::imgop::xyz::Illuminant::D65,
        vec![1., 0., 0., 0., 1., 0., 0., 0., 1.],
    );
    let (cpp, photometric) = match pattern {
        Some(_) => (
            1,
            RawPhotometricInterpretation::Cfa(CFAConfig::new_from_camera(&camera)),
        ),
        None => (3, RawPhotometricInterpretation::LinearRaw),
    };
    let pixels = (0..SIDE * SIDE * cpp).map(|i| (i % 4000) as u16).collect();
    let raw = RawImage::new(
        camera,
        PixU16::new_with(pixels, SIDE * cpp, SIDE),
        cpp,
        [2., 1., 1.5, 1.],
        photometric,
        Some(BlackLevel::zero(1, 1, cpp)),
        Some(WhiteLevel::new(vec![4100; cpp])),
        false,
    );
    let metadata = RawMetadata {
        exif: rawler::exif::Exif {
            iso_speed: iso,
            ..Default::default()
        },
        make: "RapidRoom".into(),
        model: "Test".into(),
        lens: None,
        unique_image_id: None,
        rating: None,
    };
    tree_denoise::write_dng(
        path,
        &raw,
        &metadata,
        rawler::dng::DngCompression::Uncompressed,
        None,
    )
    .unwrap();
}

#[test]
fn each_kind_of_file_gets_the_methods_that_can_work() {
    let dir = tempfile::tempdir().unwrap();
    let file = |name: &str| dir.path().join(name);
    dng(&file("bayer.dng"), Some("RGGB"), Some(6400));
    dng(&file("no-iso.dng"), Some("RGGB"), None);
    dng(&file("x-trans.dng"), Some(XTRANS), Some(6400));
    dng(&file("linear.dng"), None, Some(6400));
    std::fs::write(file("photo.jpg"), b"\xFF\xD8\xFF\xE0").unwrap();
    std::fs::write(file("jpeg-named.ARW"), b"\xFF\xD8\xFF\xE0").unwrap();

    for (name, tree, okeinla) in [
        ("bayer.dng", true, true),
        ("no-iso.dng", false, true),
        ("x-trans.dng", false, false),
        ("linear.dng", false, false),
        ("photo.jpg", false, false),
        ("jpeg-named.ARW", false, false),
        // Not refused: Start tells that the file is missing.
        ("missing.ARW", true, true),
    ] {
        assert_eq!(
            for_photo(&file(name)),
            SensorMethods { tree, okeinla },
            "{name}"
        );
    }
}
