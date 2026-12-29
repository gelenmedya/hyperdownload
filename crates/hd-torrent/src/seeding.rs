//! Seeding after a download: a torrent that has finished stays in the swarm and uploads (librqbit keeps a finished, running torrent
//! seeding; nothing stops it on completion) until a limit is reached, with aria2's meaning for the two options:
//!
//!   `seed-ratio`  seed until uploaded / downloaded reaches this (default 1.0; 0.0 means no ratio limit)
//!   `seed-time`   seed for this many minutes after the download finished (default: no time limit; 0 means do not seed at all)
//!
//! When both limits are in force, whichever is reached first ends the seeding. A torrent whose limit was reached is paused (it
//! then reads as complete) and stays paused after a restart, until the user starts it again, which gives it a fresh turn.
//! Uploaded bytes and seeding time are persisted in `seeding.json` so limits survive restarts.
//!
//! The limits are the defaults set for the program (`aria2.changeGlobalOption`) unless a torrent has its own (`aria2.addUri`,
//! `aria2.addTorrent`, `aria2.changeOption`). They are kept in `seeding.json` in the data folder.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::engine::{Engine, TorrentView};

/// How often the limits are looked at.
const TICK: Duration = Duration::from_secs(2);
/// How often in-progress upload and seeding-time counters are flushed to disk.
const SAVE_EVERY: Duration = Duration::from_secs(15);

/// The limits in force for a torrent.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Limits {
    /// 0.0: no ratio limit
    pub ratio: f64,
    /// minutes; `None`: no time limit
    pub time_minutes: Option<f64>,
}

impl Default for Limits {
    fn default() -> Self {
        Limits { ratio: 1.0, time_minutes: None }
    }
}

/// What a download (or a change of the defaults) says about its limits; what it does not say stays as it was.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Overrides {
    pub ratio: Option<f64>,
    pub time_minutes: Option<f64>,
}

impl Overrides {
    /// From aria2-style options (`"seed-ratio": "1.5"`, `"seed-time": 30`).
    pub fn from_options(options: &Value) -> Result<Overrides, String> {
        let number = |key: &str| -> Result<Option<f64>, String> {
            let Some(v) = options.get(key) else { return Ok(None) };
            let n = match v {
                Value::String(s) => s.trim().parse::<f64>().ok(),
                Value::Number(n) => n.as_f64(),
                _ => None,
            };
            match n {
                Some(n) if n.is_finite() && n >= 0.0 => Ok(Some(n)),
                _ => Err(format!("{key} needs a number of 0 or more")),
            }
        };
        Ok(Overrides { ratio: number("seed-ratio")?, time_minutes: number("seed-time")? })
    }

    pub fn is_empty(&self) -> bool {
        self.ratio.is_none() && self.time_minutes.is_none()
    }

    /// `base` with what this says put over it.
    pub fn over(&self, base: Limits) -> Limits {
        Limits { ratio: self.ratio.unwrap_or(base.ratio), time_minutes: self.time_minutes.or(base.time_minutes) }
    }

    fn merged(self, newer: Overrides) -> Overrides {
        Overrides { ratio: newer.ratio.or(self.ratio), time_minutes: newer.time_minutes.or(self.time_minutes) }
    }
}

/// Why seeding ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    Ratio,
    Time,
}

/// Whether a seeding torrent has reached a limit: `uploaded` of `total` bytes so far, seeding for `seeding_for`.
pub fn reached(limits: &Limits, uploaded: u64, total: u64, seeding_for: Duration) -> Option<Reason> {
    if let Some(minutes) = limits.time_minutes {
        if minutes <= 0.0 || seeding_for.as_secs_f64() >= minutes * 60.0 {
            return Some(Reason::Time);
        }
    }
    if limits.ratio > 0.0 && total > 0 && uploaded as f64 >= limits.ratio * total as f64 {
        return Some(Reason::Ratio);
    }
    None
}

