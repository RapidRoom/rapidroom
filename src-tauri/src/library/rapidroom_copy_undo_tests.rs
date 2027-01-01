use super::*;
use crate::app::settings::AppSettings;
use crate::catalog::index::rapidroom_tests::catalog_guard;
use crate::library::file_ops::copy_files_blocking;
use crate::metadata::sidecar::{apply_user_rating, get_primary_sidecar_path, update_sidecar_file};
use crate::metadata::xmp;
use std::collections::BTreeSet;

fn update_xmp(on: bool) {
    xmp::configure(&AppSettings {
        enable_xmp_sync: Some(on),
        create_xmp_if_missing: Some(on),
        ..Default::default()
    });
}

struct Folders {
    _catalog: MutexGuard<'static, ()>,
    _dir: tempfile::TempDir,
    from: PathBuf,
    to: PathBuf,
}

impl Folders {
    fn new() -> Self {
        let catalog = catalog_guard();
        update_xmp(false);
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
fn a_sidecar_that_two_copies_share_stays_with_the_one_that_stays() {
    let f = Folders::new();
    f.source(&["A.ARW", "A.DNG", "A.xmp"]);
    let created = f.copy(&["A.ARW", "A.DNG"]);
    assert_eq!(names(plan(&created).0), names(["A.ARW", "A.DNG", "A.xmp"]));
    f.write("A.DNG");
    let (files, _, changed) = plan(&created);
    assert_eq!(names(files), names(["A.ARW"]));
    assert_eq!(names(changed), names(["A.DNG"]));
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
fn an_xmp_goes_with_the_copy_unless_another_program_wrote_to_it() {
    let f = Folders::new();
    let packet = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description rdf:about=""/></rdf:RDF></x:xmpmeta>"#;
    f.source(&["A.ARW", "B.ARW", "C.ARW", "D.ARW"]);
    for name in ["A.xmp", "B.xmp"] {
        fs::write(f.from.join(name), packet).unwrap();
    }
    update_xmp(true);
    let created = f.copy(&["A.ARW", "B.ARW", "C.ARW", "D.ARW"]);
    let touch = |name: &str| fs::write(f.to.join(name), format!("{packet} ")).unwrap();
    let rate = |name: &str, rating| {
        let photo = f.to.join(name);
        let sidecar = get_primary_sidecar_path(&photo);
        update_sidecar_file(&sidecar, |metadata| apply_user_rating(metadata, rating)).unwrap();
        xmp::schedule_write(&photo, &sidecar);
        xmp::flush_pending();
    };
    touch("B.xmp");
    for name in ["A.ARW", "B.ARW", "C.ARW"] {
        rate(name, 4);
        rate(name, 5);
        rate(name, 0);
    }
    touch("D.xmp");

    let (files, _, changed) = plan(&created);
    update_xmp(false);
    let packets = ["A.xmp", "B.xmp", "C.xmp"].map(|name| fs::read_to_string(f.to.join(name)));
    assert!(
        packets
            .iter()
            .all(|p| p.as_ref().unwrap().contains("Rating"))
    );
    assert_eq!(names(changed), names(["B.ARW"]));
    let expected = [
        "A.ARW",
        "A.ARW.rrdata",
        "A.xmp",
        "C.ARW",
        "C.ARW.rrdata",
        "C.xmp",
        "D.ARW",
    ];
    assert_eq!(names(files), names(expected));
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

#[test]
fn a_change_that_kept_size_and_file_time_is_noticed() {
    let f = Folders::new();
    f.source(&["A.ARW"]);
    let created = f.copy(&["A.ARW"]);
    let photo = f.to.join("A.ARW");
    let time = fs::metadata(&photo).unwrap().modified().unwrap();
    // Older kernels move the change time on only every few milliseconds.
    std::thread::sleep(std::time::Duration::from_millis(50));
    fs::write(&photo, "a.arw").unwrap();
    let file = fs::File::options().write(true).open(&photo).unwrap();
    file.set_modified(time).unwrap();
    assert_eq!(plan(&created).2, if cfg!(unix) { created } else { vec![] });
}

#[test]
fn a_copy_that_got_edits_or_values_since_stays() {
    let f = Folders::new();
    f.source(&["A.ARW", "B.ARW", "C.ARW"]);
    let edited = |exposure: f64| format!(r#"{{"adjustments":{{"exposure":{exposure}}}}}"#);
    fs::write(f.from.join("A.ARW.rrdata"), edited(0.5)).unwrap();
    fs::write(f.from.join("B.ARW.rrdata"), edited(0.5)).unwrap();
    let created = f.copy(&["A.ARW", "B.ARW", "C.ARW"]);
    let change = |name: &str, change: &dyn Fn(&mut Meta)| {
        let sidecar = get_primary_sidecar_path(&f.to.join(name));
        update_sidecar_file(&sidecar, |metadata| change(metadata)).unwrap();
    };
    let kept = || names(plan(&created).2);
    fs::write(f.to.join("B.ARW.rrdata"), edited(1.5)).unwrap();
    assert_eq!(kept(), names(["B.ARW"]));

    // A rating that is taken back is no change; keywords from the AI are none either.
    for name in ["A.ARW", "C.ARW"] {
        for rating in [4, 0] {
            let sidecar = get_primary_sidecar_path(&f.to.join(name));
            update_sidecar_file(&sidecar, |metadata| apply_user_rating(metadata, rating)).unwrap();
            let expected = if rating == 4 {
                vec!["B.ARW", name]
            } else {
                vec!["B.ARW"]
            };
            assert_eq!(kept(), names(expected));
        }
        change(name, &|meta| {
            meta.keywords = vec![vec!["sea".into()]];
            meta.from_ai = meta.keywords.clone();
        });
        assert_eq!(kept(), names(["B.ARW"]));
    }
    change("A.ARW", &|meta| meta.from_ai.clear());
    assert_eq!(kept(), names(["A.ARW", "B.ARW"]));
    change("C.ARW", &|meta| meta.title = "Harbour".into());
    assert_eq!(kept(), names(["A.ARW", "B.ARW", "C.ARW"]));

    let folder = f.to.join("trip");
    let (photo, sidecar) = (folder.join("A.ARW"), folder.join("A.ARW.rrdata"));
    fs::create_dir(&folder).unwrap();
    fs::write(&photo, "raw").unwrap();
    note_folder_copy(&folder, &[(folder.clone(), true), (photo, false)]);
    fs::write(&sidecar, r#"{"rating":0,"adjustments":null}"#).unwrap();
    assert!(is_folder_untouched(&folder));
    for changed in [edited(1.5), r#"{"rating":3,"adjustments":null}"#.into()] {
        fs::write(&sidecar, changed).unwrap();
        assert!(!is_folder_untouched(&folder));
    }
}

/// The first `.rrdata` of a photo starts with the values of its `.xmp`: that is no change.
#[test]
fn values_from_the_xmp_do_not_keep_a_copy() {
    let f = Folders::new();
    update_xmp(true);
    f.source(&["A.ARW"]);
    fs::write(
        f.from.join("A.xmp"),
        r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description rdf:about="" xmlns:xmp="http://ns.adobe.com/xap/1.0/" xmp:Rating="3"/></rdf:RDF></x:xmpmeta>"#,
    )
    .unwrap();
    let created = f.copy(&["A.ARW"]);
    let sidecar = f.to.join("A.ARW.rrdata");
    let rate = |rating| {
        fs::write(
            &sidecar,
            format!(r#"{{"rating":{rating},"adjustments":null}}"#),
        )
        .unwrap();
    };
    rate(3);
    assert_eq!(plan(&created).2, [""; 0]);
    rate(4);
    assert_eq!(plan(&created).2, created);
}

#[test]
fn an_xmp_stays_with_a_photo_that_came_after_the_copy() {
    let f = Folders::new();
    f.source(&["A.ARW", "A.DNG", "A.xmp"]);
    f.write("A.CR3");
    let created = f.copy(&["A.ARW"]);
    assert_eq!(names(plan(&created).0), names(["A.ARW", "A.xmp"]));
    transfer::transfer(&f.from.join("A.DNG"), &f.to.join("A.DNG"), false).unwrap();
    let (files, _, changed) = plan(&created);
    assert_eq!(names(files), names(["A.ARW"]));
    assert_eq!(changed, [""; 0]);
}

#[test]
fn a_note_about_the_old_lens_framing_does_not_keep_the_copy() {
    let f = Folders::new();
    f.source(&["A.ARW"]);
    let edited = r#"{"version":1,"rating":0,"adjustments":{"lensCorrectionMode":"auto"}}"#;
    fs::write(f.from.join("A.ARW.rrdata"), edited).unwrap();
    let created = f.copy(&["A.ARW"]);
    let sidecar = f.to.join("A.ARW.rrdata");
    update_sidecar_file(&sidecar, |metadata| apply_user_rating(metadata, 0)).unwrap();

    let saved: serde_json::Value = serde_json::from_slice(&fs::read(&sidecar).unwrap()).unwrap();
    assert_eq!(saved["adjustments"]["lensNoZoomOut"], true);
    assert_eq!(plan(&created).2, [""; 0]);
}
