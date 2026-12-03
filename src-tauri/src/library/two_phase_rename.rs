//! Renames a set of files as one unit: every source goes to a unique temporary
//! name first, then each temporary goes to its final name. If any step fails,
//! the completed steps are undone in reverse order, so a folder is never left
//! half-renamed. Swaps (A -> B, B -> A) and case-only renames work because no
//! final name is taken while a source still holds it.

use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileMove {
    pub from: PathBuf,
    pub to: PathBuf,
}

impl FileMove {
    pub fn new(from: impl Into<PathBuf>, to: impl Into<PathBuf>) -> Self {
        FileMove {
            from: from.into(),
            to: to.into(),
        }
    }
}

/// The file system operations the executor needs, so tests can inject failures.
pub trait Renamer {
    fn rename(&mut self, from: &Path, to: &Path) -> io::Result<()>;
    fn exists(&self, path: &Path) -> bool;
}

pub struct DiskRenamer;

impl Renamer for DiskRenamer {
    fn rename(&mut self, from: &Path, to: &Path) -> io::Result<()> {
        fs::rename(from, to)
    }

    fn exists(&self, path: &Path) -> bool {
        fs::symlink_metadata(path).is_ok()
    }
}

#[derive(Debug)]
pub struct RenameError {
    pub message: String,
    /// Steps that could not be undone. Empty when the rollback was complete.
    pub stranded: Vec<FileMove>,
}

impl fmt::Display for RenameError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.message)?;
        if self.stranded.is_empty() {
            write!(f, " Nothing was renamed.")
        } else {
            write!(f, " Rollback failed for {} file(s):", self.stranded.len())?;
            for step in &self.stranded {
                write!(f, " {} is at {};", step.from.display(), step.to.display())?;
            }
            Ok(())
        }
    }
}

