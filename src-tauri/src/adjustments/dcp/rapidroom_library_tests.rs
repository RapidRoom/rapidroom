use super::super::rapidroom_render_tests::{AS_SHOT, light, profile};
use super::super::{ProfileId, parser};
use super::*;
use crate::decode::baseline_exposure::RawExposure;
use crate::render::adjustment_utils::{base_look, copy_camera_look};
use crate::render::options::RenderOptions;
use crate::render::uniforms::get_all_adjustments_from_json;
use serde_json::json;

/// A profile of its own for each test: the installed ones are shared.
fn install(camera: &str, name: &str, id: u8) -> ProfileChoice {
    let profile = DcpProfile {
        id: ProfileId([id; 32]),
        profile_name: name.into(),
        unique_camera_model: camera.into(),
        ..profile()
    };
    let choice = ProfileChoice {
        name: name.into(),
        digest: profile.id.to_hex(),
    };
    install_for_test(vec![profile]);
    choice
}

fn shot(camera: &str) -> AsShot {
    AsShot {
        white_balance: AS_SHOT,
        exposure: RawExposure {
            scene_referred: true,
            dng_baseline: Some(0.35),
            camera_baseline: Some(0.35),
            ..Default::default()
        },
        camera: Some(RawCamera {
            id: camera_id(camera),
            to_working: light(AS_SHOT).camera_to_working,
        }),
        ..AsShot::reference()
    }
}

fn edit(choice: &ProfileChoice) -> Value {
    json!({ "baselineExposure": true, "toneMapper": "agx", "cameraProfile": choice })
}

#[test]
fn camera_names_match_whatever_their_spelling() {
    assert_eq!(camera_id("NIKON Z 8"), camera_id("Nikon Z8"));
    assert_ne!(camera_id("Nikon Z 8"), camera_id("Nikon Z 9"));
}

#[test]
fn the_exact_file_is_used_before_one_of_the_same_name() {
    let first = install("Find Camera", "Portrait", 1);
    let second = install("Find Camera", "Portrait", 2);
    let camera = camera_id("find camera");
    let digest = |choice: &ProfileChoice| find(choice, camera).map(|found| found.digest.clone());
    assert_eq!(digest(&first), Some(first.digest.clone()));
    assert_eq!(digest(&second), Some(second.digest.clone()));
    let updated = ProfileChoice {
        digest: "another version".into(),
        ..first.clone()
    };
    assert_eq!(digest(&updated), Some(first.digest));
}

#[test]
fn another_camera_gets_its_own_profile_of_that_name_or_none() {
    let here = install("Camera One", "Vivid", 3);
    let there = install("Camera Two", "Vivid", 4);
    let found = find(&here, camera_id("Camera Two")).unwrap();
    assert_eq!(found.digest, there.digest);
    assert!(find(&here, camera_id("Camera Three")).is_none());
}

#[test]
fn a_profile_replaces_match_camera_and_the_tone_mapper() {
    let choice = install("Look Camera", "Standard", 5);
    let look = |edit: &Value| base_look(edit, true, shot("Look Camera"), RenderOptions::default());
    let profiled = look(&edit(&choice));
    assert!(!profiled.agx);
    assert_eq!(profiled.exposure, 0.35);

    let uniforms = |edit: &Value, is_raw: bool, camera: &str| {
        get_all_adjustments_from_json(edit, is_raw, shot(camera), RenderOptions::default()).global
    };
    let global = uniforms(&edit(&choice), true, "Look Camera");
    assert_eq!(global.camera_profile[..2], [1.0, 1.0]);
    assert!(global.camera_profile[2].is_finite());
    assert_eq!(global.tonemapper_mode, 0);

    let mut half = edit(&choice);
    half[CAMERA_PROFILE_AMOUNT_KEY] = 50.into();
    assert_eq!(uniforms(&half, true, "Look Camera").camera_profile[1], 0.5);
    assert!((look(&half).exposure - 0.175).abs() < 1e-6);
}

