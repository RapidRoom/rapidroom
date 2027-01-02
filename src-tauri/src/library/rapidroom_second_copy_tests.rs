use super::*;
use crate::library::rapidroom_import_bytes::copy_counted;
use std::collections::BTreeMap;
use std::fs;
use std::sync::Mutex;
use std::sync::atomic::AtomicUsize;

struct Drives {
    root: tempfile::TempDir,
    card: PathBuf,
    library: PathBuf,
    second: PathBuf,
    photos: Vec<String>,
}

/// A card with two RAW+JPEG pairs, one of them with a sidecar, and a clip with its `.XML`.
fn drives() -> Drives {
    let root = tempfile::tempdir().unwrap();
    let at = |name: &str| root.path().join(name);
    let (card, library, second) = (at("card"), at("library"), at("second"));
    let (photos, clips) = (card.join("DCIM/100MSDCF"), card.join("PRIVATE/M4ROOT/CLIP"));
    for folder in [&photos, &clips, &library, &second] {
        fs::create_dir_all(folder).unwrap();
    }
    for (n, name) in ["A.ARW", "A.JPG", "B.ARW", "B.JPG"].iter().enumerate() {
        fs::write(photos.join(name), vec![n as u8 + 1; 70_000 + n]).unwrap();
    }
    fs::write(photos.join("A.xmp"), b"<x:xmpmeta/>").unwrap();
    fs::write(clips.join("C0001.MP4"), vec![9; 90_000]).unwrap();
    fs::write(clips.join("C0001M01.XML"), b"<NonRealTimeMeta/>").unwrap();
    let mut paths: Vec<String> = ["A.ARW", "A.JPG", "B.ARW", "B.JPG"]
        .iter()
        .map(|name| photos.join(name).to_string_lossy().into_owned())
        .collect();
    paths.push(clips.join("C0001.MP4").to_string_lossy().into_owned());
    Drives {
        root,
        card,
        library,
        second,
        photos: paths,
    }
}

/// Every file below a folder with its bytes, by its path in that folder.
fn files(folder: &Path) -> BTreeMap<String, Vec<u8>> {
    walkdir::WalkDir::new(folder)
        .into_iter()
        .flatten()
        .filter(|entry| entry.file_type().is_file())
        .map(|entry| {
            let name = entry.path().strip_prefix(folder).unwrap();
            let bytes = fs::read(entry.path()).unwrap();
            (name.to_string_lossy().into_owned(), bytes)
        })
        .collect()
}

struct Run<'a> {
    template: &'a str,
    by_date: bool,
    delete: bool,
    only_second: Vec<(&'a str, PathBuf)>,
    copied: &'a (dyn Fn() + 'a),
}

impl Default for Run<'_> {
    fn default() -> Self {
        Self {
            template: "{original_filename}",
            by_date: false,
            delete: false,
            only_second: Vec::new(),
            copied: &|| {},
        }
    }
}

impl Drives {
    fn index(&self, name: &str) -> ImportIndex {
        ImportIndex::open(&self.root.path().join("app").join(name)).unwrap()
    }

    /// Imports the card; `copy` makes the second copies. Also gives the originals that were removed.
    fn import(
        &self,
        run: Run,
        copy: &(dyn Fn(&Path, &Path) -> io::Result<()> + Sync),
    ) -> (TransferSummary, SecondCopyReport, Vec<String>) {
        let library_index = self.index("library.db");
        let mut removed = Vec::new();
        let mut summary = run_import(
            &self.photos,
            &self.library.to_string_lossy(),
            &ImportSettings {
                filename_template: run.template.into(),
                organize_by_date: run.by_date,
                date_folder_format: "YYYY/MM-DD".into(),
                delete_after_import: run.delete,
            },
            Some(&self.card),
            false,
            &mut ImportStep {
                index: Some(&library_index),
                copy: &mut crate::library::file_transfer::copy_bytes,
                trash: &mut |path| {
                    removed.push(path.file_name().unwrap().to_string_lossy().into_owned());
                    Ok(())
                },
                in_library: false,
            },
            &mut |event, _| {
                if event == "import-copied" {
                    (run.copied)();
                }
            },
            Some(SecondCopy {
                request: SecondCopyRequest {
                    folder: self.second.to_string_lossy().into_owned(),
                    only_second: run
                        .only_second
                        .iter()
                        .map(|(path, at)| (path.to_string(), at.to_string_lossy().into_owned()))
                        .collect(),
                },
                index: Some(self.second_index()),
                copy: &|from, to, _| copy(from, to),
            }),
        );
        let report = summary.second_copy.take().unwrap();
        (summary, report, removed)
    }

