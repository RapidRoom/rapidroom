//! #1184: an import of Lightroom settings over an existing edit can be undone.

use super::rapidroom::{
    ImportDraft, UnsavedDraft, finish_xmp_import, import_in_turn, import_xmp_edit,
};
use crate::app::settings::AppSettings;
use crate::library::rapidroom_batch_undo::{count_batch_edits, mark_in_test, swap_in_test};
use crate::library::rapidroom_history::{Actor, append_saved_step, history_path, read_history};
use crate::library::sidecars::parse_virtual_path;
use crate::metadata::rapidroom_sidecar::read_faults;
use crate::metadata::sidecar::{apply_user_rating, update_sidecar_file};
use serde_json::{Value, json};
use std::fs;
use std::path::PathBuf;

const XMP: &str = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description rdf:about="" xmlns:xmp="http://ns.adobe.com/xap/1.0/" xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:crs="http://ns.adobe.com/camera-raw-settings/1.0/" ATTRIBUTES><dc:subject><rdf:Bag><rdf:li>from lightroom</rdf:li></rdf:Bag></dc:subject></rdf:Description></rdf:RDF></x:xmpmeta>"#;
const EDIT_AND_VALUES: &str = r#"xmp:Rating="5" xmp:Label="Blue" crs:Exposure2012="1.25""#;
const ONLY_VALUES: &str = r#"xmp:Rating="5" xmp:Label="Blue""#;

struct Folder {
    dir: tempfile::TempDir,
    settings: AppSettings,
    xmp: &'static str,
}

impl Folder {
    fn new(attributes: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("photo.NEF"), b"raw").unwrap();
        fs::write(
            dir.path().join("photo.xmp"),
            XMP.replace("ATTRIBUTES", attributes),
        )
        .unwrap();
        let settings = AppSettings {
            enable_xmp_sync: Some(false),
            ..AppSettings::default()
        };
        let xmp = "photo.xmp";
        Self { dir, settings, xmp }
    }

    fn path(&self, name: &str) -> String {
        self.dir.path().join(name).to_string_lossy().to_string()
    }

    fn sidecar(&self, name: &str) -> PathBuf {
        parse_virtual_path(&self.path(name)).1
    }

    fn save(&self, name: &str, document: &Value) {
        fs::write(self.sidecar(name), document.to_string()).unwrap();
    }

    fn read(&self, name: &str) -> Value {
        serde_json::from_slice(&fs::read(self.sidecar(name)).unwrap()).unwrap()
    }

    fn import(&self, name: &str, id: u64, draft: Option<&ImportDraft>) {
        let path = self.path(name);
        let xmp = self.dir.path().join(self.xmp);
        let marks = mark_in_test(id);
        let (mut imported, warning) =
            import_xmp_edit(&path, &xmp, None, draft, &self.settings, &marks).unwrap();
        assert_eq!(warning, None);
        let finished = finish_xmp_import(&path, &mut imported, None, &marks);
        assert_eq!(finished, (Ok(()), None));
    }

    fn swap(&self, id: u64, undo: bool) -> [usize; 4] {
        swap_in_test(id, undo, &self.settings)
    }

    fn steps(&self, name: &str) -> (Vec<String>, String) {
        let history = read_history(&self.sidecar(name)).history.unwrap();
        let current = history.current().label.clone();
        (
            history.steps.iter().map(|s| s.label.clone()).collect(),
            current,
        )
    }
}

