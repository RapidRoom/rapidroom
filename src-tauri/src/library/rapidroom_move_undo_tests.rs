use super::*;
use crate::catalog::index::rapidroom_tests::catalog_guard;
use std::collections::BTreeMap;

struct Folders {
    _catalog: std::sync::MutexGuard<'static, ()>,
    dir: tempfile::TempDir,
}

type Files = BTreeMap<String, String>;

impl Folders {
    fn new(files: &[(&str, &str)]) -> Self {
        let folders = Self {
            _catalog: catalog_guard(),
            dir: tempfile::tempdir().unwrap(),
        };
        for name in ["from", "to"] {
            fs::create_dir(folders.dir.path().join(name)).unwrap();
        }
        for (path, content) in files {
            folders.write(path, content);
        }
        folders
    }

    fn write(&self, path: &str, content: &str) {
        fs::write(self.dir.path().join(path), content).unwrap();
    }

    fn path(&self, path: &str) -> String {
        lossy(&self.dir.path().join(path))
    }

    fn files(&self) -> Files {
        walkdir::WalkDir::new(self.dir.path().join("from"))
            .into_iter()
            .chain(walkdir::WalkDir::new(self.dir.path().join("to")))
            .map(|entry| entry.unwrap().into_path())
            .filter(|path| path.is_file())
            .map(|path| {
                let name = path.strip_prefix(self.dir.path()).unwrap();
                (lossy(name), fs::read_to_string(&path).unwrap())
            })
            .collect()
    }

    fn move_photos(&self, names: &[&str], albums: &[AlbumItem]) -> MovedFiles {
        let sources: Vec<_> = names
            .iter()
            .map(|name| self.path(&format!("from/{name}")))
            .collect();
        let (to, receipts) = (self.path("to"), self.dir.path().join("receipts"));
        let moved = note_merged(&sources, &to, albums, || {
            move_files_and_update_references(&sources, &to, &receipts, |_| Ok(()))
        })
        .unwrap();
        assert_eq!(moved.outcome.error, None);
        moved
    }
}

fn undo(moved: MovedFiles) -> (MoveOutcome, HashMap<String, String>) {
    let photos: Vec<_> = moved.merged.into_values().collect();
    let mut renamed = HashMap::new();
    let update = |renames: &HashMap<String, String>| {
        renamed = renames.clone();
        Ok(())
    };
    (undo_merged(&photos, update).unwrap(), renamed)
}

#[test]
fn undo_of_a_move_onto_the_same_photo_leaves_the_target_folder_as_it_was() {
    let f = Folders::new(&[
        ("from/A.ARW", "photo A"),
        ("from/A.ARW.rrhistory", "history of the source"),
        ("from/A.xmp", "xmp of the source"),
        ("from/B.ARW", "photo B"),
        ("from/B.ARW.rrdata", "the same edits"),
        ("from/C.ARW", "photo C"),
        ("to/A.ARW", "photo A"),
        ("to/A.ARW.rrdata", "edits of the target"),
        ("to/B.ARW", "photo B"),
        ("to/B.ARW.rrdata", "the same edits"),
    ]);
    let before = f.files();
    let album = AlbumItem::Album {
        id: "1".into(),
        name: "Trip".into(),
        icon: None,
        images: vec![f.path("to/B.ARW")],
        kind: Default::default(),
        rule: None,
        count: 0,
    };
    let moved = f.move_photos(&["A.ARW", "B.ARW", "C.ARW"], &[album]);
    assert_eq!(moved.outcome.moved.len(), 3);
    assert_eq!(moved.merged.len(), 2);
    assert!(!f.files().keys().any(|name| name.starts_with("from/")));

    let (back, renamed) = undo(moved);
    assert_eq!(back.error, None);
    assert_eq!(back.moved.len(), 2);
    let a = HashMap::from([(f.path("to/A.ARW"), f.path("from/A.ARW"))]);
    assert_eq!(renamed, a, "the album keeps the photo it already held");
    let mut expected = before;
    expected.remove("from/C.ARW");
    expected.insert("to/C.ARW".into(), "photo C".into());
    assert_eq!(f.files(), expected);
}

#[test]
fn undo_of_a_move_onto_the_same_photo_overwrites_nothing() {
    let f = Folders::new(&[
        ("from/A.ARW", "photo A"),
        ("from/A.ARW.rrdata", "edits"),
        ("to/A.ARW", "photo A"),
    ]);
    let moved = f.move_photos(&["A.ARW"], &[]);
    f.write("from/A.ARW", "another photo");
    let before = f.files();
    let (back, renamed) = undo(moved);
    assert!(back.error.is_some());
    assert!(back.moved.is_empty() && renamed.is_empty());
    assert_eq!(f.files(), before);
}

/// #980: a move takes the move lock first, so an undo that holds its folders meanwhile stops both.
#[test]
fn an_undo_that_waits_for_a_move_keeps_no_folder_from_it() {
    let f = Folders::new(&[("from/A.ARW", "photo A"), ("to/A.ARW", "photo A")]);
    let moved = f.move_photos(&["A.ARW"], &[]);
    std::thread::scope(|scope| {
        let undone = with_move_lock(|| {
            let undone = scope.spawn(|| undo(moved));
            std::thread::sleep(std::time::Duration::from_millis(200));
            let started = std::time::Instant::now();
            drop(crate::library::rapidroom_file_actions::begin(&[f.path("from/A.ARW")]).unwrap());
            assert!(started.elapsed() < std::time::Duration::from_secs(5));
            undone
        });
        assert_eq!(undone.unwrap().join().unwrap().0.error, None);
    });
    assert!(f.files().contains_key("from/A.ARW"));
}

#[test]
fn a_paste_can_be_taken_back_when_ai_masks_came_in_after_a_move() {
    use crate::library::rapidroom_batch_undo::{BatchMark, follow_ai_result, in_batch, marks_of};
    use crate::metadata::sidecar::update_sidecar_file;
    use serde_json::{Value, json};
    let f = Folders::new(&[("from/A.ARW", "photo A"), ("to/A.ARW", "photo A")]);
    let read = |path: &str| -> Value {
        let sidecar = f.dir.path().join(format!("{path}.rrdata"));
        serde_json::from_slice(&fs::read(sidecar).unwrap()).unwrap()
    };
    let write = |path: &str, key: &str| {
        let sidecar = f.dir.path().join(format!("{path}.rrdata"));
        update_sidecar_file(&sidecar, |m| m.adjustments[key] = json!(1)).unwrap();
    };
    let finish_mask = |path: &str, key: &str| {
        let before = read(path)["adjustments"].clone();
        write(path, key);
        follow_ai_result(&f.path(path), &before, &read(path)["adjustments"]);
        marks_of(&f.path(path)).len()
    };
    fs::write(
        f.dir.path().join("from/A.ARW.rrdata"),
        json!({"version": 1, "rating": 0, "adjustments": {"contrast": 2}}).to_string(),
    )
    .unwrap();
    let mark: BatchMark = serde_json::from_value(json!({"id": 9881, "undone": false})).unwrap();
    in_batch(&[mark], &f.path("from/A.ARW"), || {
        write("from/A.ARW", "exposure")
    });
    let moved = f.move_photos(&["A.ARW"], &[]);
    assert_eq!(finish_mask("to/A.ARW", "mask"), 1);
    assert_eq!(undo(moved).0.error, None);
    assert_eq!(finish_mask("from/A.ARW", "late mask"), 1);
}
