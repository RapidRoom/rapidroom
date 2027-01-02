use std::collections::HashMap;
use std::path::Path;

use rawler::cfa::CFA;
use rawler::decoders::Camera;
use rawler::dng::opcodes::{
    FixVignetteRadial, Opcode, OpcodeList, WarpRectilinear, WarpRectilinearCoeffs,
};
use rawler::pixarray::PixU16;
use rawler::rawimage::{BlackLevel, CFAConfig, RawImage, RawPhotometricInterpretation, WhiteLevel};
use serde_json::{Value, json};

use crate::adjustments::lens_correction::{lens_identity_from_exif, load_bundled_db};
use crate::masks::anchor::{resolve_anchors, snapshot};
use crate::render::geometry::{WarpModel, get_geometry_params_from_json, is_geometry_identity};

const DIMS: (u32, u32) = (600, 400);

/// A drone-style DNG: Lensfun does not know it, and its OpcodeList3 holds a warp and a vignette.
pub(crate) fn drone_dng(path: &Path) {
    let (w, h) = (DIMS.0 as usize, DIMS.1 as usize);
    let mut camera = Camera::new();
    camera.cfa = CFA::new("RGGB");
    camera.make = "DJI".into();
    camera.model = "FC7303".into();
    camera.clean_make = "DJI".into();
    camera.clean_model = "FC7303".into();
    camera.color_matrix.insert(
        rawler::imgop::xyz::Illuminant::D65,
        vec![
            0.7374, -0.2389, -0.0551, -0.5435, 1.3162, 0.2519, -0.1006, 0.1795, 0.6552,
        ],
    );
    let photometric = RawPhotometricInterpretation::Cfa(CFAConfig::new_from_camera(&camera));
    let mut raw = RawImage::new(
        camera,
        PixU16::new_with(vec![4000; w * h], w, h),
        1,
        [2.4, 1., 1.6, f32::NAN],
        photometric,
        Some(BlackLevel::new(&[512u16, 512, 512, 512], 2, 2, 1)),
        Some(WhiteLevel::new(vec![16383])),
        false,
    );
    raw.dng_opcodes_3 = Some(OpcodeList::new(vec![
        Opcode::WarpRectilinear(WarpRectilinear {
            version: 0x0103_0000,
            flags: 1,
            coeffs: vec![WarpRectilinearCoeffs {
                k_r0: 1.0,
                k_r1: -0.08,
                k_r2: 0.02,
                k_r3: 0.0,
                k_t0: 0.0,
                k_t1: 0.0,
            }],
            c_x: 0.5,
            c_y: 0.5,
        }),
        Opcode::FixVignetteRadial(FixVignetteRadial {
            version: 0x0103_0000,
            flags: 1,
            k: [0.6, 0.0, 0.0, 0.0, 0.0],
            c_x: 0.5,
            c_y: 0.5,
        }),
    ]));
    let metadata = rawler::decoders::RawMetadata {
        exif: Default::default(),
        make: "DJI".into(),
        model: "FC7303".into(),
        lens: None,
        unique_image_id: None,
        rating: None,
    };
    crate::ai::tree_denoise::write_dng(
        path,
        &raw,
        &metadata,
        rawler::dng::DngCompression::Uncompressed,
        None,
    )
    .unwrap();
}

fn auto(version: Option<u64>) -> Value {
    let mut adjustments = json!({ "lensCorrectionMode": "auto" });
    if let Some(version) = version {
        adjustments["cameraLensCorrectionVersion"] = json!(version);
    }
    adjustments
}

