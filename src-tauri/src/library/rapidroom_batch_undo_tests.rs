use super::*;
use crate::library::rapidroom_history::read_history;
use crate::library::sidecars::{apply_adjustments_to_path, reset_adjustments_for_path};
use crate::metadata::sidecar::{apply_user_rating, update_sidecar_file};
use serde_json::json;
use std::fs;
use std::path::PathBuf;

struct Shots {
    _dir: tempfile::TempDir,
    paths: Vec<String>,
}

impl Shots {
    /// One photo per entry; `None` has no sidecar.
    fn new(sidecars: &[Option<Value>]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let mut paths = Vec::new();
        for (index, sidecar) in sidecars.iter().enumerate() {
            let source = dir.path().join(format!("photo{index}.jpg"));
            fs::write(&source, b"photo").unwrap();
            let path = source.to_string_lossy().to_string();
            if let Some(document) = sidecar {
                fs::write(parse_virtual_path(&path).1, document.to_string()).unwrap();
            }
            paths.push(path);
        }
        Self { _dir: dir, paths }
    }

    fn sidecar(&self, index: usize) -> PathBuf {
        parse_virtual_path(&self.paths[index]).1
    }

    fn read(&self, index: usize) -> Value {
        serde_json::from_slice(&fs::read(self.sidecar(index)).unwrap()).unwrap()
    }

    fn paste(&self, id: u64, adjustments: Value) -> Vec<bool> {
        let marks = [BatchMark { id, undone: false }];
        let paste = |path: &String| {
            in_batch(&marks, path, || {
                apply_adjustments_to_path(
                    path,
                    &adjustments,
                    false,
                    &AppSettings::default(),
                    None,
                    &Default::default(),
                )
            })
            .is_ok()
        };
        self.paths.iter().map(paste).collect()
    }
}

fn swap(id: u64, undo: bool) -> SwapReport {
    swap_photos(&[id], undo, &AppSettings::default(), |_, _| {}).unwrap()
}

fn masked() -> Value {
    json!({
        "exposure": 0.123456789012345,
        "masks": [{
            "id": "m1", "name": "Sky", "visible": true, "adjustments": {"exposure": -0.5},
            "subMasks": [{
                "id": "s1", "type": "ai-sky", "visible": true, "mode": "additive",
                "parameters": {"maskDataBase64": "data:image/png;base64,AAAA", "sourceId": "x"}
            }]
        }]
    })
}

#[test]
fn undo_and_redo_restore_exact_edits_and_leave_everything_else() {
    let shots = Shots::new(&[
        None,
        Some(json!({"version": 1, "rating": 2, "adjustments": masked(), "unknown": {"keep": 1}})),
        Some(json!({"version": 1, "rating": 0, "adjustments": {"exposure": 1.0}})),
    ]);
    fs::write(shots.sidecar(2), b"{ broken").unwrap();
    assert_eq!(
        shots.paste(101, json!({"contrast": 12.5})),
        [true, true, false]
    );
    assert_eq!(count_batch_edits(101), 2);
    let pasted = [shots.read(0), shots.read(1)];
    assert_eq!(pasted[1]["adjustments"]["contrast"], 12.5);
    update_sidecar_file(&shots.sidecar(1), |metadata| apply_user_rating(metadata, 5)).unwrap();

    let undone = swap(101, true);
    assert_eq!((undone.restored.len(), undone.skipped), (2, 0));
    assert!(undone.failed.is_empty());
    assert_eq!(shots.read(0)["adjustments"], Value::Null);
    assert_eq!(shots.read(1)["adjustments"], masked());
    assert_eq!(shots.read(1)["rating"], 5);
    assert_eq!(shots.read(1)["unknown"], json!({"keep": 1}));
    assert_eq!(fs::read(shots.sidecar(2)).unwrap(), b"{ broken");

    assert_eq!(swap(101, false).restored.len(), 2);
    for (index, pasted) in pasted.iter().enumerate() {
        assert_eq!(shots.read(index)["adjustments"], pasted["adjustments"]);
    }
    assert_eq!(shots.read(1)["rating"], 5);
    assert_eq!(swap(101, true).restored.len(), 2);
    assert_eq!(shots.read(1)["adjustments"], masked());
}

