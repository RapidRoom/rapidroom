use super::*;
use crate::integrations::lightroom::develop::preview_lightroom_develop;
use crate::integrations::lightroom::test_catalog::TestCatalog;
use crate::merge::dng::{DngDescription, encode_linear_dng};
use crate::merge::raster::Raster;
use rusqlite::params;
use serde_json::json;

const WIDTH: usize = 300;
const HEIGHT: usize = 200;

const EDIT: &str = r#"s = { ProcessVersion = "15.4", HasSettings = true,
  WhiteBalance = "Custom", Temperature = 3200, Tint = 20,
  Exposure2012 = 1, Contrast2012 = 10, Dehaze = -15,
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

    fn albums_menu(&self, id: i64) -> Value {
        let path = self.path().to_string_lossy().into_owned();
        let preview =
            tauri::async_runtime::block_on(preview_lightroom_develop(path, HashMap::new()))
                .unwrap();
        let photo = preview.photos.into_iter().find(|p| p.id == id).unwrap();
        assert_eq!(photo.error, None);
        photo.adjustments
    }

    fn another_app(&self, id: i64, photo: &Path, base: Option<PhotoBase>) -> Done {
        let source = SourceApp::Lightroom.read(&self.path()).unwrap();
        let options = ApplyOptions {
            start_from_edits: true,
            keep_synced: true,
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
        sync_photo(&work, &ctx, &HashMap::new(), photo, tag.as_deref()).unwrap()
    }
}

fn saved(record: &str) -> Value {
    sidecar::load_sidecar(&parse_virtual_path(record).1).adjustments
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
        let done = library.another_app(1, &photo, None);
        assert!(done.developed);
        assert_eq!(saved(&done.record), expected);
    }
}
