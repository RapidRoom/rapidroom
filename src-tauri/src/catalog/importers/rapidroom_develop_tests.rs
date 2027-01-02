use super::rapidroom_start::FROM_DEFAULTS;
use super::*;
use crate::app::settings::AppSettings;
use crate::decode::image_loader::still_frame;
use crate::integrations::lightroom::catalog::Catalog;
use crate::integrations::lightroom::develop::{
    map_adjustments, preview_lightroom_develop, read_photo,
};
use crate::integrations::lightroom::test_catalog::TestCatalog;
use crate::merge::dng::{DngDescription, encode_linear_dng};
use crate::merge::raster::Raster;
use rusqlite::params;
use serde_json::json;
use std::collections::BTreeMap;

const WIDTH: usize = 300;
const HEIGHT: usize = 200;

const EDIT: &str = r#"s = { ProcessVersion = "15.4", HasSettings = true,
  WhiteBalance = "Custom", Temperature = 3200, Tint = 20,
  Exposure2012 = 1, Contrast2012 = 10, Dehaze = -15, Texture = -999999,
  CropLeft = 0.1, CropTop = 0.2, CropRight = 0.8, CropBottom = 0.9, CropAngle = 3,
  LensProfileEnable = 1, LensProfileDistortionScale = 80, LensProfileVignettingScale = 60,
  ToneCurvePV2012 = { 0, 0, 64, 50, 192, 210, 255, 255 },
  ParametricShadows = -20, ParametricHighlights = 15, ParametricDarks = 0, ParametricLights = 0,
  ParametricShadowSplit = 25, ParametricMidtoneSplit = 50, ParametricHighlightSplit = 75,
  MaskGroupBasedCorrections = { { CorrectionName = "Sky", CorrectionAmount = 1,
    CorrectionActive = true, LocalExposure2012 = -0.25,
    CorrectionMasks = { { What = "Mask/Gradient", MaskName = "Sky", MaskActive = true,
      MaskValue = 1, ZeroX = 0.5, ZeroY = 0.6, FullX = 0.5, FullY = 0.2 } } } } }"#;

struct Library {
    dir: tempfile::TempDir,
    catalog: TestCatalog,
}