#[test]
fn several_steps_at_once_end_like_one_after_the_other() {
    let edits = |exposure: f64| Some(json!({"version": 1, "adjustments": {"exposure": exposure}}));
    let shots = Shots::new(&[edits(1.0), edits(2.0)]);
    for (id, exposure) in [(121, 3.0), (122, 4.0), (123, 5.0)] {
        shots.paste(id, json!({ "exposure": exposure }));
    }
    let exposures = || [0, 1].map(|index| shots.read(index)["adjustments"]["exposure"].clone());
    let swap_all =
        |ids: &[u64], undo| swap_photos(ids, undo, &AppSettings::default(), |_, _| {}).unwrap();
    let undone = swap_all(&[123, 122, 121], true);
    assert_eq!((undone.restored.len(), undone.skipped), (2, 0));
    assert_eq!(exposures(), [json!(1.0), json!(2.0)]);
    swap(121, false);
    assert_eq!(exposures(), [json!(3.0), json!(3.0)]);
    swap_all(&[122, 123], false);
    assert_eq!(exposures(), [json!(5.0), json!(5.0)]);

    // An edit since stops the photo there; the other one goes on.
    update_sidecar_file(&shots.sidecar(0), |metadata| {
        metadata.adjustments["exposure"] = json!(9.0)
    })
    .unwrap();
    let undone = swap_all(&[123, 122, 121], true);
    assert_eq!((undone.restored.len(), undone.skipped), (1, 1));
    assert_eq!(exposures(), [json!(9.0), json!(2.0)]);
}

#[test]
fn photo_edited_after_the_batch_is_skipped() {
    let edited = || Some(json!({"version": 1, "rating": 0, "adjustments": {"exposure": 1.0}}));
    let shots = Shots::new(&[edited(), edited()]);
    shots.paste(102, json!({"contrast": 12.5}));
    update_sidecar_file(&shots.sidecar(0), |metadata| {
        metadata.adjustments["exposure"] = json!(2.0)
    })
    .unwrap();
    let undone = swap(102, true);
    assert_eq!(
        (undone.restored, undone.skipped),
        (vec![shots.paths[1].clone()], 1)
    );
    assert_eq!(shots.read(0)["adjustments"]["exposure"], 2.0);
    assert_eq!(shots.read(0)["adjustments"]["contrast"], 12.5);

    update_sidecar_file(&shots.sidecar(1), |metadata| {
        metadata.adjustments["exposure"] = json!(3.0)
    })
    .unwrap();
    assert_eq!(swap(102, false).skipped, 1);
    assert_eq!(shots.read(1)["adjustments"], json!({"exposure": 3.0}));
}

#[test]
fn reset_gives_the_applied_style_back() {
    let style = json!({"id": "style-1", "name": "Warm"});
    let shots = Shots::new(&[Some(json!({
        "version": 1, "rating": 0, "adjustments": {"exposure": 1.5}, "appliedPreset": style
    }))]);
    let marks = [BatchMark {
        id: 103,
        undone: false,
    }];
    let path = &shots.paths[0];
    in_batch(&marks, path, || {
        reset_adjustments_for_path(path, true, &AppSettings::default(), None)
    })
    .unwrap();
    assert_eq!(shots.read(0)["appliedPreset"], Value::Null);
    swap(103, true);
    assert_eq!(shots.read(0)["appliedPreset"], style);
    assert_eq!(shots.read(0)["adjustments"], json!({"exposure": 1.5}));
    swap(103, false);
    assert_eq!(shots.read(0)["appliedPreset"], Value::Null);
}

#[test]
fn batch_without_a_visible_change_counts_no_photos() {
    let shots = Shots::new(&[None]);
    shots.paste(104, json!({"contrast": 12.5}));
    shots.paste(105, json!({"contrast": 12.5}));
    assert_eq!((count_batch_edits(104), count_batch_edits(105)), (1, 0));

    let unedited = Shots::new(&[None]);
    let marks = [BatchMark {
        id: 106,
        undone: false,
    }];
    let path = &unedited.paths[0];
    in_batch(&marks, path, || {
        reset_adjustments_for_path(path, false, &AppSettings::default(), None)
    })
    .unwrap();
    assert_eq!(count_batch_edits(106), 0);
}

