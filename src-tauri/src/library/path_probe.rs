//! Questions to drives and shares that may not answer. A read on a hung NFS or SMB mount can
//! block for minutes, so each question gets its own thread and one hung share never holds up
//! the others.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError, mpsc};
use std::time::{Duration, Instant};

/// Long enough for an automount or a NAS that has to wake its disks.
const WAIT: Duration = Duration::from_secs(15);

/// Paths whose last question is still unanswered. They aren't asked again until it returns, so
/// a hung share costs one thread, not one per check.
static STUCK: LazyLock<Mutex<HashSet<PathBuf>>> = LazyLock::new(Default::default);

pub(crate) type Question = Box<dyn FnOnce() -> bool + Send>;

fn stuck() -> MutexGuard<'static, HashSet<PathBuf>> {
    STUCK.lock().unwrap_or_else(PoisonError::into_inner)
}

struct Asked {
    path: PathBuf,
    done: Arc<AtomicBool>,
}

impl Drop for Asked {
    fn drop(&mut self) {
        let mut stuck = stuck();
        self.done.store(true, Ordering::Relaxed);
        stuck.remove(&self.path);
    }
}

/// Asks about all paths at the same time. A path that doesn't answer in time counts as `false`.
pub(crate) fn ask_all(questions: Vec<(PathBuf, Question)>) -> Vec<bool> {
    ask_all_within(questions, WAIT)
}

/// `check(path)`, or `false` when it doesn't answer in time.
pub(crate) fn answers(path: &Path, check: impl FnOnce(&Path) -> bool + Send + 'static) -> bool {
    let asked = path.to_path_buf();
    let question: Question = Box::new(move || check(&asked));
    ask_all(vec![(path.to_path_buf(), question)])[0]
}

fn ask_all_within(questions: Vec<(PathBuf, Question)>, wait: Duration) -> Vec<bool> {
    let mut answers = vec![false; questions.len()];
    let mut waiting = Vec::new();
    let (sender, receiver) = mpsc::channel();
    for (index, (path, question)) in questions.into_iter().enumerate() {
        if stuck().contains(&path) {
            continue;
        }
        let done = Arc::new(AtomicBool::new(false));
        let asked = Asked {
            path: path.clone(),
            done: done.clone(),
        };
        let sender = sender.clone();
        let spawned = std::thread::Builder::new()
            .name("path-probe".to_string())
            .spawn(move || {
                let _asked = asked;
                let _ = sender.send((index, question()));
            });
        if spawned.is_ok() {
            waiting.push((path, done));
        }
    }
    drop(sender);
    let deadline = Instant::now() + wait;
    // Ends early once every thread has answered and dropped its sender.
    while let Ok((index, answer)) =
        receiver.recv_timeout(deadline.saturating_duration_since(Instant::now()))
    {
        answers[index] = answer;
    }
    let mut stuck = stuck();
    for (path, done) in waiting {
        if !done.load(Ordering::Relaxed) && stuck.insert(path.clone()) {
            log::warn!("'{}' does not answer", path.display());
        }
    }
    answers
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hung_share_holds_up_nobody_and_is_asked_only_once() {
        let (release, hang) = mpsc::channel::<()>();
        let (asked, calls) = mpsc::channel::<()>();
        let hung = PathBuf::from("/path-probe-test/hung");
        let mut hangs: Vec<Question> = vec![Box::new(move || {
            asked.send(()).unwrap();
            let _ = hang.recv();
            true
        })];
        let mut round = || {
            let question = hangs.pop().unwrap_or_else(|| Box::new(|| true));
            ask_all_within(
                vec![
                    (hung.clone(), question),
                    ("/path-probe-test/fine".into(), Box::new(|| true)),
                    ("/path-probe-test/gone".into(), Box::new(|| false)),
                ],
                Duration::from_millis(300),
            )
        };
        assert_eq!(round(), [false, true, false]);
        // The second question for the hung path would say yes, but is never asked.
        assert_eq!(round(), [false, true, false]);
        assert_eq!(calls.try_iter().count(), 1);

        release.send(()).unwrap();
        let freed = Instant::now() + Duration::from_secs(10);
        while stuck().contains(&hung) && Instant::now() < freed {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(round(), [true, true, false]);
    }
}