/// An edit with all that an import could take along.
fn edited() -> Value {
    json!({
        "version": 2, "rating": 2, "rating_is_explicit": true, "flag": "pick", "flag_is_explicit": true,
        "tags": ["color:red", "user:mine", "automatic"],
        "title": "Typed",
        "unknown": {"keep": 1},
        "adjustments": {
            "exposure": 0.123456789012345,
            "contrast": 12,
            "crop": {"x": 10.5, "y": 20.0, "width": 300.25, "height": 200.0, "unit": "px"},
            "rotation": 1.5,
            "cameraProfile": "Camera Neutral",
            "colorFitVersion": 1,
            "lensCorrectionMode": "manual", "lensMaker": "Nikon", "lensModel": "24-70",
            "lensDistortionAmount": 80, "lensNoZoomOut": true,
            "masks": [{
                "id": "m1", "name": "Sky", "visible": true, "adjustments": {"exposure": -0.5},
                "subMasks": [{
                    "id": "s1", "type": "ai-sky", "visible": true, "mode": "additive",
                    "parameters": {"maskDataBase64": "data:image/png;base64,AAAA"}
                }]
            }]
        }
    })
}

const VALUES: [&str; 6] = [
    "rating",
    "rating_is_explicit",
    "flag",
    "flag_is_explicit",
    "tags",
    "cleared",
];

fn assert_same(now: &Value, then: &Value) {
    for key in ["adjustments", "title", "unknown"].iter().chain(&VALUES) {
        assert_eq!(now[*key], then[*key], "{key}");
    }
}

#[test]
fn undo_gives_the_whole_edit_back_and_redo_the_import() {
    let folder = Folder::new(EDIT_AND_VALUES);
    folder.save("photo.NEF", &edited());
    let path = folder.path("photo.NEF");
    let adjustments = &edited()["adjustments"];
    append_saved_step(&path, &json!({}), adjustments, "Exposure", Actor::User).unwrap();

    folder.import("photo.NEF", 118401, None);
    let imported = folder.read("photo.NEF");
    assert_eq!(imported["adjustments"]["exposure"], 1.0);
    assert_eq!(imported["rating"], 5);
    let tags = &imported["tags"];
    assert_eq!(tags[0], "color:blue");
    assert!(
        tags.as_array()
            .unwrap()
            .contains(&json!("user:from lightroom"))
    );
    assert_eq!(count_batch_edits(118401).count, 1);
    let steps = ["Initial state", "Exposure", "Import XMP Adjustments"].map(String::from);
    let history = |current: usize| (steps.to_vec(), steps[current].clone());
    assert_eq!(folder.steps("photo.NEF"), history(2));

    assert_eq!(folder.swap(118401, true), [1, 0, 0, 0]);
    assert_same(&folder.read("photo.NEF"), &edited());
    assert_eq!(folder.steps("photo.NEF"), history(1));

    assert_eq!(folder.swap(118401, false), [1, 0, 0, 0]);
    assert_same(&folder.read("photo.NEF"), &imported);
    assert_eq!(folder.steps("photo.NEF"), history(2));
    assert_eq!(folder.swap(118401, true), [1, 0, 0, 0]);
    assert_same(&folder.read("photo.NEF"), &edited());
}

#[test]
fn one_undo_takes_the_import_back_from_a_pair_and_a_virtual_copy() {
    let folder = Folder::new(EDIT_AND_VALUES);
    fs::write(folder.path("photo.JPG"), b"jpeg").unwrap();
    let names = ["photo.NEF", "photo.JPG", "photo.NEF?vc=abc123"];
    let mut before = Vec::new();
    for (name, exposure) in names.iter().zip([0.25, 0.5, 0.75]) {
        let mut document = edited();
        document["adjustments"]["exposure"] = json!(exposure);
        folder.save(name, &document);
        folder.import(name, 118402, None);
        before.push(document);
    }
    assert_eq!(count_batch_edits(118402).count, 3);
    let imported = names.map(|name| folder.read(name));
    assert_eq!(folder.swap(118402, true), [3, 0, 0, 0]);
    for (name, before) in names.iter().zip(&before) {
        assert_same(&folder.read(name), before);
    }
    assert_eq!(folder.swap(118402, false), [3, 0, 0, 0]);
    for (name, imported) in names.iter().zip(&imported) {
        assert_same(&folder.read(name), imported);
    }
}

