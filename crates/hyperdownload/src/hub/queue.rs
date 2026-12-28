use super::*;
use std::collections::{BTreeMap, HashMap, HashSet};
use serde_json::{Value, json};

#[derive(Default, Serialize, Deserialize)]
pub(super) struct Queue {
    waiting: Vec<u64>,
    // Session ids can be recycled. Check the hash before restoring a queued torrent.
    hashes: HashMap<u64, String>,
    limits: HashMap<String, u32>,
    #[serde(skip)]
    forced: HashSet<u64>,
    #[serde(skip)]
    pending: BTreeMap<u64, Admission>,
    #[serde(skip)]
    dirty: bool,
}

#[derive(Default)]
struct Admission {
    from_sheet: bool,
    force: bool,
    limit: Option<u32>,
}

impl Queue {
    pub(super) fn read(data: &Path) -> Self {
        std::fs::read(data.join("queue.json")).ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default()
    }

    fn save(&mut self, data: &Path) {
        if !self.dirty { return; }
        if let Ok(bytes) = serde_json::to_vec(self)
            && hd_torrent::history::write_atomic(&data.join("queue.json"), &bytes).is_ok() {
            self.dirty = false;
        }
    }

    fn push(&mut self, gid: u64, force: bool) {
        if !self.waiting.contains(&gid) {
            self.waiting.push(gid);
            self.dirty = true;
        }
        if force { self.forced.insert(gid); }
    }

    fn remove(&mut self, gid: u64) {
        self.forced.remove(&gid);
        self.hashes.remove(&gid);
        if let Some(i) = self.waiting.iter().position(|&id| id == gid) {
            self.waiting.remove(i);
            self.dirty = true;
        }
    }

    fn next(&self, active: usize, max: usize, ready: impl Fn(u64) -> bool) -> Option<u64> {
        self.waiting.iter().copied().find(|&gid|
            (max == 0 || active < max || self.forced.contains(&gid)) && ready(gid))
    }

    fn reposition(&mut self, gid: u64, offset: i64, how: &str) -> Result<usize, String> {
        let from = self.waiting.iter().position(|&id| id == gid).ok_or("This download is no longer queued.")?;
        let last = self.waiting.len() - 1;
        let base = match how {
            "POS_SET" => 0,
            "POS_CUR" => from,
            "POS_END" => last,
            _ => return Err("Use POS_SET, POS_CUR or POS_END.".into()),
        };
        let to = (base as i64).saturating_add(offset).clamp(0, last as i64) as usize;
        self.waiting.remove(from);
        self.waiting.insert(to, gid);
        self.dirty |= from != to;
        Ok(to)
    }
}

// Each active transfer asks for up to the full link or its own ceiling. Give unused capacity
// back to the other protocol when an entire group is capped or has no connected peers.
fn split(total: u32, http: u64, torrents: u64) -> (u32, u32) {
    if total == 0 || http == 0 || torrents == 0 { return (total, total); }
    // Give each active protocol at least one transfer's weight before applying its ceiling.
    // Otherwise a small limit also shrinks the share below that limit.
    let weight = |demand: u64| u128::from(demand.max(u64::from(total)));
    let share = (u128::from(total) * weight(http) / (weight(http) + weight(torrents))) as u32;
    let down = share.max(total.saturating_sub(torrents.min(total as u64) as u32))
        .min(http.min(total as u64) as u32).max(1);
    (down, (total - down).max(1))
}

impl Hub {
    #[cfg(windows)]
    pub fn has_waiting(&self) -> bool { !self.queue.lock().unwrap().waiting.is_empty() }

    #[cfg(windows)]
    pub fn from_sheet(&self, key: u64) -> bool {
        self.queue.lock().unwrap().pending.get(&key).is_some_and(|a| a.from_sheet)
    }

    /// The queue of the last run, and before it the downloads that were `going` when it ended.
    pub(super) fn restore_queue(&self, going: Vec<u64>) {
        let mut queue = self.queue.lock().unwrap();
        queue.dirty |= !going.is_empty();
        queue.waiting.retain(|gid| !going.contains(gid));
        queue.waiting.splice(0..0, going);
        let hashes = queue.hashes.clone();
        queue.waiting.retain(|&gid| match named(gid) {
            Named::Http(g) => self.http(g).is_some(),
            Named::Torrent(id) => self.torrent.handle(id).is_ok_and(|h| hashes.get(&gid) == Some(&h.info_hash().as_string())),
            Named::Adding(_) => false,
        });
        self.torrent.session.with_torrents(|it| {
            for (_, h) in it {
                if let Some(&limit) = queue.limits.get(&h.info_hash().as_string()) {
                    h.shared().ratelimits.set_download_bps(std::num::NonZeroU32::new(limit));
                }
            }
        });
    }

