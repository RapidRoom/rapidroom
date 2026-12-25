//! What a move asks of the disk, and what is left when it stops halfway. The test program puts itself
//! between Rust and the C library, so it sees every question about the test folder and can crash the
//! move, or change a file, right before any of them.
use super::*;
use crate::library::rapidroom_file_ops::{MoveOutcome, move_files_and_update_references};
use disk::{Meanwhile, watch};
use little_exif::{exif_tag::ExifTag, metadata::Metadata};
use std::collections::BTreeMap;
use std::process::Command;

mod disk {
    use std::collections::HashMap;
    use std::ffi::{CStr, CString, c_char, c_int, c_uint};
    use std::sync::{Mutex, MutexGuard, PoisonError};

    pub type Meanwhile = Box<dyn FnOnce() + Send>;

    #[derive(Default)]
    pub struct Watched {
        /// Only this folder is looked at, so other tests don't count.
        pub root: String,
        pub questions: Vec<String>,
        /// Runs before the question with this number.
        pub meanwhile: Option<(usize, Meanwhile)>,
        /// Gives each name its own file number, as some network drives do.
        pub numbers_names: bool,
        /// Repeats its first answer about a file, as FUSE drives do for a second.
        pub remembered: Option<HashMap<CString, libc::statx>>,
    }

    static WATCHED: Mutex<Option<Watched>> = Mutex::new(None);
    static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

    fn watched() -> MutexGuard<'static, Option<Watched>> {
        WATCHED.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Runs `action` and gives what it asked.
    pub fn watch<R>(watch: Watched, action: impl FnOnce() -> R) -> (R, Vec<String>) {
        let _turn = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
        *watched() = Some(watch);
        let result = action();
        let watch = watched().take().unwrap();
        (result, watch.questions)
    }

    /// Whether the name gets a file number of its own.
    fn note(kind: &str, path: *const c_char) -> bool {
        // SAFETY: callers pass the path that they were given for the C library.
        let path = match unsafe { path.as_ref() } {
            Some(_) => unsafe { CStr::from_ptr(path) }.to_string_lossy(),
            None => return false,
        };
        let mut guard = watched();
        let Some(watch) = guard.as_mut().filter(|watch| path.starts_with(&watch.root)) else {
            return false;
        };
        watch.questions.push(format!("{kind} {path}"));
        let (count, numbers_names) = (watch.questions.len(), watch.numbers_names);
        let is_due = |(at, _): &mut (usize, Meanwhile)| *at == count;
        let meanwhile = watch.meanwhile.take_if(is_due);
        drop(guard);
        if let Some((_, meanwhile)) = meanwhile {
            meanwhile();
        }
        numbers_names && !path.ends_with("-lock")
    }

    fn repeat(path: &CStr, found: &mut libc::statx) {
        let mut guard = watched();
        let Some(watch) = guard.as_mut() else { return };
        if !path.to_string_lossy().starts_with(&watch.root) {
            return;
        }
        if let Some(remembered) = &mut watch.remembered {
            let first = remembered.entry(path.to_owned()).or_insert(*found);
            if first.stx_ino != found.stx_ino {
                *first = *found;
            }
            *found = *first;
        }
    }

    #[unsafe(no_mangle)]
    unsafe extern "C" fn statx(
        folder: c_int,
        path: *const c_char,
        flags: c_int,
        mask: c_uint,
        found: *mut libc::statx,
    ) -> c_int {
        let has_own_number = note("stat", path);
        // SAFETY: passes on what the caller gave.
        unsafe {
            let result = libc::syscall(libc::SYS_statx, folder, path, flags, mask, found) as c_int;
            if has_own_number && result == 0 {
                let name = CStr::from_ptr(path).to_bytes();
                (*found).stx_ino = name.iter().fold(7, |sum: u64, byte| {
                    sum.wrapping_mul(31).wrapping_add(u64::from(*byte))
                });
            }
            if result == 0 && !path.is_null() {
                repeat(CStr::from_ptr(path), &mut *found);
            }
            result
        }
    }