#[test]
fn undo_leaves_a_photo_that_had_no_edit_without_one() {
    let mut folder = Folder::new(EDIT_AND_VALUES);
    // The app shows the stars of an .xmp beside the photo also without an import.
    folder.xmp = "chosen.xmp";
    fs::rename(folder.path("photo.xmp"), folder.path("chosen.xmp")).unwrap();
    folder.import("photo.NEF", 118403, None);
    let imported = folder.read("photo.NEF");
    assert_eq!(imported["adjustments"]["exposure"], 1.0);
    assert_eq!(folder.swap(118403, true), [1, 0, 0, 0]);
    let undone = folder.read("photo.NEF");
    assert_eq!(undone["adjustments"], Value::Null);
    assert_eq!(undone["rating"], 0);
    assert_eq!(undone["tags"], Value::Null);
    assert!(undone.get("rating_is_explicit").is_none());
    assert_eq!(folder.swap(118403, false), [1, 0, 0, 0]);
    assert_same(&folder.read("photo.NEF"), &imported);
}

#[test]
fn what_was_changed_after_the_import_stays() {
    let folder = Folder::new(EDIT_AND_VALUES);
    folder.save("photo.NEF", &edited());
    folder.import("photo.NEF", 118404, None);
    let sidecar = folder.sidecar("photo.NEF");
    update_sidecar_file(&sidecar, |metadata| apply_user_rating(metadata, 4)).unwrap();
    assert_eq!(folder.swap(118404, true), [1, 0, 0, 0]);
    let mut expected = edited();
    expected["rating"] = json!(4);
    assert_same(&folder.read("photo.NEF"), &expected);
    assert_eq!(folder.swap(118404, false), [1, 0, 0, 0]);
    assert_eq!(folder.read("photo.NEF")["rating"], 4);

    update_sidecar_file(&sidecar, |metadata| {
        metadata.adjustments["exposure"] = json!(3)
    })
    .unwrap();
    let edited_since = folder.read("photo.NEF");
    assert_eq!(folder.swap(118404, true), [0, 0, 1, 0]);
    assert_same(&folder.read("photo.NEF"), &edited_since);
}

#[test]
fn an_unsaved_draft_is_saved_first_and_undo_ends_there() {
    let folder = Folder::new(EDIT_AND_VALUES);
    folder.save("photo.NEF", &edited());
    let mut draft = edited()["adjustments"].clone();
    draft["contrast"] = json!(33);
    let unsaved = UnsavedDraft::default();
    let pending = ImportDraft {
        adjustments: &draft,
        unsaved: Some(&unsaved),
    };
    folder.import("photo.NEF", 118405, Some(&pending));
    let imported = folder.read("photo.NEF");
    assert_eq!(imported["adjustments"]["contrast"], 33);
    assert_eq!(imported["adjustments"]["exposure"], 1.0);
    assert_eq!(folder.swap(118405, true), [1, 0, 0, 0]);
    assert_eq!(folder.read("photo.NEF")["adjustments"], draft);
    assert_eq!(folder.read("photo.NEF")["rating"], 2);
}