#[test]
fn only_new_edits_use_the_corrections_inside_a_dng_and_masks_follow_a_reselected_auto() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("drone.DNG");
    drone_dng(&file);
    let path = file.to_str().unwrap();

    for version in [None, Some(0), Some(1)] {
        let params = get_geometry_params_from_json(path, &auto(version));
        assert!(is_geometry_identity(&params), "{version:?}: {params:?}");
    }
    let new = get_geometry_params_from_json(path, &auto(Some(2)));
    let profile = new.lens.as_ref().expect("the DNG's own profile");
    assert!(profile.distortion.is_some() && profile.gain_map.is_some());
    let newest = get_geometry_params_from_json(path, &auto(Some(3)));
    assert_eq!(
        newest.lens.as_ref().map(|lens| lens.distortion),
        Some(profile.distortion)
    );

    // The mask of a 2.6 edit stays; choosing Auto again moves it with the picture.
    let mut edit = auto(Some(1));
    edit["masks"] = json!([{ "subMasks": [{ "type": "radial", "parameters": {
        "centerX": 80.0, "centerY": 60.0, "radiusX": 2.0, "radiusY": 2.0,
        "anchor": snapshot(&auto(Some(1)))
    } }] }]);
    let untouched = edit.clone();
    resolve_anchors(&mut edit, None, path, DIMS);
    assert_eq!(edit, untouched);

    edit["cameraLensCorrectionVersion"] = json!(2);
    resolve_anchors(&mut edit, None, path, DIMS);
    let mask = &edit["masks"][0]["subMasks"][0]["parameters"];
    let expected = WarpModel::new(&new, DIMS.0, DIMS.1)
        .warped_point(80.0, 60.0)
        .unwrap();
    assert!((expected.0 - 80.0).abs() > 2.0, "{expected:?}");
    assert!(
        (mask["centerX"].as_f64().unwrap() - expected.0).abs() < 0.01,
        "{mask} {expected:?}"
    );
    assert!((mask["centerY"].as_f64().unwrap() - expected.1).abs() < 0.01);
}

#[test]
fn a_dng_that_was_still_being_written_or_held_gets_its_correction() {
    let dir = tempfile::tempdir().unwrap();
    let has_lens = |file: &Path| {
        let params = get_geometry_params_from_json(file.to_str().unwrap(), &auto(Some(3)));
        params.lens.is_some()
    };
    let arriving = dir.path().join("arriving.DNG");
    std::fs::write(&arriving, b"the first part").unwrap();
    assert!(!has_lens(&arriving));
    drone_dng(&arriving);
    assert!(has_lens(&arriving));

    let held = dir.path().join("held.DNG");
    drone_dng(&held);
    let other_program = std::fs::File::open(&held).unwrap();
    other_program.lock().unwrap();
    assert!(!has_lens(&held));
    other_program.unlock().unwrap();
    assert!(has_lens(&held));
}

/// As exiftool does for an adapted lens that the camera could not name.
#[test]
fn a_lens_name_written_by_another_program_is_found_without_a_restart() {
    use crate::adjustments::lens_correction::init_test_lensfun_db;
    init_test_lensfun_db();
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("adapted.NEF");
    let write = |bytes: &[u8], lens: &str| {
        let exif = json!({
            "Make": "NIKON CORPORATION",
            "Model": "NIKON D7100",
            "LensModel": lens,
            "FocalLength": "18 mm",
        });
        let sidecar = crate::metadata::sidecar::get_primary_sidecar_path(&file);
        std::fs::write(&file, bytes).unwrap();
        std::fs::write(sidecar, json!({ "exif": exif }).to_string()).unwrap();
    };
    let has_lens = || {
        let params = get_geometry_params_from_json(file.to_str().unwrap(), &auto(Some(3)));
        params.lens.is_some()
    };
    write(b"photo", "No Such Lens 1mm");
    assert!(!has_lens());
    write(
        b"photo with a lens name",
        "AF-S DX VR Zoom-Nikkor 18-105mm f/3.5-5.6G ED",
    );
    assert!(has_lens());
}

/// Another program can hold a file for a moment.
#[test]
fn a_raw_that_could_not_be_read_once_is_read_again() {
    use crate::decode::as_shot::as_shot_for;
    let dir = tempfile::tempdir().unwrap();
    for recipe in [json!({}), json!({ "cameraMatch": true })] {
        let file = dir.path().join(format!("{}.DNG", recipe.to_string().len()));
        drone_dng(&file);
        let expected =
            crate::decode::raw_processing::read_as_shot(&std::fs::read(&file).unwrap()).unwrap();
        let temperature = || {
            as_shot_for(file.to_str().unwrap(), &recipe)
                .white_balance
                .temperature
        };
        let other_program = std::fs::File::open(&file).unwrap();
        other_program.lock().unwrap();
        assert_ne!(temperature(), expected.white_balance.temperature);
        other_program.unlock().unwrap();
        assert_eq!(
            temperature(),
            expected.white_balance.temperature,
            "{recipe}"
        );
    }
}