impl From<RenameError> for String {
    fn from(error: RenameError) -> Self {
        error.to_string()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
enum IntentPhase {
    /// Phase 1 (`from -> temp`) is in progress, or Phase 2 has been fully moved back to `temp`.
    Staging,
    /// All sources are in `temp` and Phase 2 (`temp -> to`) is in progress.
    Committing,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct PlannedStep {
    from: PathBuf,
    temp: PathBuf,
    to: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct RenameIntent {
    phase: IntentPhase,
    steps: Vec<PlannedStep>,
}

fn write_intent(path: &Path, intent: &RenameIntent) -> Result<(), String> {
    let json = serde_json::to_string_pretty(intent).map_err(|e| e.to_string())?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    crate::library::file_ops::write_file_atomic(path, json.as_bytes()).map_err(|e| e.to_string())
}

fn remove_intent(path: &Path) {
    if let Err(e) = fs::remove_file(path)
        && e.kind() != io::ErrorKind::NotFound
    {
        log::warn!(
            "Could not remove rename intent journal {}: {}",
            path.display(),
            e
        );
    }
}

pub fn execute(moves: &[FileMove]) -> Result<(), RenameError> {
    execute_with_optional_journal(moves, &mut DiskRenamer, None)
}

pub fn execute_with_journal(moves: &[FileMove], intent_path: &Path) -> Result<(), RenameError> {
    execute_with_optional_journal(moves, &mut DiskRenamer, Some(intent_path))
}

pub fn execute_with<R: Renamer>(moves: &[FileMove], renamer: &mut R) -> Result<(), RenameError> {
    execute_with_optional_journal(moves, renamer, None)
}

pub fn execute_with_renamer_and_journal<R: Renamer>(
    moves: &[FileMove],
    renamer: &mut R,
    intent_path: &Path,
) -> Result<(), RenameError> {
    execute_with_optional_journal(moves, renamer, Some(intent_path))
}

fn execute_with_optional_journal<R: Renamer>(
    moves: &[FileMove],
    renamer: &mut R,
    intent_path: Option<&Path>,
) -> Result<(), RenameError> {
    let moves: Vec<&FileMove> = moves.iter().filter(|m| m.from != m.to).collect();
    if moves.is_empty() {
        return Ok(());
    }
    validate(&moves).map_err(|message| RenameError {
        message,
        stranded: Vec::new(),
    })?;

    if let Some(path) = intent_path
        && path.exists()
    {
        recover_from_intent_with(path, renamer).map_err(|e| RenameError {
            message: format!(
                "Cannot start rename while an earlier interrupted rename still needs recovery: {}",
                e
            ),
            stranded: Vec::new(),
        })?;
    }

    let mut reserved: HashSet<PathBuf> = HashSet::new();
    let mut planned: Vec<PlannedStep> = Vec::with_capacity(moves.len());
    for (index, step) in moves.iter().enumerate() {
        let temp = temp_path_for(&step.from, index, &reserved, renamer);
        reserved.insert(temp.clone());
        planned.push(PlannedStep {
            from: step.from.clone(),
            temp,
            to: step.to.clone(),
        });
    }

    if let Some(path) = intent_path {
        write_intent(
            path,
            &RenameIntent {
                phase: IntentPhase::Staging,
                steps: planned.clone(),
            },
        )
        .map_err(|e| RenameError {
            message: format!("Could not write rename intent journal: {}", e),
            stranded: Vec::new(),
        })?;
    }

    let mut phase1_done: Vec<FileMove> = Vec::with_capacity(planned.len());
    for step in &planned {
        if let Err(e) = renamer.rename(&step.from, &step.temp) {
            let err = roll_back_phases(
                renamer,
                Vec::new(),
                phase1_done,
                &planned,
                intent_path,
                format!("Could not rename {}: {}.", step.from.display(), e),
            );
            return Err(err);
        }
        phase1_done.push(FileMove::new(step.from.clone(), step.temp.clone()));
    }

    if let Some(path) = intent_path
        && let Err(e) = write_intent(
            path,
            &RenameIntent {
                phase: IntentPhase::Committing,
                steps: planned.clone(),
            },
        )
    {
        let err = roll_back_phases(
            renamer,
            Vec::new(),
            phase1_done,
            &planned,
            intent_path,
            format!("Could not update rename intent journal: {}.", e),
        );
        return Err(err);
    }

    let mut phase2_done: Vec<FileMove> = Vec::with_capacity(planned.len());
    for step in &planned {
        if renamer.exists(&step.to) {
            let err = roll_back_phases(
                renamer,
                phase2_done,
                phase1_done,
                &planned,
                intent_path,
                format!("{} already exists.", step.to.display()),
            );
            return Err(err);
        }
        if let Err(e) = renamer.rename(&step.temp, &step.to) {
            let err = roll_back_phases(
                renamer,
                phase2_done,
                phase1_done,
                &planned,
                intent_path,
                format!(
                    "Could not rename {} to {}: {}.",
                    step.from.display(),
                    step.to.display(),
                    e
                ),
            );
            return Err(err);
        }
        phase2_done.push(FileMove::new(step.temp.clone(), step.to.clone()));
    }

    if let Some(path) = intent_path {
        remove_intent(path);
    }

    Ok(())
}

/// Recovers any files left under `.rrrename-*.tmp` by a crashed or interrupted batch rename.
/// Returns the number of files restored to their original paths.
pub fn recover_from_intent(intent_path: &Path) -> Result<usize, String> {
    recover_from_intent_with(intent_path, &mut DiskRenamer)
}

pub fn recover_from_intent_with<R: Renamer>(
    intent_path: &Path,
    renamer: &mut R,
) -> Result<usize, String> {
    let content = match fs::read_to_string(intent_path) {
        Ok(content) => content,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(0),
        Err(e) => return Err(format!("Could not read rename intent journal: {}", e)),
    };
    let mut intent: RenameIntent = serde_json::from_str(&content)
        .map_err(|e| format!("Could not parse rename intent journal: {}", e))?;

    let first_temp = intent
        .steps
        .iter()
        .position(|step| renamer.exists(&step.temp));

    // If no temporary files exist, the rename either never moved anything or
    // already finished phase two before the journal could be deleted.
    let Some(first_temp) = first_temp else {
        remove_intent(intent_path);
        return Ok(0);
    };

    let mut errors = Vec::new();
    let mut restored = 0usize;

    if intent.phase == IntentPhase::Committing {
        // Steps 0..first_temp already moved from temp -> to in phase two.
        // Move them back to temp in reverse order so recovery stays idempotent
        // even if interrupted again.
        for step in intent.steps[..first_temp].iter().rev() {
            if renamer.exists(&step.temp) {
                continue;
            }
            if !renamer.exists(&step.to) {
                errors.push(format!(
                    "{} is missing while rolling back interrupted rename",
                    step.to.display()
                ));
                continue;
            }
            if let Err(e) = renamer.rename(&step.to, &step.temp) {
                errors.push(format!(
                    "Could not move {} back to {}: {}",
                    step.to.display(),
                    step.temp.display(),
                    e
                ));
            }
        }
        if !errors.is_empty() {
            return Err(errors.join("; "));
        }
        intent.phase = IntentPhase::Staging;
        write_intent(intent_path, &intent)?;
    }

    for step in intent.steps.iter().rev() {
        if !renamer.exists(&step.temp) {
            continue;
        }
        if renamer.exists(&step.from) {
            errors.push(format!(
                "Cannot restore {} from {}: destination already exists",
                step.from.display(),
                step.temp.display()
            ));
            continue;
        }
        match renamer.rename(&step.temp, &step.from) {
            Ok(()) => restored += 1,
            Err(e) => errors.push(format!(
                "Could not restore {} from {}: {}",
                step.from.display(),
                step.temp.display(),
                e
            )),
        }
    }

    if errors.is_empty() {
        remove_intent(intent_path);
        Ok(restored)
    } else {
        Err(errors.join("; "))
    }
}

fn validate(moves: &[&FileMove]) -> Result<(), String> {
    let mut sources = HashSet::new();
    let mut targets = HashSet::new();
    for step in moves {
        if step.from.parent().is_none() || step.to.parent().is_none() {
            return Err(format!("Invalid path: {}.", step.from.display()));
        }
        if !sources.insert(&step.from) {
            return Err(format!("{} is renamed twice.", step.from.display()));
        }
        if !targets.insert(&step.to) {
            return Err(format!(
                "More than one file would be named {}.",
                step.to.display()
            ));
        }
    }
    Ok(())
}

fn temp_path_for<R: Renamer>(
    source: &Path,
    index: usize,
    reserved: &HashSet<PathBuf>,
    renamer: &R,
) -> PathBuf {
    let parent = source.parent().unwrap_or(Path::new(""));
    let pid = std::process::id();
    let mut attempt = 0usize;
    loop {
        let candidate = parent.join(format!(".rrrename-{}-{}-{}.tmp", pid, index, attempt));
        if !reserved.contains(&candidate) && !renamer.exists(&candidate) {
            return candidate;
        }
        attempt += 1;
    }
}

fn roll_back_phases<R: Renamer>(
    renamer: &mut R,
    phase2_done: Vec<FileMove>,
    phase1_done: Vec<FileMove>,
    planned: &[PlannedStep],
    intent_path: Option<&Path>,
    message: String,
) -> RenameError {
    let mut stranded = Vec::new();
    let mut phase2_all_undone = true;
    for step in phase2_done.into_iter().rev() {
        if let Err(e) = renamer.rename(&step.to, &step.from) {
            log::error!(
                "Rollback of {} -> {} failed: {}",
                step.from.display(),
                step.to.display(),
                e
            );
            stranded.push(step);
            phase2_all_undone = false;
        }
    }

    if phase2_all_undone && let Some(path) = intent_path {
        let _ = write_intent(
            path,
            &RenameIntent {
                phase: IntentPhase::Staging,
                steps: planned.to_vec(),
            },
        );
    }

    for step in phase1_done.into_iter().rev() {
        if let Err(e) = renamer.rename(&step.to, &step.from) {
            log::error!(
                "Rollback of {} -> {} failed: {}",
                step.from.display(),
                step.to.display(),
                e
            );
            stranded.push(step);
        }
    }

    if stranded.is_empty()
        && let Some(path) = intent_path
    {
        remove_intent(path);
    }

    RenameError { message, stranded }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FailingRenamer {
        calls: usize,
        fail_at: Vec<usize>,
    }

    impl FailingRenamer {
        fn failing_at(fail_at: &[usize]) -> Self {
            FailingRenamer {
                calls: 0,
                fail_at: fail_at.to_vec(),
            }
        }
    }

    impl Renamer for FailingRenamer {
        fn rename(&mut self, from: &Path, to: &Path) -> io::Result<()> {
            let call = self.calls;
            self.calls += 1;
            if self.fail_at.contains(&call) {
                return Err(io::Error::other("injected failure"));
            }
            fs::rename(from, to)
        }

        fn exists(&self, path: &Path) -> bool {
            path.exists()
        }
    }

    fn write(dir: &Path, name: &str) -> PathBuf {
        let path = dir.join(name);
        fs::write(&path, name).unwrap();
        path
    }

    fn listing(dir: &Path) -> Vec<(String, String)> {
        let mut entries: Vec<(String, String)> = fs::read_dir(dir)
            .unwrap()
            .map(|e| {
                let e = e.unwrap();
                (
                    e.file_name().to_string_lossy().into_owned(),
                    fs::read_to_string(e.path()).unwrap(),
                )
            })
            .collect();
        entries.sort();
        entries
    }

    #[test]
    fn renames_every_file() {
        let dir = tempfile::tempdir().unwrap();
        let a = write(dir.path(), "a.jpg");
        let b = write(dir.path(), "a.jpg.rrdata");
        execute(&[
            FileMove::new(&a, dir.path().join("x.jpg")),
            FileMove::new(&b, dir.path().join("x.jpg.rrdata")),
        ])
        .unwrap();
        assert_eq!(
            listing(dir.path()),
            vec![
                ("x.jpg".into(), "a.jpg".into()),
                ("x.jpg.rrdata".into(), "a.jpg.rrdata".into())
            ]
        );
    }

    #[test]
    fn swaps_and_chains_work() {
        let dir = tempfile::tempdir().unwrap();
        let a = write(dir.path(), "1.jpg");
        let b = write(dir.path(), "2.jpg");
        let c = write(dir.path(), "3.jpg");
        execute(&[
            FileMove::new(&a, &b),
            FileMove::new(&b, &c),
            FileMove::new(&c, &a),
        ])
        .unwrap();
        assert_eq!(
            listing(dir.path()),
            vec![
                ("1.jpg".into(), "3.jpg".into()),
                ("2.jpg".into(), "1.jpg".into()),
                ("3.jpg".into(), "2.jpg".into())
            ]
        );
    }

    #[test]
    fn case_only_rename_works() {
        let dir = tempfile::tempdir().unwrap();
        let a = write(dir.path(), "img.jpg");
        execute(&[FileMove::new(&a, dir.path().join("IMG.jpg"))]).unwrap();
        assert_eq!(
            listing(dir.path()),
            vec![("IMG.jpg".into(), "img.jpg".into())]
        );
    }

    #[test]
    fn refuses_duplicate_targets_before_touching_anything() {
        let dir = tempfile::tempdir().unwrap();
        let a = write(dir.path(), "a.jpg");
        let b = write(dir.path(), "b.jpg");
        let target = dir.path().join("x.jpg");
        let error = execute(&[FileMove::new(&a, &target), FileMove::new(&b, &target)]).unwrap_err();
        assert!(error.message.contains("More than one file"));
        assert_eq!(
            listing(dir.path()),
            vec![
                ("a.jpg".into(), "a.jpg".into()),
                ("b.jpg".into(), "b.jpg".into())
            ]
        );
    }

    #[test]
    fn never_overwrites_an_existing_file() {
        let dir = tempfile::tempdir().unwrap();
        let a = write(dir.path(), "a.jpg");
        let b = write(dir.path(), "b.jpg");
        write(dir.path(), "taken.jpg");
        let error = execute(&[
            FileMove::new(&a, dir.path().join("free.jpg")),
            FileMove::new(&b, dir.path().join("taken.jpg")),
        ])
        .unwrap_err();
        assert!(error.message.contains("already exists"));
        assert!(error.stranded.is_empty());
        assert_eq!(
            listing(dir.path()),
            vec![
                ("a.jpg".into(), "a.jpg".into()),
                ("b.jpg".into(), "b.jpg".into()),
                ("taken.jpg".into(), "taken.jpg".into())
            ]
        );
    }

    #[test]
    fn rolls_back_after_a_failure_at_any_step() {
        // 3 moves = 3 steps to temporary names + 3 steps to final names.
        for fail_at in 0..6 {
            let dir = tempfile::tempdir().unwrap();
            let files: Vec<PathBuf> = ["a.arw", "a.jpg", "a.arw.rrdata"]
                .iter()
                .map(|n| write(dir.path(), n))
                .collect();
            let before = listing(dir.path());
            let moves: Vec<FileMove> = files
                .iter()
                .map(|f| {
                    let name = f
                        .file_name()
                        .unwrap()
                        .to_string_lossy()
                        .replacen('a', "b", 1);
                    FileMove::new(f, dir.path().join(name))
                })
                .collect();
            let error = execute_with(&moves, &mut FailingRenamer::failing_at(&[fail_at]))
                .expect_err("injected failure must surface");
            assert!(error.message.contains("injected failure"), "{}", error);
            assert!(error.stranded.is_empty());
            assert_eq!(listing(dir.path()), before, "failure at step {}", fail_at);
        }
    }

    #[test]
    fn reports_files_a_failed_rollback_left_behind() {
        let dir = tempfile::tempdir().unwrap();
        let a = write(dir.path(), "a.jpg");
        let b = write(dir.path(), "b.jpg");
        // Steps: 0 a->tmp, 1 b->tmp, 2 tmp->x (fails), rollback: 3 tmp->b (fails), 4 tmp->a.
        let error = execute_with(
            &[
                FileMove::new(&a, dir.path().join("x.jpg")),
                FileMove::new(&b, dir.path().join("y.jpg")),
            ],
            &mut FailingRenamer::failing_at(&[2, 3]),
        )
        .unwrap_err();
        assert_eq!(error.stranded.len(), 1);
        assert_eq!(error.stranded[0].from, b);
        assert!(error.to_string().contains("Rollback failed"));
        assert!(a.exists());
    }

    #[test]
    fn skips_no_op_moves() {
        let dir = tempfile::tempdir().unwrap();
        let a = write(dir.path(), "a.jpg");
        execute_with(
            &[FileMove::new(&a, &a)],
            &mut FailingRenamer::failing_at(&[0]),
        )
        .unwrap();
        assert!(a.exists());
    }

    struct CrashingRenamer {
        calls: usize,
        crash_at: usize,
    }

    impl CrashingRenamer {
        fn crash_at(crash_at: usize) -> Self {
            CrashingRenamer { calls: 0, crash_at }
        }
    }

    impl Renamer for CrashingRenamer {
        fn rename(&mut self, from: &Path, to: &Path) -> io::Result<()> {
            let call = self.calls;
            self.calls += 1;
            if call == self.crash_at {
                panic!("simulated crash");
            }
            fs::rename(from, to)
        }

        fn exists(&self, path: &Path) -> bool {
            fs::symlink_metadata(path).is_ok()
        }
    }

    #[test]
    fn recovers_after_simulated_crash_at_every_step_for_normal_batch() {
        for crash_at in 0..=6 {
            let dir = tempfile::tempdir().unwrap();
            let photos = dir.path().join("photos");
            fs::create_dir(&photos).unwrap();
            let intent = dir.path().join("data").join("rename_intent.json");

            let files: Vec<PathBuf> = ["a.arw", "a.jpg", "a.arw.rrdata"]
                .iter()
                .map(|n| write(&photos, n))
                .collect();
            let before = listing(&photos);
            let moves: Vec<FileMove> = files
                .iter()
                .map(|f| {
                    let name = f
                        .file_name()
                        .unwrap()
                        .to_string_lossy()
                        .replacen('a', "b", 1);
                    FileMove::new(f, photos.join(name))
                })
                .collect();
            let expected_after = vec![
                ("b.arw".into(), "a.arw".into()),
                ("b.arw.rrdata".into(), "a.arw.rrdata".into()),
                ("b.jpg".into(), "a.jpg".into()),
            ];

            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                execute_with_renamer_and_journal(
                    &moves,
                    &mut CrashingRenamer::crash_at(crash_at),
                    &intent,
                )
            }));

            if crash_at < 6 {
                assert!(outcome.is_err(), "crash_at={crash_at} should panic");
                assert!(
                    intent.exists(),
                    "intent journal must exist at crash_at={crash_at}"
                );
            } else {
                outcome.unwrap().unwrap();
                assert!(!intent.exists());
            }

            recover_from_intent(&intent).unwrap();
            assert!(
                !intent.exists(),
                "intent journal should be removed after recovery"
            );
            let after = listing(&photos);
            assert!(
                after
                    .iter()
                    .all(|(name, _)| !name.starts_with(".rrrename-")),
                "stranded temp files remain at crash_at={crash_at}: {after:?}"
            );
            if crash_at < 6 {
                assert_eq!(
                    after, before,
                    "crash_at={crash_at} should restore original files"
                );
            } else {
                assert_eq!(after, expected_after);
            }
        }
    }

    #[test]
    fn recovers_after_simulated_crash_at_every_step_for_swap_cycle() {
        for crash_at in 0..=6 {
            let dir = tempfile::tempdir().unwrap();
            let photos = dir.path().join("photos");
            fs::create_dir(&photos).unwrap();
            let intent = dir.path().join("data").join("rename_intent.json");

            let a = write(&photos, "1.jpg");
            let b = write(&photos, "2.jpg");
            let c = write(&photos, "3.jpg");
            let before = listing(&photos);
            let expected_after = vec![
                ("1.jpg".into(), "3.jpg".into()),
                ("2.jpg".into(), "1.jpg".into()),
                ("3.jpg".into(), "2.jpg".into()),
            ];
            let moves = vec![
                FileMove::new(&a, &b),
                FileMove::new(&b, &c),
                FileMove::new(&c, &a),
            ];

            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                execute_with_renamer_and_journal(
                    &moves,
                    &mut CrashingRenamer::crash_at(crash_at),
                    &intent,
                )
            }));
            if crash_at < 6 {
                assert!(outcome.is_err());
                assert!(intent.exists());
            } else {
                outcome.unwrap().unwrap();
            }

