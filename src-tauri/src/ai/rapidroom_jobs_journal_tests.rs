use super::*;

fn queue_of(journal: &Path) -> Queue {
    let mut queue = Queue {
        journal_path: Some(journal.to_path_buf()),
        ..Queue::default()
    };
    queue.read_journal();
    queue
}

// #1433: the next job replaced the list of those that wait.
#[test]
fn a_list_of_jobs_that_cannot_be_read_now_is_taken_over_later() {
    let dir = tempfile::tempdir().unwrap();
    let journal = dir.path().join(JOURNAL_FILE);
    fs::create_dir(&journal).unwrap();
    let mut queue = queue_of(&journal);
    queue.pending.push_back("new.ARW".into());
    queue.persist();
    assert!(journal.is_dir());

    fs::remove_dir(&journal).unwrap();
    fs::write(
        &journal,
        r#"{"pending":["old.ARW","new.ARW"],"paused":false}"#,
    )
    .unwrap();
    queue.persist();
    assert_eq!(queue.pending, ["new.ARW", "old.ARW"]);
    assert_eq!(queue_of(&journal).pending, ["new.ARW", "old.ARW"]);
}

#[test]
fn a_damaged_list_of_jobs_is_set_aside() {
    let dir = tempfile::tempdir().unwrap();
    let journal = dir.path().join(JOURNAL_FILE);
    let damaged = r#"{"pending":["old.ARW","ol"#;
    fs::write(&journal, damaged).unwrap();
    let mut queue = queue_of(&journal);
    queue.pending.push_back("new.ARW".into());
    queue.persist();
    let notices = crate::library::rapidroom_own_files::take_notices_in(dir.path());
    let copy = notices[0].copy.as_ref().unwrap();
    assert_eq!(fs::read_to_string(copy).unwrap(), damaged);
    assert_eq!(queue_of(&journal).pending, ["new.ARW"]);
}
