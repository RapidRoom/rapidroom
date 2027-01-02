use super::SourceLoader;
use crate::merge::rapidroom_background::{quiet_threads, run_on};
use std::sync::{Condvar, Mutex, PoisonError};
use std::time::Duration;

struct Line {
    done: Mutex<Vec<bool>>,
    moved: Condvar,
}

struct Turn<'a> {
    line: &'a Line,
    slot: usize,
}

impl Turn<'_> {
    fn wait(&self, cancelled: &dyn Fn() -> bool) -> Result<(), String> {
        let mut done = self
            .line
            .done
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        while !done[..self.slot].iter().all(|&done| done) {
            // A cancelled load never takes its turn.
            if cancelled() {
                return Err(crate::merge::CANCELLED.to_string());
            }
            done = self
                .line
                .moved
                .wait_timeout(done, Duration::from_millis(50))
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        Ok(())
    }
}

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        self.line
            .done
            .lock()
            .unwrap_or_else(PoisonError::into_inner)[self.slot] = true;
        self.line.moved.notify_all();
    }
}

impl SourceLoader<'_> {
    /// Loads in parallel, but hands the results to `add` in the order of `paths`: the last digits of
    /// a sum of floats depend on the order of the frames.
    pub fn add_in_order<T: Send>(
        &self,
        paths: &[String],
        load: impl Fn(usize, &str) -> Result<T, String> + Sync,
        add: impl FnMut(usize, T) -> Result<(), String> + Send,
    ) -> Result<(), String> {
        let line = Line {
            done: Mutex::new(vec![false; paths.len()]),
            moved: Condvar::new(),
        };
        let add = Mutex::new(add);
        let threads = quiet_threads();
        // The wait for the turn stays off those threads: it would take them from the photo that is next.
        self.load_each(paths, |slot, path| {
            let turn = Turn { line: &line, slot };
            let loaded = run_on(threads, || load(slot, path))?;
            turn.wait(self.cancelled)?;
            let mut add = add.lock().unwrap_or_else(PoisonError::into_inner);
            let add = &mut *add;
            run_on(threads, move || add(slot, loaded))
        })
        .map(drop)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::memory_budget::MemoryBudget;
    use crate::app::settings::AppSettings;
    use std::sync::atomic::{AtomicBool, Ordering};

    fn paths() -> Vec<String> {
        (0..8).map(|i| format!("{i}.jpg")).collect()
    }

    #[test]
    fn frames_are_added_in_order_however_long_they_load() {
        let (settings, budget) = (AppSettings::default(), MemoryBudget::new(4096));
        let loader = SourceLoader::new(&settings, &budget, false, &|| false);
        let mut added = Vec::new();
        loader
            .add_in_order(
                &paths(),
                |slot, _| {
                    std::thread::sleep(Duration::from_millis(5 * (8 - slot as u64)));
                    Ok(slot)
                },
                |slot, value| {
                    assert_eq!(slot, value);
                    added.push(slot);
                    Ok(())
                },
            )
            .unwrap();
        assert_eq!(added, (0..8).collect::<Vec<_>>());
    }

    #[test]
    fn a_failed_or_cancelled_frame_does_not_block_the_others() {
        let (settings, budget) = (AppSettings::default(), MemoryBudget::new(4096));
        let stopped = AtomicBool::new(false);
        let cancelled = || stopped.load(Ordering::SeqCst);
        let loader = SourceLoader::new(&settings, &budget, false, &cancelled);
        let load = |slot: usize, _: &str| match slot {
            2 => Err("unreadable".to_string()),
            _ => Ok(slot),
        };
        let error = loader.add_in_order(&paths(), load, |_, _| Ok(()));
        assert_eq!(error.unwrap_err(), "unreadable");
        let stop = |slot: usize, _: &str| {
            stopped.store(true, Ordering::SeqCst);
            Ok(slot)
        };
        loader
            .add_in_order(&paths(), stop, |_, _| Ok(()))
            .unwrap_err();
    }
}