    fn second_index(&self) -> ImportIndex {
        ImportIndex::open_with_reads(&self.root.path().join("app/second.db")).unwrap()
    }

    fn without_second(&self) -> Vec<String> {
        let to_add = self.to_add();
        assert!(to_add.iter().all(|photo| photo.archived_as.is_some()));
        to_add.into_iter().map(|photo| photo.path).collect()
    }

    /// What the window ticks besides the new photos.
    fn to_add(&self) -> Vec<ImportCheck> {
        let (library, second) = (self.index("library.db"), self.second_index());
        let sources: Vec<PathBuf> = self.photos.iter().map(PathBuf::from).collect();
        let imported: Vec<ImportedPhoto> =
            crate::library::import_index::check_already_imported_in(&library, &sources, None)
                .into_iter()
                .filter_map(|check| {
                    Some(ImportedPhoto {
                        path: check.path,
                        archived_as: check.archived_as?,
                    })
                })
                .collect();
        let stopped = || false;
        not_on_both(
            &library,
            &second,
            &imported,
            &self.library,
            &self.second,
            &stopped,
        )
        .unwrap()
    }
}

fn plain(from: &Path, to: &Path) -> io::Result<()> {
    copy_counted(from, to, &mut |_| {})
}

fn half(from: &Path, to: &Path, errno: i32) -> io::Result<()> {
    let bytes = fs::read(from)?;
    fs::write(to, &bytes[..bytes.len() / 2])?;
    Err(io::Error::from_raw_os_error(errno))
}

#[test]
fn both_drives_get_the_same_files_names_and_folders() {
    let d = drives();
    // Another photo has the name already: its pair gets a number, on both drives.
    let run = || Run {
        template: "Trip_{original_filename}",
        by_date: true,
        ..Default::default()
    };
    let (summary, report, _) = d.import(run(), &plain);
    assert_eq!((summary.completed, summary.failed), (5, 0));
    assert_eq!((report.checked, report.total), (5, 5));
    assert_eq!(report.reason, None);
    let library = files(&d.library);
    assert_eq!(library.len(), 7, "{:?}", library.keys());
    assert!(library.keys().all(|name| name.contains("/Trip_")));
    assert_eq!(files(&d.second), library);

    fs::write(&d.photos[0], vec![42; 70_000]).unwrap();
    fs::write(&d.photos[1], vec![43; 70_001]).unwrap();
    d.import(run(), &plain);
    let library = files(&d.library);
    assert!(library.keys().any(|name| name.ends_with("Trip_A-2.ARW")));
    assert!(library.keys().any(|name| name.ends_with("Trip_A-2.xmp")));
    assert_eq!(files(&d.second), library);
}

/// The second copies can't start before the first ones are all made: with one lock, or one thread, for
/// both this would hang.
#[test]
fn a_slow_second_drive_never_holds_up_the_first_copies() {
    let d = drives();
    let first_ones_done = (Mutex::new(false), std::sync::Condvar::new());
    let (summary, report, _) = d.import(
        Run {
            copied: &|| {
                *first_ones_done.0.lock().unwrap() = true;
                first_ones_done.1.notify_all();
            },
            ..Default::default()
        },
        &|from, to| {
            let done = first_ones_done.0.lock().unwrap();
            let (done, late) = first_ones_done
                .1
                .wait_timeout_while(done, Duration::from_secs(20), |done| !*done)
                .unwrap();
            assert!(!late.timed_out(), "the first copies wait for the second");
            drop(done);
            plain(from, to)
        },
    );
    assert_eq!((summary.completed, report.checked), (5, 5));
}

