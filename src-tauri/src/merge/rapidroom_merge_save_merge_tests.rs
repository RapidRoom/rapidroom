use super::*;
use crate::library::rapidroom_file_ops::card_mode_test_support::CardMode;
use crate::merge::raster::Raster;
use std::sync::atomic::AtomicUsize;

/// Renders once by default; later renders fail the way an ejected card or
/// replaced source would.
struct TestMerge {
    source: String,
    remove_on_render: Option<PathBuf>,
    renders: Arc<AtomicUsize>,
    allowed_renders: usize,
    hdr: bool,
}

impl MergeSession for TestMerge {
    fn preview(&mut self, _settings: &Value) -> Result<MergePreview, String> {
        unreachable!("the save tests start with a prepared session")
    }

    fn render(
        &mut self,
        _settings: &Value,
        _context: &MergeContext,
    ) -> Result<MergeOutput, String> {
        if self.renders.fetch_add(1, Ordering::SeqCst) >= self.allowed_renders {
            return Err("The source images are no longer available.".into());
        }
        if let Some(directory) = self.remove_on_render.take() {
            std::fs::remove_dir(directory).unwrap();
        }
        Ok(MergeOutput {
            image: Raster::new(2, 2, 3),
            rendition: if self.hdr {
                output::Rendition::Scene {
                    exposure: 0.0,
                    agx: true,
                }
            } else {
                output::Rendition::Display
            },
            suffix: if self.hdr { "HDR" } else { "Merge" },
            name_source: self.source.clone(),
            metadata_source: self.source.clone(),
            keeps_lens_geometry: false,
            lens: None,
            tone_mapper: self.hdr.then_some("agx"),
            camera_look: None,
            white_balance: None,
        })
    }
}

fn slot_with(merge: TestMerge) -> Mutex<MergeSlot> {
    Mutex::new(MergeSlot {
        session: Some(Box::new(merge)),
        ..MergeSlot::default()
    })
}

fn merge(
    source: &Path,
    remove_on_render: Option<PathBuf>,
    hdr: bool,
) -> (TestMerge, Arc<AtomicUsize>) {
    let renders = Arc::new(AtomicUsize::new(0));
    (
        TestMerge {
            source: source.to_string_lossy().into_owned(),
            remove_on_render,
            renders: renders.clone(),
            allowed_renders: 1,
            hdr,
        },
        renders,
    )
}

fn save(
    slot: &Mutex<MergeSlot>,
    settings: &Value,
    destination: Option<&Path>,
) -> Result<String, String> {
    let app_settings = AppSettings::default();
    let budget = MemoryBudget::new(1024);
    let context = MergeContext {
        app_handle: None,
        settings: &app_settings,
        memory_budget: &budget,
        progress: &|_| {},
        cancelled: &|| false,
    };
    render_and_save_merge(slot, settings, &context, destination)
}

fn files_with_extension(dir: &Path, extension: &str) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == extension))
        .collect();
    files.sort();
    files
}

#[test]
fn failed_publish_retries_from_the_finished_output_without_sources() {
    let dir = tempfile::tempdir().unwrap();
    let unavailable = dir.path().join("unavailable");
    std::fs::create_dir(&unavailable).unwrap();
    let (test, renders) = merge(
        &dir.path().join("source.jpg"),
        Some(unavailable.clone()),
        false,
    );
    let slot = slot_with(test);

    assert!(save(&slot, &Value::Null, Some(&unavailable)).is_err());
    {
        let guard = slot.lock().unwrap();
        assert!(guard.session.is_some());
        assert!(guard.pending.is_some());
    }
    // The retry may not render again: only the first render succeeds.
    let saved = save(&slot, &Value::Null, Some(dir.path())).unwrap();
    assert_eq!(Path::new(&saved), dir.path().join("source_Merge.tiff"));
    assert!(Path::new(&saved).is_file());
    assert_eq!(renders.load(Ordering::SeqCst), 1);
    let guard = slot.lock().unwrap();
    assert!(guard.session.is_none() && guard.pending.is_none());
}

#[test]
fn changed_settings_discard_the_stale_finished_output() {
    let dir = tempfile::tempdir().unwrap();
    let unavailable = dir.path().join("unavailable");
    std::fs::create_dir(&unavailable).unwrap();
    let (test, renders) = merge(
        &dir.path().join("source.jpg"),
        Some(unavailable.clone()),
        false,
    );
    let slot = slot_with(test);

    assert!(save(&slot, &Value::from(1), Some(&unavailable)).is_err());
    let error = save(&slot, &Value::from(2), Some(dir.path())).unwrap_err();
    assert!(error.contains("no longer available"), "{error}");
    assert_eq!(renders.load(Ordering::SeqCst), 2);
    assert!(files_with_extension(dir.path(), "tiff").is_empty());
}