    #[unsafe(no_mangle)]
    unsafe extern "C" fn open64(path: *const c_char, flags: c_int, mode: libc::mode_t) -> c_int {
        note("open", path);
        // SAFETY: passes on what the caller gave.
        unsafe { libc::syscall(libc::SYS_openat, libc::AT_FDCWD, path, flags, mode) as c_int }
    }

    #[unsafe(no_mangle)]
    unsafe extern "C" fn opendir(path: *const c_char) -> *mut libc::DIR {
        note("list", path);
        // SAFETY: passes on what the caller gave.
        unsafe {
            let flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC;
            match libc::syscall(libc::SYS_openat, libc::AT_FDCWD, path, flags) as c_int {
                -1 => std::ptr::null_mut(),
                folder => libc::fdopendir(folder),
            }
        }
    }
}

type Files = BTreeMap<String, Vec<u8>>;

struct Library {
    root: PathBuf,
    _dir: Option<tempfile::TempDir>,
}

/// A small photo with its date.
fn photo(date: &str) -> Vec<u8> {
    let mut photo = std::io::Cursor::new(Vec::new());
    image::DynamicImage::new_rgb8(8, 6)
        .write_to(&mut photo, image::ImageFormat::Jpeg)
        .unwrap();
    let mut photo = photo.into_inner();
    let mut metadata = Metadata::new();
    metadata.set_tag(ExifTag::DateTimeOriginal(date.into()));
    metadata
        .write_to_vec(&mut photo, little_exif::filetype::FileExtension::JPEG)
        .unwrap();
    photo
}

impl Library {
    /// Photos in the folder of 1 January, taken on the `days` after it in turn. Every second one
    /// has all kinds of sidecars, the others only edits.
    fn new(count: usize, days: usize) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let library = Self {
            root: dir.path().to_path_buf(),
            _dir: Some(dir),
        };
        fs::create_dir(library.wrong()).unwrap();
        for number in 0..count {
            let date = format!("2026:01:{:02} 12:00:00", number % days + 2);
            let exif = serde_json::json!({"DateTimeOriginal": date});
            let edits =
                serde_json::json!({"version": 1, "rating": 3, "adjustments": null, "exif": exif});
            library.write(&format!("IMG_{number:03}.JPG"), &photo(&date));
            library.write(
                &format!("IMG_{number:03}.JPG.rrdata"),
                edits.to_string().as_bytes(),
            );
            for sidecar in [".JPG.rrhistory", ".xmp"]
                .iter()
                .filter(|_| number % 2 == 0)
            {
                library.write(&format!("IMG_{number:03}{sidecar}"), date.as_bytes());
            }
        }
        library
    }

    fn wrong(&self) -> PathBuf {
        self.root.join("2026-01-01")
    }

    fn write(&self, name: &str, content: &[u8]) {
        fs::write(self.wrong().join(name), content).unwrap();
    }

    fn watched(&self) -> disk::Watched {
        disk::Watched {
            root: self.root.to_string_lossy().into_owned(),
            ..disk::Watched::default()
        }
    }

    fn move_photos(&self, photos: &[String]) -> Result<MoveOutcome, String> {
        let roots = [self.root.clone()];
        let preview = plan_date_folder_moves(photos, &roots, None)?;
        let receipts = self.root.join("receipts");
        execute_preview_with(&preview, &roots, None, |group, destination| {
            let destination = destination.to_string_lossy();
            move_files_and_update_references(group, &destination, &receipts, |_| Ok(()))
        })
    }

    fn photos(&self) -> Vec<String> {
        let photos = self.files_in("2026-01-01").into_keys();
        let photos = photos.filter(|name| name.ends_with(".JPG"));
        let path = |name| self.wrong().join(name).to_string_lossy().into_owned();
        photos.map(path).collect()
    }

    fn files_in(&self, folder: &str) -> Files {
        let entries = fs::read_dir(self.root.join(folder)).into_iter();
        let files = entries.flatten().map(|entry| {
            let entry = entry.unwrap();
            let name = entry.file_name().to_string_lossy().into_owned();
            (name, fs::read(entry.path()).unwrap())
        });
        files.filter(|(name, _)| !name.starts_with('.')).collect()
    }

    /// The files of all date folders. A file that is in two of them is the same in both.
    fn all_files(&self) -> Files {
        let mut files = Files::new();
        for day in 1..=9 {
            for (name, content) in self.files_in(&format!("2026-01-{day:02}")) {
                let known = files.insert(name.clone(), content.clone());
                assert!(known.is_none_or(|known| known == content), "{name} differs");
            }
        }
        files
    }

    /// Each photo with all its sidecars in one folder.
    fn assert_whole(&self, before: &Files, when: &str) {
        let folders: Vec<_> = (1..=9)
            .map(|day| self.files_in(&format!("2026-01-{day:02}")))
            .collect();
        for photo in before.keys().filter(|name| name.ends_with(".JPG")) {
            let stem = photo.trim_end_matches(".JPG");
            let mut files = before.iter().filter(|(name, _)| name.starts_with(stem));
            let is_whole = |folder: &Files| {
                files
                    .clone()
                    .all(|(name, content)| folder.get(name) == Some(content))
            };
            assert!(folders.iter().any(is_whole), "{when}: {photo} is in pieces");
            assert!(files.next().is_some());
        }
    }
}

