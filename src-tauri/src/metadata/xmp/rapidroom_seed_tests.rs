//! #866: a writer that creates a photo's first `.rrdata` keeps what only its `.xmp` holds.
use super::*;
use crate::library::sidecars::parse_virtual_path;

const PACKET: &str = r#"<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#" xmlns:xmp="http://ns.adobe.com/xap/1.0/" xmlns:dc="http://purl.org/dc/elements/1.1/"><rdf:Description rdf:about="" xmp:Rating="4" xmp:Label="Red"><dc:subject><rdf:Bag><rdf:li>Hawaii</rdf:li></rdf:Bag></dc:subject></rdf:Description></rdf:RDF>"#;

pub(crate) fn xmp_sync(on: bool) {
    configure(&crate::app::settings::AppSettings {
        enable_xmp_sync: Some(on),
        create_xmp_if_missing: Some(on),
        ..Default::default()
    });
}

/// A photo rated 4, labelled red and tagged Hawaii by another program, listed by RapidRoom.
pub(crate) struct Listed {
    _card: CardMode,
    _catalog: MutexGuard<'static, ()>,
    pub dir: tempfile::TempDir,
    pub photo: PathBuf,
    pub sidecar: PathBuf,
    pub xmp: PathBuf,
}

impl Listed {
    pub(crate) fn new(name: &str) -> Self {
        // In this order everywhere, or two tests can wait for each other forever.
        let catalog = index::rapidroom_tests::catalog_guard();
        let card = CardMode::off();
        let dir = tempfile::tempdir().unwrap();
        let photo = dir.path().join(name);
        fs::write(&photo, b"photo").unwrap();
        let listed = Self {
            _card: card,
            _catalog: catalog,
            sidecar: get_primary_sidecar_path(&photo),
            xmp: photo.with_extension("xmp"),
            dir,
            photo,
        };
        listed.list();
        listed
    }

    pub(crate) fn list(&self) {
        xmp_sync(true);
        fs::write(&self.xmp, PACKET).unwrap();
        forget_dir(self.dir.path());
        assert_eq!(load_shown(&self.photo, &self.sidecar, false).rating, 4);
        assert!(index::xmp_state(&self.xmp).is_some());
    }

    pub(crate) fn path(&self) -> String {
        self.photo.to_string_lossy().into_owned()
    }

    /// Opens the photo and lets the queued `.xmp` write run.
    pub(crate) fn sync(&self) {
        reconcile(&self.photo, &self.sidecar, true);
        assert!(write_now(&self.photo, &self.sidecar, false));
    }

    pub(crate) fn values(&self) -> [(u8, Option<String>, Vec<Vec<String>>); 2] {
        let meta = load_sidecar(&self.sidecar).meta;
        let packet = fs::read_to_string(&self.xmp).unwrap();
        let fields = fields::read(&rdf::parse(&packet).unwrap(), &Fields::default(), &[]);
        [
            (meta.rating, meta.label, meta.keywords),
            (
                fields.rating.unwrap_or_default(),
                fields.label.flatten(),
                fields.keywords.unwrap_or_default().0,
            ),
        ]
    }

    pub(crate) fn assert_kept(&self) {
        let kept = (4, Some("red".to_string()), vec![vec!["Hawaii".to_string()]]);
        assert_eq!(self.values(), [kept.clone(), kept], "[.rrdata, .xmp]");
    }
}

/// Forgets the photo's cached file list.
pub(crate) fn forget(p: &Listed) {
    forget_dir(p.dir.path());
}

impl Drop for Listed {
    fn drop(&mut self) {
        configure(&crate::app::settings::AppSettings::default());
    }
}

/// Runs `write` without a `.rrdata` and with the empty one a power cut leaves behind. The
/// values must be in the `.rrdata` right away and in both files after a sync.
pub(crate) fn assert_writer_keeps_xmp_values(write: impl Fn(&Listed)) {
    for empty in [false, true] {
        let p = Listed::new("IMG.ARW");
        if empty {
            fs::write(&p.sidecar, b"").unwrap();
        }
        write(&p);
        p.assert_kept();
        p.sync();
        p.assert_kept();
    }
}

#[test]
fn applying_a_style_keeps_xmp_values() {
    assert_writer_keeps_xmp_values(|p| {
        sidecar::update_applied_preset(&p.sidecar, serde_json::json!({"name": "Warm"})).unwrap();
    });
}

#[test]
fn stacking_keeps_xmp_values() {
    use crate::library::photo_stacks::{StackAction, edit_photo_stack_on_disk};
    assert_writer_keeps_xmp_values(|p| {
        let other = p.dir.path().join("IMG_2.ARW");
        fs::write(&other, b"photo").unwrap();
        edit_photo_stack_on_disk(
            vec![p.path(), other.to_string_lossy().into_owned()],
            StackAction::Stack,
        )
        .unwrap();
        assert!(load_sidecar(&p.sidecar).stack.is_some());
    });
}

#[test]
fn changing_the_photo_date_keeps_xmp_values() {
    assert_writer_keeps_xmp_values(|p| {
        let date = Some("2026-01-02T03:04:05".to_string());
        sidecar::update_capture_time_override(&p.sidecar, date).unwrap();
    });
}

#[test]
fn export_framing_keeps_xmp_values() {
    assert_writer_keeps_xmp_values(|p| {
        sidecar::update_export_framing(&p.sidecar, |_| Ok(serde_json::json!({"aspect": "4:5"})))
            .unwrap();
    });
}

#[test]
fn a_denoise_mark_keeps_xmp_values() {
    assert_writer_keeps_xmp_values(|p| {
        crate::ai::denoising::queue::set_denoise_mark(vec![p.path()], true).unwrap();
    });
}