#[test]
fn newer_generation_drops_the_pending_output() {
    let dir = tempfile::tempdir().unwrap();
    let unavailable = dir.path().join("unavailable");
    std::fs::create_dir(&unavailable).unwrap();
    let (test, _) = merge(
        &dir.path().join("source.jpg"),
        Some(unavailable.clone()),
        false,
    );
    let slot = slot_with(test);

    assert!(save(&slot, &Value::Null, Some(&unavailable)).is_err());
    slot.lock().unwrap().clear();
    assert_eq!(
        save(&slot, &Value::Null, Some(dir.path())).unwrap_err(),
        "The merge is no longer available to save."
    );
}

#[test]
fn hdr_sidecar_failure_is_not_success_and_completes_without_a_second_image() {
    let dir = tempfile::tempdir().unwrap();
    let (test, renders) = merge(&dir.path().join("source.jpg"), None, true);
    let slot = slot_with(test);
    let sidecar = dir.path().join("source_HDR.dng.rrdata");
    // The image publishes, then its metadata write fails twice.
    output::fault::fail_sidecar_writes(2);

    let error = save(&slot, &Value::Null, Some(dir.path())).unwrap_err();
    assert!(error.starts_with(SIDECAR_INCOMPLETE), "{error}");
    let image = dir.path().join("source_HDR.dng");
    assert!(error.contains(&image.display().to_string()), "{error}");
    assert_eq!(files_with_extension(dir.path(), "dng"), vec![image.clone()]);
    {
        let guard = slot.lock().unwrap();
        assert!(guard.session.is_some(), "the session must not be consumed");
        assert!(matches!(
            guard.pending,
            Some(PendingSave {
                stage: SaveStage::Published { .. },
                ..
            })
        ));
    }

    // Still failing: still not success.
    assert!(save(&slot, &Value::Null, None).is_err());

    let saved = save(&slot, &Value::Null, None).unwrap();
    assert_eq!(Path::new(&saved), image);
    assert_eq!(files_with_extension(dir.path(), "dng"), vec![image.clone()]);
    assert_eq!(renders.load(Ordering::SeqCst), 1);
    let metadata = crate::metadata::sidecar::load_sidecar_unlocked(&sidecar);
    assert_eq!(metadata.adjustments["toneMapper"], "agx");
    let guard = slot.lock().unwrap();
    assert!(guard.session.is_none() && guard.pending.is_none());
}

#[test]
fn changed_settings_after_a_partial_save_write_a_new_image() {
    let dir = tempfile::tempdir().unwrap();
    let (mut test, renders) = merge(&dir.path().join("source.jpg"), None, true);
    test.allowed_renders = 2;
    let slot = slot_with(test);
    // The first save's sidecar fails, and so does the best-effort retry
    // made when the settings change.
    output::fault::fail_sidecar_writes(2);

    let error = save(&slot, &Value::from(1), Some(dir.path())).unwrap_err();
    assert!(error.starts_with(SIDECAR_INCOMPLETE), "{error}");
    let first = dir.path().join("source_HDR.dng");

    let second = save(&slot, &Value::from(2), Some(dir.path())).unwrap();
    let second = PathBuf::from(second);
    assert_ne!(second, first);
    assert_eq!(renders.load(Ordering::SeqCst), 2);
    assert_eq!(
        files_with_extension(dir.path(), "dng"),
        vec![first.clone(), second.clone()]
    );
    let sidecar = |image: &Path| {
        crate::metadata::sidecar::load_sidecar_unlocked(&PathBuf::from(format!(
            "{}.rrdata",
            image.display()
        )))
    };
    assert_eq!(sidecar(&second).adjustments["toneMapper"], "agx");
    let guard = slot.lock().unwrap();
    assert!(guard.session.is_none() && guard.pending.is_none());
}

#[test]
fn changed_settings_finish_the_earlier_sidecar_when_they_can() {
    let dir = tempfile::tempdir().unwrap();
    let (mut test, _) = merge(&dir.path().join("source.jpg"), None, true);
    test.allowed_renders = 2;
    let slot = slot_with(test);
    output::fault::fail_sidecar_writes(1);

    assert!(save(&slot, &Value::from(1), Some(dir.path())).is_err());
    save(&slot, &Value::from(2), Some(dir.path())).unwrap();
    let first =
        crate::metadata::sidecar::load_sidecar_unlocked(&dir.path().join("source_HDR.dng.rrdata"));
    assert_eq!(first.adjustments["toneMapper"], "agx");
}

