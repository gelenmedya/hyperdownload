//! Every download the program holds: the HTTP ones (`hd-engine`) and the torrents (`hd-torrent`, torwatch's engine), each known
//! by a GID as aria2 names them (16 hex digits). The HTTP downloads are listed in `jobs.json` so that a program started again shows
//! the unfinished ones (paused) and the finished ones until they are cleared; the torrents keep their own session.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use hd_engine::{Download, Phase, Request, state_of};
use hd_torrent::engine::Engine;
use hd_torrent::seeding::Seeding;
use serde::{Deserialize, Serialize};

mod queue;
use queue::Queue;

/// The high bits of a GID say what it names: a torrent by its session id, or a torrent still being added (its metadata coming) by
/// its key. An HTTP download's GID is a plain counter.
pub const TORRENT: u64 = 0x7470 << 48;
pub const ADDING: u64 = 0x6164 << 48;
pub const YTDLP: u64 = 0x7974 << 48;
const KIND: u64 = 0xffff << 48;

pub fn gid_text(gid: u64) -> String {
    format!("{gid:016x}")
}

pub fn gid_of(text: &str) -> Option<u64> {
    u64::from_str_radix(text.trim(), 16).ok()
}

/// What a GID names.
pub enum Named {
    Http(u64),
    Torrent(usize),
    Adding(u64),
    Ytdlp(u64),
}

pub fn named(gid: u64) -> Named {
    match gid & KIND {
        TORRENT => Named::Torrent((gid & !KIND) as usize),
        ADDING => Named::Adding(gid & !KIND),
        YTDLP => Named::Ytdlp(gid & !KIND),
        _ => Named::Http(gid),
    }
}

#[derive(Clone)]
pub struct HttpJob {
    pub gid: u64,
    pub added: Option<u64>,
    pub download: Download,
    pub dir: PathBuf,
}

/// A line of `jobs.json`.
#[derive(Serialize, Deserialize)]
struct Listed {
    // A queued request may not have a part file yet. Keep the intended name and checksum,
    // but never save browser cookies or request headers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sha256: Option<String>,
    #[serde(default)]
    limit: u32,
    gid: u64,
    url: String,
    dir: PathBuf,
    /// The finished file, or the file it will be.
    target: Option<PathBuf>,
    /// "paused", "complete", "error" or "removed"
    status: String,
    #[serde(default)]
    error: Option<String>,
}

/// A line of `ytdlp.json`.
#[derive(Serialize, Deserialize)]
struct ListedYtdlp {
    id: u64,
    url: String,
    dir: PathBuf,
    #[serde(default)]
    title: String,
    #[serde(default)]
    options: crate::ytdlp::YtdlpOptions,
    #[serde(default)]
    limit: u32,
    #[serde(default)]
    added: Option<u64>,
    #[serde(default)]
    finished: Option<u64>,
    #[serde(default)]
    target: Option<PathBuf>,
    status: String,
    #[serde(default)]
    error: Option<String>,
}

pub struct Hub {
    #[cfg(windows)]
    pub notices: crate::notify::Tracker,
    // Serialize admission with pause, removal and playback, including across session awaits.
    pub admission: tokio::sync::Mutex<()>,
    queue: Mutex<Queue>,
    bandwidth: hd_engine::Limit,
    pub options: crate::options::Options,
    pub token: String,
    pub links: crate::player_routes::Links,
    pub data: PathBuf,
    /// Where a download goes when nothing else is said.
    pub downloads: PathBuf,
    pub torrent: Arc<Engine>,
    /// What happens to a torrent after it has finished: how long it seeds.
    pub seeding: Arc<Seeding>,
    http: Mutex<Vec<HttpJob>>,
    /// HTTP downloads that ended in an earlier run (they have no `Download` any more): shown until cleared.
    ended: Mutex<Vec<EndedJob>>,
    ytdlp: Mutex<Vec<crate::ytdlp::YtdlpJob>>,
    next: AtomicU64,
    next_ytdlp: AtomicU64,
    /// What `jobs.json` was last written with: the same list is not written again (see [`Hub::save`]).
    saved: Mutex<Vec<u8>>,
    saved_ytdlp: Mutex<Vec<u8>>,
}