#[test]
fn storing_exif_keeps_xmp_values() {
    assert_writer_keeps_xmp_values(|p| {
        let exif = HashMap::from([("Make".to_string(), "Canon".to_string())]);
        assert!(sidecar::update_primary_metadata(&p.photo, true, |m| m.exif = Some(exif)).unwrap());
    });
}

#[test]
fn asking_for_denoise_marks_leaves_the_xmp_of_unmarked_photos_alone() {
    let p = Listed::new("listed.jpg");
    let photo = p.dir.path().join("new.jpg");
    let xmp = photo.with_extension("xmp");
    fs::write(&photo, b"photo").unwrap();
    fs::write(&xmp, PACKET).unwrap();
    // The folder's file list is cached for a moment and doesn't have these files yet.
    forget_dir(p.dir.path());
    let path = photo.to_string_lossy().into_owned();
    let status =
        tauri::async_runtime::block_on(crate::ai::denoising::queue::denoise_mark_status(vec![
            path.clone(),
        ]))
        .unwrap();
    assert!(!status[&path].marked && !status[&path].denoised);
    assert!(index::xmp_state(&xmp).is_none());
}

#[test]
fn a_virtual_copy_keeps_the_xmp_values_of_the_original() {
    assert_writer_keeps_xmp_values(|p| {
        let copy = crate::library::sidecars::create_virtual_copy_on_disk(&p.path()).unwrap();
        assert_eq!(load_sidecar(&parse_virtual_path(&copy).1).rating, 4);
        if !sidecar::has_sidecar(&p.sidecar) {
            // The copy never overwrites a file at the original's place, not even an empty one.
            sidecar::update_sidecar_file(&p.sidecar, |_| {}).unwrap();
        }
    });
}

#[test]
fn the_ordinary_updaters_keep_xmp_values() {
    assert_writer_keeps_xmp_values(|p| {
        sidecar::update_sidecar_file(&p.sidecar, |m| m.title = "Waves".into()).unwrap();
    });
    assert_writer_keeps_xmp_values(|p| {
        sidecar::update_sidecar(&p.sidecar, &p.photo, |m| m.title = "Waves".into()).unwrap();
    });
}

/// The second guard: a writer nobody taught about the `.xmp`, such as another program.
#[test]
fn values_missing_from_a_sidecar_are_not_cleared_values() {
    for newest in [false, true] {
        with_newest_wins(newest, || {
            for bare in [r#"{"version":1,"rating":0,"adjustments":null}"#, "", "\n"] {
                let p = Listed::new("IMG.ARW");
                fs::write(&p.sidecar, bare).unwrap();
                p.sync();
                let kept = p.values()[1].clone();
                assert_eq!(kept.0, 4, "newest_wins={newest} {bare:?}");
                sidecar::update_sidecar_file(&p.sidecar, |m| m.title = "Waves".into()).unwrap();
                p.sync();
                p.assert_kept();
            }
        });
    }
}

#[test]
fn values_the_user_clears_leave_the_xmp_too() {
    type Clear = fn(&mut ImageMetadata);
    let clears: [Clear; 3] = [
        |m| apply_user_rating(m, 0),
        |m| m.label = None,
        |m| m.keywords.clear(),
    ];
    for newest in [false, true] {
        with_newest_wins(newest, || {
            for first_write in [true, false] {
                for (field, clear) in clears.iter().enumerate() {
                    for upstream in [false, true] {
                        let p = Listed::new("IMG.ARW");
                        if !first_write {
                            sidecar::update_sidecar_file(&p.sidecar, |_| {}).unwrap();
                            p.sync();
                        }
                        if upstream {
                            sidecar::update_sidecar(&p.sidecar, &p.photo, clear).unwrap();
                        } else {
                            sidecar::update_sidecar_file(&p.sidecar, clear).unwrap();
                        }
                        p.sync();
                        for (rating, label, keywords) in p.values() {
                            assert_eq!(
                                [rating == 0, label.is_none(), keywords.is_empty()],
                                [field == 0, field == 1, field == 2],
                                "first_write={first_write} upstream={upstream} newest={newest}"
                            );
                        }
                    }
                }
            }
        });
    }
}

#[test]
fn with_xmp_sync_off_nothing_is_read_from_or_written_to_the_xmp() {
    let p = Listed::new("IMG.ARW");
    xmp_sync(false);
    sidecar::update_export_framing(&p.sidecar, |_| Ok(serde_json::json!({}))).unwrap();
    p.sync();
    assert_eq!(load_sidecar(&p.sidecar).rating, 0);
    assert_eq!(fs::read_to_string(&p.xmp).unwrap(), PACKET);
    // Turned on later, the values nobody cleared come in.
    xmp_sync(true);
    p.sync();
    p.assert_kept();
}

#[test]
fn values_cleared_while_xmp_sync_was_off_stay_cleared() {
    for upstream in [false, true] {
        let p = Listed::new("IMG.ARW");
        sidecar::update_sidecar_file(&p.sidecar, |_| {}).unwrap();
        p.sync();
        xmp_sync(false);
        let clear = |m: &mut ImageMetadata| {
            m.label = None;
            m.keywords.clear();
        };
        if upstream {
            sidecar::update_sidecar(&p.sidecar, &p.photo, clear).unwrap();
        } else {
            sidecar::update_sidecar_file(&p.sidecar, clear).unwrap();
        }
        xmp_sync(true);
        p.sync();
        assert_eq!(p.values(), [(4, None, vec![]), (4, None, vec![])]);
    }
}
