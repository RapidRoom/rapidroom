use super::*;
use crate::library::batch_rename::RenameOptions;
use crate::library::two_phase_rename::recover_and_finalize;

struct Folder(tempfile::TempDir);

impl Folder {
    /// Every file holds its own name, so that a mix-up shows.
    fn new(names: &[&str]) -> Self {
        let folder = Self(tempfile::tempdir().unwrap());
        fs::create_dir(folder.0.path().join("photos")).unwrap();
        names.iter().for_each(|name| folder.write(name, name));
        folder
    }

    fn path(&self, name: &str) -> String {
        path_str(&self.0.path().join("photos").join(name))
    }

    fn write(&self, name: &str, content: &str) {
        fs::write(self.path(name), content).unwrap();
    }

    fn delete(&self, name: &str) {
        fs::remove_file(self.path(name)).unwrap();
    }

    fn files(&self) -> BTreeMap<String, String> {
        fs::read_dir(self.0.path().join("photos"))
            .unwrap()
            .map(|entry| entry.unwrap())
            .map(|entry| {
                let name = entry.file_name().to_string_lossy().into_owned();
                (name, fs::read_to_string(entry.path()).unwrap())
            })
            .collect()
    }

    fn rename(&self, photos: &[&str], template: &str) -> Renamed {
        let paths: Vec<String> = photos.iter().map(|name| self.path(name)).collect();
        let options = RenameOptions::default();
        Renamed::new(rename_files_on_disk(&paths, template, &options).unwrap())
    }

    fn take_back(&self, renamed: &Renamed) -> (Renamed, Vec<(String, LeftReason, bool)>) {
        let intent = self.0.path().join("intent.json");
        let taken = take_back(&renamed.outcome, &renamed.stamps, true, &intent).unwrap();
        recover_and_finalize(&intent, |_| Ok(())).unwrap();
        let name = |path: &str| path.rsplit(['/', '\\']).next().unwrap().to_string();
        let left = taken.left.iter();
        let left = left.map(|photo| (name(&photo.path), photo.reason, photo.is_name_taken));
        (Renamed::new(taken.outcome.clone()), left.collect())
    }
}

struct Renamed {
    outcome: RenameOutcome,
    stamps: HashMap<String, Stamp>,
}

impl Renamed {
    fn new(outcome: RenameOutcome) -> Self {
        let images = outcome.images.iter().filter(|image| !is_copy(image));
        let paths: Vec<String> = images.map(|image| image.to.clone()).collect();
        let stamps = stamps_of(&paths).unwrap();
        Self { outcome, stamps }
    }
}

