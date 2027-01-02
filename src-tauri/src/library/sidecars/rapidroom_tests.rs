//! RapidRoom's tests for `library::sidecars` and its RapidRoom module.

use super::*;
use crate::library::file_ops::write_file_atomic_unmerged;
use crate::metadata::sidecar::{lock_sidecar, update_sidecar_file as update_sidecar};
use std::collections::HashMap;

#[cfg(test)]
mod jpeg_rating_preservation_tests {
    use super::*;

    #[test]
    fn opt_in_reject_keeps_the_previous_embedded_star_rating_in_the_sidecar() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rated.jpg");
        let mut bytes = Vec::new();
        image::codecs::jpeg::JpegEncoder::new(&mut bytes)
            .encode(&[30; 12], 2, 2, image::ExtendedColorType::Rgb8)
            .unwrap();
        fs::write(&path, bytes).unwrap();
        crate::metadata::jpeg_metadata::write(&path, 3, None).unwrap();
        let name = path.to_string_lossy().into_owned();
        update_metadata_with_jpeg(std::slice::from_ref(&name), None, true, |metadata| {
            apply_user_flag(metadata, Some(ImageFlag::Reject))
        })
        .unwrap();
        let metadata = crate::metadata::sidecar::load_sidecar(&parse_virtual_path(&name).1);
        assert_eq!(metadata.rating, 3);
        assert_eq!(metadata.flag, Some(ImageFlag::Reject));
    }
}

#[cfg(test)]
mod batch_analysis_publication_tests {
    use super::*;
    use crate::library::rapidroom_arrived_saves::{
        ArrivedSave, AutoCommand, ImportCommand, note_newer,
    };
    use serde_json::json;
    use std::sync::mpsc;

    #[test]
    fn publication_preserves_metadata_written_during_analysis() {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("photo.png");
        let sidecar = directory.path().join("photo.rrdata");
        fs::write(&source, b"source bytes").unwrap();
        let mut initial = serde_json::to_value(ImageMetadata::default()).unwrap();
        initial["adjustments"] = json!({"rotation": 0, "exposure": 0.5});
        initial["futureMetadata"] = json!({"preserve": true});
        write_file_atomic(&sidecar, &serde_json::to_vec(&initial).unwrap()).unwrap();
        let (ready_tx, ready_rx) = mpsc::channel();
        let (publish_tx, publish_rx) = mpsc::channel();
        let source_copy = source.clone();
        let sidecar_copy = sidecar.clone();
        let worker = thread::spawn(move || {
            let snapshot = snapshot_analysis_sidecar(&sidecar_copy).unwrap();
            let source_hash = blake3::hash(&fs::read(&source_copy).unwrap());
            let mut analyzed: ImageMetadata = serde_json::from_value(snapshot.clone()).unwrap();
            analyzed.adjustments["rotation"] = json!(2);
            // Pause the actual publication boundary while a normal writer runs.
            ready_tx.send(()).unwrap();
            publish_rx.recv().unwrap();
            publish_analyzed_adjustments(
                &sidecar_copy,
                &source_copy,
                source_hash,
                &snapshot,
                &Value::Null,
                analyzed,
                &AutoCommand::new(&[]),
                Value::clone,
            )
        });
        ready_rx.recv().unwrap();
        update_sidecar(&sidecar, |metadata| {
            metadata.rating = 4;
            metadata.rating_is_explicit = true;
            metadata.set_legacy_tags(vec!["concurrent-tag".into()]);
        })
        .unwrap();
        // The ordinary writer intentionally serializes known fields only.
        // Insert an unrelated future field under the same shared guard.
        {
            let _guard = lock_sidecar(&sidecar).unwrap();
            let mut latest = read_analysis_sidecar(&sidecar).unwrap();
            latest["futureMetadata"] = json!({"preserve": "latest"});
            latest["exportFraming"] = json!({"aspect": "4:5"});
            write_file_atomic_unmerged(&sidecar, &serde_json::to_vec(&latest).unwrap()).unwrap();
        }
        publish_tx.send(()).unwrap();
        let metadata = worker.join().unwrap().unwrap().unwrap();
        assert_eq!(metadata.rating, 4);
        assert_eq!(metadata.legacy_tags(), Some(vec!["concurrent-tag".into()]));
        let latest = read_analysis_sidecar(&sidecar).unwrap();
        assert_eq!(
            latest["adjustments"],
            json!({"rotation": 2, "exposure": 0.5})
        );
        assert_eq!(latest["futureMetadata"], json!({"preserve": "latest"}));
        assert_eq!(latest["exportFraming"], json!({"aspect": "4:5"}));
    }

    #[test]
    fn auto_adjust_does_not_read_a_video_into_memory() {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("clip.MP4");
        let sidecar = crate::metadata::sidecar::get_primary_sidecar_path(&source);
        fs::write(&source, b"hours of video").unwrap();
        let snapshot = snapshot_analysis_sidecar(&sidecar).unwrap();
        let (bytes, hash) = read_for_analysis(&source).unwrap();
        assert!(bytes.is_empty());
        let analyzed = ImageMetadata {
            adjustments: json!({"exposure": 1}),
            ..Default::default()
        };
        let publish = || {
            publish_analyzed_adjustments(
                &sidecar,
                &source,
                hash,
                &snapshot,
                &Value::Null,
                analyzed.clone(),
                &AutoCommand::new(&[]),
                Value::clone,
            )
        };
        fs::write(&source, b"another, longer video").unwrap();
        assert!(publish().is_err());
        fs::write(&source, b"hours of video").unwrap();
        let (_, hash) = read_for_analysis(&source).unwrap();
        publish_analyzed_adjustments(
            &sidecar,
            &source,
            hash,
            &snapshot,
            &Value::Null,
            analyzed.clone(),
            &AutoCommand::new(&[]),
            Value::clone,
        )
        .unwrap();
        assert_eq!(
            read_analysis_sidecar(&sidecar).unwrap()["adjustments"]["exposure"],
            1
        );
    }

    #[test]
    fn auto_adjust_keeps_values_that_only_the_xmp_has() {
        crate::metadata::xmp::rapidroom_tests::seed::assert_writer_keeps_xmp_values(|p| {
            let snapshot = snapshot_analysis_sidecar(&p.sidecar).unwrap();
            let source_hash = blake3::hash(&fs::read(&p.photo).unwrap());
            let mut analyzed: ImageMetadata = serde_json::from_value(snapshot.clone()).unwrap();
            analyzed.adjustments = json!({"exposure": 1});
            publish_analyzed_adjustments(
                &p.sidecar,
                &p.photo,
                source_hash,
                &snapshot,
                &Value::Null,
                analyzed,
                &AutoCommand::new(&[]),
                Value::clone,
            )
            .unwrap();
        });
    }

    #[test]
    fn publication_updates_the_catalog_edited_flag() {
        let _catalog = crate::catalog::index::rapidroom_tests::catalog_guard();
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("auto-adjust.png");
        let sidecar = crate::metadata::sidecar::get_primary_sidecar_path(&source);
        fs::write(&source, b"source bytes").unwrap();
        update_sidecar(&sidecar, |metadata| {
            metadata.adjustments = json!({"exposure": 0});
        })
        .unwrap();
        let snapshot = snapshot_analysis_sidecar(&sidecar).unwrap();
        let source_hash = blake3::hash(&fs::read(&source).unwrap());
        let mut analyzed: ImageMetadata = serde_json::from_value(snapshot.clone()).unwrap();
        analyzed.adjustments["exposure"] = json!(1);

        publish_analyzed_adjustments(
            &sidecar,
            &source,
            source_hash,
            &snapshot,
            &Value::Null,
            analyzed,
            &AutoCommand::new(&[]),
            Value::clone,
        )
        .unwrap();
        crate::catalog::index::flush();
        let edited = crate::catalog::index::get()
            .unwrap()
            .read(|conn| {
                conn.query_row(
                    "SELECT images.edited FROM images JOIN files USING (file_id) WHERE files.name = ?1",
                    ["auto-adjust.png"],
                    |row| row.get::<_, i64>(0),
                )
            })
            .unwrap();
        assert_eq!(edited, 1);
        crate::catalog::index::note_paths_deleted(&[source]);
        crate::catalog::index::flush();
    }

    #[test]
    fn a_save_that_arrived_before_the_publication_keeps_it() {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("photo.png");
        let sidecar = crate::metadata::sidecar::get_primary_sidecar_path(&source);
        fs::write(&source, b"original").unwrap();
        let before = json!({"exposure": 0, "contrast": 0});
        update_sidecar(&sidecar, |metadata| metadata.adjustments = before.clone()).unwrap();
        let snapshot = snapshot_analysis_sidecar(&sidecar).unwrap();
        let source_hash = blake3::hash(&fs::read(&source).unwrap());
        let mut analyzed: ImageMetadata = serde_json::from_value(snapshot.clone()).unwrap();
        analyzed.adjustments["exposure"] = json!(1);

        let sent = json!({"exposure": 0, "contrast": 20});
        let arrived = ArrivedSave::new(&source.to_string_lossy(), None);
        publish_analyzed_adjustments(
            &sidecar,
            &source,
            source_hash,
            &snapshot,
            &before,
            analyzed,
            &AutoCommand::new(&[]),
            Value::clone,
        )
        .unwrap();
        let id = "00000000-0000-4000-8000-000000000001";
        let history = json!({
            "version": 1, "currentStepId": id, "compactedSteps": 0, "snapshots": [],
            "steps": [{
                "id": id, "label": "Contrast", "actor": "user", "timestamp": 1,
                "changedKeys": ["contrast"], "adjustments": sent,
            }],
        });
        let (saved, warning) = save_develop_metadata_with_history(
            &source,
            &sidecar,
            &AppSettings::default(),
            Some((sent.clone(), history)),
            None,
            |metadata| {
                let mut own = sent.clone();
                arrived.take_written(&mut own);
                metadata.adjustments = own;
            },
        )
        .unwrap();
        let both = json!({"exposure": 1, "contrast": 20});
        assert_eq!((saved.adjustments, warning), (both.clone(), None));
        let history = crate::library::rapidroom_history::read_history(&sidecar).history;
        assert_eq!(history.unwrap().steps[0].adjustments, both);
    }

    /// Auto gives exposure 1 and contrast 8 to a photo with `recipe`, after the commands of `newer`,
    /// which the user gave while Auto still worked on other photos. What the file holds then.
    fn auto_after(recipe: Value, newer: impl FnOnce(&str)) -> [Value; 2] {
        let _mode = crate::library::rapidroom_file_ops::card_mode_test_support::CardMode::off();
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("photo.png");
        let sidecar = crate::metadata::sidecar::get_primary_sidecar_path(&source);
        fs::write(&source, b"original").unwrap();
        if !recipe.is_null() {
            update_sidecar(&sidecar, |metadata| metadata.adjustments = recipe).unwrap();
        }
        let path = source.to_string_lossy().into_owned();
        let auto = AutoCommand::new(std::slice::from_ref(&path));
        newer(&path);
        let snapshot = snapshot_analysis_sidecar(&sidecar).unwrap();
        let source_hash = blake3::hash(&fs::read(&source).unwrap());
        let mut analyzed: ImageMetadata = serde_json::from_value(snapshot.clone()).unwrap();
        let shown = |recipe: &Value| match recipe {
            Value::Null => default_adjustments(&source),
            recipe => recipe.clone(),
        };
        let before = shown(&analyzed.adjustments);
        analyzed.adjustments = before.clone();
        analyzed.adjustments["exposure"] = json!(1);
        analyzed.adjustments["contrast"] = json!(8);
        publish_analyzed_adjustments(
            &sidecar,
            &source,
            source_hash,
            &snapshot,
            &before,
            analyzed,
            &auto,
            shown,
        )
        .unwrap();
        let recipe = shown(&read_analysis_sidecar(&sidecar).unwrap()["adjustments"]);
        ["exposure", "contrast"].map(|key| json!(recipe[key].as_f64()))
    }

    fn reset(path: &str) {
        super::super::reset_adjustments_for_path(path, true, &AppSettings::default(), None)
            .unwrap();
    }

    fn paste(path: &str, adjustments: Value) {
        let step = StepName::new(None, None, None);
        let settings = AppSettings::default();
        apply_adjustments_to_path(path, &adjustments, false, &settings, None, &step).unwrap();
    }

    #[test]
    fn a_reset_that_was_given_after_auto_stays() {
        let edited = json!({"exposure": 0.5, "contrast": 20});
        for recipe in [Value::Null, edited.clone()] {
            assert_eq!(auto_after(recipe, reset), [json!(0.0), json!(0.0)]);
        }
        let then_edited = |path: &str| {
            reset(path);
            paste(path, json!({"contrast": 5}));
        };
        assert_eq!(auto_after(edited, then_edited), [json!(0.0), json!(5.0)]);
    }

    #[test]
    fn auto_lands_when_the_reset_was_undone() {
        use crate::library::rapidroom_batch_undo::{in_batch, mark_in_test, swap_in_test};
        let mask = json!([{"id": "sky", "maskData": "x".repeat(10_000)}]);
        let edited = json!({"exposure": 0.5, "contrast": 20, "masks": mask});
        let undone = |path: &str| {
            in_batch(&mark_in_test(1407), path, || reset(path));
            swap_in_test(1407, true, &AppSettings::default());
        };
        assert_eq!(auto_after(edited, undone), [json!(1.0), json!(8.0)]);
    }

    #[test]
    fn values_that_were_given_after_auto_stay() {
        let exposure = |value: f64| move |path: &str| paste(path, json!({"exposure": value}));
        for recipe in [Value::Null, json!({"exposure": 0.0, "contrast": 20})] {
            assert_eq!(
                auto_after(recipe.clone(), exposure(0.3)),
                [json!(0.3), json!(8.0)]
            );
            // Also the value that the photo had.
            assert_eq!(
                auto_after(recipe.clone(), exposure(0.0)),
                [json!(0.0), json!(8.0)]
            );
            let star = |path: &str| {
                let sidecar = parse_virtual_path(path).1;
                update_sidecar(&sidecar, |metadata| metadata.rating = 4).unwrap();
            };
            assert_eq!(auto_after(recipe, star), [json!(1.0), json!(8.0)]);
        }
    }

    #[test]
    fn a_save_of_the_editor_that_came_after_auto_stays() {
        let save = |is_reset: bool, own: Value| {
            move |path: &str| {
                let arrived = ArrivedSave::new(path, Some(is_reset));
                update_sidecar(&parse_virtual_path(path).1, |metadata| {
                    metadata.adjustments = own;
                    arrived.take_written(&mut metadata.adjustments);
                })
                .unwrap();
            }
        };
        let recipe = json!({"exposure": 0, "contrast": 20});
        let own = json!({"exposure": 0.3, "contrast": 20});
        assert_eq!(
            auto_after(recipe.clone(), save(false, own.clone())),
            [json!(0.3), json!(8.0)]
        );
        assert_eq!(
            auto_after(recipe, save(true, own)),
            [json!(0.3), json!(20.0)]
        );
    }

    #[test]
    fn the_later_of_auto_and_an_import_stays() {
        let recipe = json!({"exposure": 0, "contrast": 20});
        let write = |path: &str| {
            let imported = json!({"exposure": 0.3, "contrast": 20});
            let sidecar = parse_virtual_path(path).1;
            update_sidecar(&sidecar, |metadata| metadata.adjustments = imported).unwrap();
        };
        let earlier = ImportCommand::new();
        assert_eq!(auto_after(recipe.clone(), write), [json!(1.0), json!(8.0)]);
        drop(earlier);
        let later = |path: &str| {
            let _import = ImportCommand::new();
            write(path);
        };
        assert_eq!(auto_after(recipe, later), [json!(0.3), json!(8.0)]);
    }

    #[test]
    fn the_later_of_two_autos_stays() {
        let later = |path: &str| {
            let auto = AutoCommand::new(&[path.to_string()]);
            let sidecar = parse_virtual_path(path).1;
            let _guard = lock_sidecar(&sidecar).unwrap();
            note_newer(&sidecar, Some(&auto)).unwrap();
            let mut document = read_analysis_sidecar(&sidecar).unwrap();
            document["adjustments"]["exposure"] = json!(2);
            write_file_atomic_unmerged(&sidecar, document.to_string().as_bytes()).unwrap();
        };
        let recipe = json!({"exposure": 0, "contrast": 20});
        assert_eq!(auto_after(recipe, later), [json!(2.0), json!(8.0)]);
    }

    #[test]
    fn publication_refuses_concurrent_recipe_and_source_changes() {
        for change in ["adjustments", "source", "denoise", "exif"] {
            let directory = tempfile::tempdir().unwrap();
            let source = directory.path().join("photo.png");
            let sidecar = directory.path().join("photo.png.rrdata");
            fs::write(&source, b"original").unwrap();
            update_sidecar(&sidecar, |metadata| {
                metadata.adjustments = json!({"rotation": 0, "exposure": 0.5});
            })
            .unwrap();
            let snapshot = snapshot_analysis_sidecar(&sidecar).unwrap();
            let source_hash = blake3::hash(&fs::read(&source).unwrap());
            let mut analyzed: ImageMetadata = serde_json::from_value(snapshot.clone()).unwrap();
            analyzed.adjustments["rotation"] = json!(2);
            match change {
                "source" => fs::write(&source, b"replaced").unwrap(),
                _ => {
                    update_sidecar(&sidecar, |metadata| {
                        metadata.rating = 5;
                        metadata.set_legacy_tags(vec!["keep-new-edit".into()]);
                        match change {
                            "adjustments" => metadata.adjustments["exposure"] = json!(1.25),
                            "denoise" => metadata.denoise = Some(json!({"marked": true})),
                            "exif" => {
                                metadata.exif =
                                    Some(HashMap::from([("Orientation".into(), "6".into())]))
                            }
                            _ => unreachable!(),
                        }
                    })
                    .unwrap();
                }
            }
            let before = fs::read(&sidecar).unwrap();
            assert!(
                publish_analyzed_adjustments(
                    &sidecar,
                    &source,
                    source_hash,
                    &snapshot,
                    &Value::Null,
                    analyzed,
                    &AutoCommand::new(&[]),
                    Value::clone
                )
                .is_err(),
                "{change}"
            );
            assert_eq!(fs::read(&sidecar).unwrap(), before, "{change}");
        }
    }
}