#[test]
fn the_drafts_own_history_is_saved_before_the_step_of_the_import() {
    let folder = Folder::new(EDIT_AND_VALUES);
    folder.save("photo.NEF", &edited());
    let path = folder.path("photo.NEF");
    let saved = &edited()["adjustments"];
    append_saved_step(&path, &json!({}), saved, "Exposure", Actor::User).unwrap();
    let mut draft = saved.clone();
    draft["contrast"] = json!(33);
    let bytes = fs::read(history_path(&folder.sidecar("photo.NEF"))).unwrap();
    let mut history: Value = serde_json::from_slice(&bytes).unwrap();
    let mut step = history["steps"][1].clone();
    let id = "11111111-2222-4333-8444-555555555555";
    step["id"] = json!(id);
    step["label"] = json!("Contrast");
    step["adjustments"] = draft.clone();
    history["steps"].as_array_mut().unwrap().push(step);
    history["currentStepId"] = json!(id);
    let unsaved = UnsavedDraft {
        history: Some(history),
        batches: None,
    };
    let pending = ImportDraft {
        adjustments: &draft,
        unsaved: Some(&unsaved),
    };
    folder.import("photo.NEF", 118406, Some(&pending));
    let steps = [
        "Initial state",
        "Exposure",
        "Contrast",
        "Import XMP Adjustments",
    ];
    assert_eq!(
        folder.steps("photo.NEF"),
        (steps.map(String::from).to_vec(), steps[3].into())
    );
    assert_eq!(folder.swap(118406, true), [1, 0, 0, 0]);
    assert_eq!(folder.steps("photo.NEF").1, "Contrast");
    assert_eq!(folder.read("photo.NEF")["adjustments"], draft);
}

#[test]
fn a_saved_draft_adds_no_step_of_its_own() {
    let folder = Folder::new(EDIT_AND_VALUES);
    folder.save("photo.NEF", &edited());
    let path = folder.path("photo.NEF");
    let saved = &edited()["adjustments"];
    append_saved_step(&path, &json!({}), saved, "Exposure", Actor::User).unwrap();
    // The Editor fills in what the file leaves out.
    let mut shown = saved.clone();
    shown["saturation"] = json!(0);
    let pending = ImportDraft {
        adjustments: &shown,
        unsaved: None,
    };
    folder.import("photo.NEF", 118407, Some(&pending));
    let steps = ["Initial state", "Exposure", "Import XMP Adjustments"];
    assert_eq!(folder.steps("photo.NEF").0, steps);
    assert_eq!(folder.swap(118407, true), [1, 0, 0, 0]);
    assert_same(&folder.read("photo.NEF"), &edited());
}

#[test]
fn an_import_of_stars_and_keywords_alone_is_undone_also_after_a_later_edit() {
    let folder = Folder::new(ONLY_VALUES);
    folder.save("photo.NEF", &edited());
    folder.import("photo.NEF", 118408, None);
    let imported = folder.read("photo.NEF");
    assert_eq!(imported["adjustments"], edited()["adjustments"]);
    assert_eq!(imported["rating"], 5);
    assert!(read_history(&folder.sidecar("photo.NEF")).history.is_none());
    update_sidecar_file(&folder.sidecar("photo.NEF"), |metadata| {
        metadata.adjustments["contrast"] = json!(50)
    })
    .unwrap();
    let mut expected = edited();
    expected["adjustments"]["contrast"] = json!(50);
    assert_eq!(folder.swap(118408, true), [0, 1, 0, 0]);
    assert_same(&folder.read("photo.NEF"), &expected);
    assert_eq!(folder.swap(118408, false), [0, 1, 0, 0]);
    assert_eq!(folder.read("photo.NEF")["rating"], 5);
    assert!(read_history(&folder.sidecar("photo.NEF")).history.is_none());
}