impl Library {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let catalog = TestCatalog::create(&dir.path().join("test.lrcat"));
        catalog
            .connection
            .execute_batch(
                "ALTER TABLE Adobe_images ADD COLUMN orientation;
                CREATE TABLE Adobe_imageDevelopSettings (image, text, fileWidth, fileHeight);
                CREATE TABLE Adobe_libraryImageDevelopHistoryStep (image, text, dateCreated);",
            )
            .unwrap();
        catalog.root(1, &format!("{}/", dir.path().display()), None);
        catalog.folder(1, 1, "");
        Self { dir, catalog }
    }

    fn path(&self) -> PathBuf {
        self.dir.path().join("test.lrcat")
    }

    /// A real, tiny DNG with the EXIF orientation `exif`, shown as `code` in Lightroom.
    fn photo(&self, id: i64, exif: u8, code: &str, edit: &str) -> PathBuf {
        let name = format!("photo{id}");
        self.catalog.image(id, 1, &name, "DNG");
        let raster = Raster::new(WIDTH, HEIGHT, 3);
        let description = DngDescription {
            make: "Test",
            model: "Camera",
            baseline_exposure: 0.0,
            preview: None,
            lens: None,
        };
        let mut dng = encode_linear_dng(&raster, &description).unwrap();
        let entry = [0x12, 0x01, 3, 0, 1, 0, 0, 0, 1, 0];
        let at = dng.windows(10).rposition(|w| w == entry).unwrap();
        dng[at + 8] = exif;
        let path = self.dir.path().join(format!("{name}.DNG"));
        std::fs::write(&path, dng).unwrap();
        self.develop(id, code, edit);
        path
    }

    fn develop(&self, id: i64, code: &str, edit: &str) {
        self.sql(
            "UPDATE Adobe_images SET orientation = ?2 WHERE id_local = ?1",
            params![id, code],
        );
        self.sql(
            "DELETE FROM Adobe_imageDevelopSettings WHERE image = ?1",
            [id],
        );
        self.sql(
            "INSERT INTO Adobe_imageDevelopSettings VALUES (?1, ?2, ?3, ?4)",
            params![id, edit, WIDTH as i64, HEIGHT as i64],
        );
    }

    fn sql(&self, sql: &str, params: impl rusqlite::Params) {
        self.catalog.connection.execute(sql, params).unwrap();
    }

    fn as_shot(&self, id: i64) {
        self.sql(
            "INSERT INTO Adobe_libraryImageDevelopHistoryStep VALUES (?1, ?2, 0)",
            params![
                id,
                "s = { WhiteBalance = \"As Shot\", Temperature = 5200, Tint = 6 }"
            ],
        );
    }

    /// What the Albums menu's import writes, without the mark for strong colours.
    fn albums_menu(&self, id: i64) -> Value {
        let path = self.path().to_string_lossy().into_owned();
        let preview =
            tauri::async_runtime::block_on(preview_lightroom_develop(path, HashMap::new()))
                .unwrap();
        let photo = preview.photos.into_iter().find(|p| p.id == id).unwrap();
        assert_eq!(photo.error, None);
        let mut edit = photo.adjustments;
        start_from_defaults(&mut edit, &parse_virtual_path(&photo.path).0);
        without_color_fit(edit)
    }

    fn another_app(&self, id: i64, photo: &Path, base: Option<PhotoBase>) -> Done {
        self.another_app_report(id, photo, base).0
    }

    /// The import and what its notice counts as not transferred.
    fn another_app_report(
        &self,
        id: i64,
        photo: &Path,
        base: Option<PhotoBase>,
    ) -> (Done, BTreeMap<String, usize>) {
        let source = SourceApp::Lightroom.read(&self.path()).unwrap();
        let options = ApplyOptions {
            start_from_edits: true,
            keep_synced: true,
            ..ApplyOptions::default()
        };
        let ctx = Ctx::new(&source, "src_test".into(), options);
        let image = source
            .images
            .iter()
            .find(|image| image.key == id.to_string())
            .unwrap();
        let base = base.map(|value| Row {
            entity: photo.to_string_lossy().into_owned(),
            value,
        });
        let work = Work {
            image,
            values: ctx.values(image),
            base: base.as_ref(),
        };
        let tag = image.master_key.as_ref().map(|_| ctx.copy_tag(&image.key));
        let done = sync_photo(&work, &ctx, &HashMap::new(), photo, tag.as_deref()).unwrap();
        (done, ctx.develop.as_ref().unwrap().not_transferred())
    }
}

fn stored(record: &str) -> Value {
    sidecar::load_sidecar(&parse_virtual_path(record).1).adjustments
}

/// Without the mark for strong colours, which comes from the photo and not from Lightroom.
fn saved(record: &str) -> Value {
    without_color_fit(stored(record))
}

fn without_color_fit(mut adjustments: Value) -> Value {
    if let Some(fields) = adjustments.as_object_mut() {
        fields.remove("colorFitVersion");
    }
    adjustments
}

/// #1172: a new import shows glowing reds the new way, an edit from before keeps its picture.
#[test]
fn a_catalog_import_marks_how_strong_colours_fit() {
    let library = Library::new();
    let photo = library.photo(1, 1, "AB", EDIT);
    let first = library.another_app(1, &photo, None);
    assert_eq!(stored(&first.record)["colorFitVersion"], 1);

    // As 2.10 imported it; then the edit changes in Lightroom.
    let mut older = stored(&first.record);
    older.as_object_mut().unwrap().remove("colorFitVersion");
    sidecar::update_sidecar_file(&get_primary_sidecar_path(&photo), |m| {
        m.adjustments = older.clone();
    })
    .unwrap();
    let mut base = first.base;
    base.applied = Some(adjustments_hash(&older));
    library.develop(1, "AB", "s = { Exposure2012 = 0.5 }");
    let synced = library.another_app(1, &photo, Some(base));
    assert!(synced.developed);
    assert!(stored(&synced.record).get("colorFitVersion").is_none());
}

