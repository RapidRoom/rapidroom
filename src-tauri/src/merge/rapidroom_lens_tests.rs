use super::*;
use crate::merge::dng::{DngDescription, encode_linear_dng};
use crate::merge::raster::Raster;
use crate::render::geometry::{GeometryParams, WarpModel, get_geometry_params_from_json};

fn table() -> SonyTable {
    SonyTable {
        samples: [
            0, 1, 4, 10, 18, 30, 43, 59, 79, 102, 129, 162, 199, 244, 297, 358,
        ],
        knots: 16,
    }
}

fn encoded(lens: &WarpRectilinear, size: (usize, usize)) -> Vec<u8> {
    let description = DngDescription {
        make: "SONY",
        model: "ILCE-7CM2",
        baseline_exposure: 0.0,
        preview: None,
        lens: Some(lens),
        white_balance: None,
    };
    encode_linear_dng(&Raster::new(size.0, size.1, 3), &description).unwrap()
}

fn dng_params(bytes: &[u8]) -> GeometryParams {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("merge.dng");
    std::fs::write(&path, bytes).unwrap();
    let adjustments = json!({
        "lensCorrectionMode": "auto",
        "cameraLensCorrectionVersion": 2,
    });
    get_geometry_params_from_json(path.to_str().unwrap(), &adjustments)
}

fn dng_model(bytes: &[u8], size: (u32, u32)) -> WarpModel {
    WarpModel::new(&dng_params(bytes), size.0, size.1)
}

fn sony_model(size: (u32, u32)) -> WarpModel {
    let table = table();
    WarpModel::new(
        &GeometryParams {
            sony_distortion: Some(table.samples),
            sony_knots: table.knots,
            ..Default::default()
        },
        size.0,
        size.1,
    )
}

fn distance(a: (f64, f64), b: (f64, f64)) -> f64 {
    (a.0 - b.0).hypot(a.1 - b.1)
}

/// The source point of the output point that shows `offset` of the camera's own correction.
/// The reader finds its own crop, so the picture is a little larger, the same everywhere.
fn matching_source(model: &WarpModel, (dx, dy): (f64, f64)) -> (f64, f64) {
    let scale = f64::from(model.auto_crop_scale)
        / SonyDistortion::new(table(), 1.0).auto_crop(0.0, 0.0, 0.0);
    model.source_point(
        f64::from(model.cx) + dx * scale,
        f64::from(model.cy) + dy * scale,
    )
}

#[test]
fn a_merged_dng_round_trips_the_sony_table() {
    let size = (600, 400);
    let full = Rect::full(size.0, size.1);
    let warp = fit(table(), size, full).unwrap();
    let bytes = encoded(&warp, size);
    let embedded = crate::decode::raw_processing::embedded_lens(&bytes).unwrap();
    assert!(embedded.opcodes.iter().any(|opcode| matches!(
        opcode,
        rawler::dng::opcodes::Opcode::WarpRectilinear(found) if found == &warp
    )));

    let expected = sony_model((size.0 as u32, size.1 as u32));
    let actual = dng_model(&bytes, (size.0 as u32, size.1 as u32));
    let larger = f64::from(actual.auto_crop_scale)
        / SonyDistortion::new(table(), 1.0).auto_crop(0.0, 0.0, 0.0);
    assert!((1.0..1.005).contains(&larger), "{larger}");
    for y in [0.0, 100.0, 200.0, 300.0, 400.0] {
        for x in [0.0, 150.0, 300.0, 450.0, 600.0] {
            let error = distance(
                expected.source_point(x, y),
                matching_source(&actual, (x - 300.0, y - 200.0)),
            );
            assert!(error < 0.03, "{x},{y}: {error}");
        }
    }
}

#[test]
fn a_crop_keeps_the_lens_centre_and_radial_coordinates() {
    let full_size = (600, 400);
    let crop = Rect {
        x: 50,
        y: 40,
        width: 450,
        height: 300,
    };
    let warp = fit(table(), full_size, crop).unwrap();
    let bytes = encoded(&warp, (crop.width, crop.height));
    let expected = sony_model((full_size.0 as u32, full_size.1 as u32));
    let actual = dng_model(&bytes, (crop.width as u32, crop.height as u32));
    let centre = (
        full_size.0 as f64 / 2.0 - crop.x as f64,
        full_size.1 as f64 / 2.0 - crop.y as f64,
    );
    assert!(distance((actual.cx as f64, actual.cy as f64), centre) < 1e-4);
    let global_centre = (centre.0 + crop.x as f64, centre.1 + crop.y as f64);

    for (dx, dy) in [
        (0.0, 0.0),
        (50.0, 25.0),
        (-80.0, 40.0),
        (100.0, -60.0),
        (240.0, 150.0),
    ] {
        let full_point = expected.source_point(global_centre.0 + dx, global_centre.1 + dy);
        let (x, y) = matching_source(&actual, (dx, dy));
        let error = distance(full_point, (x + crop.x as f64, y + crop.y as f64));
        assert!(error < 0.03, "{dx},{dy}: {error}");
    }
}

