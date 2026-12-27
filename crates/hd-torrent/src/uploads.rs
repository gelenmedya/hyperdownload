//! What each torrent has uploaded altogether. librqbit counts from zero again each time a torrent starts running, so a pause or a
//! restart of the program lost the share ratio. The runs are added up here and kept in `uploaded.json` (info hash -> bytes).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// How often a growing count goes to the disk; a pause and the program's end write it at once.
const SAVE_EVERY: Duration = Duration::from_secs(30);

#[derive(Clone, Copy, Default)]
struct Count {
    /// of the runs that have ended
    before: u64,
    /// of the run going on, as last seen
    run: u64,
}

impl Count {
    fn total(&self) -> u64 {
        self.before.saturating_add(self.run)
    }

    /// `run`: the running torrent's own counter, `None` while it does not run.
    fn see(&mut self, run: Option<u64>) {
        match run {
            Some(now) if now >= self.run => self.run = now,
            // (a lower number, or none: that run is over and another may have begun)
            now => *self = Count { before: self.total(), run: now.unwrap_or(0) },
        }
    }
}

struct State {
    counts: HashMap<String, Count>,
    changed: bool,
    saved: Instant,
}

pub struct Uploads {
    file: PathBuf,
    state: Mutex<State>,
}

impl Uploads {
    pub fn load(data_dir: &Path) -> Uploads {
        let file = data_dir.join("uploaded.json");
        let saved: HashMap<String, u64> = std::fs::read(&file).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        let counts = saved.into_iter().map(|(hash, before)| (hash, Count { before, run: 0 })).collect();
        Uploads { file, state: Mutex::new(State { counts, changed: false, saved: Instant::now() }) }
    }

    /// The torrent's total. `run` reads its counter and is called under the lock: a number read before a pause and brought in after it
    /// would be counted twice.
    pub fn total(&self, hash: &str, run: impl FnOnce() -> Option<u64>) -> u64 {
        let mut st = self.state.lock().unwrap();
        let run = run();
        let known = st.counts.get(hash).copied();
        if known.is_none() && run.unwrap_or(0) == 0 {
            return 0;
        }
        let mut count = known.unwrap_or_default();
        count.see(run);
        st.changed |= count.total() != known.unwrap_or_default().total();
        st.counts.insert(hash.to_string(), count);
        count.total()
    }

    pub fn forget(&self, hash: &str) {
        let mut st = self.state.lock().unwrap();
        if st.counts.remove(hash).is_some() {
            st.changed = true;
            self.write(&mut st);
        }
    }

    pub fn save(&self) {
        let mut st = self.state.lock().unwrap();
        if st.changed {
            self.write(&mut st);
        }
    }

    pub fn save_if_due(&self) {
        let mut st = self.state.lock().unwrap();
        if st.changed && st.saved.elapsed() >= SAVE_EVERY {
            self.write(&mut st);
        }
    }

    fn write(&self, st: &mut State) {
        let totals: HashMap<&String, u64> = st.counts.iter().map(|(hash, c)| (hash, c.total())).collect();
        st.saved = Instant::now();
        match serde_json::to_vec(&totals).map_err(std::io::Error::from).and_then(|b| crate::history::write_atomic(&self.file, &b)) {
            Ok(()) => st.changed = false,
            Err(e) => tracing::warn!("uploaded.json could not be written: {e}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runs_are_added_up_over_pauses() {
        let d = tempfile::tempdir().unwrap();
        let u = Uploads::load(d.path());
        assert_eq!(u.total("a", || Some(100)), 100);
        assert_eq!(u.total("a", || Some(150)), 150);
        assert_eq!(u.total("a", || None), 150, "paused");
        assert_eq!(u.total("a", || None), 150, "looked at again while paused");
        assert_eq!(u.total("a", || Some(0)), 150, "started again");
        assert_eq!(u.total("a", || Some(200)), 350);
        // a pause and a start between two looks: the counter is lower than it was
        assert_eq!(u.total("a", || Some(20)), 370);
        assert_eq!(u.total("b", || Some(7)), 7, "each torrent has its own");
    }

    #[test]
    fn the_total_is_there_after_a_restart_and_goes_with_the_torrent() {
        let d = tempfile::tempdir().unwrap();
        let u = Uploads::load(d.path());
        u.total("a", || Some(100));
        u.save();
        let u = Uploads::load(d.path());
        assert_eq!(u.total("a", || None), 100);
        assert_eq!(u.total("a", || Some(5)), 105);
        u.forget("a");
        assert_eq!(Uploads::load(d.path()).total("a", || None), 0);
    }

    #[test]
    fn the_custom_builds_file_is_read_and_a_damaged_one_is_not_fatal() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("uploaded.json"), br#"{"abc":12345}"#).unwrap();
        assert_eq!(Uploads::load(d.path()).total("abc", || None), 12345);
        std::fs::write(d.path().join("uploaded.json"), b"{\"abc\":").unwrap();
        assert_eq!(Uploads::load(d.path()).total("abc", || None), 0);
    }
}
