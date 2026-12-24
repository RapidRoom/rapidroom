use super::*;
use crate::app::settings::AppSettings;
use crate::catalog::index::rapidroom_tests::catalog_guard;
use crate::library::file_ops::copy_files_blocking;
use std::collections::BTreeSet;

struct Folders {
    _catalog: MutexGuard<'static, ()>,
    _dir: tempfile::TempDir,
    from: PathBuf,
    to: PathBuf,
}

impl Folders {
    fn new() -> Self {
        let catalog = catalog_guard();
        xmp::configure(&AppSettings::default());
        let dir = tempfile::tempdir().unwrap();
        let (from, to) = (dir.path().join("from"), dir.path().join("to"));
        fs::create_dir(&from).unwrap();
        fs::create_dir(&to).unwrap();
        Self {
            _catalog: catalog,
            _dir: dir,
            from,
            to,
        }
    }

    fn source(&self, names: &[&str]) {
        for name in names {
            fs::write(self.from.join(name), name).unwrap();
        }
    }

    fn copy(&self, photos: &[&str]) -> Vec<String> {
        let sources = photos
            .iter()
            .map(|name| self.from.join(name).to_string_lossy().into_owned())
            .collect();
        copy_files_blocking(sources, self.to.to_string_lossy().into_owned())
            .unwrap()
            .created
    }

    fn write(&self, name: &str) {
        fs::write(self.to.join(name), "written by somebody else").unwrap();
    }
}

fn names(paths: impl IntoIterator<Item = impl AsRef<Path>>) -> BTreeSet<String> {
    paths
        .into_iter()
        .map(|p| p.as_ref().file_name().unwrap().to_string_lossy().into())
        .collect()
}

#[test]
fn undo_takes_what_the_copy_and_rapidroom_wrote_and_nothing_that_was_there() {
    let f = Folders::new();
    f.source(&["A.ARW", "A.ARW.rrdata", "A.ARW.dop", "A.xmp", "B.ARW"]);
    for name in ["A.ARW.rrhistory", "B.xmp", "other.ARW", "A.txt"] {
        f.write(name);
    }
    let created = f.copy(&["A.ARW", "B.ARW"]);
    fs::write(f.to.join("A.ARW.rrdata"), "rated").unwrap();
    f.write("A.ARW.rrexif");

    let (files, _, changed) = plan(&created);
    assert_eq!(changed, [""; 0]);
    let expected = [
        "A.ARW",
        "A.ARW.dop",
        "A.ARW.rrdata",
        "A.ARW.rrexif",
        "A.xmp",
        "B.ARW",
    ];
    assert_eq!(names(files), names(expected));
}

#[test]
fn a_copy_that_somebody_changed_or_replaced_stays_with_all_its_files() {
    let f = Folders::new();
    f.source(&[
        "A.ARW",
        "B.ARW",
        "B.ARW.dop",
        "C.ARW",
        "C.xmp",
        "D.ARW",
        "D.ARW.rrdata",
    ]);
    let created = f.copy(&["A.ARW", "B.ARW", "C.ARW", "D.ARW"]);
    f.write("A.ARW");
    f.write("B.ARW.dop");
    f.write("C.xmp");
    f.write("E.ARW");
    let never_copied = f.to.join("E.ARW").to_string_lossy().into_owned();

    let (files, requests, changed) = plan(&[created.clone(), vec![never_copied]].concat());
    assert_eq!(names(files), names(["D.ARW", "D.ARW.rrdata"]));
    assert_eq!(names(requests), names(["D.ARW"]));
    assert_eq!(names(changed), names(["A.ARW", "B.ARW", "C.ARW", "E.ARW"]));
}

#[test]
fn a_new_file_time_alone_does_not_count_as_a_change() {
    let f = Folders::new();
    f.source(&["A.ARW"]);
    let created = f.copy(&["A.ARW"]);
    let file = fs::File::options()
        .write(true)
        .open(f.to.join("A.ARW"))
        .unwrap();
    file.set_modified(SystemTime::UNIX_EPOCH).unwrap();
    assert_eq!(plan(&created).2, [""; 0]);
}

#[test]
fn an_xmp_that_rapidroom_updates_goes_with_the_copy() {
    let f = Folders::new();
    f.source(&["A.ARW", "A.xmp"]);
    let created = f.copy(&["A.ARW"]);
    f.write("A.xmp");
    xmp::configure(&AppSettings {
        enable_xmp_sync: Some(true),
        ..Default::default()
    });
    let (files, _, changed) = plan(&created);
    xmp::configure(&AppSettings::default());
    assert_eq!(changed, [""; 0]);
    assert_eq!(names(files), names(["A.ARW", "A.xmp"]));
}

#[test]
fn a_copied_folder_goes_only_while_it_holds_just_the_copy() {
    let f = Folders::new();
    let folder = f.to.join("trip");
    let (photo, day) = (folder.join("A.ARW"), folder.join("day"));
    fs::create_dir_all(&day).unwrap();
    fs::write(&photo, "raw").unwrap();
    let created = [
        (folder.clone(), true),
        (photo.clone(), false),
        (day.clone(), true),
    ];
    assert!(!is_folder_untouched(&folder));
    note_folder_copy(&folder, &created);
    fs::write(folder.join("A.ARW.rrdata"), "{}").unwrap();
    assert!(is_folder_untouched(&folder));

    let added = day.join("B.ARW");
    fs::write(&added, "new").unwrap();
    assert!(!is_folder_untouched(&folder));
    fs::remove_file(&added).unwrap();
    fs::create_dir(&added).unwrap();
    assert!(!is_folder_untouched(&folder));
    fs::remove_dir(&added).unwrap();
    assert!(is_folder_untouched(&folder));
    fs::write(&photo, "another photo").unwrap();
    assert!(!is_folder_untouched(&folder));
}