#[cfg(test)]
mod xmp_and_compare_tests {
    use super::*;
    use crate::library::file_ops::card_mode_test_support::CardMode;

    #[test]
    fn imports_crop_only_lightroom_xmp_to_sidecar() {
        let test_directory =
            std::env::temp_dir().join(format!("rapidraw-xmp-crop-{}", Uuid::new_v4()));
        fs::create_dir_all(&test_directory).unwrap();

        let source_path = test_directory.join("sample.jpg");
        fs::write(&source_path, b"photo").unwrap();
        let xmp_path = test_directory.join("sample.xmp");
        fs::write(
            &xmp_path,
            r#"<?xpacket begin="﻿"?>
<x:xmpmeta xmlns:x="adobe:ns:meta/">
 <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
  <rdf:Description
   xmlns:crs="http://ns.adobe.com/camera-raw-settings/1.0/"
   xmlns:tiff="http://ns.adobe.com/tiff/1.0/"
   xmlns:xmp="http://ns.adobe.com/xap/1.0/"
   xmlns:dc="http://purl.org/dc/elements/1.1/"
   crs:HasCrop="True"
   crs:AlreadyApplied="False"
   crs:CropTop="0.078"
   crs:CropLeft="0"
   crs:CropBottom="0.922"
   crs:CropRight="1"
   crs:CropAngle="0"
   tiff:ImageWidth="6000"
   tiff:ImageLength="4000"
   tiff:Orientation="1"
   xmp:Rating="4">
   <dc:subject><rdf:Bag><rdf:li>crop-test</rdf:li></rdf:Bag></dc:subject>
  </rdf:Description>
 </rdf:RDF>
</x:xmpmeta>
<?xpacket end="w"?>"#,
        )
        .unwrap();

        let imported = import_xmp_adjustments_to_sidecar(
            source_path.to_string_lossy().as_ref(),
            &xmp_path,
            None,
        )
        .unwrap();

        assert_eq!(
            imported.metadata.adjustments["crop"],
            serde_json::json!({
                "x": 0.0,
                "y": 312.0,
                "width": 6000.0,
                "height": 3376.0
            })
        );
        assert_eq!(imported.metadata.rating, 4);
        assert_eq!(
            imported.metadata.legacy_tags(),
            Some(vec!["user:crop-test".to_string()])
        );
        assert!(imported.sidecar_path.exists());

        let saved = crate::metadata::sidecar::load_sidecar(&imported.sidecar_path);
        assert_eq!(saved.adjustments, imported.metadata.adjustments);

        fs::remove_dir_all(test_directory).unwrap();
    }

    #[test]
    fn explicit_import_keeps_the_existing_tag_in_an_unmarked_240_pair() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("photo.jpg");
        let xmp = source.with_extension("xmp");
        let sidecar = source.with_extension("jpg.rrdata");
        let tags = vec!["user:beach".to_owned()];
        let existing = crate::metadata::sidecar::ImageMetadata {
            meta: crate::metadata::sidecar::Meta {
                ..crate::metadata::sidecar::Meta::from_tags(tags.clone())
            },
            ..Default::default()
        };
        fs::write(&sidecar, serde_json::to_vec(&existing).unwrap()).unwrap();
        fs::write(
            &xmp,
            crate::metadata::xmp_dom::update(crate::metadata::xmp_dom::SKELETON, 0, None, &tags)
                .unwrap(),
        )
        .unwrap();

        let imported =
            import_xmp_adjustments_to_sidecar(source.to_str().unwrap(), &xmp, None).unwrap();
        assert_eq!(imported.metadata.legacy_tags(), Some(tags.clone()));
        crate::metadata::xmp::sync_metadata_to_xmp(&source, &sidecar, &imported.metadata, false);
        assert_eq!(
            crate::metadata::xmp::extract_xmp_tags(&fs::read_to_string(xmp).unwrap()),
            tags
        );
    }

    #[test]
    fn explicit_import_keeps_one_keyword_for_a_240_pair_in_a_lightroom_packet() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("photo.jpg");
        let xmp = source.with_extension("xmp");
        let sidecar = source.with_extension("jpg.rrdata");
        let tags = vec!["user:beach".to_owned()];
        let existing = crate::metadata::sidecar::ImageMetadata {
            meta: crate::metadata::sidecar::Meta {
                ..crate::metadata::sidecar::Meta::from_tags(tags.clone())
            },
            ..Default::default()
        };
        fs::write(&sidecar, serde_json::to_vec(&existing).unwrap()).unwrap();
        fs::write(&xmp, crate::metadata::xmp_dom::ADOBE_USER_BEACH_PACKET).unwrap();

        let imported =
            import_xmp_adjustments_to_sidecar(source.to_str().unwrap(), &xmp, None).unwrap();
        assert_eq!(imported.metadata.legacy_tags(), Some(tags.clone()));
        crate::metadata::xmp::sync_metadata_to_xmp(&source, &sidecar, &imported.metadata, false);
        assert_eq!(
            crate::metadata::xmp::extract_xmp_tags(&fs::read_to_string(xmp).unwrap()),
            tags
        );
    }

    #[test]
    fn imports_metadata_only_lightroom_xmp_to_sidecar() {
        let test_directory =
            std::env::temp_dir().join(format!("rapidraw-xmp-metadata-{}", Uuid::new_v4()));
        fs::create_dir_all(&test_directory).unwrap();

        let source_path = test_directory.join("sample.jpg");
        fs::write(&source_path, b"photo").unwrap();
        let xmp_path = test_directory.join("sample.xmp");
        fs::write(
            &xmp_path,
            r#"<rdf:Description xmp:Rating="3" xmp:Label="Red">
                <dc:subject><rdf:Bag><rdf:li>portfolio</rdf:li></rdf:Bag></dc:subject>
            </rdf:Description>"#,
        )
        .unwrap();

        let imported = import_xmp_adjustments_to_sidecar(
            source_path.to_string_lossy().as_ref(),
            &xmp_path,
            None,
        )
        .unwrap();

        assert_eq!(imported.metadata.rating, 3);
        assert_eq!(
            imported.metadata.legacy_tags(),
            Some(vec!["color:red".to_string(), "user:portfolio".to_string()])
        );
        assert_eq!(imported.metadata.adjustments, Value::Null);

        fs::remove_dir_all(test_directory).unwrap();
    }

    #[test]
    fn unsupported_only_import_reports_settings_without_writing_or_erasing_edits() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("sample.jpg");
        let sidecar = dir.path().join("sample.jpg.rrdata");
        let xmp = dir.path().join("sample.xmp");
        let existing = ImageMetadata {
            adjustments: serde_json::json!({"exposure":2,"aiPatches":[{"id":"keep"}]}),
            ..ImageMetadata::default()
        };
        let original = serde_json::to_string(&existing).unwrap();
        fs::write(&sidecar, &original).unwrap();
        fs::write(
            &xmp,
            r#"<root crs:SharpenRadius="0" crs:PerspectiveVertical="2"/>"#,
        )
        .unwrap();
        let imported =
            import_xmp_adjustments_to_sidecar(source.to_str().unwrap(), &xmp, None).unwrap();
        assert!(imported.unchanged);
        assert_eq!(imported.settings_report.ignored, 2);
        assert_eq!(fs::read_to_string(&sidecar).unwrap(), original);
        fs::remove_file(&sidecar).unwrap();
        assert!(
            import_xmp_adjustments_to_sidecar(source.to_str().unwrap(), &xmp, None)
                .unwrap()
                .unchanged
        );
        assert!(!sidecar.exists());
    }

    #[test]
    fn unsupported_only_mask_import_reuses_existing_report_without_writing() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("sample.jpg");
        let sidecar = dir.path().join("sample.jpg.rrdata");
        let xmp = dir.path().join("sample.xmp");
        fs::write(&xmp, r#"<root><crs:PaintBasedCorrections><rdf:Seq><rdf:li>unsupported</rdf:li></rdf:Seq></crs:PaintBasedCorrections></root>"#).unwrap();
        let imported =
            import_xmp_adjustments_to_sidecar(source.to_str().unwrap(), &xmp, None).unwrap();
        assert!(imported.unchanged);
        assert_eq!(imported.not_transferred, vec!["masks"]);
        assert!(imported.settings_report.settings.is_empty());
        assert!(!sidecar.exists());
    }

    #[test]
    fn report_only_import_does_not_heal_large_exif_or_rewrite_sidecar_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("sample.jpg");
        let sidecar = dir.path().join("sample.jpg.rrdata");
        let xmp = dir.path().join("sample.xmp");
        let metadata = ImageMetadata {
            exif: Some(HashMap::from([(
                "SyntheticLongExif".into(),
                "X".repeat(700),
            )])),
            adjustments: serde_json::json!({"exposure":2}),
            ..ImageMetadata::default()
        };
        let original = serde_json::to_string(&metadata).unwrap();
        fs::write(&sidecar, &original).unwrap();
        fs::write(&xmp, r#"<root crs:SharpenRadius="0"/>"#).unwrap();
        let imported =
            import_xmp_adjustments_to_sidecar(source.to_str().unwrap(), &xmp, None).unwrap();
        assert!(imported.unchanged);
        assert_eq!(
            imported.metadata.exif.as_ref().unwrap()["SyntheticLongExif"].len(),
            700
        );
        assert_eq!(fs::read_to_string(&sidecar).unwrap(), original);
        let snapshot = read_sidecar_report_snapshot(&sidecar).unwrap();
        assert_eq!(snapshot.exif.unwrap()["SyntheticLongExif"].len(), 700);
        assert_eq!(fs::read_to_string(&sidecar).unwrap(), original);
        fs::write(&sidecar, "invalid JSON").unwrap();
        assert!(read_sidecar_report_snapshot(&sidecar).is_err());
        assert_eq!(fs::read_to_string(&sidecar).unwrap(), "invalid JSON");
    }

    #[test]
    fn comparison_snapshot_never_heals_a_bloated_saved_sidecar() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("sample.jpg");
        let sidecar = dir.path().join("sample.jpg.rrdata");
        fs::write(&source, b"not a raw image").unwrap();
        let huge = "x".repeat(700);
        let original = format!(
            r#"{{"adjustments":{{"exposure":1}},"exif":{{"Comment":"{huge}"}},"unknown":"keep"}}"#
        );
        fs::write(&sidecar, &original).unwrap();
        let before = fs::metadata(&sidecar).unwrap().modified().unwrap();

        let mut metadata = read_sidecar_report_snapshot(&sidecar).unwrap();
        apply_compare_defaults(&mut metadata, &source, &AppSettings::default(), None);

        assert_eq!(metadata.adjustments["exposure"], 1);
        assert_eq!(fs::read_to_string(&sidecar).unwrap(), original);
        assert_eq!(fs::metadata(&sidecar).unwrap().modified().unwrap(), before);
    }

    #[test]
    fn comparison_snapshot_fresh_file_builds_defaults_without_creating_a_sidecar() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("fresh.NEF");
        let sidecar = dir.path().join("fresh.NEF.rrdata");
        let legacy_exif = crate::metadata::exif_processing::get_rrexif_path(&source);
        fs::write(&source, b"not a raw image").unwrap();

        let mut metadata = read_sidecar_report_snapshot(&sidecar).unwrap();
        apply_compare_defaults(&mut metadata, &source, &AppSettings::default(), None);

        assert!(metadata.adjustments.is_object());
        assert!(!sidecar.exists());
        assert!(!legacy_exif.exists());
    }

    #[test]
    fn comparison_snapshot_preserves_a_saved_empty_recipe_byte_for_byte() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("empty.jpg");
        let sidecar = dir.path().join("empty.jpg.rrdata");
        let original = r#"{ "adjustments": {}, "unknown": "keep" }"#;
        fs::write(&source, b"not a raw image").unwrap();
        fs::write(&sidecar, original).unwrap();
        let before = fs::metadata(&sidecar).unwrap().modified().unwrap();

        let mut metadata = read_sidecar_report_snapshot(&sidecar).unwrap();
        apply_compare_defaults(&mut metadata, &source, &AppSettings::default(), None);

        assert_eq!(metadata.adjustments, serde_json::json!({}));
        assert_eq!(fs::read_to_string(&sidecar).unwrap(), original);
        assert_eq!(fs::metadata(&sidecar).unwrap().modified().unwrap(), before);
    }

    #[test]
    fn comparison_snapshot_rejects_a_corrupt_recipe_without_touching_it() {
        let dir = tempfile::tempdir().unwrap();
        let sidecar = dir.path().join("corrupt.jpg.rrdata");
        let original = "{ invalid JSON";
        fs::write(&sidecar, original).unwrap();
        let before = fs::metadata(&sidecar).unwrap().modified().unwrap();

        assert!(read_sidecar_report_snapshot(&sidecar).is_err());
        assert_eq!(fs::read_to_string(&sidecar).unwrap(), original);
        assert_eq!(fs::metadata(&sidecar).unwrap().modified().unwrap(), before);
    }

    #[test]
    fn report_only_with_pending_draft_preserves_unknown_sidecar_bytes_and_does_not_consume_draft() {
        let _mode = CardMode::off();
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("photo.NEF");
        let sidecar = dir.path().join("photo.NEF.rrdata");
        let xmp = dir.path().join("photo.xmp");
        fs::write(&source, b"untouched raw").unwrap();
        let saved = ImageMetadata {
            adjustments: serde_json::json!({"exposure":2,"futureNativeControl":{"opaque":true}}),
            ..ImageMetadata::default()
        };
        let mut native = serde_json::to_value(&saved).unwrap();
        native["futureTopLevel"] = serde_json::json!({"mustSurvive":"unrecognized"});
        let original = serde_json::to_string_pretty(&native).unwrap();
        fs::write(&sidecar, &original).unwrap();
        let pending = serde_json::json!({"exposure":0.75,"contrast":12});
        for packet in [
            r#"<root crs:PerspectiveVertical="2"/>"#,
            r#"<root crs:AlreadyApplied="True" crs:Exposure2012="4"/>"#,
        ] {
            fs::write(&xmp, packet).unwrap();
            let imported = import_xmp_adjustments_to_sidecar_with_draft(
                source.to_str().unwrap(),
                &xmp,
                None,
                Some(&pending),
                &AppSettings::default(),
            )
            .unwrap();
            assert!(imported.unchanged);
            assert!(!imported.adjustments_applied);
            assert!(!imported.draft_preserved);
            assert_eq!(imported.metadata.adjustments, saved.adjustments);
            assert_eq!(fs::read_to_string(&sidecar).unwrap(), original);
            assert_eq!(fs::read_to_string(&xmp).unwrap(), packet);
            assert_eq!(fs::read(&source).unwrap(), b"untouched raw");
            assert_eq!(pending["exposure"], 0.75);
        }
    }

    #[test]
    fn partial_import_preserves_unrelated_native_and_nested_controls() {
        let mut existing = serde_json::json!({"exposure":2,"aiPatches":[{"id":"keep"}],"hsl":{"reds":{"hue":4,"saturation":8},"blues":{"hue":2}}});
        merge_imported_adjustments(
            &mut existing,
            serde_json::json!({"exposure":0,"hsl":{"reds":{"hue":10}}}),
        );
        assert_eq!(existing["exposure"], 0);
        assert_eq!(existing["hsl"]["reds"]["hue"], 10);
        assert_eq!(existing["hsl"]["reds"]["saturation"], 8);
        assert_eq!(existing["hsl"]["blues"]["hue"], 2);
        assert_eq!(existing["aiPatches"][0]["id"], "keep");
    }

    #[test]
    fn white_balance_reimport_replaces_stale_relative_and_absolute_controls() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("photo.ARW");
        let sidecar = dir.path().join("photo.ARW.rrdata");
        let xmp = dir.path().join("photo.xmp");
        fs::write(&source, b"untouched raw").unwrap();
        let existing = ImageMetadata {
            adjustments: serde_json::json!({
                "exposure": 0.5,
                "temperature": 15,
                "tint": -12,
                "whiteBalance": {"temperature": 4400, "tint": 7},
            }),
            ..ImageMetadata::default()
        };
        fs::write(&sidecar, serde_json::to_string(&existing).unwrap()).unwrap();
        fs::write(
            &xmp,
            r#"<rdf:Description crs:WhiteBalance="Custom"
                crs:Temperature="3771" crs:Tint="+20" />"#,
        )
        .unwrap();

        let absolute =
            import_xmp_adjustments_to_sidecar(source.to_str().unwrap(), &xmp, None).unwrap();
        assert_eq!(absolute.metadata.adjustments["temperature"], 0.0);
        assert_eq!(absolute.metadata.adjustments["tint"], 0.0);
        assert_eq!(
            absolute.metadata.adjustments["whiteBalance"],
            serde_json::json!({"temperature": 3771.0, "tint": 20.0})
        );
        assert_eq!(absolute.metadata.adjustments["exposure"], 0.5);
        assert!(!absolute.not_transferred.contains(&"whiteBalance"));

        fs::write(
            &xmp,
            r#"<rdf:Description crs:WhiteBalance="Custom"
                crs:Temperature="5068" crs:AsShotTemperature="4440"
                crs:Tint="-11" crs:AsShotTint="-5" />"#,
        )
        .unwrap();
        let relative =
            import_xmp_adjustments_to_sidecar(source.to_str().unwrap(), &xmp, None).unwrap();
        assert!(
            (relative.metadata.adjustments["temperature"]
                .as_f64()
                .unwrap()
                - 18.6)
                .abs()
                < 0.1
        );
        assert_eq!(relative.metadata.adjustments["tint"], -4.0);
        assert_eq!(relative.metadata.adjustments["whiteBalance"], Value::Null);
        assert!(!relative.not_transferred.contains(&"whiteBalance"));

        fs::write(&sidecar, serde_json::to_string(&existing).unwrap()).unwrap();
        fs::write(
            &xmp,
            r#"<rdf:Description crs:WhiteBalance="As Shot"
                crs:Temperature="6800" crs:Tint="+38" />"#,
        )
        .unwrap();
        let as_shot =
            import_xmp_adjustments_to_sidecar(source.to_str().unwrap(), &xmp, None).unwrap();
        assert_eq!(as_shot.metadata.adjustments["temperature"], 0.0);
        assert_eq!(as_shot.metadata.adjustments["tint"], 0.0);
        assert_eq!(as_shot.metadata.adjustments["whiteBalance"], Value::Null);
        assert_eq!(as_shot.metadata.adjustments["exposure"], 0.5);
        assert!(!as_shot.not_transferred.contains(&"whiteBalance"));
    }

    #[test]
    fn rendered_as_shot_reimport_replaces_stale_white_balance() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("photo.jpg");
        let sidecar = dir.path().join("photo.jpg.rrdata");
        let xmp = dir.path().join("photo.xmp");
        fs::write(&source, b"untouched jpeg").unwrap();
        let existing = ImageMetadata {
            adjustments: serde_json::json!({
                "exposure": 0.5,
                "temperature": 15,
                "tint": -12,
                "whiteBalance": {"temperature": 4400, "tint": 7},
            }),
            ..ImageMetadata::default()
        };
        fs::write(&sidecar, serde_json::to_string(&existing).unwrap()).unwrap();
        fs::write(
            &xmp,
            r#"<rdf:Description crs:WhiteBalance="As Shot"
                crs:Temperature="6800" crs:Tint="+38" />"#,
        )
        .unwrap();

        let imported =
            import_xmp_adjustments_to_sidecar(source.to_str().unwrap(), &xmp, None).unwrap();
        assert_eq!(imported.metadata.adjustments["temperature"], 0.0);
        assert_eq!(imported.metadata.adjustments["tint"], 0.0);
        assert_eq!(imported.metadata.adjustments["whiteBalance"], Value::Null);
        assert_eq!(imported.metadata.adjustments["exposure"], 0.5);
        assert!(!imported.not_transferred.contains(&"whiteBalance"));
    }

    #[test]
    fn treats_default_only_lightroom_xmp_as_unchanged() {
        let test_directory =
            std::env::temp_dir().join(format!("rapidraw-xmp-unchanged-{}", Uuid::new_v4()));
        fs::create_dir_all(&test_directory).unwrap();

        let source_path = test_directory.join("sample.cr2");
        let xmp_path = test_directory.join("sample.xmp");
        fs::write(
            &xmp_path,
            r#"<rdf:Description
                tiff:ImageWidth="4752"
                tiff:ImageLength="3168"
                crs:CropTop="0"
                crs:CropLeft="0"
                crs:CropBottom="1"
                crs:CropRight="1"
                crs:CropAngle="0" />"#,
        )
        .unwrap();

        let error = import_xmp_adjustments_to_sidecar(
            source_path.to_string_lossy().as_ref(),
            &xmp_path,
            None,
        )
        .unwrap_err();

        assert_eq!(error, NO_SUPPORTED_XMP_CONTENT_ERROR);
        assert!(
            !parse_virtual_path(source_path.to_string_lossy().as_ref())
                .1
                .exists()
        );

        fs::remove_dir_all(test_directory).unwrap();
    }

    #[test]
    fn finds_matching_xmp_sidecars_in_nested_folders() {
        let test_directory =
            std::env::temp_dir().join(format!("rapidraw-xmp-recursive-{}", Uuid::new_v4()));
        let first_directory = test_directory.join("2020").join("06");
        let second_directory = test_directory.join("2021").join("07");
        fs::create_dir_all(&first_directory).unwrap();
        fs::create_dir_all(&second_directory).unwrap();

        let first_image = first_directory.join("duplicate.jpg");
        let first_xmp = first_directory.join("duplicate.xmp");
        let second_image = second_directory.join("duplicate.jpg");
        let second_xmp = second_directory.join("duplicate.XmP");
        fs::write(&first_image, []).unwrap();
        fs::write(&first_xmp, []).unwrap();
        fs::write(&second_image, []).unwrap();
        fs::write(&second_xmp, []).unwrap();
        fs::write(second_directory.join("without-sidecar.jpg"), []).unwrap();
        fs::write(second_directory.join("ignored.txt"), []).unwrap();

        let (matches, skipped, failures) = find_matching_xmp_sidecars_recursive(&test_directory);

        assert_eq!(matches.len(), 2);
        for (image_path, xmp_path) in &matches {
            assert!(xmp_path.is_file());
            assert_eq!(image_path.parent(), xmp_path.parent());
            assert_eq!(image_path.file_stem(), xmp_path.file_stem());
        }
        assert!(
            matches
                .iter()
                .any(|(image_path, _)| image_path == &first_image)
        );
        assert!(
            matches
                .iter()
                .any(|(image_path, _)| image_path == &second_image)
        );
        assert_eq!(skipped, 1);
        assert!(failures.is_empty());

        fs::remove_dir_all(test_directory).unwrap();
    }
}