#[test]
fn both_lightroom_imports_give_the_same_edit() {
    for as_shot in [true, false] {
        let library = Library::new();
        let photo = library.photo(1, 1, "AB", EDIT);
        if as_shot {
            library.as_shot(1);
        }
        let expected = library.albums_menu(1);
        assert_eq!(expected["exposure"], json!(0.8));
        assert!(expected["dehaze"].as_f64().unwrap() > -15.0);
        assert_eq!(expected["lensCorrectionMode"], "auto");
        assert_eq!(expected["masks"].as_array().unwrap().len(), 1);
        assert_eq!(expected["whiteBalance"].is_null(), as_shot);
        assert!(!expected.to_string().contains("999999"));
        let done = library.another_app(1, &photo, None);
        assert!(done.developed);
        assert_eq!(saved(&done.record), expected);
    }
}

#[test]
fn an_edit_that_cannot_be_read_is_counted_in_the_notice() {
    let library = Library::new();
    let broken = EDIT.replace("64, 50", "64.5, 50");
    let photo = library.photo(1, 1, "AB", &broken);
    let (done, not_transferred) = library.another_app_report(1, &photo, None);
    assert!(!done.developed);
    assert!(saved(&done.record).is_null());
    assert_eq!(not_transferred.get("unreadableEdit"), Some(&1));

    library.photo(2, 1, "AB", EDIT);
    let photo = library.dir.path().join("photo2.DNG");
    let (done, not_transferred) = library.another_app_report(2, &photo, None);
    assert!(done.developed);
    assert_eq!(not_transferred.get("unreadableEdit"), None);
}

/// The edit in `EDIT` uses a lens profile, which RapidRoom's own lens correction replaces.
#[test]
fn a_lens_profile_is_not_listed_as_lost() {
    let library = Library::new();
    let photo = library.photo(1, 1, "AB", EDIT);
    let (done, not_transferred) = library.another_app_report(1, &photo, None);
    assert_eq!(saved(&done.record)["lensCorrectionMode"], "auto");
    assert_eq!(not_transferred.get("lensProfile"), None);
}

#[test]
fn unset_values_of_a_mask_are_left_out() {
    let library = Library::new();
    library.photo(1, 1, "AB", EDIT);
    let expected = library.albums_menu(1)["masks"][0]["adjustments"].clone();
    let unset = "LocalExposure2012 = -0.25, LocalContrast2012 = -999999,";
    library.develop(1, "AB", &EDIT.replace("LocalExposure2012 = -0.25,", unset));
    assert!(expected["exposure"].as_f64().unwrap() < 0.0);
    assert_eq!(library.albums_menu(1)["masks"][0]["adjustments"], expected);
}

#[test]
fn turned_photos_get_one_crop_and_one_turn() {
    let codes = ["AB", "CD", "BC", "DA"];
    for (exif, shown) in [(1, 0), (3, 1), (6, 2), (8, 3), (1, 2), (6, 0), (8, 1)] {
        let library = Library::new();
        let photo = library.photo(1, exif, codes[shown], EDIT);
        let expected = library.albums_menu(1);
        let done = library.another_app(1, &photo, None);
        let adjustments = saved(&done.record);
        assert_eq!(adjustments, expected);

        // Upstream's own geometry, as an independent reference.
        let size = if exif < 5 {
            (WIDTH as u32, HEIGHT as u32)
        } else {
            (HEIGHT as u32, WIDTH as u32)
        };
        let xmp = "crs:CropLeft=\"0.1\" crs:CropTop=\"0.2\" crs:CropRight=\"0.8\" \
            crs:CropBottom=\"0.9\" crs:CropAngle=\"3\"";
        let reference = super::super::lightroom::develop_geometry(
            xmp,
            Some(codes[shown]),
            u16::from(exif),
            size,
        )
        .unwrap();
        for side in ["x", "y", "width", "height"] {
            let (ours, theirs) = (&adjustments["crop"][side], &reference["crop"][side]);
            let difference = ours.as_f64().unwrap() - theirs.as_f64().unwrap();
            assert!(
                difference.abs() <= 1.0,
                "{exif} {shown} {side}: {ours} {theirs}"
            );
        }
        assert_eq!(
            adjustments["rotation"].as_f64(),
            reference["rotation"].as_f64()
        );
        let steps = adjustments["orientationSteps"].as_i64().unwrap_or(0);
        assert_eq!(Some(steps), reference["orientationSteps"].as_i64());
    }
}

