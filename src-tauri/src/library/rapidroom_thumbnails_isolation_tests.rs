
use super::run_isolated;

#[test]
fn a_panicking_file_fails_alone_and_the_next_one_runs() {
    let first: Option<u32> = run_isolated("bad.jpg", || panic!("decoder blew up"));
    assert_eq!(first, None);
    assert_eq!(run_isolated("good.jpg", || 7), Some(7));
}

#[test]
fn a_worker_thread_survives_a_panicking_file() {
    let worker = std::thread::spawn(|| {
        let mut done = Vec::new();
        for name in ["a.jpg", "bad.jpg", "b.jpg"] {
            let result = run_isolated(name, || {
                if name == "bad.jpg" {
                    panic!("allocation failed");
                }
                name.len()
            });
            done.push(result);
        }
        done
    });
    assert_eq!(worker.join().unwrap(), vec![Some(5), None, Some(5)]);
}
