use super::*;
use std::sync::Barrier;
use std::time::Duration;

/// The whole app has one opened photo, so the tests that open one take turns.
static OPENING: Mutex<()> = Mutex::new(());

#[test]
fn other_work_gets_its_turn_while_a_batch_runs() {
    let (started, has_started) = channel();
    let (release, released) = channel::<()>();
    let released = Mutex::new(released);
    let batch = spawn_write_batch(Vec::new(), move || {
        let paths: Vec<String> = (0..1000).map(|i| format!("/photo-{i}")).collect();
        write_batch(&paths).for_each_with(started, |started, _| {
            let _ = started.send(());
            // Until the sender is dropped.
            let _ = released.lock().unwrap().recv();
        });
    });
    for _ in 0..in_write_pool(false, rayon::current_num_threads) {
        has_started.recv().unwrap();
        // Lets the next worker take its photo.
        let _ = release.send(());
    }
    let (decoded, is_decoded) = channel();
    std::thread::spawn(move || decoded.send((0..64).into_par_iter().sum::<i32>()));
    let result = is_decoded.recv_timeout(Duration::from_secs(20));
    drop(release);
    tauri::async_runtime::block_on(batch).unwrap();
    assert_eq!(result, Ok(2016));
}

#[test]
fn the_opened_photo_is_written_next_and_no_photo_twice() {
    const WORKERS: usize = 4;
    let _turn = OPENING.lock().unwrap_or_else(PoisonError::into_inner);
    let paths: Vec<String> = (0..2000).map(|i| format!("/batch/{i}")).collect();
    let order = Mutex::new(Vec::new());
    // Every worker has a photo before one of them takes another. Without this, a worker that has to
    // wait for the processor writes its photo long after the others went on.
    let round = Barrier::new(WORKERS);
    write_photo_first(paths[1700].clone());
    let pool = rayon::ThreadPoolBuilder::new().num_threads(WORKERS);
    pool.build().unwrap().install(|| {
        write_batch(&paths).for_each_with((), |(), path| {
            let mut written = order.lock().unwrap();
            written.push(path.clone());
            let count = written.len();
            drop(written);
            if count == WORKERS {
                write_photo_first(paths[1990].clone());
            }
            if count <= 3 * WORKERS {
                round.wait();
            }
        });
    });
    let mut order = order.into_inner().unwrap();
    let place = |path: &String| order.iter().position(|written| written == path).unwrap();
    assert!(place(&paths[1700]) < WORKERS);
    assert!((WORKERS..2 * WORKERS).contains(&place(&paths[1990])));
    order.sort();
    order.dedup();
    assert_eq!(order.len(), paths.len());
}

#[test]
fn the_opened_photo_is_reported_at_once_and_the_others_together() {
    let _turn = OPENING.lock().unwrap_or_else(PoisonError::into_inner);
    let paths: Vec<String> = (0..2000).map(|i| format!("/report/{i}")).collect();
    let (sender, messages) = channel();
    let page = Channel::new(move |body| {
        let _ = sender.send(body.deserialize::<Vec<String>>()?);
        Ok(())
    });
    write_photo_first(paths[1500].clone());
    in_write_pool(false, || {
        write_batch(&paths)
            .report_to(Some(page))
            .for_each_with((), |(), _| std::thread::sleep(Duration::from_millis(15)));
    });
    let messages: Vec<Vec<String>> = messages.into_iter().collect();
    assert!(messages[0].contains(&paths[1500]));
    assert!(messages[0].len() <= 2 * in_write_pool(false, rayon::current_num_threads));
    assert!(messages.len() > 1 && messages.len() < 200);
}

#[test]
fn a_command_ends_before_the_next_one_begins() {
    let (started, has_started) = channel();
    let paths: Vec<String> = (0..64).map(|i| format!("/first/{i}")).collect();
    let first = spawn_write_batch(Vec::new(), move || {
        write_batch(&paths).for_each_with(started, |started, path| {
            let _ = started.send(());
            // The last worker of the command keeps the others waiting for it.
            let millis = if path == "/first/63" { 500 } else { 5 };
            std::thread::sleep(Duration::from_millis(millis));
        });
    });
    has_started.recv().unwrap();
    let (first_ended, wait_for_first) = channel::<()>();
    let wait_for_first = Mutex::new(wait_for_first);
    let second = spawn_write_batch(Vec::new(), move || {
        let paths: Vec<String> = (0..64).map(|i| format!("/second/{i}")).collect();
        let in_time = AtomicBool::new(true);
        write_batch(&paths).for_each_with((), |(), _| {
            let ended = wait_for_first.lock().unwrap();
            if in_time.load(Ordering::Relaxed)
                && ended.recv_timeout(Duration::from_secs(10)).is_err()
            {
                in_time.store(false, Ordering::Relaxed);
            }
        });
        in_time.into_inner()
    });
    tauri::async_runtime::block_on(first).unwrap();
    for _ in 0..64 {
        let _ = first_ended.send(());
    }
    assert!(tauri::async_runtime::block_on(second).unwrap());
}

#[test]
fn a_share_gets_fewer_writes_at_once() {
    assert_eq!(
        in_write_pool(true, rayon::current_num_threads),
        SHARE_WRITERS
    );
    assert!(in_write_pool(false, rayon::current_num_threads) >= WRITERS);
}