/// Lightroom brightens these cameras too; a DNG that says 0 means it.
#[test]
fn a_profile_starts_from_the_exposure_of_lightroom_on_the_scale_of_the_raw() {
    let choice = install("Unknown Camera", "Standard", 9);
    let exposure = |edit: &Value, dng_baseline: Option<f32>, camera_baseline: Option<f32>| {
        let mut shot = shot("Unknown Camera");
        shot.exposure.dng_baseline = dng_baseline;
        shot.exposure.camera_baseline = camera_baseline;
        base_look(edit, true, shot, RenderOptions::default()).exposure
    };
    let profiled = edit(&choice);
    assert_eq!(exposure(&profiled, None, None), 0.3);
    // A DNG is taken at its word, zero included.
    for stated in [0.0, 0.35] {
        assert_eq!(exposure(&profiled, Some(stated), Some(stated)), stated);
    }
    // Our raws of these cameras are white at 15360, as the camera says. Adobe's 0.35 is for
    // white at 16383: taken as it is, photos come out brighter than Lightroom's. Counted once.
    let mut compensated = profiled.clone();
    compensated["cameraExposureCompensation"] = true.into();
    let white = ((16383.0 - 512.0) / (15360.0 - 512.0_f32)).log2();
    for edit in [&profiled, &compensated] {
        assert!((exposure(edit, None, Some(0.35)) - (0.35 - white)).abs() < 1e-3);
    }
    let mut plain = profiled.clone();
    plain[CAMERA_PROFILE_KEY] = Value::Null;
    assert_eq!(exposure(&plain, None, None), 0.0);
}

/// Neither an edit without a profile, nor one whose file is not here, changes.
#[test]
fn without_a_usable_profile_an_edit_renders_as_before() {
    let choice = install("Other Camera", "Neutral", 6);
    let mut plain = edit(&choice);
    plain.as_object_mut().unwrap().remove(CAMERA_PROFILE_KEY);
    let bytes = |edit: &Value, is_raw: bool, shot: AsShot| {
        let all = get_all_adjustments_from_json(edit, is_raw, shot, RenderOptions::default());
        assert_eq!(all.global.camera_profile, [0.0; 4]);
        assert!(table_lut(edit, is_raw, shot).is_none());
        bytemuck::bytes_of(&all).to_vec()
    };
    let before = bytes(&plain, true, shot("Third Camera"));
    assert_eq!(bytes(&edit(&choice), true, shot("Third Camera")), before);
    plain[CAMERA_PROFILE_KEY] = Value::Null;
    assert_eq!(bytes(&plain, true, shot("Third Camera")), before);
    let not_raw = bytes(&plain, false, shot("Other Camera"));
    assert_eq!(bytes(&edit(&choice), false, shot("Other Camera")), not_raw);
}

#[test]
fn tables_follow_the_white_balance_and_are_kept() {
    let choice = install("Table Camera", "Standard", 7);
    let shot = shot("Table Camera");
    let as_shot = table_lut(&edit(&choice), true, shot).unwrap();
    let mut warm = edit(&choice);
    warm["whiteBalance"] = json!({ "temperature": 3000.0, "tint": 0.0 });
    let warmed = table_lut(&warm, true, shot).unwrap();
    assert_ne!(as_shot.data, warmed.data);
    let mut brighter = edit(&choice);
    brighter["exposure"] = 1.into();
    assert_eq!(table_lut(&brighter, true, shot).unwrap().data, as_shot.data);
}

#[test]
fn a_raw_with_a_profile_counts_as_edited() {
    crate::adjustments::develop_defaults::with_factory_settings(|| {
        let raw = Path::new("/photos/never-read.ARW");
        let mut adjustments = crate::render::adjustment_utils::default_adjustments(raw);
        let edited =
            |edit: &Value| crate::metadata::sidecar::is_image_edited(edit, raw, true, None);
        assert!(!edited(&adjustments));
        adjustments[CAMERA_PROFILE_KEY] = Value::Null;
        assert!(!edited(&adjustments));
        adjustments[CAMERA_PROFILE_KEY] = json!({ "name": "Standard", "digest": "" });
        assert!(edited(&adjustments));
    });
}

#[test]
fn a_picture_made_from_the_edit_keeps_the_profile() {
    let source = json!({ "cameraProfile": { "name": "Standard", "digest": "a" }, "cameraProfileAmount": 40, "exposure": 1 });
    let mut target = json!({});
    copy_camera_look(&source, &mut target);
    assert_eq!(target["cameraProfile"], source["cameraProfile"]);
    assert_eq!(target["cameraProfileAmount"], 40);
    assert!(target.get("exposure").is_none());
}