/// Whether the list has to be written: it differs from what the file was last written with. Pure.
fn needs_writing(last: &[u8], now: &[u8]) -> bool {
    last != now
}

/// A finished (or failed) HTTP download from an earlier run.
#[derive(Clone)]
pub struct EndedJob {
    name: Option<String>,
    sha256: Option<String>,
    limit: u32,
    pub gid: u64,
    pub url: String,
    pub dir: PathBuf,
    pub target: Option<PathBuf>,
    pub phase: Phase,
}

impl Hub {
    pub fn new(token: String, data: PathBuf, downloads: PathBuf, torrent: Arc<Engine>) -> Hub {
        let seeding = Seeding::new(torrent.clone(), &data);
        let options = crate::options::Options::read(&data);
        options.apply(&torrent, &seeding);
        let traffic = options.traffic();
        torrent.enable_queue();
        torrent.set_rates(traffic.down, traffic.up);
        let hub = Hub {
            #[cfg(windows)]
            notices: Default::default(),
            admission: Default::default(), queue: Mutex::new(Queue::read(&data)), bandwidth: hd_engine::Limit::new(traffic.down),
            options, token, links: Default::default(), data, downloads, torrent, seeding, http: Mutex::new(Vec::new()),
            ended: Mutex::new(Vec::new()), ytdlp: Mutex::new(Vec::new()),
            next: AtomicU64::new(1), next_ytdlp: AtomicU64::new(1),
            saved: Mutex::new(Vec::new()), saved_ytdlp: Mutex::new(Vec::new())
        };
        hub.restore();
        hub.restore_queue();
        hub
    }

    fn jobs_file(&self) -> PathBuf {
        self.data.join("jobs.json")
    }

    fn ytdlp_file(&self) -> PathBuf {
        self.data.join("ytdlp.json")
    }

    /// A network drive can take time to answer. Keep the engine's workers available for transfers.
    pub async fn download_disk(&self) -> serde_json::Value {
        let dir = self.options.folder(&self.downloads);
        tokio::task::spawn_blocking(move || {
            let existing = dir.ancestors().find(|p| p.is_dir()).unwrap_or(&dir);
            Engine::disk_for(existing)
        }).await.unwrap_or_default()
    }

    /// The HTTP downloads of the last run: the unfinished ones paused (from their state beside the file), the rest as they ended.
    fn restore(&self) {
        let Ok(bytes) = std::fs::read(self.jobs_file()) else { return };
        let Ok(list) = serde_json::from_slice::<Vec<Listed>>(&bytes) else {
            // (kept aside: the next save would write an empty list over it)
            let _ = std::fs::rename(self.jobs_file(), self.data.join("jobs.json.bad"));
            return;
        };
        let mut top = 0;
        for l in list {
            top = top.max(l.gid);
            let resumable = l.target.as_deref().map(state_of).filter(|s| s.exists());
            match (l.status.as_str(), resumable) {
                ("paused", None) if l.target.is_none() => {
                    let download = Download::paused(Request { url: l.url, dir: l.dir.clone(), name: l.name, sha256: l.sha256, connections: self.options.connections(), ..Default::default() });
                    download.set_limit(l.limit);
                    download.share_limit(self.bandwidth.clone());
                    self.http.lock().unwrap().push(HttpJob { gid: l.gid, added: None, download, dir: l.dir });
                }
                ("paused" | "active", Some(state)) => {
                    if let Ok(d) = Download::paused_from(&state, Request { dir: l.dir.clone(), name: l.name, sha256: l.sha256, connections: self.options.connections(), ..Default::default() }) {
                        d.set_limit(l.limit);
                        d.share_limit(self.bandwidth.clone());
                        self.http.lock().unwrap().push(HttpJob { gid: l.gid, added: None, download: d, dir: l.dir });
                    }
                }
                ("complete", _) => self.ended.lock().unwrap().push(EndedJob { name: l.name, sha256: l.sha256, limit: l.limit,
                    gid: l.gid, url: l.url, dir: l.dir, target: l.target.clone(), phase: Phase::Done(l.target.unwrap_or_default()) }),
                ("removed", _) => {}
                _ => self.ended.lock().unwrap().push(EndedJob {
                    name: l.name, sha256: l.sha256, limit: l.limit,
                    gid: l.gid,
                    url: l.url,
                    dir: l.dir,
                    target: l.target,
                    phase: Phase::Failed(l.error.unwrap_or_else(|| "the download was not finished".into())),
                }),
            }
        }
        self.next.store(top + 1, Ordering::SeqCst);
        self.restore_ytdlp();
    }

