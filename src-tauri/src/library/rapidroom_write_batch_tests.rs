use super::*;
use std::sync::mpsc::channel;
use std::time::Duration;

#[test]
fn other_work_gets_its_turn_while_a_batch_runs() {
    let (started, has_started) = channel();
    let (release, released) = channel::<()>();
    let released = Mutex::new(released);
    let batch = spawn_write_batch(move || {
        let paths: Vec<String> = (0..1000).map(|i| format!("/photo-{i}")).collect();
        write_batch(&paths).for_each_with(started, |started, _| {
            let _ = started.send(());
            // Until the sender is dropped.
            let _ = released.lock().unwrap().recv();
        });
    });
    for _ in 0..rayon::current_num_threads() {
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
    let paths: Vec<String> = (0..2000).map(|i| format!("/batch/{i}")).collect();
    let order = Mutex::new(Vec::new());
    write_photo_first(paths[1500].clone());
    in_write_pool(|| {
        write_batch(&paths).for_each_with((), |(), path| {
            let mut order = order.lock().unwrap();
            order.push(path.clone());
            if order.len() == 300 {
                write_photo_first(paths[1990].clone());
            }
        });
    });
    let mut order = order.into_inner().unwrap();
    let place = |path: &String| order.iter().position(|written| written == path).unwrap();
    let workers = rayon::current_num_threads();
    assert!(place(&paths[1500]) <= workers);
    // Already written at 300, or one of the next.
    assert!(place(&paths[1990]) <= 300 + 2 * workers);
    order.sort();
    order.dedup();
    assert_eq!(order.len(), paths.len());
}