#[test]
fn a_move_asks_little_of_the_disk() {
    for numbers_names in [false, true] {
        let library = Library::new(40, 2);
        let (before, photos) = (library.all_files(), library.photos());
        let watched = disk::Watched {
            numbers_names,
            ..library.watched()
        };
        let (outcome, questions) = watch(watched, || library.move_photos(&photos).unwrap());
        assert_eq!((outcome.error, outcome.moved.len()), (None, 40));
        assert!(library.files_in("2026-01-01").is_empty());
        assert_eq!(library.all_files(), before);

        // The receipts are on the computer itself.
        let questions = Vec::from_iter(questions.iter().filter(|q| !q.contains("/receipts")));
        let count = |kind: &str| questions.iter().filter(|q| q.starts_with(kind)).count();
        println!(
            "{} stat, {} open, {} list",
            count("stat"),
            count("open"),
            count("list")
        );
        let of_one = questions.iter().filter(|q| q.contains("IMG_010"));
        println!("One photo: {:#?}", Vec::from_iter(of_one));
        // Before #954 it was 86 for each photo, and 220 listings. Now 32, or 48 when other tests
        // have opened the search index.
        assert!(questions.len() < 40 * 60, "{} questions", questions.len());
        assert!(count("list") < 20, "{} listings", count("list"));
        // A photo can be large, and a new hard link holds the same bytes.
        let reads = questions
            .iter()
            .filter(|q| q.starts_with("open") && q.ends_with(".JPG"));
        assert_eq!(reads.count(), 0);
    }
}

/// On tmpfs and Btrfs a saved file gets another place in the folder.
#[test]
fn a_sidecar_that_is_saved_again_does_not_change_the_plan() {
    let library = Library::new(1, 1);
    let roots = [library.root.clone()];
    let plan = || plan_date_folder_moves(&library.photos(), &roots, None).unwrap();
    let before = plan();
    assert_eq!(before.moves[0].files.len(), 4);
    for name in library.files_in("2026-01-01").keys() {
        let path = library.wrong().join(name);
        fs::copy(&path, library.root.join("new")).unwrap();
        fs::rename(library.root.join("new"), &path).unwrap();
        assert!(same_plan(&plan(), &before), "{name}");
    }
}