    fn restore_ytdlp(&self) {
        let Ok(bytes) = std::fs::read(self.ytdlp_file()) else { return };
        let Ok(list) = serde_json::from_slice::<Vec<ListedYtdlp>>(&bytes) else {
            let _ = std::fs::rename(self.ytdlp_file(), self.data.join("ytdlp.json.bad"));
            return;
        };
        let mut top = 0u64;
        for l in list {
            top = top.max(l.id);
            let phase = match l.status.as_str() {
                "complete" => crate::ytdlp::YtdlpPhase::Done(l.target.clone().unwrap_or_default()),
                "error" => crate::ytdlp::YtdlpPhase::Failed(l.error.unwrap_or_else(|| "the download was not finished".into())),
                "removed" => continue,
                _ => crate::ytdlp::YtdlpPhase::Paused,
            };
            self.ytdlp.lock().unwrap().push(crate::ytdlp::YtdlpJob::new(
                YTDLP | l.id, l.url, l.dir, l.title, l.options, l.limit, l.added, l.finished, l.target, phase,
            ));
        }
        self.next_ytdlp.store(top + 1, Ordering::SeqCst);
    }

    /// Writes `jobs.json` (after any change, and now and then while downloads run).
    pub fn save(&self) {
        let mut list: Vec<Listed> = Vec::new();
        for j in self.http.lock().unwrap().iter() {
            let s = j.download.status();
            let (status, error) = match &s.phase {
                Phase::Done(_) => ("complete", None),
                Phase::Failed(e) => ("error", Some(e.clone())),
                Phase::Cancelled => ("removed", None),
                _ => ("paused", None),
            };
            list.push(Listed {
                name: j.download.requested_name().map(str::to_owned), sha256: j.download.expected_sha256().map(str::to_owned),
                limit: j.download.limit(), gid: j.gid, url: j.download.url(), dir: j.dir.clone(), target: j.download.target(), status: status.into(), error
            });
        }
        for e in self.ended.lock().unwrap().iter() {
            let (status, error) = match &e.phase {
                Phase::Done(_) => ("complete", None),
                Phase::Failed(m) => ("error", Some(m.clone())),
                _ => ("removed", None),
            };
            list.push(Listed { name: e.name.clone(), sha256: e.sha256.clone(), limit: e.limit,
                gid: e.gid, url: e.url.clone(), dir: e.dir.clone(), target: e.target.clone(), status: status.into(), error });
        }
        if let Ok(bytes) = serde_json::to_vec_pretty(&list) {
            // The timer asks every five seconds, also while nothing is being downloaded: the same list was written over the file
            // each time, a write to the disk every five seconds for as long as the program ran (reported on the rustyfiles Discord).
            // Only a list that changed is written.
            let mut saved = self.saved.lock().unwrap();
            if !needs_writing(&saved, &bytes) {
                return;
            }
            if hd_torrent::history::write_atomic(&self.jobs_file(), &bytes).is_ok() {
                *saved = bytes;
            }
        }
        self.save_ytdlp();
    }