#[test]
fn late_ai_results_and_the_editors_own_save_are_not_later_edits() {
    let shots = Shots::new(&[Some(
        json!({"version": 1, "rating": 0, "adjustments": {"exposure": 1.0}}),
    )]);
    shots.paste(107, json!({"contrast": 12.5}));
    let save = |undone: bool, key: &str| {
        in_batch(&[BatchMark { id: 107, undone }], &shots.paths[0], || {
            update_sidecar_file(&shots.sidecar(0), |m| m.adjustments[key] = json!(1)).unwrap()
        })
    };
    assert_eq!(
        marks_of(&shots.paths[0]),
        [BatchMark {
            id: 107,
            undone: false
        }]
    );
    save(false, "normalized");
    let before = shots.read(0)["adjustments"].clone();
    update_sidecar_file(&shots.sidecar(0), |m| m.adjustments["ai"] = json!("result")).unwrap();
    follow_ai_result(&shots.paths[0], &before, &shots.read(0)["adjustments"]);
    assert_eq!(swap(107, true).restored.len(), 1);
    assert_eq!(shots.read(0)["adjustments"], json!({"exposure": 1.0}));

    save(true, "normalized");
    assert_eq!(swap(107, false).restored.len(), 1);
    assert_eq!(shots.read(0)["adjustments"]["ai"], "result");
    save(true, "stale");
    assert_eq!(swap(107, true).skipped, 1);
    assert!(marks_of(&shots.paths[0]).is_empty());
}

#[test]
fn oldest_batches_go_first_and_the_newest_stays() {
    let photo = || Photo {
        other: vec![0; 10],
        written: Default::default(),
        undone: false,
        is_visible: true,
    };
    let mut batches = Batches::default();
    for id in 1..=3 {
        batches
            .kept
            .insert(id, BTreeMap::from([("a".into(), photo())]));
    }
    batches.drop_oldest(20);
    assert_eq!(batches.kept.keys().copied().collect::<Vec<_>>(), [2, 3]);
    batches.drop_oldest(0);
    assert_eq!(batches.kept.keys().copied().collect::<Vec<_>>(), [3]);
    assert_eq!(batches.newest_dropped, 2);
}

#[test]
fn moved_or_deleted_photos_are_skipped_and_not_recreated() {
    let shots = Shots::new(&[None, None]);
    let copy = format!("{}?vc=abc123", shots.paths[1]);
    let copy_sidecar = parse_virtual_path(&copy).1;
    fs::write(
        &copy_sidecar,
        r#"{"version":1,"rating":0,"adjustments":null}"#,
    )
    .unwrap();
    let shots = Shots {
        paths: vec![shots.paths[0].clone(), copy],
        ..shots
    };
    shots.paste(108, json!({"contrast": 12.5}));
    assert_eq!(swap(108, true).restored.len(), 2);
    fs::remove_file(parse_virtual_path(&shots.paths[0]).0).unwrap();
    fs::remove_file(shots.sidecar(0)).unwrap();
    fs::remove_file(&copy_sidecar).unwrap();
    let redone = swap(108, false);
    assert_eq!((redone.restored.len(), redone.skipped), (0, 2));
    assert!(redone.failed.is_empty());
    assert!(!shots.sidecar(0).exists() && !copy_sidecar.exists());
}

#[test]
fn photo_already_taken_back_in_the_editor_is_no_later_edit() {
    let shots = Shots::new(&[Some(
        json!({"version": 1, "rating": 0, "adjustments": {"exposure": 1.0}}),
    )]);
    shots.paste(109, json!({"contrast": 12.5}));
    update_sidecar_file(&shots.sidecar(0), |m| {
        m.adjustments = json!({"exposure": 1.0})
    })
    .unwrap();
    let undone = swap(109, true);
    assert_eq!((undone.restored.len(), undone.skipped), (0, 0));
}

#[test]
fn undo_and_redo_move_along_the_saved_history() {
    let shots = Shots::new(&[
        None,
        Some(json!({"version": 1, "rating": 0, "adjustments": {"exposure": 1.0}})),
    ]);
    shots.paste(111, json!({"contrast": 12.5}));
    let read = |index: usize| {
        let history = read_history(&shots.sidecar(index)).history.unwrap();
        (
            history.steps.len(),
            history.current().adjustments["contrast"].as_f64(),
        )
    };
    let pasted = [read(0), read(1)];
    assert_eq!(pasted, [(2, Some(12.5)), (2, Some(12.5))]);
    swap(111, true);
    // With a new step for the undo, the Editor's next undo would paste again.
    assert_eq!([read(0), read(1)], [(2, None), (2, None)]);
    swap(111, false);
    assert_eq!([read(0), read(1)], pasted);
}