#[cfg(test)]
mod lightroom_xmp_import_tests {
    use super::*;
    use crate::library::file_ops::CARD_READ_ONLY_ERROR;
    use crate::library::file_ops::card_mode_test_support::{CardMode, folders, path_str, snapshot};

    #[test]
    fn refused_table_only_import_reports_groups_without_replacing_edits() {
        let dir = tempfile::tempdir().unwrap();
        let raw = dir.path().join("sample.ARW");
        let xmp = raw.with_extension("xmp");
        let (_, sidecar) = parse_virtual_path(raw.to_str().unwrap());
        let existing = ImageMetadata {
            adjustments: serde_json::json!({"exposure":1.25}),
            ..Default::default()
        };
        let original = serde_json::to_vec_pretty(&existing).unwrap();
        fs::write(&sidecar, &original).unwrap();
        let source = r#"<rdf:Description xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"
          xmlns:crs="http://ns.adobe.com/camera-raw-settings/1.0/" xmlns:tiff="http://ns.adobe.com/tiff/1.0/"
          tiff:ImageWidth="6000" tiff:ImageLength="4000">
          <crs:MaskGroupBasedCorrections><rdf:Seq><rdf:li rdf:parseType="Resource">
          <crs:CorrectionMasks><rdf:Seq><rdf:li rdf:parseType="Resource"
            crs:What="Mask/Aggregate" crs:MaskName="Brush group"
            crs:MaskBrushTable="00000000000000000000000000000000" crs:MaskBrushUncompressedBytes="185" />
          </rdf:Seq></crs:CorrectionMasks></rdf:li></rdf:Seq></crs:MaskGroupBasedCorrections>
          </rdf:Description>"#;
        fs::write(&xmp, source).unwrap();
        let imported =
            import_xmp_adjustments_to_sidecar(raw.to_str().unwrap(), &xmp, None).unwrap();
        assert!(imported.unchanged);
        assert_eq!(imported.metadata.adjustments, existing.adjustments);
        assert_eq!(fs::read(&sidecar).unwrap(), original);
        assert_eq!(fs::read_to_string(&xmp).unwrap(), source);
        let report = serde_json::to_value(XmpNotTransferred {
            path: raw.to_string_lossy().to_string(),
            items: imported.not_transferred,
            brush_table_refusals: imported.brush_table_refusals,
            mask_failures: imported.mask_failures,
            settings_report: imported.settings_report,
        })
        .unwrap();
        assert_eq!(
            report["items"],
            serde_json::json!(["masks", "maskBrushTable"])
        );
        assert_eq!(report["brushTableRefusals"][0]["name"], "Brush group");
    }

    fn lightroom_xmp(attributes: &str) -> String {
        format!(
            r#"<?xpacket begin="" id="W5M0MpCehiHzreSzNTczkc9d"?>
<x:xmpmeta xmlns:x="adobe:ns:meta/">
 <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
  <rdf:Description rdf:about=""
   xmlns:xmp="http://ns.adobe.com/xap/1.0/"
   xmlns:tiff="http://ns.adobe.com/tiff/1.0/"
   xmlns:crs="http://ns.adobe.com/camera-raw-settings/1.0/"
   {attributes}>
  </rdf:Description>
 </rdf:RDF>
</x:xmpmeta>
<?xpacket end="w"?>"#
        )
    }

    fn adjustment(metadata: &ImageMetadata, key: &str) -> f64 {
        metadata.adjustments[key]
            .as_f64()
            .unwrap_or_else(|| panic!("{key} missing from {}", metadata.adjustments))
    }

    fn leftover_temp_files(folder: &Path) -> Vec<PathBuf> {
        fs::read_dir(folder)
            .unwrap()
            .filter_map(|entry| entry.ok().map(|entry| entry.path()))
            .filter(|path| {
                path.file_name()
                    .is_some_and(|name| name.to_string_lossy().starts_with(".rapidraw-"))
            })
            .collect()
    }