#[test]
fn with_xmp_sync_undo_gives_the_edit_back_and_keeps_the_settings_in_the_xmp() {
    let mut folder = Folder::new(EDIT_AND_VALUES);
    folder.settings.enable_xmp_sync = Some(true);
    folder.save("photo.NEF", &edited());
    folder.import("photo.NEF", 118409, None);
    let xmp = || fs::read_to_string(folder.path("photo.xmp")).unwrap();
    assert!(xmp().contains(r#"xmp:Rating="5""#));
    assert_eq!(folder.swap(118409, true), [1, 0, 0, 0]);
    // The sync reads the keyword from the .xmp, with and without an import.
    let mut expected = edited();
    let keyword = json!("user:from lightroom");
    expected["tags"].as_array_mut().unwrap().push(keyword);
    assert_same(&folder.read("photo.NEF"), &expected);
    assert!(xmp().contains(r#"xmp:Rating="2""#));
    assert!(xmp().contains(r#"crs:Exposure2012="1.25""#));
}

/// #1193: a network drive can fail for a moment.
#[test]
fn no_read_that_fails_leaves_an_import_without_undo() {
    let (mut failed, mut finished_late) = (0, 0);
    let faults: [fn(usize); 2] = [read_faults::fail, read_faults::lose];
    let rounds = (1..=20).flat_map(|read| faults.map(|fault| (read, fault)));
    for (id, (read, fault)) in (1_184_110..).zip(rounds) {
        let folder = Folder::new(EDIT_AND_VALUES);
        folder.save("photo.NEF", &edited());
        let (path, marks) = (folder.path("photo.NEF"), mark_in_test(id));
        fault(read);
        let xmp = folder.dir.path().join("photo.xmp");
        let imported = import_xmp_edit(&path, &xmp, None, None, &folder.settings, &marks);
        let finished = imported.map(|(mut imported, _)| {
            let (finished, warning) = finish_xmp_import(&path, &mut imported, None, &marks);
            (finished.is_ok(), warning)
        });
        let was_reached = !read_faults::is_waiting();
        read_faults::fail(0);
        let Ok((is_finished, warning)) = finished else {
            failed += 1;
            assert_eq!(folder.read("photo.NEF"), edited(), "read {read}");
            continue;
        };
        finished_late += usize::from(!is_finished);
        assert!(is_finished || was_reached);
        assert_eq!(folder.read("photo.NEF")["adjustments"]["exposure"], 1.0);
        if warning.is_none() {
            let (_, current) = folder.steps("photo.NEF");
            assert_eq!(current, "Import XMP Adjustments", "read {read}");
        }
        assert_eq!(folder.swap(id, true), [1, 0, 0, 0], "read {read}");
        assert_same(&folder.read("photo.NEF"), &edited());
        assert_eq!(folder.swap(id, false), [1, 0, 0, 0], "read {read}");
    }
    assert!(failed > 0 && finished_late > 0, "{failed} {finished_late}");
}

/// `name` with an `.xmp` of this rating and exposure.
fn with_xmp(folder: &Folder, name: &str, rating: u8) {
    fs::write(folder.path(&format!("{name}.NEF")), name).unwrap();
    let attributes = format!("xmp:Rating=\"{rating}\" crs:Exposure2012=\"+{rating}.00\"");
    fs::write(
        folder.path(&format!("{name}.xmp")),
        XMP.replace("ATTRIBUTES", &attributes),
    )
    .unwrap();
}

fn rating_and_exposure(folder: &Folder, name: &str) -> (Value, Value) {
    let saved = folder.read(name);
    (
        saved["rating"].clone(),
        saved["adjustments"]["exposure"].clone(),
    )
}

/// T5's fault 3: the photos swap their names while the import is at the first one.
#[test]
fn a_rename_goes_between_two_photos_of_a_folder_import() {
    use crate::library::rapidroom_file_actions::begin_rename;
    use crate::library::rapidroom_moved_photos::{note, now};
    use crate::library::two_phase_rename::{FileMove, execute};
    use std::time::Duration;

    let folder = Folder::new("");
    with_xmp(&folder, "A", 1);
    with_xmp(&folder, "B", 2);
    // The same values, without a rename.
    let expected = [("One", 1), ("Two", 2)].map(|(name, rating)| {
        with_xmp(&folder, name, rating);
        let (path, xmp) = (format!("{name}.NEF"), format!("{name}.xmp"));
        let xmp = folder.dir.path().join(xmp);
        import_xmp_edit(&folder.path(&path), &xmp, None, None, &folder.settings, &[]).unwrap();
        rating_and_exposure(&folder, &path)
    });
    assert_ne!(expected[0].1, expected[1].1);
    let since = now();
    let import = |path: &str, xmp: &std::path::Path| {
        import_xmp_edit(path, xmp, None, None, &folder.settings, &[]).map(|_| path.to_string())
    };

    let listed = |name: &str| folder.dir.path().join(format!("{name}.xmp"));
    let (renamed, is_renamed) = std::sync::mpsc::channel();
    let first = import_in_turn(since, &folder.path("A.NEF"), &listed("A"), |path, xmp| {
        let pairs = [("A", "B"), ("B", "A")].map(|(from, to)| {
            ["NEF", "NEF.rrdata", "xmp"].map(|file| {
                let path = |name: &str| PathBuf::from(folder.path(&format!("{name}.{file}")));
                (path(from), path(to))
            })
        });
        std::thread::spawn(move || {
            let pairs = pairs.concat();
            let _action = begin_rename(&[&pairs[0].0]).unwrap();
            let is_there = |(from, to): &&(PathBuf, PathBuf)| from.exists() && from != to;
            let moved: Vec<_> = pairs.iter().filter(is_there).cloned().collect();
            let moves: Vec<_> = moved
                .iter()
                .map(|(from, to)| FileMove::new(from, to))
                .collect();
            execute(&moves).unwrap();
            note(&moved);
            renamed.send(()).unwrap();
        });
        let too_early = is_renamed.recv_timeout(Duration::from_millis(150));
        assert!(too_early.is_err(), "renamed while the photo was written");
        import(path, xmp)
    });
    assert_eq!(first.unwrap(), folder.path("A.NEF"));
    is_renamed.recv_timeout(Duration::from_secs(20)).unwrap();

    let second = import_in_turn(since, &folder.path("B.NEF"), &listed("B"), import);
    assert_eq!(second.unwrap(), folder.path("A.NEF"));
    for ((name, photo), expected) in [("B.NEF", "A"), ("A.NEF", "B")].into_iter().zip(expected) {
        assert_eq!(fs::read_to_string(folder.path(name)).unwrap(), photo);
        assert_eq!(rating_and_exposure(&folder, name), expected, "{name}");
    }

    // Deleted before its turn: no edit file without its photo.
    with_xmp(&folder, "C", 3);
    let since = now();
    fs::remove_file(folder.path("C.NEF")).unwrap();
    assert!(import_in_turn(since, &folder.path("C.NEF"), &listed("C"), import).is_err());
    assert!(!folder.sidecar("C.NEF").exists());
}

/// T5's fault 6.
#[test]
fn stars_and_a_label_given_while_the_import_runs_stay() {
    use crate::library::rapidroom_given_values::{Value as Given, import_begins, note};
    let folder = Folder::new("xmp:Rating=\"2\" xmp:Label=\"Blue\" crs:Exposure2012=\"+1.00\"");
    let import = || {
        let (path, xmp) = (
            folder.path("photo.NEF"),
            folder.dir.path().join("photo.xmp"),
        );
        import_xmp_edit(&path, &xmp, None, None, &folder.settings, &[]).unwrap();
        folder.read("photo.NEF")
    };

    let running = import_begins();
    folder.save("photo.NEF", &edited());
    let imported = import();
    assert_eq!(imported["rating"], 2);
    let exposure = imported["adjustments"]["exposure"].clone();
    assert_ne!(exposure, edited()["adjustments"]["exposure"]);
    assert!(
        imported["tags"]
            .as_array()
            .unwrap()
            .contains(&json!("color:blue"))
    );

    let mut mine = edited();
    mine["rating"] = json!(4);
    folder.save("photo.NEF", &mine);
    note(Given::Rating, &[folder.path("photo.NEF")]);
    note(Given::Label, &[folder.path("photo.NEF")]);
    let imported = import();
    assert_eq!(imported["rating"], 4);
    assert_eq!(imported["adjustments"]["exposure"], exposure);
    let tags = imported["tags"].as_array().unwrap();
    assert!(tags.contains(&json!("color:red")) && !tags.contains(&json!("color:blue")));
    drop(running);
}