#[test]
fn a_full_second_drive_is_told_and_the_next_import_adds_only_the_rest() {
    let d = drives();
    let (summary, report, removed) = d.import(
        Run {
            delete: true,
            ..Default::default()
        },
        &|from, to| {
            if from.ends_with("B.ARW") {
                return half(from, to, libc::ENOSPC);
            }
            plain(from, to)
        },
    );
    assert_eq!((summary.completed, summary.failed), (5, 0));
    assert!(summary.stopped.is_none());
    assert_eq!(files(&d.library).len(), 7);
    assert_eq!(report.reason, Some(SecondStop::Full));
    assert_eq!((report.checked, report.total), (2, 5));
    assert_eq!(report.missing, d.photos[2..]);
    assert_eq!(report.originals_kept, 3);
    assert_eq!(removed, ["A.xmp", "A.ARW", "A.JPG"]);
    let there: Vec<String> = files(&d.second).into_keys().collect();
    assert_eq!(there, ["A.ARW", "A.JPG", "A.xmp"], "no half file");

    let missing = d.without_second();
    assert_eq!(missing, d.photos[2..]);
    // Edited since: the second drive gets what is on the card.
    fs::write(d.library.join("B.ARW.rrdata"), b"{}").unwrap();
    let copies = AtomicUsize::new(0);
    let (summary, report, _) = d.import(
        Run {
            only_second: missing
                .iter()
                .map(|path| {
                    let name = Path::new(path).file_name().unwrap();
                    (path.as_str(), d.library.join(name))
                })
                .collect(),
            ..Default::default()
        },
        &|from, to| {
            copies.fetch_add(1, Ordering::Relaxed);
            plain(from, to)
        },
    );
    assert_eq!((summary.completed, summary.identical_skipped), (0, 5));
    assert_eq!((report.checked, report.total), (5, 5));
    assert_eq!(copies.into_inner(), 4, "B.ARW, B.JPG, the clip and its XML");
    let mut library = files(&d.library);
    library.remove("B.ARW.rrdata");
    assert_eq!(files(&d.second), library);
    assert!(d.without_second().is_empty());
}

#[test]
fn a_second_drive_that_is_away_is_not_replaced_by_a_folder() {
    let d = drives();
    fs::remove_dir(&d.second).unwrap();
    let (summary, report, _) = d.import(Run::default(), &plain);
    assert_eq!((summary.completed, summary.failed), (5, 0));
    assert_eq!(report.reason, Some(SecondStop::Missing));
    assert_eq!((report.checked, report.missing.len()), (0, 5));
    assert!(!d.second.exists());
}

#[test]
fn a_second_drive_pulled_in_the_middle_stops_only_the_second_copies() {
    let d = drives();
    let away = d.root.path().join("away");
    let (summary, report, removed) = d.import(
        Run {
            by_date: true,
            delete: true,
            ..Default::default()
        },
        &|from, to| {
            if from.ends_with("B.ARW") {
                fs::rename(&d.second, &away)?;
                return Err(io::Error::from_raw_os_error(libc::EIO));
            }
            plain(from, to)
        },
    );
    assert_eq!((summary.completed, summary.failed), (5, 0));
    assert_eq!(report.reason, Some(SecondStop::Missing));
    assert_eq!(report.missing, d.photos[2..]);
    assert_eq!(removed, ["A.xmp", "A.ARW", "A.JPG"]);
    assert!(!d.second.exists());
    assert!(files(&away).keys().all(|name| !name.ends_with(".tmp")));
}

