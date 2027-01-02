use super::*;
use std::sync::mpsc;
use std::time::{Duration, Instant};

static TEST_CACHE: BaseCache = BaseCache::new(
    "pending-test",
    "bin",
    b"RRTESTA1",
    b"RRTESTA0",
    "pending-test",
    "Pending test",
);

fn base() -> DynamicImage {
    DynamicImage::ImageRgb32F(Rgb32FImage::new(4, 4))
}

fn attempt(
    cache: &'static BaseCache,
    key: &str,
    run: impl FnOnce() -> Result<Rgb32FImage, String>,
) -> Attempt {
    cache.run_blocking(
        "/tmp/pending-test.raw",
        &base(),
        key.to_string(),
        async { Ok::<(), String>(()) },
        |(), _, _| run(),
        &|_| {},
    )
}

fn panics_with_waiter(key: &'static str) -> (Attempt, Attempt) {
    let (started_tx, started_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let generator = std::thread::spawn(move || {
        attempt(&TEST_CACHE, key, || {
            started_tx.send(()).unwrap();
            release_rx.recv().unwrap();
            panic!("boom");
        })
    });
    started_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(TEST_CACHE.is_pending(key));

    let (waiter_tx, waiter_rx) = mpsc::channel();
    let waiter = std::thread::spawn(move || {
        let mut first = true;
        loop {
            let result = attempt(&TEST_CACHE, key, || Err("waiter generator failed".into()));
            if matches!(result, Attempt::Busy) {
                if first {
                    waiter_tx.send(()).unwrap();
                    first = false;
                }
                std::thread::sleep(Duration::from_millis(10));
                continue;
            }
            return result;
        }
    });
    waiter_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    release_tx.send(()).unwrap();

    let deadline = Instant::now() + Duration::from_secs(10);
    let join = |handle: std::thread::JoinHandle<Attempt>| {
        while !handle.is_finished() {
            assert!(Instant::now() < deadline, "timed out: key stuck in pending");
            std::thread::sleep(Duration::from_millis(10));
        }
        handle.join().unwrap()
    };
    (join(generator), join(waiter))
}

#[test]
fn a_panicking_generator_releases_the_key_and_waiters_get_an_error() {
    let (generator, waiter) = panics_with_waiter("panic-key");
    match generator {
        Attempt::Ran(Err(e)) => assert!(e.contains("boom"), "{e}"),
        _ => panic!("the panic should come back as an error"),
    }
    assert!(matches!(waiter, Attempt::Ran(Err(e)) if e == "waiter generator failed"));
    assert!(!TEST_CACHE.is_pending("panic-key"));
}

#[test]
fn a_request_after_a_panic_generates_again() {
    let _ = panics_with_waiter("retry-key");
    let result = attempt(&TEST_CACHE, "retry-key", || Ok(Rgb32FImage::new(4, 4)));
    assert!(matches!(result, Attempt::Ran(Ok(true))));
    assert!(!TEST_CACHE.is_pending("retry-key"));
    let again = attempt(&TEST_CACHE, "retry-key", || panic!("already cached"));
    assert!(matches!(again, Attempt::Cached));
}

#[test]
fn an_error_from_the_generator_also_releases_the_key() {
    let result = attempt(&TEST_CACHE, "err-key", || Err("nope".into()));
    assert!(matches!(result, Attempt::Ran(Err(e)) if e == "nope"));
    assert!(!TEST_CACHE.is_pending("err-key"));
}

#[test]
fn a_failure_is_the_edits_own_only_when_the_edit_asked_for_it() {
    let recipe =
        |method: &str| serde_json::json!({ "aiDenoiseEnabled": true, "aiDenoiseMethod": method });
    let path = "/tmp/for-edit-test.raw";
    let key = |method: &str| crate::ai::denoise::wanted_keys(path, &recipe(method)).remove(0);
    let for_edit = |key: &str| result_payload(path, Some("nope"), key)["forEdit"].clone();
    assert_ne!(key("nind"), key("bm3d"));

    crate::ai::jobs::note_edit_bases(path, &recipe("nind"));
    assert_eq!(for_edit(&key("nind")), true);
    assert_eq!(
        for_edit(&key("bm3d")),
        false,
        "only the compared step wants this one"
    );

    crate::ai::jobs::note_edit_bases(path, &serde_json::json!({ "aiDenoiseEnabled": false }));
    assert_eq!(for_edit(&key("nind")), false, "the edit has denoise off");
}