/// Lensfun knows this lens only by name; the camera's own correction must survive the merge.
#[test]
fn a_lens_that_lensfun_knows_without_distortion_keeps_the_stored_one() {
    use crate::adjustments::lens_correction::{
        Shot, init_test_lensfun_db, lens_profile, remember_shot,
    };
    init_test_lensfun_db();
    let size = (600, 400);
    let warp = fit(table(), size, Rect::full(size.0, size.1)).unwrap();
    let directory = tempfile::tempdir().unwrap();
    let auto = json!({ "lensCorrectionMode": "auto", "cameraLensCorrectionVersion": 2 });
    let exif = |lens: &str| {
        std::collections::HashMap::from([
            ("Make".to_string(), "SONY".to_string()),
            ("Model".to_string(), "ILCE-7CM2".to_string()),
            ("LensModel".to_string(), lens.to_string()),
        ])
    };
    let geometry = |name: &str, lens: &str| {
        let path = directory.path().join(name);
        std::fs::write(&path, encoded(&warp, size)).unwrap();
        let path = path.to_str().unwrap();
        remember_shot(path, Shot::from_exif(&exif(lens)));
        get_geometry_params_from_json(path, &auto)
    };
    let known = "E 35-150mm F2.0-F2.8 A058";
    let source = directory.path().join("source.arw");
    let source = source.to_str().unwrap();
    remember_shot(source, Shot::from_exif(&exif(known)));
    let profile = lens_profile(source, &auto).expect("Lensfun knows the name");
    assert!(profile.distortion.is_none());

    let (named, unknown) = (
        geometry("known.dng", known),
        geometry("unknown.dng", "No Such Lens 1mm"),
    );
    assert!(unknown.lens.as_ref().unwrap().distortion.is_some());
    assert_eq!(
        named.lens.as_ref().unwrap().distortion,
        unknown.lens.as_ref().unwrap().distortion
    );
    let shown = directory.path().join("unknown.dng");
    let shown = crate::adjustments::lens_correction::lens_correction_info(
        shown.to_str().unwrap().into(),
        auto.clone(),
    );
    assert_eq!(shown.unwrap().model, "No Such Lens 1mm");
    let models = [&named, &unknown].map(|p| WarpModel::new(p, size.0 as u32, size.1 as u32));
    assert_eq!(
        models[0].source_point(20.0, 30.0),
        models[1].source_point(20.0, 30.0)
    );
}

#[test]
fn a_lensfun_profile_stays_untouched() {
    assert!(for_merge("not-read.ARW", (600, 400), Rect::full(600, 400), true).is_none());
}

#[test]
fn centred_dng_and_raw_geometry_keep_legacy_coordinates() {
    let size = (600, 400);
    let warp = fit(table(), size, Rect::full(size.0, size.1)).unwrap();
    let params = dng_params(&encoded(&warp, size));
    // No centre: the coordinates and the saved framings stay as they were.
    assert_eq!(params.lens.as_ref().unwrap().distortion_center, None);
    let mut centred = params.clone();
    centred.lens.as_mut().unwrap().distortion_center = Some([0.5, 0.5]);
    let current = WarpModel::new(&params, size.0 as u32, size.1 as u32);
    let explicit = WarpModel::new(&centred, size.0 as u32, size.1 as u32);
    assert_eq!(
        current.auto_crop_scale.to_bits(),
        explicit.auto_crop_scale.to_bits()
    );
    for y in [0.0, 137.0, 200.0, 319.0, 400.0] {
        for x in [0.0, 113.0, 300.0, 487.0, 600.0] {
            assert_eq!(current.source_point(x, y), explicit.source_point(x, y));
            assert_eq!(current.warped_point(x, y), explicit.warped_point(x, y));
        }
    }

    let table = table();
    let sony = sony_model((size.0 as u32, size.1 as u32));
    let auto_crop = SonyDistortion::new(table, 1.0).auto_crop(0.0, 0.0, 0.0);
    assert_eq!(sony.auto_crop_scale, auto_crop as f32);
    for (x, y) in [
        (0.0, 0.0),
        (600.0, 0.0),
        (0.0, 400.0),
        (600.0, 400.0),
        (300.0, 200.0),
    ] {
        let dx = x - size.0 as f64 / 2.0;
        let dy = y - size.1 as f64 / 2.0;
        let half_diagonal = (size.0 as f64).hypot(size.1 as f64) / 2.0;
        let radius = dx.hypot(dy) * (1.0 / (half_diagonal * half_diagonal)).sqrt();
        let factor = SonyCameraData::distortion_factor_and_slope(&table, radius).0
            / f64::from(sony.auto_crop_scale);
        assert_eq!(
            sony.source_point(x, y),
            (300.0 + dx * factor, 200.0 + dy * factor)
        );
    }
}
