use super::*;
use crate::library::rapidroom_history::{history_path, read_history};
use crate::library::sidecars::{apply_adjustments_to_path, reset_adjustments_for_path};
use crate::metadata::sidecar::{apply_user_rating, update_sidecar, update_sidecar_file};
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
    assert_eq!(count_batch_edits(101).count, 2);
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
fn a_lens_framing_changed_after_the_batch_is_an_edit() {
    let edited = |version: u32, framing: Value| {
        let mut edit = json!({"exposure": 1.0, "lensMaker": "Sony", "lensModel": "FE 35mm"});
        if !framing.is_null() {
            edit["lensNoZoomOut"] = framing;
        }
        Some(json!({"version": version, "rating": 0, "adjustments": edit}))
    };
    let shots = Shots::new(&[
        edited(2, json!(true)),
        edited(2, json!(true)),
        // An edit from 2.8, and one with the new framing.
        edited(1, Value::Null),
        edited(2, Value::Null),
    ]);
    shots.paste(198, json!({"contrast": 12.5}));
    let framing = |index| shots.read(index)["adjustments"]["lensNoZoomOut"].clone();
    assert_eq!([0, 1, 2].map(framing), [true, true, true]);
    let set_framing = |index, framing: bool| {
        update_sidecar_file(&shots.sidecar(index), |metadata| {
            metadata.adjustments["lensNoZoomOut"] = json!(framing)
        })
        .unwrap();
    };
    set_framing(0, false);
    // Only spelled out.
    set_framing(3, false);

    let undone = swap(198, true);
    assert_eq!((undone.restored.len(), undone.skipped), (3, 1));
    assert_eq!(framing(0), false);
    assert_eq!(shots.read(0)["adjustments"]["contrast"], 12.5);
    for index in 1..4 {
        assert!(shots.read(index)["adjustments"]["contrast"].is_null());
    }
    assert_eq!([1, 2].map(framing), [true, true]);
    assert_eq!(swap(198, false).restored.len(), 3);
    assert_eq!([1, 2].map(framing), [true, true]);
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
    assert_eq!(
        (count_batch_edits(104).count, count_batch_edits(105).count),
        (1, 0)
    );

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
    assert_eq!(count_batch_edits(106).count, 0);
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

/// A mask of about 6 KB that no compression makes small.
fn large_masks(name: &str) -> Value {
    let data: String = (0..200)
        .map(|n| head(&json!(format!("{name}{n}"))))
        .collect();
    let mut masks = masked()["masks"].clone();
    masks[0]["subMasks"][0]["parameters"]["maskDataBase64"] = json!(data);
    masks
}

fn kept_parts(id: u64) -> Vec<usize> {
    let batches = batches();
    let photos = batches.kept[&id].values();
    photos.map(|photo| photo.other.kept.len()).collect()
}

fn forget_parts(id: u64) {
    for photo in batches().kept.get_mut(&id).unwrap().values_mut() {
        photo.other.kept.clear();
    }
}

#[test]
fn oldest_batches_go_first_and_the_newest_keeps_what_fits() {
    let mut batches = Batches::default();
    for id in 1..=3 {
        let side = NewSide {
            small: vec![0; 10],
            hashes: Default::default(),
            parts: vec![],
            lost: vec![(format!("part{id}"), vec![0; 40])],
        };
        let photo = Photo {
            other: batches.keep(id, side, 100),
            written: Default::default(),
            undone: false,
            has_edits: true,
            values: None,
            is_visible: true,
        };
        let photos = BTreeMap::from([("a".into(), photo)]);
        batches.kept.insert(id, photos);
    }
    assert_eq!(batches.kept.keys().copied().collect::<Vec<_>>(), [2, 3]);
    assert_eq!(batches.newest_dropped, 1);
    assert_eq!(batches.held.load(Relaxed), 100);

    let lost = ["part3", "new"].map(|part| (part.to_string(), vec![0; 60]));
    let kept = batches.hold_parts(3, lost.into(), 100);
    assert_eq!(kept.into_keys().collect::<Vec<_>>(), ["part3"]);
    assert_eq!(batches.kept.keys().copied().collect::<Vec<_>>(), [3]);
    assert!(batches.too_large.contains(&3));
    batches.kept.clear();
    assert_eq!(batches.held.load(Relaxed), 0);
}

#[test]
fn a_mask_is_kept_only_when_the_batch_changes_it_and_once_for_all_photos() {
    let masks = large_masks("same");
    let photo = || {
        Some(
            json!({"version": 1, "adjustments": {"exposure": 1.0, "masks": masks.clone()},
            "appliedPreset": {"id": "s", "name": "x".repeat(5000)}}),
        )
    };
    let shots = Shots::new(&[photo(), photo()]);
    let texts = || [0, 1].map(|index| shots.read(index)["adjustments"].to_string());
    let mut states = vec![texts()];
    shots.paste(131, json!({"exposure": 2.0}));
    states.push(texts());
    assert_eq!(kept_parts(131), [0, 0]);
    shots.paste(132, json!({"masks": large_masks("other"), "contrast": 5}));
    states.push(texts());
    assert_eq!(kept_parts(132), [1, 1]);
    {
        let batches = batches();
        let kept: Vec<_> = batches.kept[&132].values().map(|p| &p.other.kept).collect();
        let shared = |part| Arc::ptr_eq(&kept[0][part], &kept[1][part]);
        assert!(kept[0].keys().all(shared));
    }

    for (id, undo, state) in [
        (132, true, 1),
        (131, true, 0),
        (131, false, 1),
        (132, false, 2),
    ] {
        assert_eq!(swap(id, undo).restored.len(), 2);
        assert_eq!(texts(), states[state]);
    }
}

#[test]
fn a_mask_that_the_batchs_own_photo_loses_later_is_kept() {
    let masks = [large_masks("first"), large_masks("second")];
    let shots = Shots::new(&[Some(
        json!({"version": 1, "adjustments": {"exposure": 1.0, "masks": masks[0]}}),
    )]);
    let before = shots.read(0)["adjustments"].clone();
    shots.paste(133, json!({"exposure": 2.0}));
    // An AI result, then the Editor's save of the same step.
    let pasted = shots.read(0)["adjustments"].clone();
    let replace = |index: usize| {
        update_sidecar_file(&shots.sidecar(0), |m| {
            m.adjustments["masks"] = masks[index].clone()
        })
        .unwrap()
    };
    replace(1);
    follow_ai_result(&shots.paths[0], &pasted, &shots.read(0)["adjustments"]);
    let mark = [BatchMark {
        id: 133,
        undone: false,
    }];
    in_batch(&mark, &shots.paths[0], || replace(0));
    in_batch(&mark, &shots.paths[0], || replace(1));
    assert_eq!(swap(133, true).restored.len(), 1);
    assert_eq!(shots.read(0)["adjustments"], before);
}

#[test]
fn a_mask_is_kept_when_any_other_write_takes_it_out() {
    let masks = |x: Value| {
        let points = vec![json!({"x": x, "y": 0.5}); 400];
        json!([{"id": "m1", "subMasks": [{"id": "s1", "parameters": {"lines": points}}]}])
    };
    let shots = Shots::new(&[Some(
        json!({"version": 1, "adjustments": {"exposure": 1.0, "masks": masks(json!(1.0))}}),
    )]);
    let before = shots.read(0)["adjustments"].to_string();
    shots.paste(135, json!({"exposure": 2.0}));
    fs::remove_file(crate::library::rapidroom_history::history_path(
        &shots.sidecar(0),
    ))
    .unwrap();
    // An edit in the Editor and its undo; JavaScript writes 1.0 as 1.
    for value in [masks(json!(7)), masks(json!(1))] {
        update_sidecar_file(&shots.sidecar(0), |m| m.adjustments["masks"] = value).unwrap();
    }
    assert_eq!(swap(135, true).restored.len(), 1);
    assert_eq!(shots.read(0)["adjustments"].to_string(), before);
}

#[test]
fn masks_too_large_to_keep_come_from_the_saved_history_or_the_photo_stays() {
    let photo = |name| Some(json!({"version": 1, "adjustments": {"masks": large_masks(name)}}));
    let shots = Shots::new(&[photo("one"), photo("two")]);
    let before = [shots.read(0), shots.read(1)];
    shots.paste(134, json!({"masks": []}));
    let after = shots.read(1);
    forget_parts(134);
    fs::remove_file(crate::library::rapidroom_history::history_path(
        &shots.sidecar(1),
    ))
    .unwrap();
    let undone = swap(134, true);
    assert_eq!(undone.restored, [shots.paths[0].clone()]);
    assert_eq!(undone.failed[0].path, shots.paths[1]);
    assert_eq!(
        shots.read(0)["adjustments"]["masks"],
        before[0]["adjustments"]["masks"]
    );
    assert_eq!(shots.read(1), after);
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

/// The Editor saves every value of a step, and edits from before a value as it reads them. A slider
/// that it has taken back after the paste must stay, for Redo (#1221).
#[test]
fn undo_keeps_the_editors_later_steps_of_a_photo_with_older_edits() {
    let shots = Shots::new(&[Some(
        json!({"version": 1, "rating": 0, "adjustments": {"exposure": 0.3}}),
    )]);
    shots.paste(113, json!({"exposure": 0.1}));
    let file = history_path(&shots.sidecar(0));
    let mut saved: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    let steps = saved["steps"].as_array_mut().unwrap();
    for step in steps.iter_mut() {
        let mut all = crate::render::adjustment_utils::neutral_adjustments();
        all["baselineExposure"] = json!(false);
        all["cameraExposureCompensation"] = json!(false);
        let own = step["adjustments"].as_object().unwrap().clone();
        all.as_object_mut().unwrap().extend(own);
        step["adjustments"] = all;
    }
    let mut slider = steps[1].clone();
    slider["id"] = json!(uuid::Uuid::new_v4());
    slider["adjustments"]["contrast"] = json!(50);
    steps.push(slider);
    fs::write(&file, saved.to_string()).unwrap();

    let read = || {
        let history = read_history(&shots.sidecar(0)).history.unwrap();
        let exposures = history.steps.iter().map(|s| &s.adjustments["exposure"]);
        let at = history.current().adjustments["exposure"].clone();
        (exposures.cloned().collect::<Vec<_>>(), at)
    };
    let steps = vec![json!(0.3), json!(0.1), json!(0.1)];
    assert_eq!(read(), (steps.clone(), json!(0.1)));
    swap(113, true);
    assert_eq!(read(), (steps.clone(), json!(0.3)));
    swap(113, false);
    assert_eq!(read(), (steps, json!(0.1)));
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
        drop(note_write(&shots.sidecar(0)).unwrap());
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

#[test]
fn earlier_edits_follow_photos_and_copies_when_their_folder_is_renamed() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("trip");
    fs::create_dir_all(folder.join("day")).unwrap();
    let source = folder.join("day/photo.jpg");
    fs::write(&source, b"photo").unwrap();
    let paths = ["", "?vc=a1b2c3"].map(|copy| format!("{}{copy}", source.display()));
    let edits = json!({"version": 1, "adjustments": {"exposure": 1.0}});
    for path in &paths {
        fs::write(parse_virtual_path(path).1, edits.to_string()).unwrap();
    }
    let mut shots = Shots {
        _dir: dir,
        paths: paths.to_vec(),
    };
    shots.paste(940, json!({"exposure": 3.0}));
    let named = folder.with_file_name("named");
    crate::library::folders::rename_folder_on_disk(&folder.to_string_lossy(), "named").unwrap();
    let new_place =
        |path: &String| path.replace(&*folder.to_string_lossy(), &named.to_string_lossy());
    shots.paths = shots.paths.iter().map(new_place).collect();
    let undone = swap(940, true);
    assert_eq!((undone.restored.len(), undone.skipped), (2, 0));
    assert_eq!(shots.read(0)["adjustments"]["exposure"], 1.0);
    assert_eq!(shots.read(1)["adjustments"]["exposure"], 1.0);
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

    assert_eq!(count_batch_edits(948).count, 1);
    assert_eq!(swap(948, true).restored, std::slice::from_ref(path));
    assert_ne!(shots.read(0)["adjustments"]["exposure"], 1.25);
}

#[test]
fn a_mask_that_a_late_ai_result_replaces_is_kept_also_after_a_rename() {
    for (id, is_renamed) in [(9410, false), (9411, true)] {
        let adjustments = json!({"exposure": 1.0, "masks": large_masks("before")});
        let mut shots = Shots::new(&[Some(json!({"version": 1, "adjustments": adjustments}))]);
        shots.paste(id, json!({"exposure": 2.0}));
        let history = |shots: &Shots| history_path(&shots.sidecar(0));
        fs::remove_file(history(&shots)).unwrap();
        if is_renamed {
            let old = (shots.paths[0].clone(), shots.sidecar(0));
            shots.paths[0] = old.0.replace("photo0", "renamed");
            fs::rename(&old.0, &shots.paths[0]).unwrap();
            fs::rename(&old.1, shots.sidecar(0)).unwrap();
            follow_rename(&HashMap::from([(old.0, shots.paths[0].clone())]));
        }

        let pasted = shots.read(0)["adjustments"].clone();
        let (source, sidecar) = parse_virtual_path(&shots.paths[0]);
        update_sidecar(&sidecar, &source, |metadata| {
            metadata.adjustments["masks"] = large_masks("after");
        })
        .unwrap();
        follow_ai_result(&shots.paths[0], &pasted, &shots.read(0)["adjustments"]);

        assert_eq!(swap(id, true).restored.len(), 1, "renamed: {is_renamed}");
        assert_eq!(shots.read(0)["adjustments"], adjustments);
    }
}

/// Two folders with a photo of the same name; gives their paths.
fn two_folders(from: Option<Value>, to: Option<Value>) -> (Shots, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let mut paths = Vec::new();
    for (folder, sidecar) in [("from", from), ("to", to)] {
        fs::create_dir(dir.path().join(folder)).unwrap();
        let source = dir.path().join(folder).join("A.ARW");
        fs::write(&source, b"photo").unwrap();
        let path = source.to_string_lossy().to_string();
        if let Some(document) = sidecar {
            fs::write(parse_virtual_path(&path).1, document.to_string()).unwrap();
        }
        paths.push(path);
    }
    let receipts = dir.path().join("receipts");
    (Shots { _dir: dir, paths }, receipts)
}

fn paste_on(path: &str, id: u64, adjustments: Value) {
    in_batch(&[BatchMark { id, undone: false }], path, || {
        apply_adjustments_to_path(
            path,
            &adjustments,
            false,
            &AppSettings::default(),
            None,
            &Default::default(),
        )
    })
    .unwrap();
}

fn move_onto_the_same_photo_and_back(shots: &Shots, receipts: &Path) {
    use crate::library::rapidroom_file_ops::{move_files_and_update_references, move_undo};
    let sources = vec![shots.paths[0].clone()];
    let to = Path::new(&shots.paths[1]).parent().unwrap();
    let to = to.to_string_lossy();
    let moved = move_undo::note_merged(&sources, &to, &[], || {
        move_files_and_update_references(&sources, &to, receipts, |_| Ok(()))
    })
    .unwrap();
    assert_eq!(moved.merged.len(), 1);
    assert!(!Path::new(&shots.paths[0]).exists());
    let photos: Vec<_> = moved.merged.into_values().collect();
    let undone = move_undo::undo_merged(&photos, |_| Ok(())).unwrap();
    assert_eq!(undone.error, None);
}

#[test]
fn a_paste_on_the_photo_in_the_target_folder_can_be_taken_back_after_a_move_onto_it() {
    let _catalog = crate::catalog::index::rapidroom_tests::catalog_guard();
    let edits = json!({"version": 1, "rating": 0, "adjustments": {"exposure": 1.0}});
    let (shots, receipts) = two_folders(None, Some(edits));
    paste_on(&shots.paths[1], 9981, json!({"exposure": 3.0}));
    move_onto_the_same_photo_and_back(&shots, &receipts);
    let undone = swap(9981, true);
    assert_eq!((undone.restored.len(), undone.skipped), (1, 0));
    assert_eq!(shots.read(1)["adjustments"]["exposure"], 1.0);
}

#[test]
fn the_undo_of_a_move_does_not_mix_up_two_photos_with_the_same_edits() {
    let _catalog = crate::catalog::index::rapidroom_tests::catalog_guard();
    let edits = json!({"version": 1, "rating": 0, "adjustments": {"exposure": 1.0}});
    let (shots, receipts) = two_folders(None, Some(edits));
    paste_on(&shots.paths[1], 9982, json!({"exposure": 3.0}));
    fs::copy(shots.sidecar(1), shots.sidecar(0)).unwrap();
    move_onto_the_same_photo_and_back(&shots, &receipts);
    swap(9982, true);
    assert_eq!(
        [
            shots.read(0)["adjustments"]["exposure"].clone(),
            shots.read(1)["adjustments"]["exposure"].clone()
        ],
        [json!(3.0), json!(1.0)]
    );
}

#[test]
fn a_photo_that_had_the_name_of_a_deleted_one_for_a_while_keeps_its_edits() {
    use crate::library::rapidroom_file_ops::move_files_on_disk;
    let _catalog = crate::catalog::index::rapidroom_tests::catalog_guard();
    let edits = json!({"version": 1, "rating": 0, "adjustments": {"exposure": 1.0}});
    let (shots, _) = two_folders(None, Some(edits));
    paste_on(&shots.paths[1], 9983, json!({"exposure": 3.0}));
    // The other photo is the one that the settings were copied from.
    fs::rename(shots.sidecar(1), shots.sidecar(0)).unwrap();
    fs::remove_file(&shots.paths[1]).unwrap();
    let folder = |index: usize| {
        let folder = Path::new(&shots.paths[index]).parent().unwrap();
        folder.to_string_lossy().into_owned()
    };
    move_files_on_disk(&[shots.paths[0].clone()], &folder(1)).unwrap();
    move_files_on_disk(&[shots.paths[1].clone()], &folder(0)).unwrap();
    let undone = swap(9983, true);
    assert_eq!(undone.restored, Vec::<String>::new());
    assert_eq!(shots.read(0)["adjustments"]["exposure"], 3.0);
}

#[test]
fn eye_only_batch_syncs_and_undoes_across_unedited_edited_virtual_copy_and_video() {
    let dir = tempfile::tempdir().unwrap();
    let unedited = dir.path().join("unedited.jpg");
    let edited = dir.path().join("edited.jpg");
    let orig = dir.path().join("raw.ARW");
    let clip = dir.path().join("clip.mp4");
    for file in [&unedited, &edited, &orig, &clip] {
        fs::write(file, b"media").unwrap();
    }
    let edited_path = edited.to_string_lossy().to_string();
    let vc_path = format!("{}?vc=a1b2c3", orig.to_string_lossy());
    fs::write(
        parse_virtual_path(&edited_path).1,
        json!({"version": 1, "rating": 0, "adjustments": {"exposure": 1.5, "activeTools": {"grain": false}}}).to_string(),
    )
    .unwrap();
    fs::write(
        parse_virtual_path(&vc_path).1,
        json!({"version": 1, "rating": 0, "adjustments": {"exposure": 2.0}}).to_string(),
    )
    .unwrap();
    let paths = [
        unedited.to_string_lossy().to_string(),
        edited_path.clone(),
        vc_path.clone(),
        clip.to_string_lossy().to_string(),
    ];
    let eye_off = json!({"activeTools": {"basic": false}});
    let marks = [BatchMark {
        id: 1398,
        undone: false,
    }];
    for path in &paths {
        in_batch(&marks, path, || {
            apply_adjustments_to_path(
                path,
                &eye_off,
                false,
                &AppSettings::default(),
                None,
                &Default::default(),
            )
        })
        .unwrap();
    }
    assert_eq!(count_batch_edits(1398).count, 4);
    assert!(!parse_virtual_path(&orig.to_string_lossy()).1.exists());
    let read = |path: &str| -> Value {
        serde_json::from_slice(&fs::read(parse_virtual_path(path).1).unwrap()).unwrap()
    };
    assert_eq!(
        read(&paths[0])["adjustments"]["activeTools"],
        json!({"basic": false})
    );
    assert_eq!(
        read(&edited_path)["adjustments"]["activeTools"],
        json!({"grain": false, "basic": false})
    );
    assert_eq!(read(&edited_path)["adjustments"]["exposure"], 1.5);
    assert_eq!(
        read(&vc_path)["adjustments"]["activeTools"],
        json!({"basic": false})
    );
    assert_eq!(
        read(&paths[3])["adjustments"]["activeTools"],
        json!({"basic": false})
    );

    let undone = swap(1398, true);
    assert_eq!(
        (undone.restored.len(), undone.skipped, undone.failed.len()),
        (4, 0, 0)
    );
    assert_eq!(read(&paths[0])["adjustments"], Value::Null);
    assert_eq!(
        read(&edited_path)["adjustments"]["activeTools"],
        json!({"grain": false})
    );
    assert_eq!(read(&vc_path)["adjustments"].get("activeTools"), None);
    assert_eq!(read(&paths[3])["adjustments"], Value::Null);
}