#[test]
fn a_saved_image_deleted_before_the_retry_gets_no_orphan_sidecar() {
    let dir = tempfile::tempdir().unwrap();
    let (test, _) = merge(&dir.path().join("source.jpg"), None, true);
    let slot = slot_with(test);
    output::fault::fail_sidecar_writes(1);

    assert!(save(&slot, &Value::Null, Some(dir.path())).is_err());
    std::fs::remove_file(dir.path().join("source_HDR.dng")).unwrap();

    let error = save(&slot, &Value::Null, None).unwrap_err();
    assert!(error.contains("was removed"), "{error}");
    assert!(!error.starts_with(SIDECAR_INCOMPLETE), "{error}");
    assert!(!dir.path().join("source_HDR.dng.rrdata").exists());
    let guard = slot.lock().unwrap();
    assert!(guard.session.is_some() && guard.pending.is_none());
}

#[test]
fn an_output_over_the_cap_says_it_must_be_rendered_again() {
    let dir = tempfile::tempdir().unwrap();
    let unavailable = dir.path().join("unavailable");
    std::fs::create_dir(&unavailable).unwrap();
    let (test, renders) = merge(
        &dir.path().join("source.jpg"),
        Some(unavailable.clone()),
        false,
    );
    let slot = slot_with(test);
    let app_settings = AppSettings::default();
    let budget = MemoryBudget::new(1024);
    let context = MergeContext {
        app_handle: None,
        settings: &app_settings,
        memory_budget: &budget,
        progress: &|_| {},
        cancelled: &|| false,
    };

    let error =
        render_and_save_merge_with_limit(&slot, &Value::Null, &context, Some(&unavailable), 0)
            .unwrap_err();
    assert!(error.contains("too large to keep"), "{error}");
    let guard = slot.lock().unwrap();
    assert!(guard.session.is_some() && guard.pending.is_none());
    assert_eq!(renders.load(Ordering::SeqCst), 1);
}

#[test]
fn card_destination_is_rejected_before_render_and_external_destination_is_allowed() {
    let dir = tempfile::tempdir().unwrap();
    let card = dir.path().join("card");
    std::fs::create_dir(&card).unwrap();
    let _card = CardMode::on(&card);
    // If render runs on the first call, it removes the card directory.
    let (test, _) = merge(&card.join("source.jpg"), Some(card.clone()), false);
    let slot = slot_with(test);

    assert_eq!(
        save(&slot, &Value::Null, Some(&card)).unwrap_err(),
        format!(
            "{DESTINATION_UNWRITABLE}{}",
            crate::library::file_ops::CARD_READ_ONLY_ERROR
        )
    );
    assert!(card.is_dir());
    assert!(slot.lock().unwrap().session.is_some());
    let saved = save(&slot, &Value::Null, Some(dir.path())).unwrap();
    assert!(Path::new(&saved).is_file());
}

#[test]
fn a_merge_takes_the_location_set_in_the_app_and_not_a_removed_one() {
    use crate::metadata::rapidroom_location::{load_locations_for_paths, set_location_for_paths};
    use crate::metadata::sidecar::Gps;
    use little_exif::{exif_tag::ExifTag, metadata::Metadata, rational::uR64};
    use tauri::async_runtime::block_on;
    let _mode = CardMode::off();
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.jpg");
    image::DynamicImage::new_rgb8(8, 8).save(&source).unwrap();
    let mut exif = Metadata::new();
    let degrees = |nominator| {
        vec![
            uR64 {
                nominator,
                denominator: 1,
            },
            uR64 {
                nominator: 0,
                denominator: 1,
            },
            uR64 {
                nominator: 0,
                denominator: 1,
            },
        ]
    };
    exif.set_tag(ExifTag::GPSLatitude(degrees(48)));
    exif.set_tag(ExifTag::GPSLatitudeRef("N".into()));
    exif.set_tag(ExifTag::GPSLongitude(degrees(11)));
    exif.set_tag(ExifTag::GPSLongitudeRef("E".into()));
    exif.write_to_file(&source).unwrap();
    let path = source.to_str().unwrap().to_string();
    let place = |image: &str| {
        let shown = block_on(load_locations_for_paths(vec![image.to_string()])).unwrap();
        shown[image].gps.as_ref().map(|gps| (gps.lat, gps.lon))
    };
    for (gps, expected) in [
        (
            Some(Gps {
                lat: 1.0,
                lon: 2.0,
                alt: None,
            }),
            Some((1.0, 2.0)),
        ),
        (None, None),
    ] {
        block_on(set_location_for_paths(vec![path.clone()], gps)).unwrap();
        for hdr in [false, true] {
            let saved = save(&slot_with(merge(&source, None, hdr).0), &Value::Null, None).unwrap();
            assert_eq!(place(&saved), expected, "{saved}");
            // The new file itself, as another program reads it.
            let sidecar = crate::metadata::sidecar::get_primary_sidecar_path(Path::new(&saved));
            std::fs::remove_file(sidecar).unwrap();
            assert_eq!(place(&saved), expected.filter(|_| !hdr), "{saved}");
            std::fs::remove_file(saved).unwrap();
        }
    }
}