#[test]
fn mirrored_photos_keep_crop_and_flip_in_both_imports() {
    let library = Library::new();
    let photo = library.photo(1, 1, "BA", EDIT);
    let expected = library.albums_menu(1);
    assert_eq!(expected["flipHorizontal"], true);
    assert!(expected["crop"].is_object());
    assert_eq!(expected["rotation"], json!(3.0));
    assert!(expected.get("masks").is_none());
    let done = library.another_app(1, &photo, None);
    assert_eq!(saved(&done.record), expected);
}

/// The size is known from the header. Reading the whole raw for it again took long on a
/// network share, and a photo that went away in between lost its crop without a word.
#[test]
fn a_mirrored_photo_is_not_read_again_for_its_size() {
    let library = Library::new();
    let photo = library.photo(1, 1, "BA", EDIT);
    let expected = library.albums_menu(1);
    let catalog = Catalog::open(&library.path()).unwrap();
    let ((row, as_shot), frame) = (
        read_photo(&catalog, 1).unwrap().unwrap(),
        still_frame(&photo, &AppSettings::default()),
    );
    std::fs::remove_file(&photo).unwrap();
    let converted = map_adjustments(&library.path(), &row, as_shot, &photo, frame).unwrap();
    assert!(expected["crop"].is_object());
    assert_eq!(converted.adjustments["crop"], expected["crop"]);
}

#[test]
fn virtual_copies_get_their_own_edit() {
    let library = Library::new();
    let photo = library.photo(1, 1, "AB", "s = { Exposure2012 = 2 }");
    library.as_shot(1);
    library.catalog.virtual_copy(2, 1);
    library.develop(2, "AB", EDIT);
    let expected = library.albums_menu(2);
    assert_eq!(expected["exposure"], json!(0.8));
    let done = library.another_app(2, &photo, None);
    assert_eq!(saved(&done.record), expected);
}

/// The Match Camera Look of an untouched photo stays only when imports start from the defaults.
#[test]
fn an_import_replaces_the_untouched_defaults() {
    crate::adjustments::develop_defaults::with_factory_settings(|| {
        let library = Library::new();
        let photo = library.photo(1, 1, "AB", EDIT);
        let untouched = crate::render::adjustment_utils::default_adjustments(&photo);
        assert_eq!(untouched["cameraMatch"], true);
        sidecar::update_sidecar_file(&get_primary_sidecar_path(&photo), |metadata| {
            metadata.adjustments = untouched;
        })
        .unwrap();
        let done = library.another_app(1, &photo, None);
        assert!(done.developed);
        let edit = saved(&done.record);
        assert_eq!(edit["cameraMatch"] == true, FROM_DEFAULTS);
        assert_eq!(edit["baselineExposure"] == true, FROM_DEFAULTS);
        assert_eq!(edit, library.albums_menu(1));
    });
}