#[test]
fn reads_the_profiles_in_a_folder_and_skips_broken_files() {
    let folder = tempfile::tempdir().unwrap();
    std::fs::write(folder.path().join("a.dcp"), b"not a profile").unwrap();
    std::fs::write(folder.path().join("b.DCP"), parser::tests::synthetic_dcp()).unwrap();
    std::fs::write(folder.path().join("c.txt"), parser::tests::synthetic_dcp()).unwrap();
    let names: Vec<_> = read_folder(folder.path())
        .into_iter()
        .map(|profile| profile.profile_name)
        .collect();
    assert_eq!(names, ["Test Profile"]);
    assert!(read_folder(&folder.path().join("missing")).is_empty());
}

#[test]
fn a_missing_profile_is_named() {
    let choice = install("Named Camera", "Standard", 8);
    let missing =
        |edit: &Value, is_raw, camera: &str| missing_profile(edit, is_raw, || shot(camera));
    assert_eq!(missing(&edit(&choice), true, "Named Camera"), None);
    assert_eq!(
        missing(&edit(&choice), true, "Bare Camera"),
        Some("Standard".into())
    );
    assert_eq!(missing(&edit(&choice), false, "Bare Camera"), None);
    assert_eq!(missing(&json!({}), true, "Bare Camera"), None);
    // A merged photo: no file would help.
    assert_eq!(
        missing_profile(&edit(&choice), true, || AsShot {
            camera: None,
            ..shot("Bare Camera")
        }),
        None
    );
}

#[test]
fn an_import_keeps_usable_files_once_and_names_the_others() {
    let folder = tempfile::tempdir().unwrap();
    let sources = tempfile::tempdir().unwrap();
    let good = sources.path().join("Mine.dcp");
    let bad = sources.path().join("Broken.dcp");
    std::fs::write(&good, parser::tests::synthetic_dcp()).unwrap();
    std::fs::write(&bad, b"not a profile").unwrap();
    let app = folder.path().join("camera-profiles");

    let first = import_files(&app, &[good.clone(), bad]).unwrap();
    assert_eq!(first.imported.len(), 1);
    assert_eq!(first.failed, ["Broken.dcp"]);
    let again = import_files(&app, &[good]).unwrap();
    assert_eq!(again.imported, first.imported);
    let files: Vec<_> = std::fs::read_dir(&app)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    assert_eq!(files.len(), 1);
    assert_eq!(read_folder(&app)[0].file_path, files[0]);
}

#[test]
fn black_and_white_profiles_are_recognised() {
    let colour = profile();
    assert!(!colour.is_black_and_white());
    let mut grey = colour.clone();
    let table = grey.look_table.as_mut().unwrap();
    for (i, change) in table.data.iter_mut().enumerate() {
        change[1] = if i % table.sat_div as usize == 0 {
            1.0
        } else if i == 1 {
            1e-4
        } else {
            0.0
        };
    }
    assert!(grey.is_black_and_white());
}

