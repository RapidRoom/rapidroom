//! #877: another program changed the `.xmp`, and the user then rates, flags or labels the photo.
use super::*;
use crate::metadata::sidecar::{ImageFlag, get_primary_sidecar_path, load_sidecar};
use crate::metadata::xmp::rapidroom::{TEST_POLICY, XmpPolicy, rapidroom_writer};
use crate::metadata::xmp::rapidroom_tests::seed::{Listed, xmp_sync};
use crate::metadata::xmp::{extract_xmp_rating, load_shown};
use std::time::{Duration, SystemTime};

fn packet(rating: i8, label: &str, keyword: &str) -> String {
    let label = match label {
        "" => String::new(),
        label => format!(r#" xmp:Label="{label}""#),
    };
    format!(
        r#"<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#" xmlns:xmp="http://ns.adobe.com/xap/1.0/" xmlns:dc="http://purl.org/dc/elements/1.1/"><rdf:Description rdf:about="" xmp:Rating="{rating}"{label}><dc:subject><rdf:Bag><rdf:li>{keyword}</rdf:li></rdf:Bag></dc:subject></rdf:Description></rdf:RDF>"#
    )
}

fn policy(newest_wins: bool) -> Option<XmpPolicy> {
    Some(XmpPolicy {
        newest_wins,
        ..Default::default()
    })
}

fn for_both_policies(test: impl Fn(bool)) {
    for newest_wins in [false, true] {
        let before = TEST_POLICY.replace(policy(newest_wins));
        test(newest_wins);
        TEST_POLICY.set(before);
    }
}

/// What the rating, flag and label commands run, with this thread's policy on the workers too.
fn edit(paths: &[String], culling: XmpCullingUpdate, change: impl Fn(&mut ImageMetadata) + Sync) {
    let policy = TEST_POLICY.get();
    rayon::ThreadPoolBuilder::new()
        .num_threads(2)
        .start_handler(move |_| TEST_POLICY.set(policy))
        .build()
        .unwrap()
        .install(|| update_metadata_with_jpeg(paths, Some((false, culling)), false, &change))
        .unwrap();
}

fn rate(p: &Listed, rating: u8) {
    edit(&[p.path()], XmpCullingUpdate::All, |m| {
        apply_user_rating(m, rating)
    });
}

fn label(p: &Listed, color: Option<&str>) {
    edit(&[p.path()], XmpCullingUpdate::AllWithLabelEdit, |m| {
        m.label = color.map(str::to_string)
    });
}

fn write_outside(xmp: &Path, content: &str) {
    fs::write(xmp, content).unwrap();
    let written = SystemTime::now() - Duration::from_secs(30);
    fs::File::options()
        .write(true)
        .open(xmp)
        .unwrap()
        .set_modified(written)
        .unwrap();
}

/// A photo with a `.rrdata`, no stars and no label, in step with its `.xmp`.
fn unrated() -> Listed {
    let p = Listed::new("IMG.ARW");
    rate(&p, 0);
    label(&p, None);
    p.sync();
    assert_both(&p, 0, None, &["Hawaii"]);
    p
}

fn assert_both(p: &Listed, rating: u8, label: Option<&str>, keywords: &[&str]) {
    let wanted = (
        rating,
        label.map(str::to_string),
        keywords.iter().map(|k| vec![k.to_string()]).collect(),
    );
    assert_eq!(p.values(), [wanted.clone(), wanted], "[.rrdata, .xmp]");
}

fn shown(p: &Listed) -> crate::metadata::sidecar::Meta {
    load_shown(&p.photo, &p.sidecar, false).meta
}

#[test]
fn zero_stars_replace_stars_from_another_program() {
    for_both_policies(|_| {
        let p = unrated();
        write_outside(&p.xmp, &packet(4, "", "Hawaii"));
        assert_eq!(shown(&p).rating, 4);
        rate(&p, 0);
        assert_both(&p, 0, None, &["Hawaii"]);
        p.sync();
        assert_both(&p, 0, None, &["Hawaii"]);
    });
}

#[test]
fn clearing_a_label_from_another_program_works_the_first_time() {
    for_both_policies(|_| {
        let p = unrated();
        write_outside(&p.xmp, &packet(0, "Red", "Hawaii"));
        assert_eq!(shown(&p).label.as_deref(), Some("red"));
        label(&p, None);
        p.sync();
        assert_both(&p, 0, None, &["Hawaii"]);
    });
}

#[test]
fn removing_a_reject_from_another_program_works_the_first_time() {
    for_both_policies(|_| {
        let p = unrated();
        write_outside(&p.xmp, &packet(-1, "", "Hawaii"));
        assert_eq!(shown(&p).flag, Some(ImageFlag::Reject));
        edit(&[p.path()], XmpCullingUpdate::All, |m| {
            apply_user_flag(m, None)
        });
        p.sync();
        assert_eq!(load_sidecar(&p.sidecar).flag, None);
        assert_both(&p, 0, None, &["Hawaii"]);
    });
}

#[test]
fn an_edit_keeps_what_another_program_changed_in_other_fields() {
    for_both_policies(|_| {
        let p = unrated();
        write_outside(&p.xmp, &packet(4, "Red", "Maui"));
        rate(&p, 0);
        assert_both(&p, 0, Some("red"), &["Maui"]);
        p.sync();
        assert_both(&p, 0, Some("red"), &["Maui"]);

        drop(p);
        let p = unrated();
        write_outside(&p.xmp, &packet(4, "Red", "Maui"));
        label(&p, None);
        p.sync();
        assert_both(&p, 4, None, &["Maui"]);
    });
}

#[test]
fn a_bulk_edit_wins_over_an_outside_change_in_one_photo() {
    for_both_policies(|_| {
        let (_p, photos) = three_rated_photos();
        write_outside(&photos[1].with_extension("xmp"), &packet(4, "", "Hawaii"));
        edit(&paths(&photos), XmpCullingUpdate::All, |m| {
            apply_user_rating(m, 3)
        });
        assert_eq!(ratings(&photos), [3; 3]);
    });
}

fn paths(photos: &[PathBuf]) -> Vec<String> {
    photos
        .iter()
        .map(|photo| photo.to_string_lossy().into_owned())
        .collect()
}

fn three_rated_photos() -> (Listed, Vec<PathBuf>) {
    let p = Listed::new("IMG.ARW");
    let mut photos = vec![p.photo.clone()];
    for name in ["IMG_2.ARW", "IMG_3.ARW"] {
        let photo = p.dir.path().join(name);
        fs::write(&photo, b"photo").unwrap();
        fs::copy(&p.xmp, photo.with_extension("xmp")).unwrap();
        photos.push(photo);
    }
    p.list();
    edit(&paths(&photos), XmpCullingUpdate::All, |m| {
        apply_user_rating(m, 3)
    });
    assert_eq!(ratings(&photos), [3; 3]);
    (p, photos)
}

/// The rating both files hold; `99` when they differ.
fn ratings(photos: &[PathBuf]) -> Vec<u8> {
    photos
        .iter()
        .map(|photo| {
            let saved = load_sidecar(&get_primary_sidecar_path(photo)).rating;
            let xmp = fs::read_to_string(photo.with_extension("xmp")).unwrap();
            let same = extract_xmp_rating(&xmp).unwrap_or_default() == saved as i8;
            if same { saved } else { 99 }
        })
        .collect()
}

#[test]
fn undoing_a_rating_brings_back_the_stars_the_user_saw() {
    for_both_policies(|_| {
        let p = unrated();
        write_outside(&p.xmp, &packet(4, "", "Hawaii"));
        let seen = shown(&p).rating;
        rate(&p, 0);
        assert_both(&p, 0, None, &["Hawaii"]);
        // Undo in the library sends the value it showed before through the same command.
        rate(&p, seen);
        p.sync();
        assert_both(&p, 4, None, &["Hawaii"]);
    });
}

/// Guard, not a reproduction: only an `.xmp` that another program changed is read a second time.
#[test]
fn a_bulk_edit_reads_an_unchanged_xmp_once() {
    for_both_policies(|_| {
        let (_p, photos) = three_rated_photos();
        write_outside(&photos[1].with_extension("xmp"), &packet(4, "", "Hawaii"));
        let reads = |photo: &PathBuf| {
            let xmp = photo.with_extension("xmp");
            let reads = crate::metadata::xmp_dom::READS.lock().unwrap();
            reads.iter().filter(|read| **read == xmp).count()
        };
        let before: Vec<usize> = photos.iter().map(reads).collect();
        edit(&paths(&photos), XmpCullingUpdate::All, |m| {
            apply_user_rating(m, 5)
        });
        let after: Vec<usize> = photos.iter().map(reads).collect();
        assert_eq!(
            after
                .iter()
                .zip(&before)
                .map(|(after, before)| after - before)
                .collect::<Vec<_>>(),
            [1, 2, 1]
        );
        assert_eq!(ratings(&photos), [5; 3]);
    });
}

/// Guard, not a reproduction: a change right before the write is kept, also when the file's size
/// and time don't show it.
#[test]
fn an_xmp_that_changes_again_before_the_write_is_read_again() {
    let p = unrated();
    write_outside(&p.xmp, &packet(4, "", "Hawaii"));
    let time = fs::metadata(&p.xmp).unwrap().modified().unwrap();
    rapidroom_writer::take_in_outside_change(&p.photo, &p.sidecar);
    let saved = update_sidecar(&p.sidecar, |m| apply_user_rating(m, 0)).unwrap();
    fs::write(&p.xmp, packet(4, "", "Kahuku")).unwrap();
    let file = fs::File::options().write(true).open(&p.xmp).unwrap();
    file.set_modified(time).unwrap();
    rapidroom_writer::sync(
        &p.photo,
        &p.sidecar,
        rapidroom_writer::Request {
            snapshot: Some(&saved),
            create: false,
            rewrite: false,
            culling: XmpCullingUpdate::All,
            retain: &|_| true,
        },
    );
    assert_both(&p, 0, None, &["Kahuku"]);
}

/// Guard, not a reproduction: with XMP sync off, and for a virtual copy, a rating leaves the
/// `.xmp` and the original's `.rrdata` as they are.
#[test]
fn sync_off_and_virtual_copies_leave_the_outside_change_alone() {
    let p = unrated();
    let outside = packet(4, "Red", "Hawaii");
    write_outside(&p.xmp, &outside);
    let original = fs::read(&p.sidecar).unwrap();
    let copy = format!("{}?vc=abc123", p.path());
    edit(std::slice::from_ref(&copy), XmpCullingUpdate::All, |m| {
        apply_user_rating(m, 2)
    });
    assert_eq!(load_sidecar(&parse_virtual_path(&copy).1).rating, 2);
    assert_eq!(fs::read(&p.sidecar).unwrap(), original);

    xmp_sync(false);
    update_metadata(&[p.path()], None, |m| apply_user_rating(m, 1)).unwrap();
    let saved = load_sidecar(&p.sidecar);
    assert_eq!((saved.rating, saved.label.as_deref()), (1, None));
    assert_eq!(fs::read_to_string(&p.xmp).unwrap(), outside);
}