#[cfg(unix)]
#[test]
fn a_read_only_second_folder_is_named() {
    use std::os::unix::fs::PermissionsExt;
    let d = drives();
    let lock = |mode| fs::set_permissions(&d.second, fs::Permissions::from_mode(mode)).unwrap();
    lock(0o555);
    if is_writable(&d.second) {
        return; // root writes everywhere
    }
    let (summary, report, _) = d.import(Run::default(), &plain);
    let looked = look_at(&d.second, &d.library, &d.card);
    lock(0o755);
    assert_eq!((summary.completed, summary.failed), (5, 0));
    assert_eq!(report.reason, Some(SecondStop::NotWritable));
    assert_eq!(report.missing.len(), 5);
    assert_eq!(looked.problem, Some(FolderProblem::NotWritable));
}

/// A fault in the library's copy must not be passed on, and a second copy that stays wrong is not kept.
#[test]
fn a_second_copy_is_checked_against_the_card() {
    let d = drives();
    let (_, report, _) = d.import(Run::default(), &|from, to| {
        plain(from, to)?;
        if from.starts_with(&d.library) {
            fs::write(to, b"not what was on the card")?;
        }
        Ok(())
    });
    assert_eq!((report.checked, report.missing.len()), (5, 0));
    assert_eq!(files(&d.second), files(&d.library));

    let d = drives();
    let (summary, report, removed) = d.import(
        Run {
            delete: true,
            ..Default::default()
        },
        &|from, to| {
            plain(from, to)?;
            if from.ends_with("B.JPG") {
                fs::write(to, b"wrong every time")?;
            }
            Ok(())
        },
    );
    assert_eq!((summary.completed, report.checked), (5, 4));
    assert_eq!(report.reason, None, "one bad file doesn't stop the others");
    assert_eq!(report.missing, [d.photos[3].clone()]);
    assert!(report.errors[0].contains("B.JPG"));
    assert!(!removed.contains(&"B.JPG".to_string()));
    assert!(!files(&d.second).contains_key("B.JPG"));
    assert_eq!(files(&d.second).len(), 6);
}