            recover_from_intent(&intent).unwrap();
            assert!(!intent.exists());
            let after = listing(&photos);
            assert!(
                after == before || after == expected_after,
                "crash_at={crash_at} produced inconsistent state: {after:?}"
            );
            if crash_at < 6 {
                assert_eq!(after, before, "crash_at={crash_at} should restore cycle");
            } else {
                assert_eq!(after, expected_after);
            }
        }
    }

    #[test]
    fn recovers_stranded_files_left_by_failed_rollback_and_crash_during_recovery() {
        let dir = tempfile::tempdir().unwrap();
        let photos = dir.path().join("photos");
        fs::create_dir(&photos).unwrap();
        let intent = dir.path().join("data").join("rename_intent.json");

        let a = write(&photos, "a.jpg");
        let b = write(&photos, "b.jpg");
        let before = listing(&photos);

        // Steps: 0 a->tmp, 1 b->tmp, 2 tmp->x (fails), rollback: 3 tmp->b (fails), 4 tmp->a.
        let error = execute_with_renamer_and_journal(
            &[
                FileMove::new(&a, photos.join("x.jpg")),
                FileMove::new(&b, photos.join("y.jpg")),
            ],
            &mut FailingRenamer::failing_at(&[2, 3]),
            &intent,
        )
        .unwrap_err();
        assert_eq!(error.stranded.len(), 1);
        assert!(
            intent.exists(),
            "intent must remain when rollback strands files"
        );

        // Recovery restores the stranded file and deletes the intent journal.
        let restored = recover_from_intent(&intent).unwrap();
        assert_eq!(restored, 1);
        assert!(!intent.exists());
        assert_eq!(listing(&photos), before);

        // Also verify recovery is idempotent if a crash happens mid-recovery of a phase-2 swap.
        let p1 = write(&photos, "1.jpg");
        let p2 = write(&photos, "2.jpg");
        let p3 = write(&photos, "3.jpg");
        let before_cycle = listing(&photos);
        let moves = vec![
            FileMove::new(&p1, &p2),
            FileMove::new(&p2, &p3),
            FileMove::new(&p3, &p1),
        ];
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            execute_with_renamer_and_journal(&moves, &mut CrashingRenamer::crash_at(5), &intent)
        }));
        assert!(intent.exists());

        // Crash after 1 rename during recovery, then finish recovery on the next run.
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            recover_from_intent_with(&intent, &mut CrashingRenamer::crash_at(1))
        }));
        assert!(intent.exists());

        recover_from_intent(&intent).unwrap();
        assert!(!intent.exists());
        assert_eq!(listing(&photos), before_cycle);
    }
}