    pub fn spawn_queue(self: &Arc<Self>) {
        let hub = self.clone();
        tokio::spawn(async move {
            loop {
                {
                    #[cfg(windows)]
                    {
                        let (minute, day) = crate::options::local_time();
                        if let Err(e) = hub.options.follow_schedule(&hub.data, minute, day) { eprintln!("options.json: {e}"); }
                    }
                    let _guard = hub.admission.lock().await;
                    hub.advance().await;
                }
                tokio::time::sleep(std::time::Duration::from_millis(400)).await;
            }
        });
    }

    pub fn canonical(&self, gid: u64) -> u64 {
        if let Named::Adding(key) = named(gid) && let Some(id) = self.torrent.resolved(key) {
            return TORRENT | id as u64;
        }
        gid
    }

    pub fn note_addition(&self, key: u64, force: bool, limit: Option<u32>, from_sheet: bool) {
        self.queue.lock().unwrap().pending.insert(key, Admission { force, limit, from_sheet });
    }

    pub fn resolve_additions(&self) {
        let pending = (!self.queue.lock().unwrap().pending.is_empty()).then(|| self.torrent.pending_keys());
        for (key, id, paused) in self.torrent.take_additions() {
            let add = self.queue.lock().unwrap().pending.remove(&key).unwrap_or_default();
            let gid = TORRENT | id as u64;
            self.note_start(gid, add.from_sheet);
            if let Some(rate) = add.limit { let _ = self.set_limit(gid, rate); }
            if !paused && self.torrent.handle(id).is_ok_and(|h| h.is_paused()) {
                self.enqueue(gid, add.force);
            }
        }
        if let Some(pending) = pending {
            self.queue.lock().unwrap().pending.retain(|key, _| pending.contains(key));
        }
    }

    pub fn enqueue(&self, gid: u64, force: bool) {
        let mut q = self.queue.lock().unwrap();
        if let Named::Torrent(id) = named(gid) && let Ok(h) = self.torrent.handle(id) {
            q.hashes.insert(gid, h.info_hash().as_string());
        }
        q.push(gid, force);
    }

    pub fn dequeue(&self, gid: u64, forget: bool) {
        let mut q = self.queue.lock().unwrap();
        q.remove(gid);
        q.pending.retain(|&key, _| self.canonical(ADDING | key) != gid);
        if forget && let Named::Torrent(id) = named(gid) && let Ok(h) = self.torrent.handle(id) {
            if q.limits.remove(&h.info_hash().as_string()).is_some() { q.dirty = true; }
        }
        q.save(&self.data);
    }

    pub fn change_position(&self, gid: u64, offset: i64, how: &str) -> Result<usize, String> {
        let mut q = self.queue.lock().unwrap();
        let index = q.reposition(self.canonical(gid), offset, how)?;
        q.save(&self.data);
        Ok(index)
    }

    pub async fn start_for_watch(&self, id: usize) -> anyhow::Result<()> {
        let handle = self.torrent.handle(id)?;
        // A large file check must not block the rest of the queue.
        if handle.is_checking() { handle.wait_until_initialized().await?; }
        let _guard = self.admission.lock().await;
        self.resolve_additions();
        if handle.is_paused() {
            self.torrent.start_torrent(id).await?;
            self.dequeue(TORRENT | id as u64, false);
        }
        Ok(())
    }

    pub fn limit(&self, gid: u64) -> u32 {
        match named(self.canonical(gid)) {
            Named::Http(g) => self.http(g).map(|d| d.limit()),
            Named::Torrent(id) => self.torrent.handle(id).ok()
                .and_then(|h| h.shared().ratelimits.get_download_bps()).map(|r| r.get()),
            Named::Adding(key) => self.queue.lock().unwrap().pending.get(&key).and_then(|a| a.limit),
        }.unwrap_or(0)
    }

    pub fn set_limit(&self, gid: u64, rate: u32) -> Result<(), String> {
        match named(self.canonical(gid)) {
            Named::Http(g) => {
                self.http(g).ok_or("No such download.")?.set_limit(rate);
                self.save();
            }
            Named::Torrent(id) => {
                let hash = self.torrent.handle(id).map_err(|e| e.to_string())?.info_hash().as_string();
                self.torrent.limit_download(id, rate).map_err(|e| e.to_string())?;
                let mut q = self.queue.lock().unwrap();
                if rate == 0 { q.limits.remove(&hash); } else { q.limits.insert(hash, rate); }
                q.dirty = true;
                q.save(&self.data);
            }
            Named::Adding(key) => {
                let mut q = self.queue.lock().unwrap();
                q.pending.get_mut(&key).ok_or("No such download.")?.limit = Some(rate);
            }
        }
        Ok(())
    }

    pub fn mark_waiting(&self, rows: &mut [Value]) {
        let q = self.queue.lock().unwrap();
        if q.waiting.is_empty() { return; }
        let positions: HashMap<_, _> = q.waiting.iter().enumerate().map(|(i, gid)| (*gid, i)).collect();
        for row in rows {
            if let Some(gid) = row["gid"].as_str().and_then(gid_of) && let Some(i) = positions.get(&gid) {
                row["status"] = json!("waiting");
                row["hdQueuePosition"] = json!(i);
            }
        }
    }