#[test]
fn a_card_pulled_after_the_first_copies_still_gets_its_second_ones() {
    let d = drives();
    let pulled = d.root.path().join("pulled");
    let (_, report, _) = d.import(
        Run {
            copied: &|| fs::rename(&d.card, &pulled).unwrap(),
            ..Default::default()
        },
        &|from, to| {
            // Until the card is gone.
            for _ in 0..2000 {
                if !d.card.exists() {
                    return plain(from, to);
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(io::Error::other("the card was not pulled"))
        },
    );
    assert_eq!((report.checked, report.missing.len()), (5, 0));
    assert_eq!(files(&d.second), files(&d.library));
}

#[test]
fn copies_are_found_by_their_bytes_and_not_by_their_name() {
    let d = drives();
    // By hand, under another name; and another photo of the same size under the right name.
    fs::create_dir(d.second.join("old")).unwrap();
    fs::copy(&d.photos[0], d.second.join("old/renamed.ARW")).unwrap();
    fs::write(d.second.join("old/renamed.xmp"), b"<x:xmpmeta/>").unwrap();
    fs::write(d.second.join("B.ARW"), vec![77; 70_002]).unwrap();
    let library = d.index("library.db");
    for path in &d.photos {
        let source = Path::new(path);
        let first = d.library.join(source.file_name().unwrap());
        fs::copy(source, &first).unwrap();
        let (size, hash) = (file_size(source).unwrap(), hash_file(source).unwrap());
        let head = head_hash(source).unwrap();
        library.record(size, &head, &hash, "", &first).unwrap();
    }
    assert_eq!(d.without_second(), d.photos[1..]);

    let (_, report, _) = d.import(Run::default(), &plain);
    assert_eq!((report.checked, report.total), (5, 5));
    let second = files(&d.second);
    assert!(!second.contains_key("A.ARW"), "it is there as renamed.ARW");
    assert_eq!(second["B.ARW"], vec![77; 70_002], "nothing is replaced");
    assert_eq!(second["B-2.ARW"], fs::read(&d.photos[2]).unwrap());
    // The backup alone must not make the library's photo look imported.
    fs::remove_file(d.library.join("B.ARW")).unwrap();
    let source = [PathBuf::from(&d.photos[2])];
    let checks = crate::library::import_index::check_already_imported_in(&library, &source, None);
    assert_eq!(checks[0].archived_as, None);
}

#[test]
fn a_folder_on_the_card_or_in_the_destination_is_refused() {
    let d = drives();
    let problem = |folder: &Path| look_at(folder, &d.library, &d.card).problem;
    assert_eq!(problem(&d.second), None);
    assert!(look_at(&d.second, &d.library, &d.card).same_drive);
    assert_eq!(problem(&d.card.join("DCIM")), Some(FolderProblem::OnCard));
    for folder in [
        &d.library,
        &d.library.join("backup"),
        &d.root.path().to_path_buf(),
    ] {
        assert_eq!(problem(folder), Some(FolderProblem::InDestination));
    }
    let gone = d.root.path().join("gone");
    assert_eq!(problem(&gone), Some(FolderProblem::Missing));
    #[cfg(unix)]
    {
        let link = d.root.path().join("link");
        std::os::unix::fs::symlink(&d.library, &link).unwrap();
        assert_eq!(problem(&link), Some(FolderProblem::InDestination));
        // As a bind mount would look: another path, the same folder.
        assert!(is_within(&link.join("2026"), &d.library));
        assert!(!is_within(&d.second, &d.library));
        let right = |folder: &Path| {
            let folder = folder.to_string_lossy();
            let start = ensure_right_place(&folder, d.library.to_str().unwrap(), None);
            tauri::async_runtime::block_on(start)
        };
        assert!(right(&link).is_err());
        assert_eq!(right(&d.second), Ok(()));
    }
    // A card that was pulled, or a destination that is not made yet, makes no other folder wrong.
    for (destination, card) in [(&gone, &d.card), (&d.library, &gone)] {
        assert_eq!(look_at(&d.second, destination, card).problem, None);
    }
    let in_new = look_at(&gone.join("copies"), &gone, &d.card).problem;
    assert_eq!(in_new, Some(FolderProblem::InDestination));
}

/// The start of the import asks only for a moment; the library itself must never count as the second copy.
#[test]
fn a_wrong_folder_gets_no_second_copies_even_when_it_answered_late() {
    let (_hangs, answer) = channel::<()>();
    let late = answer_within(Duration::from_millis(50), move || answer.recv().is_ok());
    assert_eq!(tauri::async_runtime::block_on(late), None);

    let mut d = drives();
    d.second = d.library.clone();
    let (summary, report, removed) = d.import(
        Run {
            delete: true,
            ..Default::default()
        },
        &plain,
    );
    assert_eq!((summary.completed, summary.failed), (5, 0));
    assert_eq!((report.checked, report.missing.len()), (0, 5));
    assert!(report.errors[0].contains("InDestination"));
    assert!(removed.is_empty());
}

/// The index only says that a copy was good once. Before it counts, and before an original goes, it is read.
#[test]
fn a_second_copy_that_is_damaged_or_lost_its_files_does_not_count() {
    let d = drives();
    d.import(Run::default(), &plain);
    let (clip, photo) = (d.second.join("C0001.MP4"), d.second.join("A.ARW"));
    let mut damaged = fs::read(&clip).unwrap();
    *damaged.last_mut().unwrap() ^= 1;
    fs::write(&clip, &damaged).unwrap();
    fs::remove_file(d.second.join("A.xmp")).unwrap();
    let first_ones = files(&d.library);
    for name in first_ones.keys() {
        fs::remove_file(d.library.join(name)).unwrap();
    }

    let (_, report, removed) = d.import(
        Run {
            delete: true,
            ..Default::default()
        },
        &plain,
    );
    assert_eq!((report.checked, report.missing.len()), (5, 0));
    assert_eq!(removed.len(), 7);
    assert_eq!(files(&d.library), first_ones);
    let second = files(&d.second);
    for (name, bytes) in &first_ones {
        assert!(
            second.values().any(|there| there == bytes),
            "{name} is not on the second drive"
        );
    }
    assert!(photo.exists());
    assert_eq!(fs::read(&clip).unwrap(), damaged, "nothing is replaced");
}

#[test]
fn second_copies_have_the_time_of_the_photo() {
    use little_exif::{exif_tag::ExifTag, metadata::Metadata};
    let d = drives();
    let dated = d.card.join("DCIM/100MSDCF/B.JPG");
    image::RgbImage::new(8, 6).save(&dated).unwrap();
    let mut exif = Metadata::new();
    exif.set_tag(ExifTag::DateTimeOriginal("2020:09:13 14:26:40".into()));
    exif.set_tag(ExifTag::OffsetTimeOriginal("+02:00".into()));
    exif.write_to_file(&dated).unwrap();

    d.import(Run::default(), &plain);
    let taken = std::time::UNIX_EPOCH + Duration::from_secs(1_600_000_000);
    for folder in [&d.library, &d.second] {
        let copy = fs::metadata(folder.join("B.JPG")).unwrap();
        assert_eq!(copy.modified().unwrap(), taken, "{}", folder.display());
    }
}

/// Another file name or folder is chosen by now: the library must not get the photos once more.
#[test]
fn a_second_copy_that_is_added_later_changes_nothing_in_the_library() {
    let d = drives();
    let renamed = Run {
        template: "Trip_{original_filename}",
        ..Default::default()
    };
    d.import(renamed, &|from, to| half(from, to, libc::ENOSPC));
    let library = files(&d.library);
    assert!(files(&d.second).is_empty());
    let missing = d.without_second();
    assert_eq!(missing, d.photos);

    let in_library = |path: &str| {
        let name = Path::new(path).file_name().unwrap().to_string_lossy();
        d.library.join(format!("Trip_{name}"))
    };
    let later = Run {
        by_date: true,
        only_second: missing
            .iter()
            .map(|path| (path.as_str(), in_library(path)))
            .collect(),
        ..Default::default()
    };
    let (summary, report, _) = d.import(later, &plain);
    assert_eq!((summary.completed, summary.identical_skipped), (0, 5));
    assert_eq!((report.checked, report.missing.len()), (5, 0));
    assert_eq!(files(&d.library), library);
    assert_eq!(files(&d.second), library);
}

/// Issue #1402: one file must never count as both copies, so the original stays.
#[cfg(unix)]
#[test]
fn a_link_from_one_place_to_the_other_makes_no_second_copy() {
    use std::os::unix::fs::symlink;
    let dated = || Run {
        by_date: true,
        delete: true,
        ..Default::default()
    };
    for to_library in [true, false] {
        let d = drives();
        d.import(dated(), &plain);
        let year = fs::read_dir(&d.library).unwrap().next().unwrap().unwrap();
        let (first, second) = (
            d.library.join(year.file_name()),
            d.second.join(year.file_name()),
        );
        fs::remove_dir_all(&first).unwrap();
        fs::remove_dir_all(&second).unwrap();
        if to_library {
            symlink(&first, &second).unwrap();
        } else {
            fs::create_dir(&second).unwrap();
            symlink(&second, &first).unwrap();
        }
        let (summary, report, removed) = d.import(dated(), &plain);
        assert_eq!((summary.completed, summary.failed), (5, 0));
        assert_eq!((report.checked, report.missing.len()), (0, 5));
        assert_eq!(report.originals_kept, 5);
        assert!(removed.is_empty(), "{removed:?}");
        // Through the other link, the library has nothing of its own.
        let to_add = d.to_add();
        assert_eq!(to_add.len(), 5);
        assert!(
            to_add
                .iter()
                .all(|photo| photo.archived_as.is_some() == to_library)
        );
    }
}

/// Hard links, as some backup programs make them: two names, one file.
#[cfg(unix)]
#[test]
fn a_hard_link_is_no_second_copy() {
    let d = drives();
    d.import(Run::default(), &plain);
    for name in files(&d.library).keys() {
        fs::remove_file(d.second.join(name)).unwrap();
        fs::hard_link(d.library.join(name), d.second.join(name)).unwrap();
    }
    let missing = d.without_second();
    assert_eq!(missing.len(), 5);
    let only_second = missing
        .iter()
        .map(|path| {
            let name = Path::new(path).file_name().unwrap();
            (path.as_str(), d.library.join(name))
        })
        .collect();
    let (_, report, _) = d.import(
        Run {
            only_second,
            ..Default::default()
        },
        &plain,
    );
    assert_eq!((report.checked, report.missing.len()), (0, 5));
}

/// The folder for the second copies was the destination before: its photos are new for the other drive.
#[test]
fn after_swapping_the_drives_the_new_destination_gets_everything() {
    let mut d = drives();
    d.import(Run::default(), &|from, to| half(from, to, libc::ENOSPC));
    let before = files(&d.library);
    std::mem::swap(&mut d.library, &mut d.second);
    let to_add = d.to_add();
    assert_eq!(to_add.len(), 5);
    assert!(to_add.iter().all(|photo| photo.archived_as.is_none()));

    let (summary, report, _) = d.import(Run::default(), &plain);
    assert_eq!((summary.completed, summary.identical_skipped), (5, 0));
    assert_eq!((report.checked, report.missing.len()), (5, 0));
    assert_eq!(files(&d.library), before);
    assert_eq!(files(&d.second), before, "nothing twice");
    assert!(d.to_add().is_empty());

    // Swapped with both complete: nothing is offered.
    std::mem::swap(&mut d.library, &mut d.second);
    assert!(d.to_add().is_empty());
}

#[test]
fn a_second_copy_that_changed_or_lost_its_companion_is_ticked_again() {
    let d = drives();
    d.import(Run::default(), &plain);
    assert!(d.without_second().is_empty());
    let (raw, xml) = (d.second.join("B.ARW"), d.second.join("C0001M01.XML"));
    let date = fs::metadata(&raw).unwrap().modified().unwrap();
    let set_date = |date| {
        let date = fs::FileTimes::new().set_modified(date);
        fs::set_times(&raw, date).unwrap();
    };
    // The same bytes with another date are read once, and are good.
    set_date(date + Duration::from_secs(3600));
    assert!(d.without_second().is_empty());
    assert!(d.second_index().hash_when_read(&raw).is_some());

    let mut damaged = fs::read(&raw).unwrap();
    *damaged.last_mut().unwrap() ^= 1;
    fs::write(&raw, &damaged).unwrap();
    fs::remove_file(&xml).unwrap();
    let mut missing = d.without_second();
    missing.sort();
    assert_eq!(missing, [d.photos[2].clone(), d.photos[4].clone()]);

    let only_second = [(2, "B.ARW"), (4, "C0001.MP4")]
        .map(|(i, name)| (d.photos[i].as_str(), d.library.join(name)))
        .to_vec();
    let (_, report, _) = d.import(
        Run {
            only_second,
            ..Default::default()
        },
        &plain,
    );
    assert_eq!((report.checked, report.missing.len()), (5, 0));
    let second = files(&d.second);
    assert_eq!(second["B.ARW"], damaged, "nothing is replaced");
    assert_eq!(second["C0001M01.XML"], b"<NonRealTimeMeta/>");
    assert!(!second.contains_key("C0001-2.MP4"));
    assert!(d.without_second().is_empty());
}

/// Otherwise the JPEG stands beside somebody else's RAW, and the app shows them as one photo.
#[test]
fn a_pair_gets_one_name_on_the_second_drive() {
    for (taken, sidecar) in [
        ("A.ARW", "A-2.xmp"),
        ("A.JPG", "A-2.xmp"),
        ("A.xmp", "A-2.xmp"),
    ] {
        let d = drives();
        fs::write(d.second.join(taken), b"unrelated").unwrap();
        let (_, report, _) = d.import(Run::default(), &plain);
        assert_eq!((report.checked, report.missing.len()), (5, 0));
        let second = files(&d.second);
        assert_eq!(second[taken], b"unrelated");
        assert_eq!(second["A-2.ARW"], fs::read(&d.photos[0]).unwrap());
        assert_eq!(second["A-2.JPG"], fs::read(&d.photos[1]).unwrap());
        assert!(second.contains_key(sidecar));
        assert_eq!(second.len(), 8, "{:?}", second.keys());
    }

    // The RAW is there from an import that broke off: its JPEG joins it, and the RAW stays one.
    let d = drives();
    fs::write(d.second.join("B.ARW"), b"unrelated").unwrap();
    d.import(Run::default(), &|from, to| {
        if from.ends_with("B.JPG") {
            return half(from, to, libc::ENOSPC);
        }
        plain(from, to)
    });
    assert!(files(&d.second).contains_key("B-2.ARW"));
    let (_, report, _) = d.import(Run::default(), &plain);
    assert_eq!(report.checked, 5);
    let second = files(&d.second);
    assert_eq!(second["B-2.JPG"], fs::read(&d.photos[3]).unwrap());
    assert!(!second.contains_key("B.JPG") && !second.contains_key("B-3.ARW"));
}

/// The switch is remembered, so it is still on when somebody imports from the backup itself: the
/// original is then the only thing on the second place, and must not count as the copy of itself.
#[test]
fn an_original_in_the_second_folder_is_no_copy_of_itself() {
    let mut d = drives();
    let dated = || Run {
        by_date: true,
        delete: true,
        ..Default::default()
    };
    d.import(dated(), &plain);
    let backup = files(&d.second);
    let year = fs::read_dir(&d.second).unwrap().next().unwrap().unwrap();
    d.card = year.path();
    d.library = d.root.path().join("new library");
    d.photos = backup
        .keys()
        .filter(|name| !name.ends_with(".xmp") && !name.ends_with(".XML"))
        .map(|name| d.second.join(name).to_string_lossy().into_owned())
        .collect();
    let (summary, report, removed) = d.import(dated(), &plain);
    assert_eq!((summary.completed, summary.failed), (5, 0));
    assert!(removed.is_empty(), "{removed:?}");
    assert_eq!((report.checked, report.originals_kept), (0, 5));
    assert_eq!(files(&d.second), backup);
    assert_eq!(
        look_at(&d.second, &d.library, &d.card).problem,
        Some(FolderProblem::OnCard)
    );
}

/// Imported to another folder before: the second copy belongs to the photo there.
#[test]
fn a_photo_that_was_imported_to_another_folder_gets_its_second_copy() {
    let mut d = drives();
    d.import(Run::default(), &|from, to| half(from, to, libc::ENOSPC));
    let before = std::mem::replace(&mut d.library, d.root.path().join("trip"));
    let to_add = d.to_add();
    assert_eq!(to_add.len(), 5);
    let only_second = to_add
        .iter()
        .map(|photo| {
            let first = photo.archived_as.as_ref().unwrap();
            (photo.path.as_str(), PathBuf::from(first))
        })
        .collect();
    let (summary, report, _) = d.import(
        Run {
            only_second,
            ..Default::default()
        },
        &plain,
    );
    assert_eq!((summary.completed, summary.identical_skipped), (0, 5));
    assert_eq!(report.errors, Vec::<String>::new());
    assert_eq!((report.checked, report.missing.len()), (5, 0));
    assert_eq!(files(&d.second), files(&before));
    assert!(d.to_add().is_empty());
}

/// The second copy is made from the first one, so only the last look at the card sees this.
#[test]
fn an_original_that_changes_during_the_import_stays() {
    let d = drives();
    let (summary, report, removed) = d.import(
        Run {
            delete: true,
            ..Default::default()
        },
        &|from, to| {
            plain(from, to)?;
            if from.ends_with("B.ARW") {
                fs::write(&d.photos[2], vec![55; 70_002])?;
            }
            Ok(())
        },
    );
    assert_eq!((summary.failed, report.checked), (1, 5));
    assert!(!removed.contains(&"B.ARW".to_string()), "{removed:?}");
    assert_eq!(removed.len(), 6);
}