#[test]
fn a_failed_save_does_not_make_a_later_edit_part_of_the_batch() {
    let shots = Shots::new(&[Some(
        json!({"version": 1, "rating": 0, "adjustments": {"exposure": 1.0}}),
    )]);
    shots.paste(112, json!({"contrast": 12.5}));
    let edited = |m: &mut ImageMetadata| m.adjustments["exposure"] = json!(2.0);
    update_sidecar_file(&shots.sidecar(0), edited).unwrap();
    let marks = [BatchMark {
        id: 112,
        undone: false,
    }];
    in_batch(&marks, &shots.paths[0], || {
        drop(note_write(&shots.sidecar(0)));
    });
    assert_eq!(swap(112, true).skipped, 1);
    assert_eq!(shots.read(0)["adjustments"]["exposure"], 2.0);
}

#[test]
fn earlier_edits_follow_photos_that_swap_their_names() {
    let edited = |exposure: f64| {
        Some(json!({"version": 1, "rating": 0, "adjustments": {"exposure": exposure}}))
    };
    let shots = Shots::new(&[edited(1.0), edited(2.0)]);
    // Both look the same after it, so only their names tell them apart.
    shots.paste(938, json!({"exposure": 3.0}));
    let [first, second] = [shots.sidecar(0), shots.sidecar(1)];
    let spare = first.with_extension("spare");
    fs::rename(&first, &spare).unwrap();
    fs::rename(&second, &first).unwrap();
    fs::rename(&spare, &second).unwrap();
    let [a, b] = [shots.paths[0].clone(), shots.paths[1].clone()];
    follow_rename(&HashMap::from([(a.clone(), b.clone()), (b, a)]));
    assert_eq!(swap(938, true).restored.len(), 2);
    assert_eq!(shots.read(0)["adjustments"]["exposure"], 2.0);
    assert_eq!(shots.read(1)["adjustments"]["exposure"], 1.0);
}

/// Another photo had the name before and is in another folder now.
#[test]
fn earlier_edits_come_back_when_a_photo_got_a_name_that_was_free_by_then() {
    let edited = |exposure: f64| {
        Some(json!({"version": 1, "rating": 0, "adjustments": {"exposure": exposure}}))
    };
    let shots = Shots::new(&[edited(1.0), edited(2.0)]);
    shots.paste(939, json!({"exposure": 3.0}));
    let [a, b] = [shots.paths[0].clone(), shots.paths[1].clone()];
    follow_rename(&HashMap::from([(a.clone(), b.clone())]));
    follow_rename(&HashMap::from([(b, a)]));
    assert_eq!(swap(939, true).restored.len(), 2);
    assert_eq!(shots.read(0)["adjustments"]["exposure"], 1.0);
    assert_eq!(shots.read(1)["adjustments"]["exposure"], 2.0);
}

// Tethering applies its automatic preset through this path, to a photo without a sidecar.
#[test]
fn a_batch_applied_preset_is_named_in_the_history_and_can_be_undone() {
    use crate::library::sidecars::StepName;
    use crate::metadata::history::Kind;

    let shots = Shots::new(&[None]);
    let path = &shots.paths[0];
    let library = tempfile::tempdir().unwrap();
    crate::catalog::TEST_DATA_DIR.set(Some(library.path().to_path_buf()));
    let step = StepName::new(
        Some(Kind::Preset),
        Some("Warm".into()),
        Some("Preset: Warm".into()),
    );
    let preset = json!({ "exposure": 1.25 });
    let mark = BatchMark {
        id: 948,
        undone: false,
    };
    in_batch(&[mark], path, || {
        apply_adjustments_to_path(path, &preset, false, &AppSettings::default(), None, &step)
    })
    .unwrap();

    // What the History panel shows: the preset's step, with the unedited photo before it.
    let history = read_history(&shots.sidecar(0)).history.unwrap();
    assert_eq!(history.current().label, "Preset: Warm");
    assert_eq!(history.steps.len(), 2);
    assert_ne!(history.steps[0].adjustments["exposure"], 1.25);
    let saved = crate::metadata::sidecar::load_sidecar(&shots.sidecar(0)).adjustments;
    let log = crate::metadata::history::steps(path.as_ref(), &shots.sidecar(0), &saved);
    assert_eq!(log.steps.len(), 1);
    assert_eq!(log.steps[0].kind, "preset");
    assert_eq!(log.steps[0].label.as_deref(), Some("Warm"));
    crate::catalog::TEST_DATA_DIR.set(None);

    assert_eq!(count_batch_edits(948), 1);
    assert_eq!(swap(948, true).restored, std::slice::from_ref(path));
    assert_ne!(shots.read(0)["adjustments"]["exposure"], 1.25);
}