/// Another program deletes the target photo or saves the source photo again, at any point. Also on
/// a drive that does not show at once in the source that the target is gone.
#[test]
fn a_photo_that_changes_during_the_move_is_not_lost() {
    let change = |at: usize, is_deleted: bool, remembers: bool| {
        let library = Library::new(1, 1);
        let (source, target) = (
            library.wrong().join("IMG_000.JPG"),
            library.root.join("2026-01-02/IMG_000.JPG"),
        );
        let new = library.root.join("new");
        let happened = std::sync::Arc::new(std::sync::Mutex::new(false));
        let note = happened.clone();
        let meanwhile: Meanwhile = Box::new(move || {
            *note.lock().unwrap() = if !source.exists() {
                false
            } else if is_deleted {
                fs::remove_file(target).is_ok()
            } else {
                fs::write(&new, "saved again")
                    .and_then(|()| fs::rename(&new, &source))
                    .is_ok()
            };
        });
        let watched = disk::Watched {
            meanwhile: Some((at, meanwhile)),
            remembered: remembers.then(HashMap::new),
            ..library.watched()
        };
        let photos = library.photos();
        let (_, questions) = watch(watched, || library.move_photos(&photos));
        let content = if is_deleted {
            photo("2026:01:02 12:00:00")
        } else {
            b"saved again".to_vec()
        };
        let is_there = ["2026-01-01", "2026-01-02"].iter().any(|folder| {
            let files = library.files_in(folder);
            files
                .get("IMG_000.JPG")
                .is_some_and(|photo| *photo == content)
        });
        let is_lost = *happened.lock().unwrap() && !is_there;
        (questions.len(), is_lost.then(|| questions[at - 1].clone()))
    };
    for (is_deleted, remembers) in [(true, false), (false, false), (true, true)] {
        let mut lost = Vec::new();
        let mut at = 1;
        loop {
            let (count, lost_at) = change(at, is_deleted, remembers);
            lost.extend(lost_at);
            if count < at {
                break;
            }
            at += 1;
        }
        assert!(at > 30);
        // Between the last look and the removal, no question can tell any more.
        let last_look = |question: &String| {
            question.starts_with("stat ") && question.ends_with("2026-01-01/IMG_000.JPG")
        };
        let is_last_look = remembers && lost.len() == 1 && last_look(&lost[0]);
        assert!(
            lost.is_empty() || is_last_look,
            "deleted: {is_deleted}, remembers: {remembers}, lost at {lost:#?}"
        );
    }
}

const STOP_AT: &str = "RR_STOP_MOVE_AT";
const STOP_IN: &str = "RR_STOP_MOVE_IN";

/// The move that the next test runs in a process of its own, to crash it.
#[test]
fn a_move_that_may_crash() {
    let (Ok(at), Ok(root)) = (std::env::var(STOP_AT), std::env::var(STOP_IN)) else {
        return;
    };
    let library = Library {
        root: root.into(),
        _dir: None,
    };
    // SAFETY: ends the process at once, as a crash does.
    let crash: Meanwhile = Box::new(|| unsafe { libc::_exit(9) });
    let watched = disk::Watched {
        meanwhile: Some((at.parse().unwrap(), crash)),
        ..library.watched()
    };
    let photos = library.photos();
    let (outcome, _) = watch(watched, || library.move_photos(&photos).unwrap());
    assert_eq!(outcome.error, None);
}

#[test]
fn a_crash_at_any_point_leaves_every_photo_whole_and_the_move_can_go_on() {
    let crash = |at: usize| {
        let library = Library::new(3, 2);
        let before = library.all_files();
        let result = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                &format!(
                    "{}::a_move_that_may_crash",
                    &module_path!()["rapidraw_lib::".len()..]
                ),
            ])
            .env(STOP_AT, at.to_string())
            .env(STOP_IN, &library.root)
            .output()
            .unwrap();
        let is_crashed = result.status.code() == Some(9);
        assert!(is_crashed || result.status.success(), "{result:?}");
        library.assert_whole(&before, &format!("crash at {at}"));
        assert_eq!(library.all_files(), before, "crash at {at}");

        let outcome = library.move_photos(&library.photos()).unwrap();
        assert_eq!(outcome.error, None, "after a crash at {at}");
        assert!(
            library.files_in("2026-01-01").is_empty(),
            "after a crash at {at}"
        );
        assert_eq!(library.all_files(), before, "after a crash at {at}");
        is_crashed
    };
    let crashes: usize = (0..12)
        .into_par_iter()
        .map(|start| {
            let points = (start + 1..).step_by(12);
            points.take_while(|at| crash(*at)).count()
        })
        .sum();
    assert!(crashes > 60, "only {crashes} points");
}