#[derive(Default, Serialize, Deserialize)]
struct Saved {
    #[serde(default)]
    defaults: Limits,
    #[serde(default)]
    per: HashMap<String, Overrides>,
    #[serde(default)]
    stopped: HashSet<String>,
    #[serde(default)]
    uploaded: HashMap<String, u64>,
    #[serde(default)]
    seeded_secs: HashMap<String, f64>,
}

#[derive(Default)]
struct State {
    saved: Saved,
    /// Options given with an addition that is still becoming a torrent (by the addition's key).
    pending: HashMap<u64, Overrides>,
    /// Last `v.uploaded` counter seen from librqbit in this run (resets on restart or pause).
    session_uploaded: HashMap<String, u64>,
    /// Last tick timestamp while each finished torrent was actively seeding.
    seeding_at: HashMap<String, Instant>,
    dirty: bool,
    last_save: Option<Instant>,
}

pub struct Seeding {
    engine: Arc<Engine>,
    file: PathBuf,
    state: Mutex<State>,
}

impl Seeding {
    pub fn new(engine: Arc<Engine>, data_dir: &std::path::Path) -> Arc<Seeding> {
        let file = data_dir.join("seeding.json");
        let saved: Saved = std::fs::read(&file).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        Arc::new(Seeding { engine, file, state: Mutex::new(State { saved, ..Default::default() }) })
    }