    fn save_ytdlp(&self) {
        let list: Vec<ListedYtdlp> = self.ytdlp.lock().unwrap().iter().map(|job| {
            let s = job.status();
            let (status, error) = match &s.phase {
                crate::ytdlp::YtdlpPhase::Done(_) => ("complete", None),
                crate::ytdlp::YtdlpPhase::Failed(e) => ("error", Some(e.clone())),
                crate::ytdlp::YtdlpPhase::Cancelled => ("removed", None),
                _ => ("paused", None),
            };
            ListedYtdlp {
                id: s.gid & !KIND,
                url: s.url,
                dir: s.dir,
                title: s.title,
                options: s.options,
                limit: s.limit,
                added: s.added,
                finished: s.finished,
                target: s.target,
                status: status.into(),
                error,
            }
        }).collect();
        if let Ok(bytes) = serde_json::to_vec_pretty(&list) {
            let mut saved = self.saved_ytdlp.lock().unwrap();
            if !needs_writing(&saved, &bytes) {
                return;
            }
            if hd_torrent::history::write_atomic(&self.ytdlp_file(), &bytes).is_ok() {
                *saved = bytes;
            }
        }
    }

    pub fn add_ytdlp(
        &self,
        url: String,
        dir: PathBuf,
        title: String,
        options: crate::ytdlp::YtdlpOptions,
        paused: bool,
        force: bool,
        limit: u32,
        from_sheet: bool,
    ) -> u64 {
        let id = self.next_ytdlp.fetch_add(1, Ordering::SeqCst);
        let gid = YTDLP | id;
        let added = Some(hd_torrent::history::now_unix());
        let job = crate::ytdlp::YtdlpJob::new(
            gid, url, dir, title, options, limit, added, None, None, crate::ytdlp::YtdlpPhase::Paused,
        );
        self.ytdlp.lock().unwrap().push(job);
        self.note_start(gid, from_sheet);
        if !paused {
            self.enqueue(gid, force);
        }
        self.save();
        gid
    }

    pub fn ytdlp(&self, id: u64) -> Option<crate::ytdlp::YtdlpJob> {
        let target = YTDLP | id;
        self.ytdlp.lock().unwrap().iter().find(|j| j.gid() == target).cloned()
    }

    pub fn ytdlp_jobs(&self) -> Vec<crate::ytdlp::YtdlpJob> {
        self.ytdlp.lock().unwrap().clone()
    }

    pub fn forget_ytdlp(&self, id: u64) -> bool {
        let target = YTDLP | id;
        let mut list = self.ytdlp.lock().unwrap();
        if let Some(i) = list.iter().position(|j| j.gid() == target) {
            if matches!(
                list[i].phase(),
                crate::ytdlp::YtdlpPhase::Done(_)
                    | crate::ytdlp::YtdlpPhase::Failed(_)
                    | crate::ytdlp::YtdlpPhase::Cancelled
            ) {
                list.remove(i);
                drop(list);
                self.save();
                return true;
            }
        }
        false
    }

    pub fn start_ytdlp(&self, job: &crate::ytdlp::YtdlpJob) {
        let custom = self.options.ytdlp_path();
        let ytdlp = crate::ytdlp::find_ytdlp(custom.as_deref());
        let ffmpeg = crate::ytdlp::find_ffmpeg(ytdlp.as_deref().and_then(Path::parent));
        job.start(ytdlp, ffmpeg);
    }

    pub fn add_http(&self, req: Request, paused: bool, force: bool, rate: u32, from_sheet: bool) -> u64 {
        let gid = self.next.fetch_add(1, Ordering::SeqCst);
        let dir = req.dir.clone();
        let added = Some(hd_torrent::history::now_unix());
        let download = Download::paused(req);
        download.share_limit(self.bandwidth.clone());
        download.set_limit(rate);
        self.http.lock().unwrap().push(HttpJob { gid, added, download, dir });
        self.note_start(gid, from_sheet);
        if !paused { self.enqueue(gid, force); }
        self.save();
        gid
    }

    pub fn note_start(&self, gid: u64, from_sheet: bool) {
        #[cfg(windows)]
        self.notices.add(gid, from_sheet);
        #[cfg(not(windows))]
        let _ = (gid, from_sheet);
    }

