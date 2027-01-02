use super::*;

const COPY: &str = "abc123";

/// Pairs of `1.arw` and `1.jpg` to `5`. The edit of a JPEG is the number of its photo and 100.
fn pairs() -> Library {
    let guard = crate::catalog::index::rapidroom_tests::catalog_guard();
    let mut library = Library::beside_others("arw");
    library._guard = Some(guard);
    for name in 1..=5 {
        library.write_file(&library.jpeg(name), name as u64, 50 + name as usize);
    }
    library
}

impl Library {
    fn jpeg_file(&self, name: i64, ending: &str) -> PathBuf {
        self.path(&format!("{name}.jpg{ending}"))
    }

    fn edit_jpeg(&self, name: i64) {
        sidecar::update_sidecar_file(&self.jpeg_file(name, ".rrdata"), |metadata| {
            apply_user_rating(metadata, 4);
            metadata.adjustments = json!({ "exposure": 100 + name });
        })
        .unwrap();
    }

    /// All that is left of an edit that was reset.
    fn store_camera_data(&self, name: i64) {
        sidecar::update_sidecar_file(&self.jpeg_file(name, ".rrdata"), |metadata| {
            metadata.exif = Some(HashMap::from([("Make".into(), "SONY".into())]));
        })
        .unwrap();
    }

    fn jpeg_edits(&self) -> [i64; 5] {
        [1, 2, 3, 4, 5].map(|name| {
            let metadata = sidecar::load_sidecar(&self.jpeg_file(name, ".rrdata"));
            let edit = metadata.adjustments["exposure"].as_i64().unwrap_or(0);
            assert_eq!(metadata.rating, if edit == 0 { 0 } else { 4 });
            edit
        })
    }

    fn told(&self, report: &ApplyReport) -> (usize, Vec<String>) {
        let name = |path: &String| {
            let name = Path::new(path).file_name().unwrap();
            name.to_string_lossy().into_owned()
        };
        (report.followed, report.unclear.iter().map(name).collect())
    }

    /// The note of an import that did not know about JPEGs.
    fn forget_jpegs(&self) {
        let source = SourceApp::Lightroom.read(&self.path("test.lrcat")).unwrap();
        let catalog = self.path("test.lrcat");
        let id = source_id(&catalog, source.catalog_id.as_deref());
        let mut base = load_base(&id);
        let count = base.images.len();
        base.images.retain(|key, _| !key.contains("+jpeg"));
        base.seen.retain(|key, _| !key.contains("+jpeg"));
        assert_eq!(count - base.images.len(), 5);
        save_base(&id, &base).unwrap();
    }

    fn separate_rows(&self) {
        for name in 1..=5 {
            self.catalog.image(10 + name, 1, &name.to_string(), "jpg");
        }
    }
}

