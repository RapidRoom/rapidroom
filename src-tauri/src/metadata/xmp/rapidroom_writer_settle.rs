use super::*;
use crate::library::rapidroom_file_actions::lock_within;

/// Lets metadata writes that were asked for before a rename, move, copy or delete reach the disk
/// first: a rating, flag or edit that is being saved, and the `.xmp` files still queued for
/// `targets` (photos, with their RAW+JPEG partner, or folders).
///
/// Can wait for a long time, so commands that call this must not run on the window's thread.
pub fn settle_writes<P: AsRef<Path>>(targets: &[P]) -> Result<(), String> {
    // Some commands call this on an async worker, which must stay free for the others.
    tokio::task::block_in_place(|| {
        let saving = &crate::library::jpeg_culling::ACTION;
        drop(lock_within(saving, SETTLE_WAIT).ok_or(TOO_LONG)?);
        settle_within(SETTLE_WAIT, targets)
    })
}

const SETTLE_WAIT: Duration = Duration::from_secs(30);
const TOO_LONG: &str = "Saving ratings and keywords is taking too long";

fn settle_within<P: AsRef<Path>>(timeout: Duration, targets: &[P]) -> Result<(), String> {
    let mut wanted = HashSet::new();
    for target in targets {
        let path =
            crate::library::sidecars::parse_virtual_path(&target.as_ref().to_string_lossy()).0;
        wanted.insert(path.with_extension(""));
        wanted.insert(path);
    }
    let affected = |source: &Path| {
        source.ancestors().any(|path| wanted.contains(path))
            || wanted.contains(&source.with_extension(""))
    };
    let mut queued = queue();
    let jobs = queued
        .pending
        .extract_if(|source, _| affected(source))
        .collect();
    let (_queue, waited) = WAKE
        .wait_timeout_while(write_jobs(queued, jobs), timeout, |queue| {
            queue.writing.iter().any(|source| affected(source))
        })
        .unwrap_or_else(PoisonError::into_inner);
    if waited.timed_out() {
        return Err(TOO_LONG.into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::rapidroom_file_ops::{move_files_on_disk, rename_files_on_disk};
    use crate::metadata::sidecar::{apply_user_rating, get_primary_sidecar_path, update_sidecar};
    use crate::metadata::xmp::extract_xmp_rating;
    use std::fs;

    struct Shoot {
        _catalog: MutexGuard<'static, ()>,
        dir: tempfile::TempDir,
    }

    impl Shoot {
        fn new() -> Self {
            let catalog = crate::catalog::index::rapidroom_tests::catalog_guard();
            crate::metadata::xmp::configure(&crate::app::settings::AppSettings {
                enable_xmp_sync: Some(true),
                create_xmp_if_missing: Some(true),
                ..Default::default()
            });
            let dir = tempfile::tempdir().unwrap();
            Self {
                _catalog: catalog,
                dir,
            }
        }

        /// A photo whose new rating is in the `.rrdata`, with the `.xmp` still queued.
        fn rated(&self, name: &str) -> PathBuf {
            let photo = self.dir.path().join(name);
            fs::create_dir_all(photo.parent().unwrap()).unwrap();
            fs::write(&photo, name).unwrap();
            update_sidecar(&get_primary_sidecar_path(&photo), &photo, |metadata| {
                apply_user_rating(metadata, 5)
            })
            .unwrap();
            assert!(is_queued(&photo));
            photo
        }
    }

    fn is_queued(photo: &Path) -> bool {
        queue().pending.contains_key(photo)
    }

    fn settle(target: &Path) -> String {
        let target = target.to_string_lossy().into_owned();
        crate::video::project_files::settle_writes(&[&target]).unwrap();
        target
    }

    fn rating(xmp: &Path) -> Option<i32> {
        extract_xmp_rating(&fs::read_to_string(xmp).unwrap()).map(i32::from)
    }

    #[test]
    fn a_queued_xmp_is_written_before_its_photo_is_renamed_or_moved() {
        let shoot = Shoot::new();
        let (photo, other) = (shoot.rated("a/IMG.ARW"), shoot.rated("a/IMG_2.ARW"));
        let target = settle(&photo);
        rename_files_on_disk(&[target], "Trip", &Default::default()).unwrap();
        let folder = photo.parent().unwrap();
        assert_eq!(rating(&folder.join("Trip.xmp")), Some(5));

        let target = settle(&other);
        let into = shoot.dir.path().join("b");
        fs::create_dir(&into).unwrap();
        move_files_on_disk(&[target], &into.to_string_lossy()).unwrap();
        assert_eq!(rating(&into.join("IMG_2.xmp")), Some(5));
        assert!(!is_queued(&photo) && !is_queued(&other));
    }

    #[test]
    fn partners_virtual_copies_and_folders_count_as_the_photo() {
        let shoot = Shoot::new();
        let jpeg = shoot.rated("a/IMG.JPG");
        settle(&jpeg.with_extension("ARW"));
        assert!(!is_queued(&jpeg));
        let raw = shoot.rated("a/IMG.ARW");
        settle(Path::new(&format!("{}?vc=a1b2c3", raw.display())));
        assert!(!is_queued(&raw));
        let nested = shoot.rated("a/day/IMG.ARW");
        settle(jpeg.parent().unwrap());
        assert!(!is_queued(&nested));
    }

    #[test]
    fn a_rating_given_while_an_action_waits_is_saved_before_it_starts() {
        use crate::library::rapidroom_file_actions::begin;
        let shoot = Shoot::new();
        let photo = shoot.dir.path().join("a/IMG.ARW");
        fs::create_dir(photo.parent().unwrap()).unwrap();
        let running = begin(&[&photo]).unwrap();
        let target = photo.clone();
        let waiting = std::thread::spawn(move || {
            let _action = begin(&[&target]).unwrap();
            is_queued(&target)
        });
        std::thread::sleep(Duration::from_millis(100));
        shoot.rated("a/IMG.ARW");
        drop(running);
        assert!(!waiting.join().unwrap());
    }

    #[test]
    fn it_waits_for_a_metadata_command_and_a_write_in_progress() {
        let _shoot = Shoot::new();
        let photo = PathBuf::from("/photos/IMG.ARW");
        let saving = crate::library::jpeg_culling::action_guard().unwrap();
        let (done, settled) = std::sync::mpsc::channel();
        let target = photo.clone();
        let waiting = std::thread::spawn(move || {
            settle(&target);
            done.send(()).unwrap();
        });
        let early = settled.recv_timeout(Duration::from_millis(200));
        drop(saving);
        waiting.join().unwrap();
        assert!(early.is_err());

        // Jobs of other tests must not start the writer in between.
        let mut queued = queue();
        let others = std::mem::take(&mut queued.pending);
        let mut idle = WAKE
            .wait_while(queued, |queue| !queue.writing.is_empty())
            .unwrap();
        idle.writing = vec![photo.clone()];
        drop(idle);
        let busy = settle_within(Duration::from_millis(50), &[&photo]);
        let unrelated = settle_within(Duration::from_millis(50), &["/photos/IMG_2.ARW"]);
        let mut queued = queue();
        queued.writing.clear();
        queued.pending.extend(others);
        drop(queued);
        assert!(busy.is_err());
        assert!(unrelated.is_ok());
    }

    #[test]
    fn a_command_that_hangs_or_crashed_does_not_block_files_for_good() {
        static COMMAND: Mutex<()> = Mutex::new(());
        let wait = || lock_within(&COMMAND, Duration::from_millis(50)).is_some();
        let saving = COMMAND.lock().unwrap();
        assert!(!std::thread::spawn(wait).join().unwrap());
        drop(saving);

        let crashed = std::thread::spawn(|| {
            let _saving = COMMAND.lock().unwrap();
            panic!("a metadata command crashed");
        });
        assert!(crashed.join().is_err());
        assert!(wait());
    }

    #[test]
    fn a_second_file_action_waits_for_the_xmp_the_first_one_is_writing() {
        let shoot = Shoot::new();
        let photo = shoot.rated("a/IMG.ARW");
        let target = photo.clone();
        let (first, second) =
            crate::metadata::sidecar::with_sidecar_lock(&get_primary_sidecar_path(&photo), || {
                let first = std::thread::spawn(move || settle_within(SETTLE_WAIT, &[target]));
                while is_queued(&photo) {
                    std::thread::sleep(Duration::from_millis(1));
                }
                (first, settle_within(Duration::from_millis(50), &[&photo]))
            })
            .unwrap();
        assert!(second.is_err());
        first.join().unwrap().unwrap();
        assert!(photo.with_extension("xmp").exists());
        settle_within(Duration::ZERO, &[&photo]).unwrap();
    }
}