fn path_str(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// Two photos that get each other's name.
fn swap(folder: &Folder) -> Renamed {
    let names = ["A.ARW", "A.ARW.rrdata", "A.xmp", "B.ARW", "B.ARW.rrdata"];
    let change = |name: &&str| {
        let (stem, rest) = name.split_at(1);
        PathChange {
            from: folder.path(name),
            to: folder.path(&format!("{}{rest}", if stem == "A" { "B" } else { "A" })),
        }
    };
    let files: Vec<PathChange> = names.iter().map(change).collect();
    let moves: Vec<FileMove> = files
        .iter()
        .map(|f| FileMove::new(&f.from, &f.to))
        .collect();
    crate::library::two_phase_rename::execute(&moves).unwrap();
    Renamed::new(RenameOutcome {
        images: vec![files[0].clone(), files[3].clone()],
        files,
    })
}

#[test]
fn a_rename_goes_back_and_forth_with_all_files_of_its_photos() {
    let folder = Folder::new(&[
        "A.ARW",
        "A.JPG",
        "A.ARW.rrdata",
        "A.ARW.a1b2c3.rrdata",
        "A.xmp",
        "A.ARW.rrhistory",
        "B.ARW",
        "GX010001.MP4",
        "GL010001.LRV",
    ]);
    let before = folder.files();
    let renamed = folder.rename(&["A.ARW", "B.ARW", "GX010001.MP4"], "T_{original_filename}");
    let after = folder.files();
    assert_ne!(before, after);
    let (back, left) = folder.take_back(&renamed);
    assert_eq!((folder.files(), left), (before.clone(), vec![]));
    // Rated for the first time after the undo: the redo takes the rating along.
    folder.write("B.ARW.rrdata", "rated");
    let (again, left) = folder.take_back(&back);
    let mut rated = after;
    rated.insert("T_B.ARW.rrdata".into(), "rated".into());
    assert_eq!((folder.files(), left), (rated, vec![]));
    let copy = |outcome: &RenameOutcome| outcome.images.iter().any(is_copy);
    assert!(copy(&renamed.outcome) && copy(&back.outcome) && copy(&again.outcome));
    folder.take_back(&again);
    assert_eq!(folder.files().len(), before.len() + 1);
}

#[test]
fn an_older_rename_goes_back_after_a_newer_one() {
    let folder = Folder::new(&["A.ARW", "A.ARW.rrdata"]);
    let before = folder.files();
    let first = folder.rename(&["A.ARW"], "one");
    let second = folder.rename(&["one.ARW"], "two");
    folder.take_back(&second);
    folder.take_back(&first);
    assert_eq!(folder.files(), before);
}

#[test]
fn swapped_names_go_back() {
    let folder = Folder::new(&["A.ARW", "A.ARW.rrdata", "A.xmp", "B.ARW", "B.ARW.rrdata"]);
    let before = folder.files();
    let swapped = swap(&folder);
    assert_eq!(folder.files()["B.ARW"], "A.ARW");
    let (back, _) = folder.take_back(&swapped);
    assert_eq!(folder.files(), before);
    folder.take_back(&back);
    assert_eq!(folder.files()["A.ARW.rrdata"], "B.ARW.rrdata");
}

#[test]
fn a_photo_that_cannot_go_back_stays_with_its_files_and_the_others_go() {
    let folder = Folder::new(&[
        "A.ARW", "A.JPG", "B.ARW", "B.xmp", "C.ARW", "D.ARW", "E.ARW", "F.ARW", "F.JPG",
    ]);
    let renamed = folder.rename(
        &["A.ARW", "B.ARW", "C.ARW", "D.ARW", "E.ARW", "F.ARW"],
        "T_{original_filename}",
    );
    folder.write("A.JPG", "a new photo");
    folder.write("B.xmp", "somebody's");
    folder.write("T_C.ARW", "changed by another program");
    folder.delete("T_D.ARW");
    // Half of a pair: the other half still goes back.
    folder.delete("T_F.JPG");
    let (back, left) = folder.take_back(&renamed);
    let left_as = |name: &str, reason, taken| (name.to_string(), reason, taken);
    assert_eq!(
        left,
        [
            left_as("T_A.ARW", LeftReason::Taken, true),
            left_as("T_B.ARW", LeftReason::Taken, false),
            left_as("T_C.ARW", LeftReason::Changed, false),
            left_as("T_D.ARW", LeftReason::Gone, false),
        ]
    );
    let files = folder.files();
    let names: Vec<&str> = files.keys().map(String::as_str).collect();
    assert_eq!(
        names,
        [
            "A.JPG", "B.xmp", "E.ARW", "F.ARW", "T_A.ARW", "T_A.JPG", "T_B.ARW", "T_B.xmp",
            "T_C.ARW"
        ]
    );
    assert_eq!(files["A.JPG"], "a new photo");
    assert_eq!(files["B.xmp"], "somebody's");
    assert_eq!(back.outcome.images.len(), 2);
}

#[test]
fn a_photo_that_stays_keeps_its_name_from_the_next_one() {
    let folder = Folder::new(&["A.ARW", "A.ARW.rrdata", "A.xmp", "B.ARW", "B.ARW.rrdata"]);
    let swapped = swap(&folder);
    folder.write("B.ARW", "changed by another program");
    let before = folder.files();
    let (_, left) = folder.take_back(&swapped);
    assert_eq!(
        left,
        [
            ("A.ARW".to_string(), LeftReason::Taken, true),
            ("B.ARW".to_string(), LeftReason::Changed, true),
        ]
    );
    assert_eq!(folder.files(), before);
}

#[test]
fn a_folder_that_cannot_be_read_keeps_the_step() {
    let folder = Folder::new(&["A.ARW"]);
    let renamed = folder.rename(&["A.ARW"], "one");
    fs::rename(folder.path(""), folder.0.path().join("unplugged")).unwrap();
    let intent = folder.0.path().join("intent.json");
    assert!(take_back(&renamed.outcome, &renamed.stamps, true, &intent).is_err());
}

#[test]
fn only_empty_folders_are_removed() {
    let dir = tempfile::tempdir().unwrap();
    let [year, day, full] = ["2025", "2025/2025-01-01", "2026"].map(|name| dir.path().join(name));
    fs::create_dir_all(&day).unwrap();
    fs::create_dir(&full).unwrap();
    fs::write(full.join("note.txt"), "").unwrap();
    let folders = [&year, &day, &full].map(|path| path_str(path));
    let removed = std::thread::spawn(move || remove_empty_folders(folders.to_vec()))
        .join()
        .unwrap()
        .unwrap();
    assert_eq!(removed, [path_str(&day), path_str(&year)]);
    assert!(!year.exists() && full.exists());
}