/// RapidRAW's a945e6dee: only what nobody changed here since gets the new start, and only once.
#[test]
fn the_next_import_gives_untouched_photos_the_new_start() {
    crate::adjustments::develop_defaults::with_factory_settings(|| {
        let library = Library::new();
        let photo = library.photo(1, 1, "AB", EDIT);
        let first = library.another_app(1, &photo, None);
        assert_eq!(first.base.from_defaults, REPAIR_UNTOUCHED);
        let again = library.another_app(1, &photo, Some(first.base.clone()));
        assert!(!again.developed);

        // As 2.12 left it.
        let sidecar = get_primary_sidecar_path(&photo);
        let store = |adjustments: &Value| {
            sidecar::update_sidecar_file(&sidecar, |m| m.adjustments = adjustments.clone())
                .unwrap();
        };
        let mut older = stored(&first.record);
        for key in [
            "cameraMatch",
            "baselineExposure",
            "cameraExposureCompensation",
        ] {
            older.as_object_mut().unwrap().remove(key);
        }
        store(&older);
        let base = PhotoBase {
            applied: Some(adjustments_hash(&older)),
            from_defaults: false,
            ..first.base.clone()
        };

        // Changed here since: it stays as it is, now and later.
        let mut own = older.clone();
        own["contrast"] = json!(33);
        store(&own);
        let kept = library.another_app(1, &photo, Some(base.clone()));
        assert!(!kept.developed);
        assert_eq!(stored(&kept.record), own);
        assert!(!needs_repair(&kept.base));

        store(&older);
        assert_eq!(needs_repair(&base), REPAIR_UNTOUCHED);
        let repaired = library.another_app(1, &photo, Some(base));
        assert_eq!(repaired.developed, REPAIR_UNTOUCHED);
        if REPAIR_UNTOUCHED {
            assert_eq!(saved(&repaired.record), library.albums_menu(1));
        } else {
            assert_eq!(stored(&repaired.record), older);
        }
        assert!(!needs_repair(&repaired.base));
        let last = library.another_app(1, &photo, Some(repaired.base));
        assert!(!last.developed);
    });
}

/// 2.8 saved photos with nothing but the defaults, in a file of version 1. Loading it marks the
/// old lens framing, which must not count as an edit of the user.
#[test]
fn a_photo_that_2_8_saved_with_its_defaults_takes_the_lightroom_edit() {
    use crate::adjustments::develop_defaults::{DevelopDefaultsSettings, with_preset_settings};
    let settings = DevelopDefaultsSettings {
        preset_id: Some("test".to_string()),
        auto_lens_correction: true,
        ..DevelopDefaultsSettings::default()
    };
    with_preset_settings(&settings, &json!({}), || {
        let import = |version: u32, change: &dyn Fn(&mut Value)| {
            let library = Library::new();
            let photo = library.photo(1, 1, "AB", EDIT);
            let mut adjustments = crate::render::adjustment_utils::default_adjustments(&photo);
            assert_eq!(adjustments["lensCorrectionMode"], "auto");
            adjustments.as_object_mut().unwrap().remove("lensNoZoomOut");
            change(&mut adjustments);
            let sidecar = json!({"version": version, "rating": 3, "adjustments": adjustments});
            std::fs::write(get_primary_sidecar_path(&photo), sidecar.to_string()).unwrap();
            let done = library.another_app(1, &photo, None);
            (done.developed, saved(&done.record))
        };
        let (developed, edit) = import(1, &|_| {});
        assert!(developed);
        assert_eq!(edit["exposure"], json!(0.8));
        assert_ne!(edit["lensNoZoomOut"], true);

        let (developed, edit) = import(1, &|edit| edit["exposure"] = json!(2));
        assert!(!developed);
        assert_eq!(edit["exposure"], json!(2));

        // In a newer file somebody chose it.
        let (developed, edit) = import(2, &|edit| edit["lensNoZoomOut"] = json!(true));
        assert!(!developed);
        assert_eq!(edit["lensNoZoomOut"], true);
    });
}

#[test]
fn sync_leaves_earlier_imports_and_user_edits_alone() {
    let library = Library::new();
    let photo = library.photo(1, 1, "AB", EDIT);
    let first = library.another_app(1, &photo, None);

    // As stored before this conversion: another result, and no text hash.
    let old = json!({"exposure": 1, "temperature": -42.0});
    let sidecar = get_primary_sidecar_path(&photo);
    let store = |adjustments: &Value| {
        sidecar::update_sidecar_file(&sidecar, |m| m.adjustments = adjustments.clone()).unwrap();
    };
    store(&old);
    let mut base = serde_json::to_value(&first.base).unwrap();
    base.as_object_mut()
        .unwrap()
        .remove("develop_text")
        .unwrap();
    base["applied"] = json!(adjustments_hash(&old));

    // Its white balance was wrong, so the next import repairs it once.
    let mut untagged = base.clone();
    untagged["develop"] = json!("an older hash");
    let untagged: PhotoBase = serde_json::from_value(untagged).unwrap();
    assert!(values_changed(&untagged.values, first.base.values.clone()));
    let repaired = library.another_app(1, &photo, Some(untagged));
    assert!(repaired.developed);
    assert!(!values_changed(
        &repaired.base.values,
        first.base.values.clone()
    ));
    store(&old);

    let base: PhotoBase = serde_json::from_value(base).unwrap();
    assert!(!values_changed(&base.values, first.base.values.clone()));
    let again = library.another_app(1, &photo, Some(base.clone()));
    assert!(!again.developed);
    assert_eq!(saved(&again.record), old);

    // A change in Lightroom still arrives, and replaces what the import wrote.
    library.develop(1, "AB", "s = { Exposure2012 = 0.5 }");
    let synced = library.another_app(1, &photo, Some(base.clone()));
    assert!(synced.developed);
    assert_eq!(saved(&synced.record), library.albums_menu(1));

    // Not over the user's own edit.
    let own = json!({"exposure": 2});
    store(&own);
    let kept = library.another_app(1, &photo, Some(base));
    assert!(!kept.developed);
    assert_eq!(saved(&kept.record), own);
}

