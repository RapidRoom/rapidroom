use super::*;
use std::sync::mpsc;

fn queued(paths: &[&str]) -> Arc<ThumbnailManager> {
    let manager = ThumbnailManager::new();
    manager
        .queue
        .lock()
        .unwrap()
        .extend(paths.iter().map(|path| path.to_string()));
    manager
}

/// As the workers take them.
fn taken(manager: &ThumbnailManager) -> Vec<String> {
    manager.queue.lock().unwrap().drain(..).rev().collect()
}

fn names(paths: &[&str]) -> Vec<String> {
    paths.iter().map(|path| path.to_string()).collect()
}

#[test]
fn photos_in_view_come_first_and_passed_ones_are_left_out() {
    let manager = queued(&["old", "view-2", "passed", "view-1", "around"]);
    let dropped = reorder(
        &manager,
        &names(&["view-1", "made-already", "view-2"]),
        &names(&["passed", "view-2"]),
    );
    assert_eq!(dropped, ["passed"]);
    assert_eq!(taken(&manager), ["view-1", "view-2", "around", "old"]);
}

#[test]
fn a_lookup_does_not_wait_for_photos_that_are_being_read() {
    let (release, held) = mpsc::channel::<()>();
    let held = std::sync::Mutex::new(held);
    let (answer, answered) = mpsc::channel();
    std::thread::scope(|scope| {
        scope.spawn(|| {
            read_rest_of_folder(|| {
                rayon::broadcast(|_| {
                    let _ = held.lock().unwrap().recv();
                })
            })
        });
        scope.spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            answer.send(look_up(|| 1)).unwrap();
        });
        let found = answered.recv_timeout(Duration::from_secs(10));
        drop(release);
        assert_eq!(found, Ok(1));
    });
}

#[test]
fn the_rest_of_the_folder_waits_for_thumbnails_but_not_for_ever() {
    let manager = queued(&["view"]);
    let start = Instant::now();
    wait_for(&manager, Duration::from_millis(60));
    assert!(start.elapsed() >= Duration::from_millis(60));

    let worker = manager.clone();
    let made = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(40));
        worker.queue.lock().unwrap().clear();
    });
    wait_for(&manager, Duration::from_secs(60));
    made.join().unwrap();
    assert!(manager.queue.lock().unwrap().is_empty());

    let looking_up = LookingUp::start(&manager);
    assert!(are_waiting(&manager));
    drop(looking_up);
    assert!(!are_waiting(&manager));
}
