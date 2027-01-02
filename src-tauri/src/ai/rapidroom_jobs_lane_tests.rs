use super::*;
use std::sync::mpsc;

#[test]
fn a_cancelled_export_does_not_wait_for_the_job_before_it() {
    let lane = Semaphore::new(1);
    let cancelled = AtomicBool::new(false);
    let running = take_lane(&lane, None).unwrap();
    std::thread::scope(|scope| {
        let (sender, answer) = mpsc::channel();
        let (lane, cancelled) = (&lane, &cancelled);
        scope.spawn(move || sender.send(take_lane(lane, Some(cancelled)).map(|_| ())));
        let early = answer.recv_timeout(Duration::from_millis(300));
        cancelled.store(true, Ordering::SeqCst);
        let late = answer.recv_timeout(Duration::from_secs(10));
        // Before the checks, or a failed one would leave the other thread waiting.
        drop(running);
        assert!(early.is_err(), "the job before it still runs");
        assert_eq!(late, Ok(Err("Export cancelled".to_string())));
    });
    assert!(take_lane(&lane, Some(&AtomicBool::new(false))).is_ok());
}
