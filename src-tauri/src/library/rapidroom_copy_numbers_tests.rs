use super::*;
use crate::library::file_ops::card_mode_test_support::CardMode;
use crate::library::sidecars::{create_virtual_copy_from_draft, create_virtual_copy_on_disk};
use std::fs;
use std::time::Duration;

struct Photo {
    mode: Option<CardMode>,
    dir: tempfile::TempDir,
}

impl Photo {
    fn new() -> Self {
        let photo = Self {
            mode: Some(CardMode::off()),
            dir: tempfile::tempdir().unwrap(),
        };
        fs::write(photo.source(), b"photo").unwrap();
        photo
    }

    fn source(&self) -> PathBuf {
        self.dir.path().join("IMG_1.jpg")
    }

    fn path(&self) -> String {
        self.source().to_string_lossy().into_owned()
    }

    fn copy(&self, id: &str) -> String {
        format!("{}?vc={id}", self.path())
    }

    /// A copy as versions before the numbers made it.
    fn old_copy(&self, id: &str) -> String {
        let edits = r#"{"version": 2, "rating": 3, "adjustments": {"exposure": 0.5}, "new": [1]}"#;
        fs::write(sidecar_of(&self.source(), id), edits).unwrap();
        self.copy(id)
    }

    fn number(&self, path: &str) -> usize {
        copy_numbers(&[path.to_string()])[path]
    }

    fn stored(&self, path: &str) -> Value {
        let sidecar = parse_virtual_path(path).1;
        serde_json::from_slice(&fs::read(sidecar).unwrap()).unwrap()
    }
}

#[test]
fn old_copies_get_their_numbers_once_and_together_in_the_order_shown() {
    let photo = Photo::new();
    // The grid compares the digits in a name as numbers: 9 comes before 10.
    let shown = ["9abcde", "10abcd", "a1b2c3", "c0ffee"].map(|id| photo.old_copy(id));
    assert_eq!(photo.number(&shown[2]), 3);
    for (index, path) in shown.iter().enumerate() {
        let stored = photo.stored(path);
        assert_eq!(stored[COPY_NUMBER_KEY]["number"], index + 1);
        assert_eq!(stored["adjustments"]["exposure"], 0.5);
        assert_eq!(stored["new"], json!([1]));
    }

    // Another copy, first in the order shown, moves none of them.
    let early = photo.old_copy("000001");
    assert_eq!(photo.number(&early), 5);
    let numbers = copy_numbers(&shown);
    assert_eq!(shown.each_ref().map(|path| numbers[path]), [1, 2, 3, 4]);
}

#[test]
fn a_new_copy_gets_the_next_number_and_a_deleted_one_keeps_its_own() {
    let photo = Photo::new();
    let first = create_virtual_copy_on_disk(&photo.path()).unwrap();
    // Made from a copy, whose number must not come along.
    let second = create_virtual_copy_on_disk(&first).unwrap();
    let third = create_virtual_copy_from_draft(&second, json!({"exposure": 1.0})).unwrap();
    for (path, number) in [(&first, 1), (&second, 2), (&third, 3)] {
        assert_eq!(photo.stored(path)[COPY_NUMBER_KEY]["number"], number);
    }

    let third_sidecar = parse_virtual_path(&third).1;
    let trash = photo.dir.path().join("trash");
    fs::rename(&third_sidecar, &trash).unwrap();
    fs::remove_file(parse_virtual_path(&second).1).unwrap();
    let fourth = create_virtual_copy_on_disk(&photo.path()).unwrap();
    assert_eq!(photo.number(&fourth), 4);
    fs::rename(&trash, &third_sidecar).unwrap();
    assert_eq!(photo.number(&third), 3);
    assert_eq!(photo.number(&fourth), 4);
    assert_eq!(photo.number(&first), 1);
}

#[test]
fn a_new_copy_comes_after_the_old_ones_without_a_number() {
    let photo = Photo::new();
    let old = ["eeeeee", "ffffff"].map(|id| photo.old_copy(id));
    let new = create_virtual_copy_on_disk(&photo.path()).unwrap();
    let numbers = copy_numbers(&[new.clone(), old[1].clone(), old[0].clone()]);
    assert_eq!(
        [&old[0], &old[1], &new].map(|path| numbers[path]),
        [1, 2, 3]
    );
}

#[test]
fn of_two_copies_with_one_number_the_one_that_arrives_gets_the_next() {
    let photo = Photo::new();
    let elsewhere = tempfile::tempdir().unwrap();
    // "aaaaaa" got its number 1 beside another photo and is the older file.
    let other = elsewhere.path().join("IMG_1.jpg");
    fs::write(&other, b"photo").unwrap();
    let moved = sidecar_of(&other, "aaaaaa");
    fs::write(&moved, "{}").unwrap();
    number_new_copies(&other, &["aaaaaa".into()]);
    std::thread::sleep(Duration::from_millis(30));

    let here = photo.old_copy("bbbbbb");
    assert_eq!(photo.number(&here), 1);
    std::thread::sleep(Duration::from_millis(30));
    fs::rename(&moved, sidecar_of(&photo.source(), "aaaaaa")).unwrap();
    let arrived = photo.copy("aaaaaa");
    assert_eq!(photo.number(&arrived), 2);
    assert_eq!(photo.number(&here), 1);
    assert_eq!(photo.stored(&arrived)[COPY_NUMBER_KEY]["number"], 2);
}