    // Called with the admission lock held. Count the engines' actual states so completion,
    // failure and external pauses all release a slot even with no window connected.
    pub async fn advance(&self) {
        self.resolve_additions();
        let traffic = self.options.traffic();
        if traffic.down == 0 && self.queue.lock().unwrap().waiting.is_empty() {
            self.bandwidth.set(0);
            self.torrent.set_rates(0, traffic.up);
            return;
        }
        let mut active = 0;
        let mut http = 0;
        let demand = |n: u32| u64::from(if n == 0 { traffic.down } else { n.min(traffic.down) });
        for j in self.http.lock().unwrap().iter() {
            if matches!(j.download.phase(), Phase::Starting | Phase::Running) {
                active += 1;
                http += demand(j.download.limit());
            }
        }
        let (active_torrents, mut torrents, initializing) = self.torrent.session.with_torrents(|it| {
            let mut count = 0usize;
            let mut torrents = 0;
            let mut initializing = HashSet::new();
            for (id, h) in it {
                if h.is_paused() {
                    if h.is_checking() { initializing.insert(TORRENT | id as u64); }
                    continue;
                }
                let stats = h.stats();
                if !stats.finished && stats.error.is_none() {
                    count += 1;
                    if stats.live.is_some_and(|l| l.snapshot.peer_stats.live > 0) {
                        torrents += demand(h.shared().ratelimits.get_download_bps().map_or(0, |n| n.get()));
                    }
                }
            }
            (count, torrents, initializing)
        });
        active += active_torrents;
        // The torrent API can also start or remove a transfer directly.
        let queued = self.queue.lock().unwrap().hashes.clone();
        for (gid, hash) in queued {
            if let Named::Torrent(id) = named(gid)
                && !self.torrent.handle(id).is_ok_and(|h| (h.is_paused() || h.stats().error.is_some()) && h.info_hash().as_string() == hash) {
                self.queue.lock().unwrap().remove(gid);
            }
        }
        let mut started = false;
        loop {
            let next = self.queue.lock().unwrap().next(active, traffic.count, |g| !initializing.contains(&g));
            let Some(gid) = next else { break };
            self.queue.lock().unwrap().remove(gid);
            match named(gid) {
                Named::Http(g) => {
                    let Some(d) = self.http(g) else { continue };
                    http += demand(d.limit());
                    let (down, up_to) = split(traffic.down, http, torrents);
                    self.bandwidth.set(down);
                    self.torrent.set_rates(up_to, traffic.up);
                    d.resume();
                    started = true;
                    #[cfg(windows)]
                    self.notices.resumed(gid);
                }
                Named::Torrent(id) => {
                    if self.torrent.start_torrent(id).await.is_err() { continue; }
                    #[cfg(windows)]
                    self.notices.resumed(gid);
                    torrents += demand(self.limit(gid));
                }
                Named::Adding(_) => continue,
            }
            active += 1;
        }
        let (down, torrent_down) = split(traffic.down, http, torrents);
        self.bandwidth.set(down);
        self.torrent.set_rates(torrent_down, traffic.up);
        // (what left the queue is written as running first: ended in between, it was a paused one, or an error)
        if started { self.save(); }
        self.queue.lock().unwrap().save(&self.data);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finish_reorder_and_force_start_across_protocols() {
        let mut q = Queue::default();
        for gid in [1, TORRENT | 2, 3, 4] { q.push(gid, false); }
        assert_eq!(q.next(0, 1, |_| true), Some(1));
        q.remove(1);
        assert_eq!(q.next(1, 1, |_| true), None);
        assert_eq!(q.reposition(3, -1, "POS_CUR").unwrap(), 0);
        q.push(4, true);
        assert_eq!(q.next(1, 1, |_| true), Some(4));
        q.remove(4);
        assert_eq!(q.next(1, 1, |_| true), None);
        assert_eq!(q.next(0, 1, |_| true), Some(3));
        assert_eq!(q.reposition(3, 0, "POS_END").unwrap(), 1);
        assert_eq!(q.next(3, 0, |_| true), Some(TORRENT | 2));
        assert_eq!(q.reposition(3, -20, "POS_SET").unwrap(), 0);
    }

    #[test]
    fn shares_follow_demand_and_return_unused_bandwidth() {
        assert_eq!(split(1200, 2400, 1200), (800, 400));
        assert_eq!(split(1200, 100, 1200), (100, 1100));
        assert_eq!(split(1200, 1200, 100), (1100, 100));
        assert_eq!(split(1200, 2400, 500), (800, 400));
        assert_eq!(split(2, 1, 3), (1, 1));
        assert_eq!(split(1200, 1200, 0).0, 1200);
        assert_eq!(split(0, 100, 200), (0, 0));
    }
}