#[test]
fn sync_follows_a_change_to_masks_only() {
    let library = Library::new();
    let photo = library.photo(1, 1, "AB", EDIT);
    let first = library.another_app(1, &photo, None);
    let unchanged = library.another_app(1, &photo, Some(first.base.clone()));
    assert!(!unchanged.developed);
    let (without_masks, _) = EDIT.split_once("MaskGroupBasedCorrections").unwrap();
    library.develop(1, "AB", &format!("{without_masks} }}"));
    let synced = library.another_app(1, &photo, Some(first.base));
    assert!(synced.developed);
    assert!(saved(&synced.record).get("masks").is_none());
}

/// The Lightroom edit of a photo imported in 2.8 changed since, to something that can't be read.
#[test]
fn an_old_edit_keeps_its_framing_when_the_new_one_cannot_be_read() {
    let library = Library::new();
    let photo = library.photo(1, 1, "AB", EDIT);
    let first = library.another_app(1, &photo, None);
    let sidecar = get_primary_sidecar_path(&photo);
    let mut stored: Value = serde_json::from_slice(&std::fs::read(&sidecar).unwrap()).unwrap();
    stored["version"] = json!(1);
    let edit = stored["adjustments"].as_object_mut().unwrap();
    edit.remove("lensNoZoomOut");
    std::fs::write(&sidecar, stored.to_string()).unwrap();
    let before = saved(&first.record);
    assert_eq!(before["lensNoZoomOut"], true);

    library.develop(1, "AB", &EDIT.replace("64, 50", "64.5, 50"));
    let again = library.another_app(1, &photo, Some(first.base));
    assert!(!again.developed);
    assert_eq!(saved(&again.record), before);
}

#[test]
fn both_lightroom_imports_know_each_others_virtual_copies() {
    for albums_menu_first in [true, false] {
        let library = Library::new();
        let photo = library.photo(1, 1, "AB", EDIT);
        library.catalog.virtual_copy(2, 1);
        library.develop(2, "AB", EDIT);
        let source = SourceApp::Lightroom.read(&library.path()).unwrap();
        let id = source_id(&library.path(), source.catalog_id.as_deref());
        let ctx = Ctx::new(&source, id, ApplyOptions::default());
        let albums_menu = || {
            let path = library.path().to_string_lossy().into_owned();
            let preview =
                tauri::async_runtime::block_on(preview_lightroom_develop(path, HashMap::new()))
                    .unwrap();
            let copy = preview.photos.into_iter().find(|p| p.id == 2).unwrap();
            (copy.path, copy.existing_sidecar)
        };
        let another_app = || {
            let tag = ctx.copy_tag_at("2", &photo, None);
            virtual_path(&photo.to_string_lossy(), &tag)
        };
        assert_ne!(albums_menu().0, another_app());
        let first = if albums_menu_first {
            albums_menu().0
        } else {
            another_app()
        };
        sidecar::update_sidecar_file(&parse_virtual_path(&first).1, |m| {
            m.adjustments = json!({"exposure": 1});
        })
        .unwrap();
        assert_eq!(albums_menu(), (first.clone(), true));
        assert_eq!(another_app(), first);
    }
}