#[test]
fn a_number_goes_along_with_its_photo() {
    let photo = Photo::new();
    let copies = ["a1b2c3", "d4e5f6"].map(|id| photo.old_copy(id));
    fs::remove_file(parse_virtual_path(&copies[0]).1).unwrap();
    photo.old_copy("000001");
    let before = photo.number(&copies[1]);
    assert_eq!(before, 2);
    let moved = photo.dir.path().join("trip_7.jpg");
    for id in ["000001", "d4e5f6"] {
        fs::rename(sidecar_of(&photo.source(), id), sidecar_of(&moved, id)).unwrap();
    }
    fs::rename(photo.source(), &moved).unwrap();
    assert_eq!(
        photo.number(&format!("{}?vc=d4e5f6", moved.display())),
        before
    );
}

#[test]
fn exports_at_the_same_time_find_the_same_numbers() {
    let photo = Photo::new();
    let paths: Vec<String> = (0..8)
        .map(|n| photo.old_copy(&format!("{n}a{n}b{n}c")))
        .collect();
    let all: Vec<_> = std::thread::scope(|scope| {
        let exports: Vec<_> = paths
            .iter()
            .map(|path| scope.spawn(|| copy_numbers(std::slice::from_ref(path))))
            .collect();
        exports
            .into_iter()
            .flat_map(|export| export.join().unwrap())
            .collect()
    });
    let stored = copy_numbers(&paths);
    assert_eq!(all.len(), 8);
    assert!(all.iter().all(|(path, number)| stored[path] == *number));
    assert_eq!(stored.values().collect::<BTreeSet<_>>().len(), 8);
}

#[test]
fn a_writer_with_an_older_state_keeps_the_number() {
    let photo = Photo::new();
    let path = photo.old_copy("a1b2c3");
    let sidecar = parse_virtual_path(&path).1;
    let stale = fs::read(&sidecar).unwrap();
    photo.number(&path);
    crate::library::file_ops::write_file_atomic(&sidecar, &stale).unwrap();
    assert_eq!(photo.stored(&path)[COPY_NUMBER_KEY]["number"], 1);
}

#[test]
fn a_copy_that_cannot_be_read_is_left_alone() {
    let photo = Photo::new();
    let path = photo.old_copy("d4e5f6");
    let broken = sidecar_of(&photo.source(), "a1b2c3");
    fs::write(&broken, "{\"rating\": 4,").unwrap();
    // The broken one may have number 1.
    assert_eq!(photo.number(&path), 2);
    assert_eq!(fs::read(&broken).unwrap(), b"{\"rating\": 4,");
}

#[test]
fn nothing_is_written_to_a_card_or_beside_a_photo_without_copies() {
    let mut photo = Photo::new();
    assert!(copy_numbers(&[photo.path()]).is_empty());
    assert_eq!(fs::read_dir(photo.dir.path()).unwrap().count(), 1);

    let paths = ["d4e5f6", "a1b2c3"].map(|id| photo.old_copy(id));
    let before = photo.stored(&paths[0]);
    photo.mode = None;
    let _card = CardMode::on(photo.dir.path());
    assert_eq!(photo.number(&paths[0]), 2);
    assert_eq!(photo.number(&paths[1]), 1);
    assert_eq!(photo.stored(&paths[0]), before);
    assert_eq!(fs::read_dir(photo.dir.path()).unwrap().count(), 3);
}

// The file time says when a photo was edited: "Recently edited" goes by it.
#[test]
fn a_number_does_not_make_a_copy_recently_edited() {
    let photo = Photo::new();
    let path = photo.old_copy("a1b2c3");
    let sidecar = parse_virtual_path(&path).1;
    let edited = std::time::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    let file = fs::File::options().write(true).open(&sidecar).unwrap();
    file.set_modified(edited).unwrap();
    let edited_for = || {
        let now = fs::metadata(&sidecar).unwrap().modified().unwrap();
        now.duration_since(edited).unwrap()
    };
    assert_eq!(photo.number(&path), 1);
    assert_eq!(edited_for(), Duration::from_millis(1));
    // Another copy changes `highest` in this one.
    create_virtual_copy_on_disk(&photo.path()).unwrap();
    assert_eq!(photo.stored(&path)[COPY_NUMBER_KEY]["highest"], 2);
    assert_eq!(edited_for(), Duration::from_millis(2));
}

// Version 2.11.1 makes a copy of a copy with everything that is in its `.rrdata`.
#[test]
fn the_number_of_a_deleted_copy_stays_taken_by_a_copy_an_older_version_made_of_it() {
    let photo = Photo::new();
    let first = create_virtual_copy_on_disk(&photo.path()).unwrap();
    let first = parse_virtual_path(&first).1;
    fs::copy(&first, sidecar_of(&photo.source(), "a1b2c3")).unwrap();
    fs::remove_file(&first).unwrap();
    assert_eq!(photo.number(&photo.copy("a1b2c3")), 2);
}