#[cfg(unix)]
#[test]
fn a_photo_that_could_not_be_opened_counts_as_neither_measured_nor_without_camera() {
    use crate::adjustments::{auto_ca, develop_defaults::camera_of};
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("closed.DNG");
    drone_dng(&file);
    let allow = |mode| {
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(mode)).unwrap();
    };
    allow(0o000);
    if std::fs::File::open(&file).is_ok() {
        return; // root may read everything
    }
    assert_eq!(camera_of(&file), None);
    assert_eq!(auto_ca::measure_raw(&file), None);
    assert!(!auto_ca::is_measured(&file));
    allow(0o644);
    assert_eq!(camera_of(&file).unwrap().model, "FC7303");
}

/// 2.6 compared Lensfun camera names with their spaces, so "GFX 100RF" was not "GFX100RF".
#[test]
fn an_edit_from_2_6_keeps_the_lensfun_matches_of_2_6() {
    let db = load_bundled_db();
    let identity = |model: &str, version: Option<u64>| {
        let exif = HashMap::from([
            ("Make".to_string(), "FUJIFILM".to_string()),
            ("Model".to_string(), model.to_string()),
        ]);
        lens_identity_from_exif(&db, &exif, &auto(version))
    };
    let known = identity("GFX100RF", Some(1)).expect("2.6 knew this spelling");
    assert_eq!(identity("GFX 100RF", Some(2)), Some(known.clone()));
    assert_eq!(identity("GFX 100RF", Some(3)), Some(known));
    for version in [None, Some(0), Some(1)] {
        assert_eq!(identity("GFX 100RF", version), None, "{version:?}");
    }
}

#[test]
fn equal_corrections_under_two_policies_leave_a_bitmap_mask_alone() {
    let mut edit = json!({
        "lensCorrectionMode": "auto",
        "cameraLensCorrectionVersion": 2,
        "transformDistortion": 20.0,
    });
    let mut old = edit.clone();
    old["cameraLensCorrectionVersion"] = json!(1);
    edit["masks"] = json!([{ "subMasks": [{
        "type": "ai-subject",
        "parameters": { "anchor": snapshot(&old) }
    }] }]);
    resolve_anchors(&mut edit, None, "photo.ARW", DIMS);
    let params = &edit["masks"][0]["subMasks"][0]["parameters"];
    assert!(params["sourceWarp"].is_null(), "{params}");
    assert_eq!(params["anchor"]["cameraLensCorrectionVersion"], 2);
}

/// `AF-S DX VR Zoom-Nikkor ...` is found by its words only.
#[test]
fn a_lens_found_by_its_words_comes_after_the_profile_in_a_dng() {
    use crate::adjustments::lens_correction::{Shot, init_test_lensfun_db, remember_shot};
    init_test_lensfun_db();
    let dir = tempfile::tempdir().unwrap();
    let exif = HashMap::from([
        ("Make".to_string(), "NIKON CORPORATION".to_string()),
        ("Model".to_string(), "NIKON D7100".to_string()),
        (
            "LensModel".to_string(),
            "AF-S DX VR Zoom-Nikkor 18-105mm f/3.5-5.6G ED".to_string(),
        ),
        ("FocalLength".to_string(), "18 mm".to_string()),
    ]);
    let distortion = |name: &str, version: u64| {
        let path = dir.path().join(name);
        let path = path.to_str().unwrap();
        remember_shot(path, Shot::from_exif(&exif));
        get_geometry_params_from_json(path, &auto(Some(version)))
            .lens
            .and_then(|lens| lens.distortion)
    };
    drone_dng(&dir.path().join("own.DNG"));
    let own = distortion("own.DNG", 2);
    assert!(own.is_some());
    assert_eq!(distortion("own.DNG", 3), own);

    std::fs::write(dir.path().join("plain.NEF"), b"no profile").unwrap();
    assert_eq!(distortion("plain.NEF", 2), None);
    let found = distortion("plain.NEF", 3);
    assert!(found.is_some() && found != own);

    // A frame saved in 2.9 stays with the picture it was drawn on.
    let signature = |name: &str, version: u64| {
        let path = dir.path().join(name);
        crate::export::export_framing::geometry_signature(
            path.to_str().unwrap(),
            &auto(Some(version)),
        )
    };
    assert_eq!(signature("own.DNG", 2), signature("own.DNG", 3));
    assert_ne!(signature("plain.NEF", 2), signature("plain.NEF", 3));
}