    /// Looks at the limits every couple of seconds for as long as the program runs.
    pub fn spawn(self: &Arc<Self>) {
        let this = self.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(TICK).await;
                this.tick().await;
            }
        });
    }

    fn save(&self, st: &mut State) {
        if let Ok(bytes) = serde_json::to_vec_pretty(&st.saved) {
            if crate::history::write_atomic(&self.file, &bytes).is_ok() {
                st.dirty = false;
                st.last_save = Some(Instant::now());
            }
        }
    }

    /// Persists any pending upload or seeding-time updates immediately.
    pub fn flush(&self) {
        let mut st = self.state.lock().unwrap();
        if st.dirty {
            self.save(&mut st);
        }
    }

    /// Cumulative bytes uploaded for a torrent, combining persisted history with unrecorded bytes from this run.
    pub fn uploaded(&self, hash: &str, live_uploaded: u64) -> u64 {
        let st = self.state.lock().unwrap();
        let saved = st.saved.uploaded.get(hash).copied().unwrap_or(0);
        let prev = st.session_uploaded.get(hash).copied().unwrap_or(0);
        let unrecorded = if live_uploaded >= prev { live_uploaded - prev } else { live_uploaded };
        saved.saturating_add(unrecorded)
    }

    /// The limits in force for a torrent.
    pub fn limits(&self, hash: &str) -> Limits {
        let st = self.state.lock().unwrap();
        st.saved.per.get(hash).copied().unwrap_or_default().over(st.saved.defaults)
    }

    /// The limits that torrents without their own are given.
    pub fn defaults(&self) -> Limits {
        self.state.lock().unwrap().saved.defaults
    }

    pub fn set_defaults(&self, o: Overrides) {
        let mut st = self.state.lock().unwrap();
        st.saved.defaults = o.over(st.saved.defaults);
        self.save(&mut st);
    }

    // A global time limit can be cleared. Per-torrent overrides remain intact.
    pub fn replace_defaults(&self, limits: Limits) {
        let mut st = self.state.lock().unwrap();
        if st.saved.defaults == limits { return; }
        st.saved.defaults = limits;
        self.save(&mut st);
    }

    /// Gives one torrent limits of its own.
    pub fn set_for(&self, hash: &str, o: Overrides) {
        if o.is_empty() {
            return;
        }
        let mut st = self.state.lock().unwrap();
        let merged = st.saved.per.get(hash).copied().unwrap_or_default().merged(o);
        st.saved.per.insert(hash.to_string(), merged);
        self.save(&mut st);
    }

    /// Options that came with an addition whose torrent is not known yet (a magnet link waiting for its metadata).
    pub fn note_pending(&self, key: u64, o: Overrides) {
        if !o.is_empty() {
            self.state.lock().unwrap().pending.insert(key, o);
        }
    }

    /// A torrent that was removed takes its limits with it.
    pub fn forget(&self, hash: &str) {
        let mut st = self.state.lock().unwrap();
        let changed = st.saved.per.remove(hash).is_some()
            | st.saved.stopped.remove(hash)
            | st.saved.uploaded.remove(hash).is_some()
            | st.saved.seeded_secs.remove(hash).is_some();
        st.seeding_at.remove(hash);
        st.session_uploaded.remove(hash);
        if changed {
            self.save(&mut st);
        }
    }

    /// The user starts a torrent: if its seeding had ended, it gets a fresh turn.
    pub fn resume(&self, hash: &str) {
        let mut st = self.state.lock().unwrap();
        st.seeding_at.remove(hash);
        if st.saved.stopped.remove(hash) {
            st.saved.uploaded.remove(hash);
            st.saved.seeded_secs.remove(hash);
            st.session_uploaded.remove(hash);
            self.save(&mut st);
        }
    }

    /// Whether a torrent is seeding now: finished, running, and not stopped by its limits.
    pub fn is_seeding(&self, v: &TorrentView) -> bool {
        v.state == "live" && v.finished && !self.state.lock().unwrap().saved.stopped.contains(&v.info_hash)
    }

    /// One look at every torrent: seeding starts its clock, a reached limit pauses the torrent.
    pub async fn tick(&self) {
        let views = self.engine.list();
        let mut stop: Vec<(usize, String)> = Vec::new();
        {
            let mut st = self.state.lock().unwrap();
            // options of additions that have become torrents
            let keys: Vec<u64> = st.pending.keys().copied().collect();
            let waiting: Vec<u64> = self.engine.pending().iter().map(|p| p.key).collect();
            for key in keys {
                if let Some(id) = self.engine.resolved(key) {
                    if let Some(v) = views.iter().find(|v| v.id == id) {
                        if let Some(o) = st.pending.remove(&key) {
                            let merged = st.saved.per.get(&v.info_hash).copied().unwrap_or_default().merged(o);
                            st.saved.per.insert(v.info_hash.clone(), merged);
                            self.save(&mut st);
                        }
                    }
                } else if !waiting.contains(&key) {
                    st.pending.remove(&key);
                }
            }
            for v in &views {
                let hash = &v.info_hash;
                if v.state == "live" {
                    let prev = st.session_uploaded.insert(hash.clone(), v.uploaded).unwrap_or(0);
                    let delta = if v.uploaded >= prev { v.uploaded - prev } else { v.uploaded };
                    if delta > 0 {
                        let total = st.saved.uploaded.entry(hash.clone()).or_insert(0);
                        *total = total.saturating_add(delta);
                        st.dirty = true;
                    }
                } else {
                    st.session_uploaded.remove(hash);
                }

                if v.state == "live" && v.finished {
                    let limits = st.saved.per.get(hash).copied().unwrap_or_default().over(st.saved.defaults);
                    if st.saved.stopped.contains(hash) {
                        // it came back running (the program started again, or something started it): its seeding had ended
                        stop.push((v.id, hash.clone()));
                        continue;
                    }
                    let now = Instant::now();
                    let dt = st.seeding_at.insert(hash.clone(), now).map_or(0.0, |prev| now.duration_since(prev).as_secs_f64());
                    let seeded_for = {
                        let seeded = st.saved.seeded_secs.entry(hash.clone()).or_insert(0.0);
                        if dt > 0.0 {
                            *seeded += dt;
                        }
                        Duration::from_secs_f64(*seeded)
                    };
                    if dt > 0.0 {
                        st.dirty = true;
                    }
                    let total_uploaded = st.saved.uploaded.get(hash).copied().unwrap_or(0);
                    if reached(&limits, total_uploaded, v.total_bytes, seeded_for).is_some() {
                        stop.push((v.id, hash.clone()));
                    }
                } else {
                    st.seeding_at.remove(hash);
                    if !v.finished && st.saved.stopped.remove(hash) {
                        // downloading again (more files chosen): a new turn when it is finished, which what the last one
                        // had counted would end at once
                        st.saved.uploaded.remove(hash);
                        st.saved.seeded_secs.remove(hash);
                        self.save(&mut st);
                    }
                }
            }
            if st.dirty && st.last_save.map_or(true, |t| t.elapsed() >= SAVE_EVERY) {
                self.save(&mut st);
            }
        }
        for (id, hash) in stop {
            // (the engine remembers a pause, so the torrent is not running again for a moment after a restart)
            let _ = self.engine.pause_torrent(id).await;
            let mut st = self.state.lock().unwrap();
            st.seeding_at.remove(&hash);
            st.session_uploaded.remove(&hash);
            if st.saved.stopped.insert(hash) || st.dirty {
                self.save(&mut st);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn secs(s: u64) -> Duration {
        Duration::from_secs(s)
    }

    #[test]
    fn the_default_is_a_ratio_of_one_and_no_time_limit() {
        let l = Limits::default();
        assert_eq!(reached(&l, 99, 100, secs(100_000)), None);
        assert_eq!(reached(&l, 100, 100, secs(0)), Some(Reason::Ratio));
        assert_eq!(reached(&l, 250, 100, secs(0)), Some(Reason::Ratio));
    }

    #[test]
    fn a_ratio_of_zero_means_no_ratio_limit() {
        let l = Limits { ratio: 0.0, time_minutes: None };
        assert_eq!(reached(&l, u64::MAX, 100, secs(u32::MAX as u64)), None, "seeds for ever");
    }

    #[test]
    fn the_time_limit_counts_minutes_and_zero_means_no_seeding() {
        let l = Limits { ratio: 0.0, time_minutes: Some(30.0) };
        assert_eq!(reached(&l, 0, 100, secs(30 * 60 - 1)), None);
        assert_eq!(reached(&l, 0, 100, secs(30 * 60)), Some(Reason::Time));
        let none = Limits { ratio: 0.0, time_minutes: Some(0.0) };
        assert_eq!(reached(&none, 0, 100, secs(0)), Some(Reason::Time));
        // fractional minutes
        assert_eq!(reached(&Limits { ratio: 0.0, time_minutes: Some(0.5) }, 0, 1, secs(30)), Some(Reason::Time));
    }

    #[test]
    fn with_both_limits_the_first_one_reached_ends_it() {
        let l = Limits { ratio: 2.0, time_minutes: Some(60.0) };
        assert_eq!(reached(&l, 100, 100, secs(60)), None);
        assert_eq!(reached(&l, 200, 100, secs(60)), Some(Reason::Ratio));
        assert_eq!(reached(&l, 100, 100, secs(3600)), Some(Reason::Time));
        // a torrent of no size cannot reach a ratio
        assert_eq!(reached(&l, 5, 0, secs(1)), None);
    }

    #[test]
    fn options_are_read_as_aria2_gives_them() {
        let o = Overrides::from_options(&json!({ "seed-ratio": "1.5", "seed-time": 90, "dir": "x" })).unwrap();
        assert_eq!(o, Overrides { ratio: Some(1.5), time_minutes: Some(90.0) });
        assert!(Overrides::from_options(&json!({})).unwrap().is_empty());
        assert!(Overrides::from_options(&json!({ "seed-ratio": "lots" })).is_err());
        assert!(Overrides::from_options(&json!({ "seed-time": "-1" })).is_err());
        assert!(Overrides::from_options(&json!({ "seed-ratio": "NaN" })).is_err());
    }

    #[test]
    fn what_a_download_says_goes_over_the_defaults_and_the_rest_stays() {
        let defaults = Limits { ratio: 1.0, time_minutes: None };
        let own = Overrides { ratio: None, time_minutes: Some(10.0) };
        assert_eq!(own.over(defaults), Limits { ratio: 1.0, time_minutes: Some(10.0) });
        let later = own.merged(Overrides { ratio: Some(3.0), time_minutes: None });
        assert_eq!(later, Overrides { ratio: Some(3.0), time_minutes: Some(10.0) });
    }
}