#[test]
fn a_profile_named_by_lightroom_is_used_only_where_it_is_installed() {
    use crate::library::preset_converter::{
        convert_xmp_sidecar_to_preset_for_image, convert_xmp_to_preset,
    };
    let choice = install("Lightroom Camera", "Lightroom Standard", 9);
    let xmp = |name: &str| format!(r#"<root crs:Exposure2012="1" crs:CameraProfile="{name}"/>"#);
    let photo = |path: &str, camera: &str| {
        crate::decode::as_shot::remember(path, shot(camera));
        let xmp = xmp("Lightroom Standard");
        convert_xmp_sidecar_to_preset_for_image(&xmp, Path::new(path)).unwrap()
    };
    // The report the user reads, for the profile alone.
    let reported = |preset: &_| {
        let packet = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description xmlns:crs="http://ns.adobe.com/camera-raw-settings/1.0/" crs:CameraProfile="Lightroom Standard"/></rdf:RDF></x:xmpmeta>"#;
        crate::integrations::lightroom_report::settings_report(packet, preset).settings[0].reason
    };
    let here = photo("/photos/profile-here.ARW", "Lightroom Camera");
    assert_eq!(here.adjustments["cameraProfile"], json!(choice));
    assert_eq!(reported(&here), "cameraProfileUsed");
    let elsewhere = photo("/photos/profile-elsewhere.ARW", "Profileless Camera");
    assert!(elsewhere.adjustments.get("cameraProfile").is_none());
    assert_eq!(reported(&elsewhere), "cameraProfile");
    let picture = photo("/photos/profile-picture.jpg", "Lightroom Camera");
    assert!(picture.adjustments.get("cameraProfile").is_none());

    let preset = convert_xmp_to_preset(&xmp("Lightroom Standard")).unwrap();
    assert_eq!(
        preset.adjustments["cameraProfile"]["name"],
        "Lightroom Standard"
    );
    assert_eq!(preset.unavailable_reason, None);
    let unknown = convert_xmp_to_preset(&xmp("Nobody Has This")).unwrap();
    assert!(unknown.adjustments.get("cameraProfile").is_none());
    assert!(unknown.unavailable_reason.is_some());

    let (exported, unsupported) = crate::library::preset_xmp::serialize(&preset).unwrap();
    assert!(exported.contains(r#"crs:CameraProfile="Lightroom Standard""#));
    assert!(
        !unsupported
            .iter()
            .any(|key| key.starts_with("cameraProfile"))
    );
}

/// Every number of its colour matrix is 0: the file can be read, but no photo rendered with it.
#[test]
fn a_profile_without_a_usable_matrix_is_not_imported() {
    let mut data = parser::tests::synthetic_dcp();
    let number = |data: &[u8], at: usize| {
        u32::from_le_bytes(data[at..at + 4].try_into().expect("four bytes")) as usize
    };
    let first = number(&data, 4) + 2;
    let matrix = (first..data.len())
        .step_by(12)
        .find(|&at| data[at..at + 2] == 50721_u16.to_le_bytes())
        .map(|at| number(&data, at + 8))
        .expect("a colour matrix");
    for at in (matrix..matrix + 72).step_by(8) {
        data[at..at + 4].fill(0);
    }
    let sources = tempfile::tempdir().unwrap();
    let file = sources.path().join("Empty.dcp");
    std::fs::write(&file, data).unwrap();
    assert_eq!(parse_dcp(&file).unwrap().len(), 1);

    let app = tempfile::tempdir().unwrap();
    let result = import_files(app.path(), &[file]).unwrap();
    assert_eq!(result.failed, ["Empty.dcp"]);
    assert!(read_folder(app.path()).is_empty());
}

#[test]
fn an_imported_edit_shows_all_of_its_profile() {
    use crate::library::preset_converter::convert_xmp_sidecar_to_preset_for_image;
    install("Whole Camera", "Whole Standard", 64);
    crate::decode::as_shot::remember("/photos/whole.ARW", shot("Whole Camera"));
    let xmp = r#"<root crs:Exposure2012="1" crs:CameraProfile="Whole Standard"/>"#;
    let imported =
        convert_xmp_sidecar_to_preset_for_image(xmp, Path::new("/photos/whole.ARW")).unwrap();
    // An import is merged into the photo's edit, which may hold another Amount.
    assert_eq!(imported.adjustments["cameraProfileAmount"], 100);
}

#[test]
fn a_finished_picture_reports_no_missing_profile() {
    use crate::integrations::lightroom_report::settings_report_for_image;
    use crate::library::preset_converter::convert_xmp_sidecar_to_preset_for_image;
    let xmp = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description xmlns:crs="http://ns.adobe.com/camera-raw-settings/1.0/" crs:Contrast2012="10" crs:CameraProfile="Embedded"/></rdf:RDF></x:xmpmeta>"#;
    let reported = |path: &str| {
        let path = Path::new(path);
        let preset = convert_xmp_sidecar_to_preset_for_image(xmp, path).unwrap();
        let report = settings_report_for_image(xmp, &preset, path);
        report
            .settings
            .iter()
            .any(|setting| setting.field == "CameraProfile")
    };
    assert!(!reported("/photos/finished.jpg"));
    assert!(reported("/photos/raw.ARW"));
}