#[test]
fn both_halves_get_their_edits_back() {
    for is_noted in [true, false] {
        let library = pairs();
        library.import();
        for name in [2, 3, 4, 5] {
            library.edit(name);
            library.edit_jpeg(name);
        }
        for (ending, text) in [
            (".rrhistory", r#"{"of": 105}"#),
            (".xmp", "<xmp of 105/>"),
            (&format!(".{COPY}.rrdata"), r#"{"version": 2, "rating": 5}"#),
        ] {
            std::fs::write(library.jpeg_file(5, ending), text).unwrap();
        }
        if !is_noted {
            library.forget_jpegs();
        }
        let names = [1, 2, 3, 4, 5].map(|name| library.jpeg(name).to_string_lossy().into_owned());
        ALBUMS.set(Some(names.to_vec()));
        library.close_the_gap();
        let report = library.import();
        let albums = ALBUMS.take().unwrap();
        assert_eq!(library.edits(), [0, 2, 4, 5, 0]);
        if is_noted {
            assert_eq!(library.jpeg_edits(), [0, 102, 104, 105, 0]);
            assert_eq!(library.told(&report), (4, vec![]));
            let [one, two, three, four, _] = names.clone();
            assert_eq!(albums, [one, two, String::new(), three, four]);
            for ending in [".rrhistory", ".xmp", &format!(".{COPY}.rrdata")] {
                assert!(library.jpeg_file(4, ending).exists(), "{ending}");
                assert!(!library.jpeg_file(5, ending).exists(), "{ending}");
            }
            let trashed = sidecar::load_sidecar(&library.path("data/trash/3.jpg.rrdata"));
            assert_eq!(trashed.adjustments["exposure"], 103);
        } else {
            // Nobody knows whose the edit at 3 is, so the next one can't go there.
            assert_eq!(library.jpeg_edits(), [0, 102, 103, 104, 105]);
            assert_eq!(library.told(&report), (2, names_of(&["3.jpg", "4.jpg"])));
        }
        let again = library.import();
        assert_eq!(library.told(&again), (0, vec![]));
    }
}

fn names_of(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| name.to_string()).collect()
}

#[test]
fn swapped_pairs_swap_both_edits_even_after_an_older_version() {
    for is_noted in [true, false] {
        let library = pairs();
        library.import();
        for name in [1, 2] {
            library.edit(name);
            library.edit_jpeg(name);
        }
        if !is_noted {
            library.forget_jpegs();
        }
        library.rename(&[(1, 2), (2, 1)]);
        let report = library.import();
        assert_eq!(library.told(&report), (4, vec![]));
        assert_eq!(library.edits(), [2, 1, 0, 0, 0]);
        assert_eq!(library.jpeg_edits(), [102, 101, 0, 0, 0]);
    }
}

/// The RAWs have no edit, and the JPEGs of a burst look the same.
#[test]
fn jpegs_that_can_not_be_told_apart_are_counted() {
    let library = pairs();
    for name in [4, 5] {
        library.write_file(&library.jpeg(name), 40, 40);
    }
    library.import();
    for name in [3, 4, 5] {
        library.edit_jpeg(name);
    }
    library.close_the_gap();
    let report = library.import();
    assert_eq!(library.jpeg_edits(), [0, 0, 0, 104, 105]);
    assert_eq!(library.told(&report), (0, names_of(&["4.jpg"])));
}

#[test]
fn a_jpeg_edited_after_the_renumbering_is_counted_and_its_raw_is_not() {
    let library = pairs();
    library.import();
    for name in [1, 2] {
        library.edit(name);
        library.edit_jpeg(name);
    }
    library.rename(&[(1, 2), (2, 1)]);
    sidecar::update_sidecar_file(&library.jpeg_file(1, ".rrdata"), |metadata| {
        metadata.meta.caption = "of 2, on top of the edit of 1".into();
    })
    .unwrap();
    let report = library.import();
    assert_eq!(library.edits(), [2, 1, 0, 0, 0]);
    assert_eq!(library.jpeg_edits(), [101, 102, 0, 0, 0]);
    assert_eq!(library.told(&report), (2, names_of(&["1.jpg", "2.jpg"])));
}

#[test]
fn a_jpeg_without_an_edit_counts_nothing() {
    let library = pairs();
    library.import();
    for name in [3, 4, 5] {
        library.edit(name);
    }
    library.store_camera_data(4);
    library.close_the_gap();
    assert_eq!(library.told(&library.import()), (2, vec![]));
    assert_eq!(library.edits(), [0, 0, 4, 5, 0]);
}

/// Its RAW is in the catalog, so nobody can say that the photo is gone. Its edit is not given away.
#[test]
fn the_edit_of_a_jpeg_that_was_deleted_alone_stays() {
    let library = pairs();
    library.import();
    for name in [4, 5] {
        library.edit(name);
        library.edit_jpeg(name);
    }
    std::fs::remove_file(library.jpeg(4)).unwrap();
    library.close_the_gap();
    let names = [4, 5].map(|name| library.jpeg(name).to_string_lossy().into_owned());
    ALBUMS.set(Some(names.to_vec()));
    let report = library.import();
    // Nor does the next JPEG take its place in an album.
    assert_eq!(ALBUMS.take().unwrap(), ["", &names[0]]);
    assert_eq!(library.edits(), [0, 0, 4, 5, 0]);
    assert_eq!(library.jpeg_edits(), [0, 0, 0, 104, 105]);
    assert_eq!(library.told(&report), (2, names_of(&["4.jpg"])));
    assert_eq!(library.told(&library.import()), (0, vec![]));
}

/// Lightroom takes only a JPEG in the same folder along.
#[test]
fn a_jpeg_in_another_folder_keeps_its_edit() {
    for is_noted in [true, false] {
        let library = pairs();
        if is_noted {
            library.import();
        }
        library.edit(1);
        library.edit_jpeg(1);
        let elsewhere = library.path("jpg/1.jpg");
        std::fs::create_dir(library.path("jpg")).unwrap();
        let moved = [
            (library.jpeg(1), elsewhere.clone()),
            (
                library.jpeg_file(1, ".rrdata"),
                get_primary_sidecar_path(&elsewhere),
            ),
        ];
        let files: Vec<_> = moved.iter().map(|(a, b)| FileMove::new(a, b)).collect();
        execute(&files).unwrap();
        moved_photos::note(&moved);
        library.import();
        library.rename(&[(1, 2), (2, 1)]);
        assert_eq!(library.told(&library.import()), (1, vec![]));
        assert_eq!(library.edits(), [0, 1, 0, 0, 0]);
        let edit = sidecar::load_sidecar(&get_primary_sidecar_path(&elsewhere));
        assert_eq!(edit.adjustments["exposure"], 101);
    }
}

/// "Treat JPEG files next to raw files as separate photos", from the start or switched on later.
#[test]
fn jpegs_that_are_photos_of_the_catalog_move_once() {
    for is_later in [false, true] {
        let library = pairs();
        if !is_later {
            library.separate_rows();
        }
        library.import();
        let noted = library.base().images;
        assert_eq!(noted.contains_key("1+jpeg"), is_later);
        for name in [1, 2] {
            library.edit(name);
            library.edit_jpeg(name);
        }
        if is_later {
            library.separate_rows();
        }
        library.rename(&[(1, 2), (2, 1)]);
        assert_eq!(library.told(&library.import()), (4, vec![]));
        assert_eq!(library.edits(), [2, 1, 0, 0, 0]);
        assert_eq!(library.jpeg_edits(), [102, 101, 0, 0, 0]);
        assert!(
            !library
                .base()
                .images
                .keys()
                .any(|key| key.contains("+jpeg"))
        );
        assert_eq!(library.told(&library.import()), (0, vec![]));
    }
}

/// Nothing changes places then, and the edit of the RAW goes along without a word too.
#[test]
fn a_new_name_alone_brings_the_edit_of_the_jpeg() {
    for is_noted in [true, false] {
        let library = pairs();
        library.import();
        library.edit(4);
        library.edit_jpeg(4);
        if !is_noted {
            library.forget_jpegs();
        }
        library.rename(&[(4, 9)]);
        ALBUMS.set(Some(vec![library.jpeg(4).to_string_lossy().into_owned()]));
        let report = library.import();
        let album = ALBUMS.take().unwrap();
        assert_eq!(library.told(&report), (0, vec![]));
        assert_eq!(library.edit_at(9), 4);
        let edit = sidecar::load_sidecar(&library.jpeg_file(9, ".rrdata"));
        assert_eq!(edit.adjustments["exposure"], 104);
        assert!(!library.jpeg_file(4, ".rrdata").exists());
        assert_eq!(album, [library.jpeg(9).to_string_lossy()]);
    }
}

#[cfg(unix)]
#[test]
fn the_edit_of_a_jpeg_waits_for_a_folder_that_is_read_only() {
    use std::os::unix::fs::PermissionsExt;
    let library = pairs();
    library.import();
    library.edit_jpeg(4);
    library.rename(&[(4, 9)]);
    let allow = |mode| {
        let mode = std::fs::Permissions::from_mode(mode);
        std::fs::set_permissions(library.dir.path(), mode).unwrap();
    };
    allow(0o555);
    let report = library.import();
    allow(0o755);
    assert!(report.is_waiting);
    assert_eq!(library.jpeg_edits(), [0, 0, 0, 104, 0]);
    assert!(!library.import().is_waiting);
    let edit = sidecar::load_sidecar(&library.jpeg_file(9, ".rrdata"));
    assert_eq!(edit.adjustments["exposure"], 104);
}

/// It can hold the stars of another program, and the camera data beside it is no reason to delete it.
#[test]
fn an_xmp_beside_camera_data_is_not_deleted() {
    let library = pairs();
    library.import();
    library.edit_jpeg(1);
    library.store_camera_data(2);
    let xmp = library.jpeg_file(2, ".xmp");
    std::fs::write(&xmp, "<xmp of 102/>").unwrap();
    library.rename(&[(1, 2), (2, 1)]);
    let report = library.import();
    assert_eq!(library.told(&report), (2, vec![]));
    assert_eq!(library.jpeg_edits(), [0, 101, 0, 0, 0]);
    let moved = std::fs::read_to_string(library.jpeg_file(1, ".xmp")).unwrap();
    assert_eq!(moved, "<xmp of 102/>");
}

/// Lightroom has no such photo: when it takes over an album, the JPEG in it must not look removed.
#[test]
fn a_jpeg_is_no_member_of_an_album_in_lightroom() {
    let library = pairs();
    library.import();
    let source = SourceApp::Lightroom
        .read(&library.path("test.lrcat"))
        .unwrap();
    let catalog = library.path("test.lrcat");
    let id = source_id(&catalog, source.catalog_id.as_deref());
    let mut base = load_base(&id);
    let album = Row {
        entity: "album".into(),
        value: SourceCollection::default(),
    };
    base.collections.insert("7".into(), album);
    save_base(&id, &base).unwrap();
    let members = [library.photo(1), library.jpeg(1)];
    let members = members.map(|path| path.to_string_lossy().into_owned());
    let album = lrbridge::AlbumBase {
        members: members.into(),
        ..Default::default()
    };
    let update = lrbridge::BaseUpdate {
        albums: vec![("album".into(), album)],
        ..Default::default()
    };
    note_pushed(&catalog, &update);
    assert_eq!(load_base(&id).collections["7"].value.members, ["1"]);
}

/// The first import took two pairs for each other, as Lightroom did not know of the swap yet. What it
/// noted about the JPEGs must not stand in the way once Lightroom does.
#[test]
fn a_jpeg_is_not_refused_after_an_import_that_mixed_pairs_up() {
    edit_follows_after_a_mix_up(true, false);
}

/// The RAW that was taken for it has no JPEG, and nor has the next one with its old name.
#[test]
fn the_edit_of_a_jpeg_is_looked_for_where_no_jpeg_is_now() {
    edit_follows_after_a_mix_up(false, false);
}

/// The same when its RAW is found again, because the other file there was changed in between.
#[test]
fn a_note_of_a_jpeg_is_no_proof_once_its_raw_is_elsewhere() {
    edit_follows_after_a_mix_up(false, true);
}

fn edit_follows_after_a_mix_up(have_all_a_jpeg: bool, is_changed: bool) {
    let library = pairs();
    if !have_all_a_jpeg {
        for name in [1, 3] {
            std::fs::remove_file(library.jpeg(name)).unwrap();
        }
    }
    let swap = [
        (library.photo(1), library.photo(2)),
        (library.photo(2), library.photo(1)),
        (library.jpeg(1), library.jpeg(2)),
        (library.jpeg(2), library.jpeg(1)),
    ];
    let swap = swap.into_iter().filter(|(from, _)| from.exists());
    let swap: Vec<_> = swap.map(|(from, to)| FileMove::new(from, to)).collect();
    execute(&swap).unwrap();
    library.edit_jpeg(1);
    library.import();
    if is_changed {
        library.write(2, 500, 70);
    }
    library.sql(
        "UPDATE AgLibraryFile SET baseName = CAST(3 - baseName AS TEXT) WHERE id_local IN (1, 2)",
    );
    library.import();
    library.rename(&[(1, 6), (3, 1)]);
    let report = library.import();
    assert_eq!(library.told(&report), (1, vec![]));
    let edit = sidecar::load_sidecar(&library.jpeg_file(6, ".rrdata"));
    assert_eq!(edit.adjustments["exposure"], 101);
}

/// An import that mixed photos up can have two of them at one file until the next one.
#[test]
fn the_jpeg_belongs_to_the_raw_that_has_its_name_in_the_catalog() {
    let library = pairs();
    let record = library.photo(4).to_string_lossy().into_owned();
    let done = ["1", "4"].map(|key| Done {
        key: key.into(),
        since: moved_photos::now(),
        path: library.photo(4),
        record: record.clone(),
        base: PhotoBase::default(),
        time_before: None,
        updates: 0,
        developed: false,
        is_new_copy: false,
    });
    let other = library.photo(1).to_string_lossy().into_owned();
    let names = HashMap::from([("1", other), ("4", record)]);
    let jpegs = rapidroom_jpeg_half::beside(&done, &names);
    let found: Vec<_> = jpegs.iter().map(|jpeg| (&*jpeg.key, &jpeg.path)).collect();
    assert_eq!(found, [("4+jpeg", &library.jpeg(4))]);
}