    pub fn http(&self, gid: u64) -> Option<Download> {
        self.http.lock().unwrap().iter().find(|j| j.gid == gid).map(|j| j.download.clone())
    }

    // Notification Center keeps Retry across restarts. Reuse the saved part, checksum and
    // bandwidth ceiling, but never persist the browser's session headers.
    pub fn retry_http(&self, gid: u64) -> Option<Download> {
        let failed = self.ended.lock().unwrap().iter()
            .find(|e| e.gid == gid && matches!(e.phase, Phase::Failed(_))).cloned()?;
        let req = Request { url: failed.url, dir: failed.dir.clone(), name: failed.name,
            sha256: failed.sha256, connections: self.options.connections(), ..Default::default() };
        let download = failed.target.as_deref().map(state_of)
            .and_then(|state| Download::paused_from(&state, req.clone()).ok())
            .unwrap_or_else(|| Download::paused(req));
        download.share_limit(self.bandwidth.clone());
        download.set_limit(failed.limit);
        let mut http = self.http.lock().unwrap();
        let mut ended = self.ended.lock().unwrap();
        let index = ended.iter().position(|e| e.gid == gid)?;
        ended.remove(index);
        http.push(HttpJob { gid, added: None, download: download.clone(), dir: failed.dir });
        self.note_start(gid, true);
        Some(download)
    }

    pub fn http_job(&self, gid: u64) -> Option<HttpJob> {
        self.http.lock().unwrap().iter().find(|j| j.gid == gid).cloned()
    }

    pub fn http_jobs(&self) -> Vec<HttpJob> {
        self.http.lock().unwrap().clone()
    }

    pub fn ended(&self) -> Vec<EndedJob> {
        self.ended.lock().unwrap().clone()
    }

    /// Forgets a download that has ended (aria2's removeDownloadResult). False when it is still going.
    pub fn forget(&self, gid: u64) -> bool {
        let mut http = self.http.lock().unwrap();
        if let Some(i) = http.iter().position(|j| j.gid == gid) {
            if matches!(http[i].download.status().phase, Phase::Done(_) | Phase::Failed(_) | Phase::Cancelled) {
                http.remove(i);
                drop(http);
                self.save();
                return true;
            }
            return false;
        }
        drop(http);
        let mut ended = self.ended.lock().unwrap();
        let before = ended.len();
        ended.retain(|e| e.gid != gid);
        let gone = ended.len() != before;
        drop(ended);
        if gone {
            self.save();
        }
        gone
    }

    /// Replaces the URL of a paused or failed HTTP download while preserving its `.hdpart` progress.
    pub fn set_http_url(&self, gid: u64, url: String) -> bool {
        // (one that failed before the program was started again is only listed: it becomes a download again first)
        if self.http(gid).is_none() {
            let _ = self.retry_http(gid);
        }
        let ok = {
            let list = self.http.lock().unwrap();
            list.iter().find(|j| j.gid == gid).is_some_and(|j| j.download.replace_url(url))
        };
        if ok {
            self.save();
        }
        ok
    }
}

/// `%LOCALAPPDATA%\HyperDownload`, where the program keeps its lists, its torrent session and `rpc.json`.
pub fn default_data_dir() -> PathBuf {
    std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir).join("HyperDownload")
}

/// The user's Downloads folder.
pub fn default_downloads() -> PathBuf {
    std::env::var_os("USERPROFILE").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(".")).join("Downloads")
}

pub fn ensure_dir(p: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(p)
}

#[cfg(test)]
mod tests {
    use super::needs_writing;

    /// The list is written when it changed, and the first time; the same list is not written again.
    #[test]
    fn the_same_list_is_not_written_again() {
        assert!(needs_writing(b"", b"[]"), "the first save of a run");
        assert!(!needs_writing(b"[]", b"[]"));
        assert!(needs_writing(b"[]", b"[{}]"));
    }
}