    #[test]
    fn single_photo_import_retains_source_exif_without_syncing_input() {
        let _mode = CardMode::off();
        let dir = tempfile::tempdir().unwrap();
        let raw = dir.path().join("photo.NEF");
        let xmp = dir.path().join("photo.xmp");
        fs::write(&raw, b"raw bytes").unwrap();
        fs::write(
            crate::metadata::exif_processing::get_rrexif_path(&raw),
            r#"{"Make":"Nikon","Model":"Synthetic cached camera"}"#,
        )
        .unwrap();
        let xml = lightroom_xmp(r#"crs:Exposure2012="1.25""#);
        fs::write(&xmp, &xml).unwrap();
        let mut imported = import_xmp_adjustments_to_sidecar(&path_str(&raw), &xmp, None).unwrap();
        // A failed read does not put an empty edit in the place of the imported one (#1193).
        let saved = fs::read(&imported.sidecar_path).unwrap();
        crate::metadata::sidecar::read_faults::fail(1);
        assert!(hydrate_imported_xmp_exif(&path_str(&raw), &mut imported, None, &[]).is_err());
        assert_eq!(fs::read(&imported.sidecar_path).unwrap(), saved);
        hydrate_imported_xmp_exif(&path_str(&raw), &mut imported, None, &[]).unwrap();
        assert_eq!(
            imported
                .metadata
                .exif
                .as_ref()
                .unwrap()
                .get("Model")
                .unwrap(),
            "Synthetic cached camera"
        );
        assert_eq!(imported.metadata.adjustments["exposure"], 1.0);
        assert_eq!(
            crate::metadata::sidecar::load_sidecar(&imported.sidecar_path).exif,
            imported.metadata.exif
        );
        assert_eq!(fs::read_to_string(&xmp).unwrap(), xml);
        assert_eq!(fs::read(&raw).unwrap(), b"raw bytes");
    }

    /// #1195: the import reads the camera data and then writes the whole file.
    #[test]
    fn a_rating_given_while_an_import_reads_the_camera_data_stays() {
        let _mode = CardMode::off();
        let dir = tempfile::tempdir().unwrap();
        let (raw, xmp) = (dir.path().join("photo.NEF"), dir.path().join("photo.xmp"));
        fs::write(&raw, b"raw bytes").unwrap();
        fs::write(
            crate::metadata::exif_processing::get_rrexif_path(&raw),
            r#"{"Make":"Nikon","Model":"Synthetic cached camera"}"#,
        )
        .unwrap();
        fs::write(&xmp, lightroom_xmp(r#"crs:Exposure2012="1.25""#)).unwrap();
        let mut imported = import_xmp_adjustments_to_sidecar(&path_str(&raw), &xmp, None).unwrap();
        let sidecar = imported.sidecar_path.clone();

        let guard = lock_sidecar(&sidecar).unwrap();
        let mut value: Value = serde_json::from_slice(&fs::read(&sidecar).unwrap()).unwrap();
        value["rating"] = 4.into();
        value["rating_is_explicit"] = true.into();
        std::thread::scope(|scope| {
            let import = scope
                .spawn(|| hydrate_imported_xmp_exif(&path_str(&raw), &mut imported, None, &[]));
            std::thread::sleep(std::time::Duration::from_millis(300));
            fs::write(&sidecar, serde_json::to_vec(&value).unwrap()).unwrap();
            drop(guard);
            import.join().unwrap().unwrap();
        });
        let saved = crate::metadata::sidecar::load_sidecar(&sidecar);
        assert_eq!(saved.rating, 4);
        assert_eq!(saved.adjustments["exposure"], 1.0);
        assert_eq!(saved.exif.unwrap()["Model"], "Synthetic cached camera");
        assert_eq!(imported.metadata.rating, 4);
    }

    #[test]
    fn metadata_only_import_persists_the_live_draft_without_rewriting_input() {
        let _mode = CardMode::off();
        let dir = tempfile::tempdir().unwrap();
        let raw = dir.path().join("photo.NEF");
        let sidecar = dir.path().join("photo.NEF.rrdata");
        let xmp = dir.path().join("photo.xmp");
        fs::write(&raw, b"raw bytes").unwrap();
        let pending = serde_json::json!({"exposure": 0.75, "lensDistortion": 12,
            "curves": {"luma": [{"x":0,"y":0},{"x":255,"y":220}]},
            "masks": [{"id":"pending-mask","subMasks":[]}]});
        for flag in ["", "crs:AlreadyApplied=\"True\" crs:Exposure2012=\"4\""] {
            let xml = lightroom_xmp(&format!("xmp:Rating=\"5\" {flag}"));
            fs::write(&xmp, &xml).unwrap();
            let imported = import_xmp_adjustments_to_sidecar_with_draft(
                &path_str(&raw),
                &xmp,
                None,
                Some(&pending),
                &AppSettings::default(),
            )
            .unwrap();
            assert!(imported.draft_preserved);
            assert!(!imported.adjustments_applied);
            assert_eq!(imported.metadata.adjustments, pending);
            assert_eq!(imported.metadata.rating, 5);
            assert_eq!(
                crate::metadata::sidecar::load_sidecar(&sidecar).adjustments,
                pending
            );
            assert_eq!(fs::read_to_string(&xmp).unwrap(), xml);
            assert_eq!(fs::read(&raw).unwrap(), b"raw bytes");
        }
    }

    #[test]
    fn partial_photo_import_merges_live_controls_and_reports_unsupported_fields_read_only() {
        let _mode = CardMode::off();
        let dir = tempfile::tempdir().unwrap();
        let raw = dir.path().join("photo.NEF");
        let sidecar = dir.path().join("photo.NEF.rrdata");
        let xmp = dir.path().join("photo.xmp");
        fs::write(&raw, b"raw bytes").unwrap();
        let pending = serde_json::json!({"exposure": 0.75, "contrast": 12,
            "aiPatches": [{"id":"live-repair"}], "hsl": {"reds": {"hue": 4}}});
        let xml = lightroom_xmp(r#"crs:Exposure2012="1.25" crs:PerspectiveVertical="2""#);
        fs::write(&xmp, &xml).unwrap();
        let imported = import_xmp_adjustments_to_sidecar_with_draft(
            &path_str(&raw),
            &xmp,
            None,
            Some(&pending),
            &AppSettings::default(),
        )
        .unwrap();
        let mut expected = pending;
        expected["exposure"] = serde_json::json!(1.0);
        assert!(imported.adjustments_applied);
        assert!(!imported.unchanged);
        assert_eq!(imported.metadata.adjustments, expected);
        assert_eq!(
            crate::metadata::sidecar::load_sidecar(&sidecar).adjustments,
            expected
        );
        assert!(
            imported
                .settings_report
                .settings
                .iter()
                .any(|setting| setting.field == "PerspectiveVertical"
                    && setting.reason == "perspective")
        );
        assert_eq!(fs::read_to_string(&xmp).unwrap(), xml);
        assert_eq!(fs::read(&raw).unwrap(), b"raw bytes");
    }

    #[test]
    fn metadata_only_xmp_import_preserves_saved_adjustments() {
        let _mode = CardMode::off();
        let dir = tempfile::tempdir().unwrap();
        let raw = dir.path().join("photo.NEF");
        let sidecar = dir.path().join("photo.NEF.rrdata");
        let xmp = dir.path().join("photo.xmp");
        let metadata = ImageMetadata {
            adjustments: serde_json::json!({
                "exposure": 0.75,
                "baselineExposure": true,
                "cameraExposureCompensation": true,
                "curves": {"luma": [{"x": 0, "y": 0}, {"x": 255, "y": 220}]},
                "masks": [{"id": "kept-mask", "subMasks": []}],
                "lensCorrectionMode": "manual",
                "lensDistortion": 12
            }),
            ..Default::default()
        };
        fs::write(&sidecar, serde_json::to_string(&metadata).unwrap()).unwrap();
        fs::write(&raw, b"untouched raw bytes").unwrap();
        let xml = lightroom_xmp(r#"xmp:Rating="5""#);
        fs::write(&xmp, &xml).unwrap();

        let imported = import_xmp_adjustments_to_sidecar(&path_str(&raw), &xmp, None).unwrap();
        assert_eq!(imported.metadata.adjustments, metadata.adjustments);
        assert_eq!(imported.metadata.rating, 5);
        assert_eq!(
            crate::metadata::sidecar::load_sidecar(&sidecar).adjustments,
            metadata.adjustments
        );
        assert_eq!(fs::read(&raw).unwrap(), b"untouched raw bytes");
        assert_eq!(fs::read_to_string(&xmp).unwrap(), xml);
        assert!(leftover_temp_files(dir.path()).is_empty());
    }

    #[test]
    fn already_applied_photo_without_metadata_keeps_sidecar_bytes() {
        let _mode = CardMode::off();
        let dir = tempfile::tempdir().unwrap();
        let raw = dir.path().join("photo.NEF");
        let sidecar = dir.path().join("photo.NEF.rrdata");
        let xmp = dir.path().join("photo.xmp");
        let metadata = ImageMetadata {
            adjustments: serde_json::json!({"exposure": 0.75, "contrast": 12}),
            ..Default::default()
        };
        let original = serde_json::to_string(&metadata).unwrap();
        fs::write(&sidecar, &original).unwrap();
        fs::write(&raw, b"untouched raw bytes").unwrap();
        let xml = lightroom_xmp(r#"crs:AlreadyApplied="True" crs:Exposure2012="4""#);
        fs::write(&xmp, &xml).unwrap();

        let imported = import_xmp_adjustments_to_sidecar(&path_str(&raw), &xmp, None).unwrap();
        assert!(imported.already_applied);
        assert!(!imported.adjustments_applied);
        assert!(!imported.metadata_applied);
        assert!(imported.not_transferred.is_empty());
        assert_eq!(imported.metadata.adjustments, metadata.adjustments);
        assert_eq!(fs::read_to_string(&sidecar).unwrap(), original);
        assert_eq!(fs::read(&raw).unwrap(), b"untouched raw bytes");
        assert_eq!(fs::read_to_string(&xmp).unwrap(), xml);
    }

    #[test]
    fn imports_pv2012_basic_adjustments_into_the_sidecar() {
        let dir = tempfile::tempdir().unwrap();
        let raw = dir.path().join("DSC_0042.NEF");
        let xmp = dir.path().join("DSC_0042.xmp");
        fs::write(&raw, b"raw bytes").unwrap();
        fs::write(
            &xmp,
            lightroom_xmp(
                r#"crs:Version="9.12"
   crs:ProcessVersion="6.7"
   crs:WhiteBalance="As Shot"
   crs:Exposure2012="+0.65"
   crs:Contrast2012="+12"
   crs:Highlights2012="-48"
   crs:Shadows2012="+35"
   crs:Whites2012="+8"
   crs:Blacks2012="-14"
   crs:Clarity2012="+10"
   crs:Dehaze="+5"
   crs:Vibrance="+18"
   crs:Saturation="-6"
   crs:HasCrop="False"
   crs:AlreadyApplied="False""#,
            ),
        )
        .unwrap();

        let imported = import_xmp_adjustments_to_sidecar(&path_str(&raw), &xmp, None).unwrap();

        for (key, expected) in [
            ("exposure", 0.52),
            ("contrast", 12.0),
            ("highlights", -48.0),
            ("shadows", 35.0),
            ("whites", 8.0),
            ("blacks", -14.0),
            ("clarity", 10.0),
            ("dehaze", 5.0),
            ("vibrance", 18.0),
            ("saturation", -6.0),
        ] {
            assert_eq!(adjustment(&imported.metadata, key), expected, "{key}");
        }
        assert!(imported.metadata.adjustments.get("crop").is_none());
        assert_eq!(imported.metadata.adjustments["temperature"], 0.0);
        assert_eq!(imported.metadata.adjustments["tint"], 0.0);
        assert_eq!(imported.metadata.adjustments["whiteBalance"], Value::Null);

        assert_eq!(
            imported.sidecar_path,
            dir.path().join("DSC_0042.NEF.rrdata")
        );
        let saved = crate::metadata::sidecar::load_sidecar(&imported.sidecar_path);
        assert_eq!(saved.adjustments, imported.metadata.adjustments);
        assert!(leftover_temp_files(dir.path()).is_empty());
        assert_eq!(fs::read(&raw).unwrap(), b"raw bytes");
    }

    #[test]
    fn explicit_xmp_exposure_opts_out_of_a_fresh_camera_baseline_including_zero() {
        let _mode = CardMode::off();
        for exposure in ["0", "1.25"] {
            let dir = tempfile::tempdir().unwrap();
            let raw = dir.path().join("photo.ARW");
            let sidecar = dir.path().join("photo.ARW.rrdata");
            let xmp = dir.path().join("photo.xmp");
            fs::write(&raw, b"untouched raw bytes").unwrap();
            let metadata = ImageMetadata {
                adjustments: default_adjustments(&raw),
                ..Default::default()
            };
            fs::write(&sidecar, serde_json::to_string(&metadata).unwrap()).unwrap();
            let xml = lightroom_xmp(&format!(r#"crs:Exposure2012="{exposure}""#));
            fs::write(&xmp, &xml).unwrap();
            let imported = import_xmp_adjustments_to_sidecar(&path_str(&raw), &xmp, None).unwrap();
            assert_eq!(
                adjustment(&imported.metadata, "exposure"),
                exposure.parse::<f64>().unwrap() / 1.25
            );
            assert_eq!(
                imported.metadata.adjustments["cameraExposureCompensation"],
                false
            );
            assert_eq!(
                crate::metadata::sidecar::load_sidecar(&sidecar).adjustments,
                imported.metadata.adjustments
            );
            assert_eq!(fs::read_to_string(&xmp).unwrap(), xml);
            assert_eq!(fs::read(&raw).unwrap(), b"untouched raw bytes");
        }
    }

    #[test]
    fn an_xmp_exposure_on_a_never_edited_raw_gets_no_compensation_from_the_camera_match() {
        let _mode = CardMode::off();
        let import = |attributes: &str| {
            let dir = tempfile::tempdir().unwrap();
            let raw = dir.path().join("photo.ARW");
            let xmp = dir.path().join("photo.xmp");
            fs::write(&raw, b"untouched raw bytes").unwrap();
            fs::write(&xmp, lightroom_xmp(attributes)).unwrap();
            crate::adjustments::develop_defaults::with_factory_settings(|| {
                assert_eq!(default_adjustments(&raw)["cameraMatch"], true);
                import_xmp_adjustments_to_sidecar(&path_str(&raw), &xmp, None)
            })
            .unwrap()
            .metadata
            .adjustments
        };
        let exposed = import(r#"crs:Exposure2012="1.25""#);
        assert_eq!(exposed["cameraExposureCompensation"], false);
        assert_eq!(exposed["cameraMatch"], false);
        // Without an exposure of its own the import keeps the photo's look.
        let toned = import(r#"crs:Contrast2012="10""#);
        assert_eq!(toned["cameraMatch"], true);
    }

    #[test]
    fn imports_a_rotated_crop_in_post_rotation_pixels() {
        // A 4800x3200 crop at (600, 400), straightened by 2.5 degrees. Lightroom
        // stores the crop corners in the unrotated image, normalised.
        let dir = tempfile::tempdir().unwrap();
        let raw = dir.path().join("IMG_1234.CR2");
        fs::write(&raw, b"photo").unwrap();
        let xmp = dir.path().join("IMG_1234.xmp");
        fs::write(
            &xmp,
            lightroom_xmp(
                r#"crs:ProcessVersion="11.0"
   tiff:ImageWidth="6000"
   tiff:ImageLength="4000"
   tiff:Orientation="1"
   crs:HasCrop="True"
   crs:AlreadyApplied="False"
   crs:CropLeft="0.112013"
   crs:CropTop="0.074209"
   crs:CropRight="0.887987"
   crs:CropBottom="0.925791"
   crs:CropAngle="2.5"
   crs:CropConstrainToWarp="0""#,
            ),
        )
        .unwrap();

        let imported = import_xmp_adjustments_to_sidecar(&path_str(&raw), &xmp, None).unwrap();

        assert_eq!(
            imported.metadata.adjustments["crop"],
            serde_json::json!({ "x": 600.0, "y": 400.0, "width": 4800.0, "height": 3200.0 })
        );
        assert_eq!(adjustment(&imported.metadata, "rotation"), -2.5);
        assert_eq!(adjustment(&imported.metadata, "aspectRatio"), 1.5);

        let saved = crate::metadata::sidecar::load_sidecar(&imported.sidecar_path);
        assert_eq!(
            saved.adjustments["crop"],
            imported.metadata.adjustments["crop"]
        );
        assert_eq!(saved.adjustments["rotation"], serde_json::json!(-2.5));
    }

    #[test]
    fn imported_lightroom_rating_wins_over_the_camera_rating() {
        let dir = tempfile::tempdir().unwrap();
        let raw = dir.path().join("DSC00001.ARW");
        let sidecar = dir.path().join("DSC00001.ARW.rrdata");
        let xmp = dir.path().join("DSC00001.xmp");
        fs::write(
            &raw,
            crate::metadata::exif_processing::rating_samples::sony_arw(true, Some("4"), None),
        )
        .unwrap();
        let shown = |xmp_sync: bool| {
            crate::library::listing::photo_metadata(&raw, &sidecar, xmp_sync)
                .unwrap()
                .rating
        };
        let import = |attributes: &str| {
            fs::write(&xmp, lightroom_xmp(attributes)).unwrap();
            import_xmp_adjustments_to_sidecar(&path_str(&raw), &xmp, None).unwrap()
        };
        assert_eq!(shown(false), 4);

        let imported = import(r#"crs:Exposure2012="+0.30""#);
        assert!(!imported.metadata.rating_is_explicit);
        assert_eq!(shown(false), 4, "no xmp:Rating keeps the camera rating");

        let imported = import(r#"xmp:Rating="0" crs:Exposure2012="+0.30""#);
        assert!(imported.metadata.rating_is_explicit);
        assert_eq!(
            shown(false),
            0,
            "a rating cleared in Lightroom stays cleared"
        );
        assert_eq!(shown(true), 0);

        import(r#"xmp:Rating="2" crs:Exposure2012="+0.30""#);
        assert_eq!(shown(false), 2);
        assert_eq!(shown(true), 2);
    }

    #[test]
    fn import_into_a_read_only_card_folder_is_refused() {
        let f = folders();
        let edited = lightroom_xmp(r#"crs:Exposure2012="+1.00" crs:Contrast2012="+20""#);
        fs::write(f.dcim.join("IMG_0001.xmp"), &edited).unwrap();
        fs::write(f.dcim.join("IMG_0002.jpg"), b"jpeg bytes").unwrap();
        fs::write(f.dcim.join("IMG_0002.xmp"), &edited).unwrap();
        fs::write(f.library.join("IMG_0001.xmp"), &edited).unwrap();
        let outside = tempfile::tempdir().unwrap();
        let picked_xmp = outside.path().join("picked.xmp");
        fs::write(&picked_xmp, &edited).unwrap();

        let _mode = CardMode::on(&f.card);
        let before = snapshot(&f.card);

        for (image, xmp) in [
            (f.dcim.join("IMG_0001.jpg"), f.dcim.join("IMG_0001.xmp")),
            (f.dcim.join("IMG_0002.jpg"), f.dcim.join("IMG_0002.xmp")),
            (f.dcim.join("IMG_0002.jpg"), picked_xmp.clone()),
        ] {
            let error = import_xmp_adjustments_to_sidecar(&path_str(&image), &xmp, None)
                .expect_err("import onto the card must be refused");
            assert_eq!(error, CARD_READ_ONLY_ERROR);
        }
        let virtual_copy = format!("{}?vc=abc123", path_str(&f.dcim.join("IMG_0001.jpg")));
        assert_eq!(
            import_xmp_adjustments_to_sidecar(&virtual_copy, &picked_xmp, None).unwrap_err(),
            CARD_READ_ONLY_ERROR
        );

        // The folder import runs every match through the same function.
        let (matches, _, _) = find_matching_xmp_sidecars_recursive(f.card.parent().unwrap());
        let mut imported = Vec::new();
        for (image, xmp) in &matches {
            match import_xmp_adjustments_to_sidecar(&path_str(image), xmp, None) {
                Ok(_) => imported.push(image.clone()),
                Err(error) => {
                    assert!(image.starts_with(&f.card), "{}: {error}", image.display());
                    assert_eq!(error, CARD_READ_ONLY_ERROR);
                }
            }
        }
        assert_eq!(imported, vec![f.library.join("IMG_0001.jpg")]);
        assert_eq!(snapshot(&f.card), before);

        let library_sidecar =
            crate::metadata::sidecar::load_sidecar(&f.library.join("IMG_0001.jpg.rrdata"));
        assert!(library_sidecar.adjustments.get("contrast").is_some());
        assert_eq!(library_sidecar.rating, 2);
        assert!(
            library_sidecar
                .legacy_tags()
                .is_some_and(|tags| tags.contains(&"user:keep".to_string()))
        );
    }

    #[test]
    fn imports_lightroom_masks_atomically_and_never_onto_the_card() {
        let with_masks = crate::integrations::lightroom_masks::tests::sidecar_with_corrections(
            "",
            r#"<rdf:li>
      <rdf:Description crs:What="Correction" crs:CorrectionName="Sky" crs:LocalExposure2012="-0.125">
      <crs:CorrectionMasks>
       <rdf:Seq>
        <rdf:li crs:What="Mask/Gradient" crs:MaskValue="1"
         crs:ZeroX="0.5" crs:ZeroY="0.6" crs:FullX="0.5" crs:FullY="0.2"/>
       </rdf:Seq>
      </crs:CorrectionMasks>
      </rdf:Description>
     </rdf:li>"#,
        );
        let f = folders();
        fs::write(f.library.join("IMG_0001.xmp"), &with_masks).unwrap();
        fs::write(f.dcim.join("IMG_0001.xmp"), &with_masks).unwrap();

        let _mode = CardMode::on(&f.card);
        let before = snapshot(&f.card);
        assert_eq!(
            import_xmp_adjustments_to_sidecar(
                &path_str(&f.dcim.join("IMG_0001.jpg")),
                &f.dcim.join("IMG_0001.xmp"),
                None,
            )
            .unwrap_err(),
            CARD_READ_ONLY_ERROR
        );
        assert_eq!(snapshot(&f.card), before);

        let imported = import_xmp_adjustments_to_sidecar(
            &path_str(&f.library.join("IMG_0001.jpg")),
            &f.library.join("IMG_0001.xmp"),
            None,
        )
        .unwrap();
        assert!(imported.not_transferred.is_empty());
        assert!(leftover_temp_files(&f.library).is_empty());

        let sidecar =
            crate::metadata::sidecar::load_sidecar(&f.library.join("IMG_0001.jpg.rrdata"));
        let masks = sidecar.adjustments["masks"].as_array().unwrap();
        assert_eq!(masks.len(), 1);
        assert_eq!(masks[0]["name"], "Sky");
        assert_eq!(masks[0]["adjustments"]["exposure"], -0.5);
        assert_eq!(masks[0]["subMasks"][0]["type"], "linear");
        // RapidRAW's renderer must accept every imported mask, or it drops them all.
        assert_eq!(
            crate::masks::generation::parse_mask_definitions(&sidecar.adjustments).len(),
            1
        );
    }
}

#[cfg(test)]
mod lens_params_tests {
    use super::*;
    use crate::adjustments::lens_correction::{Lens, LensDatabase};

    fn canon_db() -> LensDatabase {
        let mut db = LensDatabase {
            cameras: Vec::new(),
            lenses: Vec::new(),
        };
        for file in ["slr-canon.xml", "mil-canon.xml"] {
            let path = format!("{}/lensfun_db/{}", env!("CARGO_MANIFEST_DIR"), file);
            let xml = fs::read_to_string(path).expect("part of the bundled database");
            let mut part: LensDatabase = quick_xml::de::from_str(&xml).expect("parses");
            db.cameras.append(&mut part.cameras);
            db.lenses.append(&mut part.lenses);
        }
        db
    }

    /// The name the lens picker shows for the full frame entry of the
    /// Canon EF 50mm f/1.8 STM.
    fn ef_50_name(db: &LensDatabase) -> String {
        let canon: Vec<&Lens> = db
            .lenses
            .iter()
            .filter(|l| l.get_maker() == "Canon")
            .collect();
        canon
            .iter()
            .find(|l| {
                l.get_canonical_model_name() == "Canon EF 50mm f/1.8 STM"
                    && l.cropfactor == Some(1.0)
            })
            .expect("full frame entry")
            .get_display_name(&canon)
    }

    fn exif() -> Option<HashMap<String, String>> {
        Some(HashMap::from([
            ("Make".to_string(), "Canon".to_string()),
            ("Model".to_string(), "Canon EOS M6 Mark II".to_string()),
            ("FocalLength".to_string(), "50.0 mm".to_string()),
            ("FNumber".to_string(), "1.8".to_string()),
        ]))
    }

    fn resolve(db: &LensDatabase, params: Option<Value>) -> Value {
        let mut adjustments = serde_json::json!({
            "lensCorrectionMode": "manual",
            "lensMaker": "Canon",
            "lensModel": ef_50_name(db),
        });
        if let Some(params) = params {
            adjustments["lensDistortionParams"] = params;
        }
        resolve_lens_params_in_adjustments(
            &mut adjustments,
            &exif(),
            &None,
            Some(db),
            Path::new("test.ARW"),
        );
        adjustments["lensDistortionParams"].clone()
    }

    #[test]
    fn saving_an_old_edit_keeps_the_old_values() {
        let db = canon_db();
        // As an older version wrote it: the raw ptlens terms, no radius scale.
        let old = serde_json::json!({
            "k1": 0.0061844f32 as f64, "k2": -0.0313122f32 as f64, "k3": 0.0314815f32 as f64,
            "model": 1, "tca_vr": 1.0000409f32 as f64, "tca_vb": 0.9999893f32 as f64,
            "vig_k1": -1.5829f32 as f64, "vig_k2": 1.2949f32 as f64, "vig_k3": -0.5012f32 as f64,
        });
        let resolved = resolve(&db, Some(old.clone()));
        assert_eq!(resolved, old);
    }

    #[test]
    fn lensfun_resolver_uses_all_polynomial_tca_terms() {
        let db: LensDatabase = quick_xml::de::from_str(include_str!(
            "../../../../rapidroom/validation/lensfun-tca/fixture.xml"
        ))
        .unwrap();
        let exif = HashMap::from([("FocalLength".to_owned(), "35 mm".to_owned())]);
        let profile = crate::adjustments::lens_correction::profile_from_exif(
            &db,
            &exif,
            Some((
                "RapidRoom test fixture".into(),
                "Polynomial TCA reference (synthetic)".into(),
            )),
        )
        .unwrap();
        assert_eq!(
            profile.tca,
            Some([1.0003_f32, 0.9999, -0.00008, 0.00007, -0.0001, 0.00017].map(f64::from))
        );
    }

    #[test]
    fn a_new_edit_gets_the_lensfun_evaluation() {
        let db = canon_db();
        let profile = crate::adjustments::lens_correction::profile_from_exif(
            &db,
            &exif().unwrap(),
            Some(("Canon".into(), ef_50_name(&db))),
        )
        .unwrap();
        let [a, b, c] = [0.0061844_f32, -0.0313122, 0.0314815].map(f64::from);
        assert_eq!(
            profile.distortion,
            Some([1.0 - a - b - c, c, b, a, 0.0, 0.0, 0.0])
        );
        assert!((profile.distortion_scale - 1.5f64.hypot(1.0) / f64::from(1.613_f32)).abs() < 1e-7);
    }

    fn ascii_tag(text: &str) -> Vec<u8> {
        let mut bytes = text.as_bytes().to_vec();
        bytes.push(0);
        bytes
    }

    fn rational_tag(numerator: u32, denominator: u32) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(8);
        bytes.extend(numerator.to_le_bytes());
        bytes.extend(denominator.to_le_bytes());
        bytes
    }

    /// A synthetic TIFF named like a raw file. IFD0 has the camera, and the
    /// Exif IFD has the lens. No private photo bytes.
    fn synthetic_raw(
        make: &str,
        model: &str,
        lens: &str,
        focal: u32,
        aperture_numerator: u32,
        aperture_denominator: u32,
    ) -> Vec<u8> {
        let lens_bytes = ascii_tag(lens);
        let sub = crate::metadata::exif_processing::rating_samples::tiff(
            true,
            &[
                (0xa434, 2, lens_bytes.len() as u32, lens_bytes),
                (0x920a, 5, 1, rational_tag(focal, 1)),
                (
                    0x829d,
                    5,
                    1,
                    rational_tag(aperture_numerator, aperture_denominator),
                ),
            ],
        );
        let make_bytes = ascii_tag(make);
        let model_bytes = ascii_tag(model);
        let mut main = crate::metadata::exif_processing::rating_samples::tiff(
            true,
            &[
                (0x010f, 2, make_bytes.len() as u32, make_bytes),
                (0x0110, 2, model_bytes.len() as u32, model_bytes),
                (0x8769, 4, 1, vec![0, 0, 0, 0]),
            ],
        );
        let base = main.len() as u32;
        let pointer_at = 10 + 2 * 12 + 8;
        main[pointer_at..pointer_at + 4].copy_from_slice(&base.to_le_bytes());
        let mut body = sub[8..].to_vec();
        let count = u16::from_le_bytes([body[0], body[1]]) as usize;
        for index in 0..count {
            let entry = 2 + index * 12;
            let kind = u16::from_le_bytes([body[entry + 2], body[entry + 3]]);
            let value_count = u32::from_le_bytes(body[entry + 4..entry + 8].try_into().unwrap());
            let width = match kind {
                1 | 2 | 6 | 7 => 1,
                3 => 2,
                4 | 9 => 4,
                5 | 10 => 8,
                _ => 1,
            };
            if value_count as usize * width > 4 {
                let offset = u32::from_le_bytes(body[entry + 8..entry + 12].try_into().unwrap());
                body[entry + 8..entry + 12].copy_from_slice(&(offset + base - 8).to_le_bytes());
            }
        }
        main.extend(body);
        main
    }

    fn lens_xmp(distortion: i32, vignette: i32, lateral_ca: bool) -> String {
        format!(
            r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description xmlns:crs="http://ns.adobe.com/camera-raw-settings/1.0/" crs:LensProfileEnable="1" crs:LensProfileDistortionScale="{distortion}" crs:LensProfileVignettingScale="{vignette}" crs:AutoLateralCA="{ca}"/></rdf:RDF></x:xmpmeta>"#,
            ca = if lateral_ca { "1" } else { "0" }
        )
    }

    fn assert_matches_explicit_auto(actual: &Value, explicit: &Value) {
        assert_eq!(actual["lensMaker"], explicit["lensMaker"]);
        assert_eq!(actual["lensModel"], explicit["lensModel"]);
        assert_eq!(actual["lensCorrectionMode"], "auto");
        assert_eq!(explicit["lensCorrectionMode"], "auto");
        assert_eq!(actual["cameraLensCorrectionVersion"], 3);
        assert_eq!(explicit["cameraLensCorrectionVersion"], 3);
        assert!(actual["lensDistortionParams"].is_null());
        assert!(explicit["lensDistortionParams"].is_null());
    }

    #[test]
    fn fresh_sidecar_import_then_open_matches_explicit_auto_resolution() {
        let db = crate::adjustments::lens_correction::load_bundled_db();
        let settings = AppSettings::default();
        let supported = [
            (
                "canon.ARW",
                "Canon",
                "Canon EOS M6 Mark II",
                "Canon EF 50mm f/1.8 STM",
                50,
                9,
                5,
                true,
            ),
            (
                "gm35.ARW",
                "SONY",
                "ILCE-7M4",
                "FE 35mm f/1.4 GM (SEL35F14GM)",
                35,
                7,
                5,
                false,
            ),
        ];
        for (
            name,
            make,
            model,
            lens,
            focal,
            aperture_numerator,
            aperture_denominator,
            expects_vignetting,
        ) in supported
        {
            let dir = tempfile::tempdir().unwrap();
            let source = dir.path().join(name);
            let xmp_name = name.replace(".ARW", ".xmp");
            let xmp = dir.path().join(xmp_name);
            fs::write(
                &source,
                synthetic_raw(
                    make,
                    model,
                    lens,
                    focal,
                    aperture_numerator,
                    aperture_denominator,
                ),
            )
            .unwrap();
            fs::write(&xmp, lens_xmp(40, 80, false)).unwrap();
            let imported = super::import_xmp_adjustments_to_sidecar_with_draft(
                source.to_str().unwrap(),
                &xmp,
                Some(&db),
                None,
                &settings,
            )
            .unwrap();
            let explicit =
                super::resolve_auto_lens_query(&source, &imported.sidecar_path, Some(&db), false);
            let profile = crate::adjustments::lens_correction::profile_from_exif(
                &db,
                explicit.exif.as_ref().unwrap(),
                None,
            )
            .unwrap();
            // Auto picks Canon's camera-matched APS-C calibration (shading only)
            // and the Sony 35 GM's full-frame distortion/TCA profile.
            assert_eq!(profile.distortion.is_some(), make == "SONY");
            assert_eq!(profile.vignetting.is_some(), expects_vignetting);
            assert_matches_explicit_auto(&imported.metadata.adjustments, &explicit.adjustments);
            assert_eq!(imported.metadata.adjustments["lensDistortionAmount"], 40.0);
            assert_eq!(imported.metadata.adjustments["lensVignetteAmount"], 80.0);
            assert_eq!(imported.metadata.adjustments["lensDistortionEnabled"], true);
            assert_eq!(imported.metadata.adjustments["lensVignetteEnabled"], true);
            assert_eq!(imported.metadata.adjustments["lensTcaEnabled"], false);

            let opened = super::load_sidecar_with_raw_defaults(
                &imported.sidecar_path,
                &source,
                &settings,
                Some(&db),
            );
            assert_matches_explicit_auto(&opened.adjustments, &explicit.adjustments);
            assert_eq!(opened.adjustments["lensDistortionAmount"], 40.0);
            assert_eq!(opened.adjustments["lensVignetteAmount"], 80.0);
            assert_eq!(opened.adjustments["lensTcaEnabled"], false);
        }

        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("unknown.ARW");
        let xmp = dir.path().join("unknown.xmp");
        fs::write(
            &source,
            synthetic_raw(
                "Canon",
                "Canon EOS M6 Mark II",
                "Not A Real Lens 999",
                50,
                2,
                1,
            ),
        )
        .unwrap();
        fs::write(&xmp, lens_xmp(100, 70, true)).unwrap();
        let imported = super::import_xmp_adjustments_to_sidecar_with_draft(
            source.to_str().unwrap(),
            &xmp,
            Some(&db),
            None,
            &settings,
        )
        .unwrap();
        assert!(
            imported.metadata.adjustments["lensMaker"].is_null(),
            "unsupported lenses stay unresolved"
        );
        assert!(imported.metadata.adjustments["lensModel"].is_null());
        assert!(imported.metadata.adjustments["lensDistortionParams"].is_null());
        assert_eq!(imported.metadata.adjustments["lensVignetteAmount"], 70.0);
        assert_eq!(imported.metadata.adjustments["lensTcaEnabled"], true);
        let opened = super::load_sidecar_with_raw_defaults(
            &imported.sidecar_path,
            &source,
            &settings,
            Some(&db),
        );
        assert!(opened.adjustments["lensMaker"].is_null());
        assert!(opened.adjustments["lensDistortionParams"].is_null());
        assert_eq!(opened.adjustments["lensVignetteAmount"], 70.0);
        assert_eq!(opened.adjustments["lensTcaEnabled"], true);
    }

    #[test]
    fn reimporting_auto_keeps_resolved_coefficients_and_takes_the_new_amount() {
        let db = crate::adjustments::lens_correction::load_bundled_db();
        let settings = AppSettings::default();
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("canon.ARW");
        let xmp = dir.path().join("canon.xmp");
        fs::write(
            &source,
            synthetic_raw(
                "Canon",
                "Canon EOS M6 Mark II",
                "Canon EF 50mm f/1.8 STM",
                50,
                9,
                5,
            ),
        )
        .unwrap();
        fs::write(&xmp, lens_xmp(40, 80, false)).unwrap();
        let first = super::import_xmp_adjustments_to_sidecar_with_draft(
            source.to_str().unwrap(),
            &xmp,
            Some(&db),
            None,
            &settings,
        )
        .unwrap();
        let params = first.metadata.adjustments["lensDistortionParams"].clone();
        fs::write(&xmp, lens_xmp(40, 25, false)).unwrap();
        let second = super::import_xmp_adjustments_to_sidecar_with_draft(
            source.to_str().unwrap(),
            &xmp,
            Some(&db),
            None,
            &settings,
        )
        .unwrap();
        assert_eq!(second.metadata.adjustments["lensDistortionParams"], params);
        assert_eq!(second.metadata.adjustments["lensVignetteAmount"], 25.0);
        assert_eq!(second.metadata.adjustments["lensDistortionAmount"], 40.0);
        assert_eq!(second.metadata.adjustments["lensDistortionEnabled"], true);
        assert_eq!(second.metadata.adjustments["lensTcaEnabled"], false);
        assert_eq!(
            second.metadata.adjustments["cameraLensCorrectionVersion"],
            3
        );
    }

    /// Version-absent and deliberate version-0 Auto recipes have no sidecar
    /// marker that separates them from a pre-fix Lightroom import. Opening
    /// must leave both unchanged even when the file's lens would resolve.
    #[test]
    fn legacy_auto_recipes_stay_byte_identical_on_open() {
        let db = crate::adjustments::lens_correction::load_bundled_db();
        let settings = AppSettings::default();
        for version in [None, Some(0)] {
            let dir = tempfile::tempdir().unwrap();
            let source = dir.path().join("canon.ARW");
            let sidecar = dir.path().join("canon.ARW.rrdata");
            fs::write(
                &source,
                synthetic_raw(
                    "Canon",
                    "Canon EOS M6 Mark II",
                    "Canon EF 50mm f/1.8 STM",
                    50,
                    9,
                    5,
                ),
            )
            .unwrap();
            let mut adjustments = serde_json::json!({
                "exposure": 0.5,
                "lensCorrectionMode": "auto",
                "lensDistortionEnabled": true,
                "lensDistortionAmount": 100.0,
                "lensVignetteEnabled": true,
                "lensVignetteAmount": 100.0,
                "lensTcaEnabled": false
            });
            if let Some(version) = version {
                adjustments["cameraLensCorrectionVersion"] = serde_json::json!(version);
            }
            fs::write(
                &sidecar,
                serde_json::to_string_pretty(&serde_json::json!({
                    "version": 1,
                    "rating": 0,
                    "adjustments": adjustments
                }))
                .unwrap(),
            )
            .unwrap();

            let loaded = crate::metadata::sidecar::load_sidecar(&sidecar);
            let before = fs::read(&sidecar).unwrap();
            let mut probe = loaded.clone();
            super::resolve_unresolved_auto_lens(&mut probe, &source, &sidecar, Some(&db));
            assert!(
                super::auto_resolution_matched(&probe.adjustments),
                "the fixture lens must be resolvable, or this check proves nothing"
            );
            assert_ne!(
                serde_json::to_value(&probe.adjustments).unwrap(),
                serde_json::to_value(&loaded.adjustments).unwrap()
            );

            let opened =
                super::load_sidecar_with_raw_defaults(&sidecar, &source, &settings, Some(&db));
            assert_eq!(
                serde_json::to_value(&opened).unwrap(),
                serde_json::to_value(&loaded).unwrap()
            );
            assert_eq!(fs::read(&sidecar).unwrap(), before);
        }
    }

    /// The single-photo command hydrates EXIF after the folder import path.
    /// A stored profile must survive that second pass with its coefficients.
    #[test]
    fn reimporting_auto_on_the_single_photo_path_keeps_the_stored_coefficients() {
        let db = crate::adjustments::lens_correction::load_bundled_db();
        let settings = AppSettings::default();
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("canon.ARW");
        let xmp = dir.path().join("canon.xmp");
        fs::write(
            &source,
            synthetic_raw(
                "Canon",
                "Canon EOS M6 Mark II",
                "Canon EF 50mm f/1.8 STM",
                50,
                9,
                5,
            ),
        )
        .unwrap();
        fs::write(&xmp, lens_xmp(40, 80, false)).unwrap();
        super::import_xmp_adjustments_to_sidecar_with_draft(
            source.to_str().unwrap(),
            &xmp,
            Some(&db),
            None,
            &settings,
        )
        .unwrap();

        let sidecar = dir.path().join("canon.ARW.rrdata");
        let rewrite = |edit: fn(&mut serde_json::Value), vignette: i32| {
            let mut value: serde_json::Value =
                serde_json::from_str(&fs::read_to_string(&sidecar).unwrap()).unwrap();
            edit(&mut value["adjustments"]);
            fs::write(&sidecar, serde_json::to_string_pretty(&value).unwrap()).unwrap();
            fs::write(&xmp, lens_xmp(40, vignette, false)).unwrap();
            let mut imported = super::import_xmp_adjustments_to_sidecar_with_draft(
                source.to_str().unwrap(),
                &xmp,
                Some(&db),
                None,
                &settings,
            )
            .unwrap();
            super::hydrate_imported_xmp_exif(
                source.to_str().unwrap(),
                &mut imported,
                Some(&db),
                &[],
            )
            .unwrap();
            imported.metadata.adjustments
        };

        let modern = rewrite(
            |adjustments| {
                adjustments["lensDistortionParams"]["k1"] = serde_json::json!(1.25);
            },
            25,
        );
        assert_eq!(modern["lensDistortionParams"]["k1"], 1.25);
        assert_eq!(modern["lensVignetteAmount"], 25.0);
        assert_eq!(modern["cameraLensCorrectionVersion"], 3);
        assert_eq!(modern["lensDistortionAmount"], 40.0);

        let legacy = rewrite(
            |adjustments| {
                adjustments
                    .as_object_mut()
                    .unwrap()
                    .remove("cameraLensCorrectionVersion");
                adjustments["lensDistortionParams"]["k1"] = serde_json::json!(2.5);
                adjustments["lensDistortionParams"]
                    .as_object_mut()
                    .unwrap()
                    .remove("radius_scale");
            },
            10,
        );
        assert_eq!(legacy["lensDistortionParams"]["k1"], 2.5);
        assert!(legacy["lensDistortionParams"].get("radius_scale").is_none());
        assert!(legacy.get("cameraLensCorrectionVersion").is_none());
        assert_eq!(legacy["lensVignetteAmount"], 10.0);
    }
}

#[cfg(test)]
mod flag_tests {
    use super::{
        apply_user_flag, apply_user_rating, import_xmp_adjustments_to_sidecar, update_metadata,
    };
    use crate::app::settings::AppSettings;
    use crate::library::file_ops::CARD_READ_ONLY_ERROR;
    use crate::library::file_ops::card_mode_test_support::{CardMode, folders, path_str, snapshot};
    use crate::library::sidecars::{
        all_saved, save_each, update_keyword_metadata_for_paths, update_metadata_with_jpeg,
    };
    use crate::metadata::exif_processing::rating_samples::{sony_arw, xmp_packet};
    use crate::metadata::sidecar::{ImageFlag, ImageMetadata, load_sidecar};
    use crate::metadata::xmp::extract_xmp_rating;
    use std::fs;
    use std::path::{Path, PathBuf};

    struct Shot {
        dir: tempfile::TempDir,
        raw: PathBuf,
        sidecar: PathBuf,
        xmp: PathBuf,
    }

    fn camera_rated(stars: &str) -> Shot {
        let dir = tempfile::tempdir().unwrap();
        let raw = dir.path().join("DSC00001.ARW");
        fs::write(&raw, sony_arw(true, Some(stars), None)).unwrap();
        Shot {
            sidecar: dir.path().join("DSC00001.ARW.rrdata"),
            xmp: dir.path().join("DSC00001.xmp"),
            raw,
            dir,
        }
    }

    fn set_flag(path: &Path, flag: Option<ImageFlag>, xmp_sync: Option<bool>) {
        update_metadata(&[path_str(path)], xmp_sync, |m| apply_user_flag(m, flag)).unwrap();
    }

    fn set_rating(path: &Path, rating: u8, xmp_sync: Option<bool>) {
        update_metadata(&[path_str(path)], xmp_sync, |m| {
            apply_user_rating(m, rating)
        })
        .unwrap();
    }

    fn shown(raw: &Path, sidecar: &Path, xmp_sync: bool) -> (u8, Option<ImageFlag>) {
        let metadata = crate::library::listing::photo_metadata(raw, sidecar, xmp_sync).unwrap();
        (metadata.rating, metadata.flag)
    }

    fn xmp_rating(xmp: &Path) -> String {
        let content = fs::read_to_string(xmp).unwrap();
        extract_xmp_rating(&content).unwrap().to_string()
    }

    #[test]
    fn a_failed_sidecar_write_returns_an_error_without_syncing_xmp() {
        let shot = camera_rated("4");
        fs::create_dir(&shot.sidecar).unwrap();
        fs::write(&shot.xmp, xmp_packet("3")).unwrap();
        let before = fs::read(&shot.xmp).unwrap();

        let error = update_metadata(&[path_str(&shot.raw)], Some(true), |metadata| {
            apply_user_flag(metadata, Some(ImageFlag::Reject));
        })
        .unwrap_err();

        assert!(error.contains("Failed to save metadata"), "{error}");
        assert!(error.contains(&path_str(&shot.sidecar)), "{error}");
        assert!(shot.sidecar.is_dir());
        assert_eq!(fs::read(&shot.xmp).unwrap(), before);
    }

    /// #1194: a damaged file must not keep the other photos from their stars.
    #[test]
    fn every_photo_that_can_be_saved_is_saved_and_the_others_are_named() {
        let dir = tempfile::tempdir().unwrap();
        let damaged = r#"{"rating":-1}"#;
        let paths: Vec<String> = (0..20)
            .map(|index| {
                let photo = dir.path().join(format!("{index}.jpg"));
                fs::write(&photo, b"photo").unwrap();
                let text = if index == 7 {
                    damaged
                } else {
                    r#"{"version":2,"rating":4}"#
                };
                fs::write(dir.path().join(format!("{index}.jpg.rrdata")), text).unwrap();
                path_str(&photo)
            })
            .collect();
        let rate = |paths: &[String]| {
            update_metadata_with_jpeg(paths, None, false, |metadata| {
                apply_user_rating(metadata, 1)
            })
        };
        let unsaved = rate(&paths).unwrap();
        assert_eq!(unsaved.len(), 1);
        assert_eq!(unsaved[0].path, paths[7]);
        assert!(
            unsaved[0].reason.contains("could not be read"),
            "{unsaved:?}"
        );
        for (index, path) in paths.iter().enumerate() {
            let text = fs::read_to_string(format!("{path}.rrdata")).unwrap();
            assert_eq!(text == damaged, index == 7);
            assert_eq!(text.contains("\"rating\": 1"), index != 7, "{text}");
        }
        assert!(rate(&paths[7..8]).is_err(), "nothing was saved");
        assert!(
            all_saved(&unsaved, 20)
                .unwrap_err()
                .starts_with("Not saved: 1 of 20 photos.")
        );
        let titled = update_keyword_metadata_for_paths(&paths, |m| m.title = "New".into()).unwrap();
        assert_eq!(titled.len(), 1);
        assert_eq!(titled[0].path, paths[7]);
    }

    /// 40 damaged files in a folder are no drive that is gone: the good photos behind them are saved.
    #[test]
    fn many_damaged_files_do_not_keep_the_others_from_their_stars() {
        let mut left_out = Vec::new();
        for first in [0, 100, 200] {
            let dir = tempfile::tempdir().unwrap();
            let damaged = first..first + 40;
            let paths: Vec<String> = (0..240)
                .map(|index| {
                    let photo = dir.path().join(format!("{index:03}.jpg"));
                    fs::write(&photo, b"photo").unwrap();
                    let text = if damaged.contains(&index) {
                        r#"{"rating":-1}"#
                    } else {
                        r#"{"version":2,"rating":4}"#
                    };
                    fs::write(dir.path().join(format!("{index:03}.jpg.rrdata")), text).unwrap();
                    path_str(&photo)
                })
                .collect();
            let unsaved = update_metadata_with_jpeg(&paths, None, false, |metadata| {
                apply_user_rating(metadata, 1)
            })
            .unwrap();
            left_out.push(unsaved.len() - 40);
        }
        assert_eq!(left_out, [0, 0, 0], "good photos that were not saved");
    }

    /// "Apply to stack" looks for the other members first, and must not stop at a damaged photo there.
    #[test]
    fn a_damaged_photo_does_not_stop_stars_for_whole_stacks() {
        let dir = tempfile::tempdir().unwrap();
        let paths: Vec<String> = (0..3)
            .map(|index| {
                let photo = dir.path().join(format!("{index}.jpg"));
                fs::write(&photo, b"photo").unwrap();
                let text = if index == 1 {
                    r#"{"rating":-1}"#
                } else {
                    r#"{"version":2,"rating":4}"#
                };
                fs::write(dir.path().join(format!("{index}.jpg.rrdata")), text).unwrap();
                path_str(&photo)
            })
            .collect();
        assert_eq!(
            crate::library::photo_stacks::metadata_paths(&paths).unwrap(),
            paths
        );
    }

    #[test]
    fn a_drive_that_is_gone_is_not_asked_for_every_photo() {
        let paths: Vec<String> = (0..2000)
            .map(|index| format!("/gone/{index}.jpg"))
            .collect();
        let asked = std::sync::atomic::AtomicUsize::new(0);
        let result = save_each(&paths, |_| {
            asked.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            Err("gone".into())
        });
        assert_eq!(result.unwrap_err(), "gone");
        assert!(asked.into_inner() < 200);
    }

    #[test]
    fn library_batch_adjustments_refuse_unreadable_sidecars_without_syncing_xmp() {
        let shot = camera_rated("4");
        let corrupt = br#"{"rating": -1}"#;
        fs::write(&shot.sidecar, corrupt).unwrap();
        fs::write(&shot.xmp, xmp_packet("4")).unwrap();
        let before_xmp = fs::read(&shot.xmp).unwrap();
        let history_path = shot.sidecar.with_extension("rrhistory");
        let settings = AppSettings {
            enable_xmp_sync: Some(true),
            create_xmp_if_missing: Some(false),
            ..Default::default()
        };
        let raw_path = path_str(&shot.raw);

        let paste_err = super::super::apply_adjustments_to_path(
            &raw_path,
            &serde_json::json!({ "exposure": 1.25 }),
            false,
            &settings,
            None,
            &Default::default(),
        )
        .unwrap_err();
        assert!(paste_err.contains("Failed to save metadata"), "{paste_err}");
        assert_eq!(fs::read(&shot.xmp).unwrap(), before_xmp);
        assert_eq!(xmp_rating(&shot.xmp), "4");
        assert_eq!(fs::read(&shot.sidecar).unwrap(), corrupt);
        assert!(!history_path.exists());

        let reset_err =
            super::super::reset_adjustments_for_path(&raw_path, true, &settings, None).unwrap_err();
        assert!(reset_err.contains("Failed to save metadata"), "{reset_err}");
        assert_eq!(fs::read(&shot.xmp).unwrap(), before_xmp);
        assert_eq!(fs::read(&shot.sidecar).unwrap(), corrupt);
        assert!(!history_path.exists());

        let lens_err = super::super::apply_auto_lens_correction_to_path(&raw_path, &settings, None)
            .unwrap_err();
        assert!(lens_err.contains("Failed to save metadata"), "{lens_err}");
        assert_eq!(fs::read(&shot.xmp).unwrap(), before_xmp);
        assert_eq!(fs::read(&shot.sidecar).unwrap(), corrupt);
        assert!(!history_path.exists());
    }

    #[test]
    fn library_batch_adjustments_preserve_concurrent_rating_writes() {
        use crate::library::file_ops::write_file_atomic_unmerged;
        use crate::metadata::sidecar::{lock_sidecar, update_sidecar_file};

        let shot = camera_rated("4");
        let raw_path = path_str(&shot.raw);
        let settings = AppSettings::default();
        update_sidecar_file(&shot.sidecar, |meta| {
            apply_user_rating(meta, 1);
            meta.adjustments = serde_json::json!({ "exposure": 0.0 });
        })
        .unwrap();

        let run_while_rating_updates = |rating: u8, op: fn(&str, &AppSettings)| {
            let guard = lock_sidecar(&shot.sidecar).unwrap();
            let path_for_thread = raw_path.clone();
            let settings_for_thread = settings.clone();
            let worker = std::thread::spawn(move || op(&path_for_thread, &settings_for_thread));
            // Give the worker time to finish unlocked EXIF prefetch and block on the sidecar lock.
            std::thread::sleep(std::time::Duration::from_millis(30));
            let mut latest = load_sidecar(&shot.sidecar);
            apply_user_rating(&mut latest, rating);
            latest.set_legacy_tags(vec![format!("tag-{rating}")]);
            let bytes = serde_json::to_vec_pretty(&latest).unwrap();
            write_file_atomic_unmerged(&shot.sidecar, &bytes).unwrap();
            drop(guard);
            worker.join().unwrap();
            load_sidecar(&shot.sidecar)
        };

        let after_paste = run_while_rating_updates(5, |p, s| {
            super::super::apply_adjustments_to_path(
                p,
                &serde_json::json!({ "exposure": 1.5 }),
                false,
                s,
                None,
                &Default::default(),
            )
            .unwrap();
        });
        assert_eq!(after_paste.rating, 5);
        assert_eq!(after_paste.legacy_tags(), Some(vec!["tag-5".to_string()]));
        assert_eq!(after_paste.adjustments["exposure"], 1.5);

        let after_lens = run_while_rating_updates(4, |p, s| {
            super::super::apply_auto_lens_correction_to_path(p, s, None).unwrap();
        });
        assert_eq!(after_lens.rating, 4);
        assert_eq!(after_lens.legacy_tags(), Some(vec!["tag-4".to_string()]));
        assert_eq!(after_lens.adjustments["lensCorrectionMode"], "auto");

        let after_reset = run_while_rating_updates(3, |p, s| {
            super::super::reset_adjustments_for_path(p, true, s, None).unwrap();
        });
        assert_eq!(after_reset.rating, 3);
        assert_eq!(after_reset.legacy_tags(), Some(vec!["tag-3".to_string()]));
        assert_eq!(after_reset.adjustments["exposure"], 0.0);
    }

    /// #1174: only the crop was saved, so the photo also changed its brightness and colours.
    #[test]
    fn lens_correction_keeps_the_start_values_of_a_raw_cropped_in_the_camera() {
        use crate::decode::raw_processing::CAMERA_CROP;
        let dir = tempfile::tempdir().unwrap();
        let raw = dir.path().join("a.ARW");
        fs::write(&raw, b"raw").unwrap();
        CAMERA_CROP.set(Some(crate::render::geometry::Crop {
            x: 392.0,
            y: 0.0,
            width: 6224.0,
            height: 4672.0,
        }));
        let start = crate::render::adjustment_utils::default_adjustments(&raw);
        super::super::apply_auto_lens_correction_to_path(
            raw.to_str().unwrap(),
            &AppSettings::default(),
            None,
        )
        .unwrap();
        CAMERA_CROP.set(None);
        let saved =
            load_sidecar(&crate::library::sidecars::parse_virtual_path(raw.to_str().unwrap()).1)
                .adjustments;
        assert_eq!(saved["crop"]["width"], 6224.0);
        assert_eq!(saved["lensCorrectionMode"], "auto");
        assert_eq!(saved["baselineExposure"], true);
        for (key, value) in start.as_object().unwrap() {
            if !key.starts_with("lens") && key != "cameraLensCorrectionVersion" {
                assert_eq!(&saved[key], value, "{key}");
            }
        }
    }

    /// A raw reset in 2.10 without Match Camera by default holds the start values alone, and is shown
    /// as not edited. Its strong reds turned pink with the lens.
    #[test]
    fn lens_correction_keeps_the_strong_colours_of_bare_start_values() {
        let dir = tempfile::tempdir().unwrap();
        let fit = |name: &str, adjustments: serde_json::Value| {
            let raw = dir.path().join(name);
            fs::write(&raw, b"raw").unwrap();
            let path = raw.to_str().unwrap();
            let sidecar = crate::library::sidecars::parse_virtual_path(path).1;
            let metadata = ImageMetadata {
                adjustments,
                ..Default::default()
            };
            fs::write(&sidecar, serde_json::to_string(&metadata).unwrap()).unwrap();
            super::super::apply_auto_lens_correction_to_path(path, &AppSettings::default(), None)
                .unwrap();
            crate::render::rapidroom_color_fit::color_fit_version(
                &load_sidecar(&sidecar).adjustments,
            )
        };
        let start =
            serde_json::json!({ "baselineExposure": true, "cameraExposureCompensation": true });
        assert_eq!(fit("start.ARW", start.clone()), 1);
        let mut edited = start;
        edited["exposure"] = serde_json::json!(0.5);
        assert_eq!(fit("edited.ARW", edited), 0);
    }

    fn styled_sidecar(sidecar: &Path) {
        let base = serde_json::json!({ "exposure": 0.5, "contrast": 3, "shadows": 0 });
        let result = serde_json::json!({ "exposure": 0.5, "contrast": 40, "shadows": 30 });
        let entry = |id: &str, adjustments: serde_json::Value| {
            serde_json::json!({
                "presetId": id, "name": id, "amount": 100, "adjustments": adjustments
            })
        };
        let entries = [
            entry(
                "one",
                serde_json::json!({ "contrast": 40, "activeTools": {} }),
            ),
            entry("two", serde_json::json!({ "contrast": 40, "shadows": 30 })),
        ];
        let document = serde_json::json!({
            "version": 1,
            "rating": 2,
            "adjustments": result,
            "appliedPreset": {
                "id": "two", "name": "two", "amount": 100,
                "adjustmentsHash": format!("sha256-v1:{}", "a".repeat(64)),
                "stack": {
                    "version": 1, "base": base, "entries": entries,
                    "overrides": [], "result": result
                }
            }
        });
        fs::write(sidecar, document.to_string()).unwrap();
    }

    fn styles_of(sidecar: &Path) -> Vec<String> {
        let disk: serde_json::Value = serde_json::from_slice(&fs::read(sidecar).unwrap()).unwrap();
        let entries = disk["appliedPreset"]["stack"]["entries"].as_array();
        let ids = entries.into_iter().flatten();
        ids.map(|entry| entry["presetId"].as_str().unwrap().to_string())
            .collect()
    }

    #[test]
    fn a_paste_takes_the_styles_it_wrote_over_off_the_list() {
        let shot = camera_rated("4");
        let settings = AppSettings::default();
        let paste = |adjustments: serde_json::Value, drops_styles| {
            let mut step = super::super::StepName::new(None, None, None);
            step.drops_styles = drops_styles;
            let path = path_str(&shot.raw);
            super::super::apply_adjustments_to_path(
                &path,
                &adjustments,
                false,
                &settings,
                None,
                &step,
            )
            .unwrap();
            styles_of(&shot.sidecar)
        };
        let contrast = || serde_json::json!({ "contrast": 7 });

        styled_sidecar(&shot.sidecar);
        assert_eq!(paste(contrast(), false), ["one", "two"]);
        assert_eq!(
            paste(serde_json::json!({ "exposure": 1 }), true),
            ["one", "two"]
        );
        assert_eq!(paste(contrast(), true), ["two"]);
        let disk: serde_json::Value =
            serde_json::from_slice(&fs::read(&shot.sidecar).unwrap()).unwrap();
        assert_eq!(disk["rating"], 2);
        assert_eq!(disk["adjustments"]["contrast"], 7);
        assert_eq!(disk["adjustments"]["shadows"], 30);

        let both = serde_json::json!({ "contrast": 7, "shadows": 0 });
        assert!(paste(both, true).is_empty());
        let disk: serde_json::Value =
            serde_json::from_slice(&fs::read(&shot.sidecar).unwrap()).unwrap();
        assert!(disk["appliedPreset"].is_null());
    }

    #[test]
    fn an_xmp_import_takes_the_styles_it_wrote_over_off_the_list() {
        let shot = camera_rated("4");
        styled_sidecar(&shot.sidecar);
        let packet = |settings: &str| {
            format!(
                r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description xmlns:crs="http://ns.adobe.com/camera-raw-settings/1.0/" {settings}/></rdf:RDF></x:xmpmeta>"#
            )
        };
        let import = |settings: &str| {
            let raw = path_str(&shot.raw);
            fs::write(&shot.xmp, packet(settings)).unwrap();
            import_xmp_adjustments_to_sidecar(&raw, &shot.xmp, None).unwrap();
            styles_of(&shot.sidecar)
        };
        assert_eq!(import(r#"crs:Exposure2012="+1.00""#), ["one", "two"]);
        assert!(import(r#"crs:Contrast2012="+7" crs:Shadows2012="+5""#).is_empty());
    }

    #[test]
    fn reset_clears_applied_preset_in_the_same_transaction_and_keeps_other_owned_fields() {
        let shot = camera_rated("4");
        let raw_path = path_str(&shot.raw);
        let settings = AppSettings::default();
        fs::write(
            &shot.sidecar,
            serde_json::to_vec_pretty(&serde_json::json!({
                "version": 1,
                "rating": 2,
                "adjustments": { "exposure": 1.5 },
                "appliedPreset": { "id": "style-1", "name": "Warm" },
                "stack": { "id": "stack-1", "position": 0 }
            }))
            .unwrap(),
        )
        .unwrap();

        super::super::reset_adjustments_for_path(&raw_path, true, &settings, None).unwrap();

        let disk: serde_json::Value =
            serde_json::from_slice(&fs::read(&shot.sidecar).unwrap()).unwrap();
        assert_eq!(disk["rating"], 2);
        assert_eq!(disk["adjustments"]["exposure"], 0.0);
        assert_eq!(disk["appliedPreset"], serde_json::Value::Null);
        assert_eq!(
            disk["stack"],
            serde_json::json!({ "id": "stack-1", "position": 0 })
        );
    }

    #[test]
    fn flag_is_stored_next_to_the_rating() {
        let shot = camera_rated("4");
        set_rating(&shot.raw, 3, None);
        set_flag(&shot.raw, Some(ImageFlag::Pick), None);

        let json = fs::read_to_string(&shot.sidecar).unwrap();
        assert!(json.contains(r#""flag": "pick""#), "{json}");
        let saved = load_sidecar(&shot.sidecar);
        assert_eq!(saved.rating, 3);
        assert_eq!(saved.flag, Some(ImageFlag::Pick));
        assert_eq!(
            shown(&shot.raw, &shot.sidecar, false),
            (3, Some(ImageFlag::Pick))
        );

        set_flag(&shot.raw, Some(ImageFlag::Reject), None);
        assert_eq!(load_sidecar(&shot.sidecar).flag, Some(ImageFlag::Reject));
        assert_eq!(
            load_sidecar(&shot.sidecar).rating,
            3,
            "a reject keeps the stars"
        );

        set_flag(&shot.raw, None, None);
        let json = fs::read_to_string(&shot.sidecar).unwrap();
        assert!(!json.contains(r#""flag":"#), "{json}");
        assert!(json.contains(r#""flag_is_explicit": true"#), "{json}");
        assert_eq!(shown(&shot.raw, &shot.sidecar, false), (3, None));
    }

    #[test]
    fn untouched_sidecars_get_no_flag_fields() {
        let json = serde_json::to_string(&ImageMetadata::default()).unwrap();
        assert!(!json.contains("flag"), "{json}");

        // Tags and ratings written by other commands don't add them either.
        let shot = camera_rated("4");
        set_rating(&shot.raw, 2, None);
        assert!(!fs::read_to_string(&shot.sidecar).unwrap().contains("flag"));
    }

    #[test]
    fn unknown_flag_values_read_as_unflagged() {
        let shot = camera_rated("4");
        for flag in [r#""maybe""#, "7", "null", r#"{"a":1}"#, r#""PICK""#] {
            fs::write(
                &shot.sidecar,
                format!(
                    r#"{{"version":1,"rating":2,"flag":{flag},"adjustments":{{"exposure":0.5}}}}"#
                ),
            )
            .unwrap();
            let saved = load_sidecar(&shot.sidecar);
            assert_eq!(saved.flag, None, "{flag}");
            assert_eq!(
                saved.rating, 2,
                "{flag}: the rest of the sidecar still loads"
            );
            assert_eq!(saved.adjustments["exposure"], serde_json::json!(0.5));
        }
    }

    #[test]
    fn flag_writes_keep_the_rest_of_the_sidecar() {
        let shot = camera_rated("4");
        fs::write(
            &shot.sidecar,
            r#"{"version":1,"rating":5,"adjustments":{"exposure":1.25},"tags":["user:keep"]}"#,
        )
        .unwrap();
        set_flag(&shot.raw, Some(ImageFlag::Pick), None);

        let saved = load_sidecar(&shot.sidecar);
        assert_eq!(saved.adjustments["exposure"], serde_json::json!(1.25));
        assert_eq!(saved.legacy_tags(), Some(vec!["user:keep".to_string()]));
        assert_eq!(saved.rating, 5);
        let leftovers: Vec<_> = fs::read_dir(shot.dir.path())
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");
    }

    #[test]
    fn card_mode_refuses_flag_writes() {
        let f = folders();
        let _mode = CardMode::on(&f.card);
        let before = snapshot(&f.card);

        let card_image = f.dcim.join("IMG_0001.jpg");
        for paths in [
            vec![path_str(&card_image)],
            vec![format!("{}?vc=abc123", path_str(&card_image))],
            // One card path refuses the whole batch, so a selection is never half-flagged.
            vec![
                path_str(&f.library.join("IMG_0001.jpg")),
                path_str(&card_image),
            ],
        ] {
            let error = update_metadata(&paths, Some(true), |m| {
                apply_user_flag(m, Some(ImageFlag::Reject))
            })
            .unwrap_err();
            assert_eq!(error, CARD_READ_ONLY_ERROR);
        }
        assert_eq!(snapshot(&f.card), before);
        assert_eq!(
            load_sidecar(&f.library.join("IMG_0001.jpg.rrdata")).flag,
            None
        );

        set_flag(
            &f.library.join("IMG_0001.jpg"),
            Some(ImageFlag::Pick),
            Some(true),
        );
        assert_eq!(
            load_sidecar(&f.library.join("IMG_0001.jpg.rrdata")).flag,
            Some(ImageFlag::Pick)
        );
    }

    #[test]
    fn reject_round_trips_through_xmp_rating() {
        let shot = camera_rated("4");
        set_rating(&shot.raw, 3, Some(true));
        assert_eq!(xmp_rating(&shot.xmp), "3");

        set_flag(&shot.raw, Some(ImageFlag::Reject), Some(true));
        assert_eq!(xmp_rating(&shot.xmp), "-1");
        assert_eq!(load_sidecar(&shot.sidecar).rating, 3);

        // A pick is RapidRoom-only; the .xmp keeps the stars.
        set_flag(&shot.raw, Some(ImageFlag::Pick), Some(true));
        assert_eq!(xmp_rating(&shot.xmp), "3");

        set_flag(&shot.raw, Some(ImageFlag::Reject), Some(true));
        set_flag(&shot.raw, None, Some(true));
        assert_eq!(xmp_rating(&shot.xmp), "3", "unflagging restores the stars");
    }

    #[test]
    fn reject_from_another_app_is_read_from_xmp() {
        let shot = camera_rated("4");
        fs::write(&shot.xmp, xmp_packet("-1")).unwrap();

        assert_eq!(
            shown(&shot.raw, &shot.sidecar, false),
            (4, None),
            "XMP sync off"
        );
        assert_eq!(
            shown(&shot.raw, &shot.sidecar, true),
            (4, Some(ImageFlag::Reject)),
            "the camera's stars still show; -1 is not a star rating"
        );
        assert_eq!(load_sidecar(&shot.sidecar).flag, Some(ImageFlag::Reject));
    }

    #[test]
    fn removed_reject_does_not_come_back_from_xmp() {
        let shot = camera_rated("4");
        fs::write(&shot.xmp, xmp_packet("-1")).unwrap();
        assert_eq!(
            shown(&shot.raw, &shot.sidecar, true).1,
            Some(ImageFlag::Reject)
        );

        // Unflagged with XMP sync off, so the .xmp still says -1.
        set_flag(&shot.raw, None, None);
        assert_eq!(xmp_rating(&shot.xmp), "-1");
        assert_eq!(shown(&shot.raw, &shot.sidecar, true), (4, None));

        // Same for a reject cleared by giving the photo stars.
        let shot = camera_rated("4");
        fs::write(&shot.xmp, xmp_packet("-1")).unwrap();
        assert_eq!(
            shown(&shot.raw, &shot.sidecar, true).1,
            Some(ImageFlag::Reject)
        );
        set_rating(&shot.raw, 2, None);
        assert_eq!(shown(&shot.raw, &shot.sidecar, true), (2, None));
    }

    #[test]
    fn stars_clear_a_reject_but_zero_stars_do_not() {
        let shot = camera_rated("4");
        set_flag(&shot.raw, Some(ImageFlag::Reject), Some(true));
        set_rating(&shot.raw, 0, Some(true));
        assert_eq!(
            shown(&shot.raw, &shot.sidecar, true),
            (0, Some(ImageFlag::Reject))
        );
        assert_eq!(xmp_rating(&shot.xmp), "-1");

        set_rating(&shot.raw, 5, Some(true));
        assert_eq!(shown(&shot.raw, &shot.sidecar, true), (5, None));
        assert_eq!(xmp_rating(&shot.xmp), "5");
    }

    #[test]
    fn a_virtual_copy_never_rejects_the_original() {
        let shot = camera_rated("4");
        let copy = format!("{}?vc=abc123", path_str(&shot.raw));
        let copy_sidecar = shot.dir.path().join("DSC00001.ARW.abc123.rrdata");

        update_metadata(std::slice::from_ref(&copy), Some(true), |m| {
            apply_user_flag(m, Some(ImageFlag::Reject))
        })
        .unwrap();
        assert_eq!(load_sidecar(&copy_sidecar).flag, Some(ImageFlag::Reject));
        assert!(!shot.xmp.exists());
        assert_eq!(shown(&shot.raw, &shot.sidecar, true).1, None);

        // The original's reject isn't undone by writes from the copy...
        set_flag(&shot.raw, Some(ImageFlag::Reject), Some(true));
        update_metadata(std::slice::from_ref(&copy), Some(true), |m| {
            apply_user_flag(m, None);
            apply_user_rating(m, 3);
        })
        .unwrap();
        assert_eq!(xmp_rating(&shot.xmp), "-1");
        assert_eq!(
            shown(&shot.raw, &shot.sidecar, true).1,
            Some(ImageFlag::Reject)
        );

        // ...and isn't copied onto a copy that was never flagged.
        let fresh_copy_sidecar = shot.dir.path().join("DSC00001.ARW.def456.rrdata");
        assert_eq!(shown(&shot.raw, &fresh_copy_sidecar, true).1, None);
        assert!(load_sidecar(&fresh_copy_sidecar).flag.is_none());
    }

    #[test]
    fn lightroom_reject_imports_as_a_reject_flag() {
        let shot = camera_rated("4");
        let lr_xmp = shot.dir.path().join("lightroom.xmp");
        fs::write(
            &lr_xmp,
            r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description rdf:about="" xmlns:xmp="http://ns.adobe.com/xap/1.0/" xmp:Rating="-1"/></rdf:RDF></x:xmpmeta>"#,
        )
        .unwrap();

        let imported =
            import_xmp_adjustments_to_sidecar(&path_str(&shot.raw), &lr_xmp, None).unwrap();
        assert_eq!(imported.metadata.flag, Some(ImageFlag::Reject));
        assert!(
            !imported.metadata.rating_is_explicit,
            "-1 is not a star rating"
        );
        assert_eq!(
            shown(&shot.raw, &shot.sidecar, false),
            (4, Some(ImageFlag::Reject))
        );
    }
}

#[cfg(test)]
mod lens_policy_version_tests {
    use super::{import_xmp_adjustments_to_sidecar_with_draft, normalize_lens_policy_version};
    use crate::app::settings::AppSettings;
    use crate::metadata::sidecar::ImageMetadata;
    use serde_json::Value;

    #[test]
    fn first_tone_import_uses_fresh_policy_but_saved_and_explicit_lens_recipes_keep_their_policy() {
        for (enabled, saved, explicit_lens) in [
            (true, false, false),
            (false, false, false),
            (true, true, false),
            (true, false, true),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let raw = dir.path().join("photo.ARW");
            let sidecar = dir.path().join("photo.ARW.rrdata");
            let xmp = dir.path().join("photo.xmp");
            let bytes =
                crate::metadata::exif_processing::rating_samples::sony_arw(true, Some("4"), None);
            std::fs::write(&raw, &bytes).unwrap();
            if saved {
                let saved_recipe = ImageMetadata {
                    adjustments: serde_json::json!({"lensCorrectionMode":"manual","contrast":20}),
                    ..Default::default()
                };
                std::fs::write(&sidecar, serde_json::to_vec(&saved_recipe).unwrap()).unwrap();
                let restored = crate::metadata::sidecar::load_sidecar(&sidecar);
                assert_eq!(restored.adjustments, saved_recipe.adjustments);
            }
            let lens = if explicit_lens {
                r#"crs:LensProfileEnable="1""#
            } else {
                ""
            };
            std::fs::write(&xmp, format!(r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description xmlns:crs="http://ns.adobe.com/camera-raw-settings/1.0/" crs:Exposure2012="+1.25" {lens}/></rdf:RDF></x:xmpmeta>"#)).unwrap();
            let settings = AppSettings {
                develop_defaults: crate::adjustments::develop_defaults::DevelopDefaultsSettings {
                    auto_lens_correction: enabled,
                    ..Default::default()
                },
                ..Default::default()
            };
            let result = import_xmp_adjustments_to_sidecar_with_draft(
                raw.to_str().unwrap(),
                &xmp,
                None,
                None,
                &settings,
            )
            .unwrap();
            assert_eq!(std::fs::read(&raw).unwrap(), bytes);
            let recipe = result.metadata.adjustments;
            if saved {
                assert_eq!(recipe["lensCorrectionMode"], "manual");
                assert_eq!(recipe["contrast"], 20);
                assert!(recipe.get("cameraLensCorrectionVersion").is_none());
            } else if explicit_lens || enabled {
                assert_eq!(recipe["lensCorrectionMode"], "auto");
                assert_eq!(recipe["cameraLensCorrectionVersion"], 3);
            } else {
                assert!(recipe.get("lensCorrectionMode").is_none());
                assert!(recipe.get("cameraLensCorrectionVersion").is_none());
            }
        }
    }

    #[test]
    fn batch_merge_matches_the_shared_legacy_camera_policy_contract() {
        let contract: Value = serde_json::from_str(include_str!(
            "../../../../rapidroom/validation/lens-policy-version-cases.json"
        ))
        .unwrap();
        for case in contract["cases"].as_array().unwrap() {
            let mut merged = case["target"].clone();
            merged
                .as_object_mut()
                .unwrap()
                .extend(case["source"].as_object().unwrap().clone());
            let mut ordinary = merged.clone();
            ordinary
                .as_object_mut()
                .unwrap()
                .remove("cameraLensCorrectionVersion");
            normalize_lens_policy_version(
                &case["target"],
                &case["source"],
                &mut merged,
                case["amount"].as_f64().unwrap(),
            );
            if case["expected_version"].is_null() {
                assert!(
                    merged.get("cameraLensCorrectionVersion").is_none(),
                    "{}",
                    case["name"]
                );
            } else {
                assert_eq!(
                    merged["cameraLensCorrectionVersion"], case["expected_version"],
                    "{}",
                    case["name"]
                );
            }
            merged
                .as_object_mut()
                .unwrap()
                .remove("cameraLensCorrectionVersion");
            assert_eq!(
                merged, ordinary,
                "Version normalization changed numeric/control payload: {}",
                case["name"]
            );
        }
    }
}

#[cfg(test)]
mod photo_stack_virtual_copy_tests {
    use super::*;
    use crate::library::file_ops::card_mode_test_support::{CardMode, folders};
    use crate::library::file_ops::duplicate_file_on_disk;

    #[test]
    fn duplicate_copies_edits_but_never_joins_the_source_stack() {
        let _mode = CardMode::off();
        let f = folders();
        let a = f.library.join("one.jpg");
        let b = f.library.join("two.jpg");
        fs::write(&a, b"fixture").unwrap();
        fs::write(&b, b"fixture").unwrap();
        crate::library::photo_stacks::edit_photo_stack_on_disk(
            vec![
                a.to_string_lossy().into_owned(),
                b.to_string_lossy().into_owned(),
            ],
            crate::library::photo_stacks::StackAction::Stack,
        )
        .unwrap();
        let (_, sidecar) = parse_virtual_path(&a.to_string_lossy());
        update_sidecar(&sidecar, |m| {
            m.rating = 4;
            m.adjustments = serde_json::json!({"exposure":1.25});
        })
        .unwrap();
        let before = fs::read(&sidecar).unwrap();
        let copy = duplicate_file_on_disk(a.to_str().unwrap()).unwrap();
        let (_, destination) = parse_virtual_path(&copy);
        let value: Value = serde_json::from_slice(&fs::read(destination).unwrap()).unwrap();
        assert!(value.get("stack").is_none());
        assert_eq!(value["rating"], 4);
        assert_eq!(value["adjustments"]["exposure"], 1.25);
        assert_eq!(fs::read(sidecar).unwrap(), before);
        assert_eq!(fs::read(copy).unwrap(), b"fixture");
    }

    #[cfg(unix)]
    #[test]
    fn no_duplicate_without_edits_that_cannot_be_read() {
        use std::os::unix::fs::PermissionsExt;
        let _mode = CardMode::off();
        let f = folders();
        let photo = f.library.join("one.jpg");
        let sidecar = f.library.join("one.jpg.rrdata");
        fs::write(&photo, b"fixture").unwrap();
        fs::write(&sidecar, r#"{"version":2,"rating":4}"#).unwrap();
        fs::set_permissions(&sidecar, fs::Permissions::from_mode(0o000)).unwrap();
        assert!(duplicate_file_on_disk(photo.to_str().unwrap()).is_err());
        for name in ["one_copy.jpg", "one_copy.jpg.rrdata"] {
            assert!(!f.library.join(name).exists(), "{name}");
        }
    }

    #[test]
    fn creating_virtual_copy_clears_stack_but_preserves_other_metadata() {
        let _mode = CardMode::off();
        let f = folders();
        let a = f.library.join("one.jpg");
        let b = f.library.join("two.jpg");
        fs::write(&a, b"fixture").unwrap();
        fs::write(&b, b"fixture").unwrap();
        let paths: Vec<String> = [&a, &b]
            .iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect();
        crate::library::photo_stacks::edit_photo_stack_on_disk(
            paths.clone(),
            crate::library::photo_stacks::StackAction::Stack,
        )
        .unwrap();
        let (_, source_sidecar) = parse_virtual_path(&paths[0]);
        let mut value: Value =
            serde_json::from_str(&fs::read_to_string(&source_sidecar).unwrap()).unwrap();
        value["adjustments"] = serde_json::json!({"exposure":1.25});
        value["futureField"] = serde_json::json!({"preserved":true});
        fs::write(&source_sidecar, serde_json::to_vec(&value).unwrap()).unwrap();
        let copy = create_virtual_copy_on_disk(&paths[0]).unwrap();
        let (_, copied_sidecar) = parse_virtual_path(&copy);
        let copied: Value =
            serde_json::from_str(&fs::read_to_string(&copied_sidecar).unwrap()).unwrap();
        assert!(copied.get("stack").is_none());
        assert_eq!(copied["adjustments"], value["adjustments"]);
        assert_eq!(copied["futureField"], value["futureField"]);
        assert!(
            crate::metadata::sidecar::load_sidecar(&source_sidecar)
                .stack
                .is_some()
        );
    }

    #[test]
    fn a_sidecar_that_can_not_be_written_whole_is_not_left_behind() {
        let dir = tempfile::tempdir().unwrap();
        let sidecar = dir.path().join("one.jpg.rrdata");
        fs::write(&sidecar, b"").unwrap();
        // Opened only for reading, so that every write fails, as on a full disk.
        let file = fs::File::open(&sidecar).unwrap();
        assert!(super::fill_or_remove(&sidecar, file, b"{}").is_err());
        assert!(!sidecar.exists());
        super::create_sidecar(&sidecar, b"{}").unwrap();
        let again = super::create_sidecar(&sidecar, b"other").unwrap_err();
        assert_eq!(again.kind(), std::io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&sidecar).unwrap(), b"{}");
    }

    #[test]
    fn a_photo_that_was_moved_away_gets_no_virtual_copy() {
        let _mode = CardMode::off();
        let f = folders();
        let photo = f.library.join("gone.jpg");
        assert!(create_virtual_copy_on_disk(photo.to_str().unwrap()).is_err());
        assert!(!f.library.join("gone.jpg.rrdata").exists());
    }

    #[test]
    fn a_virtual_copy_can_be_copied_when_the_originals_sidecar_is_damaged() {
        let _mode = CardMode::off();
        let f = folders();
        let photo = f.library.join("one.jpg");
        fs::write(&photo, b"fixture").unwrap();
        let first = create_virtual_copy_on_disk(photo.to_str().unwrap()).unwrap();
        let (_, original) = parse_virtual_path(&photo.to_string_lossy());
        fs::write(&original, b"{damaged").unwrap();
        let second = create_virtual_copy_on_disk(&first).unwrap();
        assert_ne!(first, second);
        assert!(parse_virtual_path(&second).1.is_file());
        assert_eq!(fs::read(&original).unwrap(), b"{damaged");
    }

    #[test]
    fn whole_stack_metadata_keeps_virtual_paths_in_single_and_mixed_selections() {
        let _mode = CardMode::off();
        let f = folders();
        let a = f.library.join("one.jpg");
        let b = f.library.join("two.jpg");
        fs::write(&a, b"fixture").unwrap();
        fs::write(&b, b"fixture").unwrap();
        let paths: Vec<String> = [&a, &b]
            .iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect();
        crate::library::photo_stacks::edit_photo_stack_on_disk(
            paths.clone(),
            crate::library::photo_stacks::StackAction::Stack,
        )
        .unwrap();
        let copy = create_virtual_copy_on_disk(&paths[0]).unwrap();
        let only_copy =
            crate::library::photo_stacks::metadata_paths(std::slice::from_ref(&copy)).unwrap();
        assert_eq!(only_copy, vec![copy.clone()]);
        update_metadata(&only_copy, None, |meta| apply_user_rating(meta, 3)).unwrap();
        update_metadata(&only_copy, None, |meta| {
            apply_user_flag(meta, Some(ImageFlag::Pick))
        })
        .unwrap();
        let (_, sidecar) = parse_virtual_path(&copy);
        let saved = crate::metadata::sidecar::load_sidecar(&sidecar);
        assert_eq!(saved.rating, 3);
        assert_eq!(saved.flag, Some(ImageFlag::Pick));
        let mixed = crate::library::photo_stacks::metadata_paths(&[copy.clone(), paths[0].clone()])
            .unwrap();
        assert_eq!(mixed.len(), 3);
        assert!(mixed.contains(&copy));
        assert!(mixed.contains(&paths[1]));
        update_metadata(&mixed, None, |meta| apply_user_rating(meta, 4)).unwrap();
        update_metadata(&mixed, None, |meta| {
            apply_user_flag(meta, Some(ImageFlag::Reject))
        })
        .unwrap();
        for path in mixed {
            let (_, sidecar) = parse_virtual_path(&path);
            let meta = crate::metadata::sidecar::load_sidecar(&sidecar);
            assert_eq!(meta.rating, 4);
            assert_eq!(meta.flag, Some(ImageFlag::Reject));
        }
    }
}

#[cfg(test)]
mod explicit_auto_lens_readonly_tests {
    use super::*;

    #[test]
    fn explicit_lens_resolution_never_writes_the_saved_recipe_or_source() {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("photo.png");
        image::RgbImage::from_pixel(2, 1, image::Rgb([30, 60, 90]))
            .save(&source)
            .unwrap();
        let (_, sidecar) = parse_virtual_path(source.to_str().unwrap());
        let metadata = ImageMetadata {
            adjustments: serde_json::json!({"exposure":0.7,"lensDistortionAmount":37}),
            ..Default::default()
        };
        std::fs::write(&sidecar, serde_json::to_vec(&metadata).unwrap()).unwrap();
        let source_bytes = std::fs::read(&source).unwrap();
        let saved = std::fs::read(&sidecar).unwrap();
        let source_modified = source.metadata().unwrap().modified().unwrap();
        let sidecar_modified = sidecar.metadata().unwrap().modified().unwrap();
        let patch = resolve_auto_lens_query(&source, &sidecar, None, false).adjustments;
        assert_eq!(patch["lensCorrectionMode"], "auto");
        assert_eq!(patch["cameraLensCorrectionVersion"], 3);
        assert!(patch.get("exposure").is_none());
        assert!(patch.get("lensDistortionAmount").is_none());
        assert_eq!(std::fs::read(&source).unwrap(), source_bytes);
        assert_eq!(std::fs::read(&sidecar).unwrap(), saved);
        assert_eq!(
            source.metadata().unwrap().modified().unwrap(),
            source_modified
        );
        assert_eq!(
            sidecar.metadata().unwrap().modified().unwrap(),
            sidecar_modified
        );
    }

    #[test]
    fn query_default_lens_output_matches_existing_policy_without_healing_its_input() {
        let directory = tempfile::tempdir().unwrap();
        for exif in [
            serde_json::json!({"Make":"Canon","LensModel":"test","LongField":"z".repeat(900)}),
            Value::Null,
        ] {
            let old = directory.path().join("old.ARW");
            let new = directory.path().join("new.ARW");
            std::fs::write(&old, b"fixture").unwrap();
            std::fs::write(&new, b"fixture").unwrap();
            let (_, old_side) = parse_virtual_path(old.to_str().unwrap());
            let (_, new_side) = parse_virtual_path(new.to_str().unwrap());
            let bytes = serde_json::to_vec(&serde_json::json!({"version":1,"rating":0,"adjustments":{"exposure":0.7},"exif":exif,"future":"preserve"})).unwrap();
            serde_json::from_slice::<ImageMetadata>(&bytes).unwrap();
            std::fs::write(&old_side, &bytes).unwrap();
            std::fs::write(&new_side, &bytes).unwrap();
            let legacy = crate::metadata::exif_processing::get_rrexif_path(&new);
            std::fs::write(&legacy, r#"{"Make":"Legacy"}"#).unwrap();
            let old_legacy = crate::metadata::exif_processing::get_rrexif_path(&old);
            std::fs::write(&old_legacy, r#"{"Make":"Legacy"}"#).unwrap();
            let modified = new_side.metadata().unwrap().modified().unwrap();
            let legacy_modified = legacy.metadata().unwrap().modified().unwrap();
            let mut expected = ImageMetadata::default();
            apply_default_raw_lens_policy(
                &mut expected,
                &old,
                &old_side,
                &AppSettings {
                    develop_defaults:
                        crate::adjustments::develop_defaults::DevelopDefaultsSettings {
                            auto_lens_correction: true,
                            ..Default::default()
                        },
                    ..Default::default()
                },
                None,
            );
            let actual = resolve_auto_lens_query(&new, &new_side, None, true);
            assert_eq!(actual.adjustments, expected.adjustments);
            assert_eq!(std::fs::read(&new_side).unwrap(), bytes);
            assert_eq!(new_side.metadata().unwrap().modified().unwrap(), modified);
            assert_eq!(std::fs::read(&legacy).unwrap(), br#"{"Make":"Legacy"}"#);
            assert_eq!(
                legacy.metadata().unwrap().modified().unwrap(),
                legacy_modified
            );
        }
    }
}

#[cfg(test)]
mod unreadable_sidecar_tests {
    use super::*;

    fn photo(dir: &Path) -> (PathBuf, PathBuf) {
        let source = dir.join("photo.jpg");
        fs::write(&source, b"not a real image").unwrap();
        let (_, sidecar) = parse_virtual_path(source.to_str().unwrap());
        (source, sidecar)
    }

    #[test]
    fn legacy_sidecar_without_version_or_rating_keeps_its_recipe_through_open_and_exif_refresh() {
        let dir = tempfile::tempdir().unwrap();
        let (source, sidecar) = photo(dir.path());
        fs::write(
            &sidecar,
            r#"{"adjustments":{"exposure":0.4,"contrast":12},"unknown":{"keep":true}}"#,
        )
        .unwrap();
        let before = fs::read(&sidecar).unwrap();
        let opened = crate::metadata::sidecar::load_sidecar_with_exif(&sidecar, &source);
        assert_eq!(opened.adjustments["exposure"], 0.4);
        assert_eq!(fs::read(&sidecar).unwrap(), before, "opening never writes");
        let exif = std::collections::HashMap::from([("Make".to_string(), "SONY".to_string())]);
        update_sidecar(&sidecar, |metadata| metadata.exif = Some(exif.clone())).unwrap();
        let saved: Value = serde_json::from_slice(&fs::read(&sidecar).unwrap()).unwrap();
        assert_eq!(saved["adjustments"]["exposure"], 0.4);
        assert_eq!(saved["adjustments"]["contrast"], 12);
        assert_eq!(saved["exif"]["Make"], "SONY");
        assert_eq!(saved["version"], crate::metadata::sidecar::SIDECAR_VERSION);
        assert_eq!(saved["rating"], 0);
        assert_eq!(saved["unknown"], serde_json::json!({"keep":true}));
    }

    #[test]
    fn write_before_first_read_preserves_unreadable_sidecars() {
        let dir = tempfile::tempdir().unwrap();
        for (index, bytes) in [
            br#"{"adjustments":{"exposure":1},"exif":{"Make":5}}"#.as_slice(),
            br#"{"adjustments": {"exposure": 1}, "#.as_slice(),
            b"[1,2,3]".as_slice(),
            &[0xff, 0xfe, 0x7b],
        ]
        .into_iter()
        .enumerate()
        {
            let sidecar = dir.path().join(format!("unopened-{index}.jpg.rrdata"));
            fs::write(&sidecar, bytes).unwrap();
            assert!(set_sidecar_flag_for_test(&sidecar).is_err());
            assert_eq!(fs::read(&sidecar).unwrap(), bytes);
        }
    }

    #[test]
    fn unreadable_sidecar_is_never_overwritten_until_its_bytes_change() {
        let dir = tempfile::tempdir().unwrap();
        let (source, sidecar) = photo(dir.path());
        for bytes in [
            br#"{"adjustments":{"exposure":1},"exif":{"Make":5}}"#.as_slice(),
            br#"{ "adjustments": {"exposure": 1}, "#.as_slice(),
            b"[1,2,3]".as_slice(),
            &[0xff, 0xfe, 0x7b],
        ] {
            fs::write(&sidecar, bytes).unwrap();
            let loaded = crate::metadata::sidecar::load_sidecar_with_exif(&sidecar, &source);
            assert!(loaded.adjustments.is_null(), "reads fall back to defaults");
            assert!(update_sidecar(&sidecar, |m| m.rating = 3).is_err());
            assert!(set_sidecar_flag_for_test(&sidecar).is_err());
            assert_eq!(fs::read(&sidecar).unwrap(), bytes, "original bytes kept");
            fs::write(
                &sidecar,
                r#"{"version":1,"rating":0,"adjustments":{"exposure":2}}"#,
            )
            .unwrap();
            assert!(update_sidecar(&sidecar, |m| m.rating = 3).is_ok());
            assert_eq!(crate::metadata::sidecar::load_sidecar(&sidecar).rating, 3);
        }
    }

    fn set_sidecar_flag_for_test(sidecar: &Path) -> std::io::Result<()> {
        let _guard = lock_sidecar(sidecar)?;
        write_file_atomic_unmerged(sidecar, b"{}")
    }

    #[test]
    fn a_blank_sidecar_is_ordinary_defaults_and_stays_writable() {
        let dir = tempfile::tempdir().unwrap();
        let (_, sidecar) = photo(dir.path());
        fs::write(&sidecar, "  \n").unwrap();
        assert!(
            crate::metadata::sidecar::load_sidecar(&sidecar)
                .adjustments
                .is_null()
        );
        assert!(update_sidecar(&sidecar, |m| m.rating = 2).is_ok());
    }
}

#[test]
fn lightroom_uuid_sidecars_list_under_their_source_photo() {
    use crate::library::sidecars::parse_sidecar_name;
    let uuid = "0f8fad5b-d9cb-469f-a165-70867728950e";
    let imported = format!("trip.v2.ARW.{uuid}.rrdata");

    assert_eq!(
        parse_sidecar_name(&imported),
        Some(("trip.v2.ARW", Some(uuid)))
    );
    assert_eq!(
        parse_sidecar_name("trip.v2.ARW.abc123.rrdata"),
        Some(("trip.v2.ARW", Some("abc123")))
    );
    assert_eq!(
        parse_sidecar_name("trip.v2.ARW.jpg.rrdata"),
        Some(("trip.v2.ARW.jpg", None))
    );
}

#[path = "rapidroom_outside_change_tests.rs"]
mod outside_change_tests;

#[cfg(test)]
mod color_fit {
    use super::super::paste_adjustments;
    use crate::app::settings::AppSettings;
    use crate::metadata::sidecar::ImageMetadata;
    use crate::render::rapidroom_color_fit::color_fit_version;
    use serde_json::{Value, json};
    use std::path::Path;

    fn pasted(target: Value, source: Value) -> Value {
        let mut metadata = ImageMetadata {
            adjustments: target,
            ..Default::default()
        };
        let raw = Path::new("/photos/a.ARW");
        let sidecar = Path::new("/photos/a.ARW.rrdata");
        paste_adjustments(
            &mut metadata,
            &source,
            (raw, sidecar),
            None,
            &AppSettings::default(),
            None,
        );
        metadata.adjustments
    }

    /// #1172: the picture of a photo must not change through settings of another one.
    #[test]
    fn a_paste_never_moves_the_mark_for_strong_colours() {
        let older = || json!({ "baselineExposure": true, "exposure": 1.0 });
        let from_new = pasted(older(), json!({ "contrast": 10, "colorFitVersion": 1 }));
        assert_eq!(from_new["contrast"], 10);
        assert_eq!(color_fit_version(&from_new), 0);
        let from_old = pasted(Value::Null, json!({ "contrast": 10, "colorFitVersion": 0 }));
        assert_eq!(from_old["contrast"], 10);
        assert_eq!(color_fit_version(&from_old), 1);
    }
    /// #1340: the eyes of pasted values come along, those of other tools stay as they are.
    #[test]
    fn a_paste_merges_the_eyes_of_its_values_into_those_of_the_photo() {
        let eyes = |target: Value, eyes: Value| {
            pasted(target, json!({ "contrast": 10, "activeTools": eyes }))["activeTools"].clone()
        };
        let own = || json!({ "activeTools": { "grain": false, "vignette": false, "hue": true } });
        assert_eq!(
            eyes(
                own(),
                json!({ "vignette": true, "basic": true, "lut": false })
            ),
            json!({ "grain": false, "vignette": true, "hue": true, "lut": false })
        );
        // Nothing to change, nothing written; a broken value changes nothing either.
        assert_eq!(
            eyes(own(), json!({ "hue": true, "fog": "no" })),
            own()["activeTools"]
        );
        assert_eq!(
            eyes(json!({ "exposure": 1.0 }), json!({ "basic": true })),
            Value::Null
        );
        // An edit from before the eyes of single tools.
        let older = || json!({ "sectionVisibility": { "curves": false, "effects": true } });
        assert_eq!(eyes(older(), json!({ "basic": true })), Value::Null);
        assert_eq!(
            eyes(older(), json!({ "lut": false })),
            json!({ "curves": false, "lut": false })
        );
        assert_eq!(eyes(older(), json!({ "curves": true }))["curves"], true);
        let untouched = pasted(own(), json!({ "contrast": 10 }));
        assert_eq!(untouched["activeTools"], own()["activeTools"]);
    }

    /// #1340: an eye that a paste brings is the photo's own, and not a value of a Style that stays.
    #[test]
    fn pasted_eyes_do_not_go_into_the_base_of_the_styles_that_stay() {
        let entry = |id: &str, adjustments: Value| json!({ "presetId": id, "name": id, "amount": 100, "adjustments": adjustments });
        let record = json!({
            "id": "two", "name": "two", "amount": 100,
            "stack": {
                "version": 1, "base": { "activeTools": {} }, "result": { "activeTools": {} },
                "overrides": [],
                "entries": [entry("one", json!({ "contrast": 4 })), entry("two", json!({ "hue": 9 }))]
            }
        });
        let eyes = json!({ "basic": false });
        let written = json!({ "contrast": 7, "activeTools": eyes });
        let left = crate::library::preset_application::without_overwritten_styles(
            &record, &written, &written,
        )
        .unwrap();
        assert_eq!(left["stack"]["entries"].as_array().unwrap().len(), 1);
        assert_eq!(
            left["stack"]["base"],
            json!({ "activeTools": {}, "contrast": 7 })
        );
    }
}
