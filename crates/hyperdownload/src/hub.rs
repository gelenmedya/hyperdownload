//! Every download the program holds: the HTTP ones (`hd-engine`) and the torrents (`hd-torrent`, torwatch's engine), each known
//! by a GID as aria2 names them (16 hex digits). The HTTP downloads are listed in `jobs.json` so that a program started again goes on
//! with those that ran and shows the paused and the finished ones until they are cleared; the torrents keep their own session.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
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
}

pub fn named(gid: u64) -> Named {
    match gid & KIND {
        TORRENT => Named::Torrent((gid & !KIND) as usize),
        ADDING => Named::Adding(gid & !KIND),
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
    /// The link that was given, where it led on to `url`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    link: Option<String>,
    dir: PathBuf,
    /// The finished file, or the file it will be.
    target: Option<PathBuf>,
    /// "active" (it ran when this was written), "paused", "complete", "error" or "removed"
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
    next: AtomicU64,
    /// What `jobs.json` was last written with: the same list is not written again (see [`Hub::save`]).
    saved: Mutex<Vec<u8>>,
    /// The program is ending: the downloads are stopped for that, not by the user, and the list stays as it was before.
    closing: AtomicBool,
    /// A download has its file now: the list is to be written soon.
    pub placed: Arc<tokio::sync::Notify>,
    /// The files that downloads are beginning and `jobs.json` does not name yet. Each is in `beginning/<gid>` too: the program could
    /// be killed before the list was written, and then nobody knew whose the unfinished file was. It stayed, and the download that
    /// started again became "f (1).bin".
    beginning: Arc<Mutex<HashMap<u64, PathBuf>>>,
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
    link: Option<String>,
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
            ended: Mutex::new(Vec::new()), next: AtomicU64::new(1), saved: Mutex::new(Vec::new()), closing: AtomicBool::new(false), placed: Default::default(), beginning: Default::default()
        };
        let going = hub.restore();
        hub.restore_queue(going);
        hub
    }

    fn jobs_file(&self) -> PathBuf {
        self.data.join("jobs.json")
    }

    /// A network drive can take time to answer. Keep the engine's workers available for transfers.
    pub async fn download_disk(&self) -> serde_json::Value {
        let dir = self.options.folder(&self.downloads);
        tokio::task::spawn_blocking(move || {
            let existing = dir.ancestors().find(|p| p.is_dir()).unwrap_or(&dir);
            Engine::disk_for(existing)
        }).await.unwrap_or_default()
    }

    /// The HTTP downloads of the last run: the unfinished ones from their state beside the file, the rest as they ended. Gives those
    /// that were running when the program ended: they go on.
    fn restore(&self) -> Vec<u64> {
        let mut going = Vec::new();
        let begun = self.take_beginning();
        let Ok(bytes) = std::fs::read(self.jobs_file()) else { return going };
        let Ok(mut list) = serde_json::from_slice::<Vec<Listed>>(&bytes) else {
            // (kept aside: the next save would write an empty list over it)
            let _ = std::fs::rename(self.jobs_file(), self.data.join("jobs.json.bad"));
            return going;
        };
        for l in list.iter_mut().filter(|l| matches!(l.status.as_str(), "paused" | "active")) {
            // (one that has a state is known, and goes on)
            if !l.target.as_deref().is_some_and(|t| state_of(t).exists())
                && let Some(target) = begun.get(&l.gid).filter(|t| t.parent().is_some_and(|p| same_folder(p, &l.dir))) {
                l.target = Some(target.clone());
            }
        }
        // (in a list of another build two may name one file: neither may then remove it)
        let targets: Vec<PathBuf> = list.iter().filter_map(|l| l.target.clone()).collect();
        let mut top = 0;
        for l in list {
            top = top.max(l.gid);
            let mut ended = |phase| self.ended.lock().unwrap().push(EndedJob { name: l.name.clone(), sha256: l.sha256.clone(), limit: l.limit,
                gid: l.gid, url: l.url.clone(), link: l.link.clone(), dir: l.dir.clone(), target: l.target.clone(), phase });
            match l.status.as_str() {
                // (it was finished, and the program ended before the list said so: the file has its name and nothing unfinished is
                // beside it. It was lost from the list, or shown as failed and fetched a second time)
                "paused" | "active" if l.target.as_deref().is_some_and(|t| t.is_file() && !hd_engine::part_of(t).exists()) => {
                    let target = l.target.clone().unwrap_or_default();
                    let _ = std::fs::remove_file(state_of(&target));
                    ended(Phase::Done(target));
                }
                "paused" | "active" => {
                    let has_state = l.target.as_deref().is_some_and(|t| state_of(t).exists());
                    // (a drive that is not there now may come back with everything on it)
                    if l.target.is_some() && !has_state && !l.dir.is_dir() {
                        ended(Phase::Failed(format!("its folder is not there now: {}", l.dir.display())));
                        continue;
                    }
                    let req = self.request_of(&l.url, l.link.as_deref(), &l.dir, l.name.clone(), l.sha256.clone());
                    let sole = l.target.as_ref().is_some_and(|t| targets.iter().filter(|o| *o == t).count() == 1);
                    match unfinished(l.target.as_deref(), req, sole) {
                        Ok(download) => {
                            download.set_limit(l.limit);
                            self.adopt(l.gid, &download);
                            self.http.lock().unwrap().push(HttpJob { gid: l.gid, added: None, download, dir: l.dir });
                            if l.status == "active" { going.push(l.gid); }
                        }
                        Err(e) => ended(Phase::Failed(format!("how far it was can't be read ({e})"))),
                    }
                }
                "complete" => ended(Phase::Done(l.target.clone().unwrap_or_default())),
                "removed" => {}
                _ => ended(Phase::Failed(l.error.clone().unwrap_or_else(|| "the download was not finished".into()))),
            }
        }
        self.next.store(top + 1, Ordering::SeqCst);
        going
    }

    /// (Where the link led to may have expired since: the link itself is asked, unless the state beside the file says how to go on.)
    fn request_of(&self, url: &str, link: Option<&str>, dir: &Path, name: Option<String>, sha256: Option<String>) -> Request {
        Request { url: link.unwrap_or(url).to_owned(), dir: dir.to_path_buf(), name, sha256, connections: self.options.connections(), ..Default::default() }
    }

    /// What every download in the list shares.
    fn adopt(&self, gid: u64, download: &Download) {
        download.share_limit(self.bandwidth.clone());
        let placed = self.placed.clone();
        download.on_place(move || placed.notify_one());
        let (beginning, dir) = (self.beginning.clone(), self.beginning_dir());
        download.on_claim(move |target| {
            // (held while it is written: `save` takes away only what the list names)
            let mut beginning = beginning.lock().unwrap();
            beginning.insert(gid, target.to_path_buf());
            if let Ok(bytes) = serde_json::to_vec(target) {
                let _ = std::fs::create_dir_all(&dir).and_then(|()| std::fs::write(dir.join(gid_text(gid)), bytes));
            }
        });
    }

    fn beginning_dir(&self) -> PathBuf { self.data.join("beginning") }

    /// What the last run was beginning when it ended. Taken away as it is read: a GID can come back for another download.
    fn take_beginning(&self) -> HashMap<u64, PathBuf> {
        let dir = self.beginning_dir();
        let files = std::fs::read_dir(&dir).into_iter().flatten().flatten();
        let begun = files.filter_map(|f| Some((gid_of(f.file_name().to_str()?)?, serde_json::from_slice(&std::fs::read(f.path()).ok()?).ok()?))).collect();
        let _ = std::fs::remove_dir_all(&dir);
        begun
    }

    /// The program ends: the list keeps saying which downloads ran, and they go on when it is started again.
    pub fn close(&self) {
        self.save();
        self.closing.store(true, Ordering::SeqCst);
    }

    /// Writes `jobs.json` (after any change, and now and then while downloads run).
    pub fn save(&self) {
        // (held from the start: an older list is never written over a newer one)
        let mut saved = self.saved.lock().unwrap();
        if self.closing.load(Ordering::SeqCst) { return; }
        let mut list: Vec<Listed> = Vec::new();
        for j in self.http.lock().unwrap().iter() {
            let s = j.download.status();
            let (status, error) = match &s.phase {
                Phase::Done(_) => ("complete", None),
                Phase::Failed(e) => ("error", Some(e.clone())),
                Phase::Cancelled => ("removed", None),
                _ if j.download.is_going() => ("active", None),
                _ => ("paused", None),
            };
            let target = if matches!(status, "active" | "paused") { j.download.own_target() } else { j.download.target() };
            list.push(Listed {
                name: j.download.requested_name().map(str::to_owned), sha256: j.download.expected_sha256().map(str::to_owned),
                limit: j.download.limit(), gid: j.gid, url: j.download.url(), link: j.download.link(), dir: j.dir.clone(), target, status: status.into(), error
            });
        }
        for e in self.ended.lock().unwrap().iter() {
            let (status, error) = match &e.phase {
                Phase::Done(_) => ("complete", None),
                Phase::Failed(m) => ("error", Some(m.clone())),
                _ => ("removed", None),
            };
            list.push(Listed { name: e.name.clone(), sha256: e.sha256.clone(), limit: e.limit,
                gid: e.gid, url: e.url.clone(), link: e.link.clone(), dir: e.dir.clone(), target: e.target.clone(), status: status.into(), error });
        }
        if let Ok(bytes) = serde_json::to_vec_pretty(&list) {
            // The timer asks every five seconds, also while nothing is being downloaded: the same list was written over the file
            // each time, a write to the disk every five seconds for as long as the program ran (reported on the rustyfiles Discord).
            // Only a list that changed is written.
            if !needs_writing(&saved, &bytes) {
                return;
            }
            if hd_torrent::history::write_atomic(&self.jobs_file(), &bytes).is_ok() {
                *saved = bytes;
                let dir = self.beginning_dir();
                self.beginning.lock().unwrap().retain(|gid, target| {
                    let known = list.iter().find(|l| l.gid == *gid).is_none_or(|l| l.target.as_ref() == Some(&*target));
                    if known { let _ = std::fs::remove_file(dir.join(gid_text(*gid))); }
                    !known
                });
            }
        }
    }

    pub fn add_http(&self, req: Request, paused: bool, force: bool, rate: u32, from_sheet: bool) -> u64 {
        let gid = self.next.fetch_add(1, Ordering::SeqCst);
        let dir = req.dir.clone();
        let added = Some(hd_torrent::history::now_unix());
        let download = Download::paused(req);
        self.adopt(gid, &download);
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
        let req = self.request_of(&failed.url, failed.link.as_deref(), &failed.dir, failed.name, failed.sha256);
        let sole = failed.target.as_ref().is_some_and(|t| {
            !self.http.lock().unwrap().iter().any(|j| j.download.target().as_ref() == Some(t))
                && self.ended.lock().unwrap().iter().filter(|e| e.target.as_ref() == Some(t)).count() == 1
        });
        let download = match unfinished(failed.target.as_deref(), req.clone(), sole) {
            Ok(download) => download,
            // (what it says is of no use: asked for again, the download starts from the beginning)
            Err(e) if sole && e.kind() == std::io::ErrorKind::InvalidData => {
                if let Some(target) = &failed.target { hd_engine::discard_left(target); }
                unfinished(failed.target.as_deref(), req, sole).ok()?
            }
            Err(_) => Download::paused(req),
        };
        self.adopt(gid, &download);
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

    /// Forgets a download that has ended (aria2's removeDownloadResult). False when it is still going. A failed one takes its
    /// unfinished file with it: nothing listed it any more, and it stayed on the disk for good.
    pub fn forget(&self, gid: u64) -> bool {
        let mut http = self.http.lock().unwrap();
        if let Some(i) = http.iter().position(|j| j.gid == gid) {
            if matches!(http[i].download.status().phase, Phase::Done(_) | Phase::Failed(_) | Phase::Cancelled) {
                let job = http.remove(i);
                drop(http);
                // (does nothing to a finished one)
                job.download.cancel();
                self.save();
                return true;
            }
            return false;
        }
        drop(http);
        let mut ended = self.ended.lock().unwrap();
        let found = ended.iter().position(|e| e.gid == gid).map(|i| ended.remove(i));
        drop(ended);
        let gone = found.is_some();
        if let Some(e) = found {
            // (not one that a download which started since has under the same name)
            if let (Phase::Failed(_), Some(target)) = (&e.phase, &e.target)
                && !self.http.lock().unwrap().iter().any(|j| j.download.target().as_ref() == Some(target))
            {
                hd_engine::discard_unfinished(target, &e.url);
            }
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

/// An unfinished download of an earlier run, paused: from its state, or from the start when there is none (the program ended before
/// the first was written, or the server does not do ranges). What such a one left is removed when it is this download's alone.
fn unfinished(target: Option<&Path>, req: Request, sole: bool) -> std::io::Result<Download> {
    let Some(target) = target else { return Ok(Download::paused(req)) };
    let state = state_of(target);
    if state.exists() {
        return Download::paused_from(&state, req);
    }
    if sole { hd_engine::discard_left(target); }
    Ok(Download::paused(req))
}

/// Windows' names are the same in capitals, and written with either slash.
fn same_folder(a: &Path, b: &Path) -> bool {
    let plain = |p: &Path| p.to_string_lossy().replace('/', "\\").trim_end_matches('\\').to_lowercase();
    plain(a) == plain(b)
}

pub fn ensure_dir(p: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(p)
}

#[cfg(test)]
mod restored_list_tests {
    use super::*;

    /// Ended in the seconds between the end of a download and the next save of the list: the file is there, the list says "paused".
    #[tokio::test(flavor = "multi_thread")]
    async fn a_download_that_was_finished_is_not_fetched_again() {
        use hd_torrent::engine::{Engine, EngineConfig, StorageMode};
        let tmp = tempfile::tempdir().unwrap();
        let (data, down) = (tmp.path().to_path_buf(), tmp.path().join("down"));
        std::fs::create_dir_all(&down).unwrap();
        let engine = Engine::start(EngineConfig {
            data_dir: data.join("torrent"), default_download_dir: down.clone(), storage: StorageMode::Disk, listen_port: 0,
            ..Default::default()
        }, std::sync::Arc::new(|_| {})).await.unwrap();
        let job = |gid: u64, name: &str| serde_json::json!({ "gid": gid, "url": format!("http://127.0.0.1:9/{name}"), "dir": down, "target": down.join(name), "status": "paused", "error": null });
        std::fs::write(data.join("jobs.json"), serde_json::json!([job(1, "whole.bin"), job(2, "half.bin")]).to_string()).unwrap();
        // (ended between giving the file its name and taking the state away)
        std::fs::write(down.join("whole.bin"), b"all of it").unwrap();
        std::fs::write(state_of(&down.join("whole.bin")), b"{}").unwrap();
        // an unfinished one whose name another file has is not finished
        std::fs::write(down.join("half.bin"), b"another file").unwrap();
        std::fs::write(hd_engine::part_of(&down.join("half.bin")), b"half").unwrap();

        let hub = Hub::new("t".into(), data, down.clone(), engine.clone());
        let phase = |gid| hub.ended().into_iter().find(|e| e.gid == gid).map(|e| e.phase);
        assert_eq!(phase(1), Some(Phase::Done(down.join("whole.bin"))));
        // (it waits to begin again from its link, and the other file is not its to remove)
        assert!(phase(2).is_none() && hub.http(2).is_some_and(|d| d.status().phase == Phase::Paused));
        assert_eq!(std::fs::read(down.join("half.bin")).unwrap(), b"another file");
        assert!(!state_of(&down.join("whole.bin")).exists());
        assert_eq!(std::fs::read(down.join("whole.bin")).unwrap(), b"all of it");
        engine.shutdown().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The list is written when it changed, and the first time; the same list is not written again.
    #[test]
    fn the_same_list_is_not_written_again() {
        assert!(needs_writing(b"", b"[]"), "the first save of a run");
        assert!(!needs_writing(b"[]", b"[]"));
        assert!(needs_writing(b"[]", b"[{}]"));
    }

    /// A failed download of an earlier run is only listed: taken off the list, its unfinished files stayed on the disk for good.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_failed_download_takes_its_unfinished_files_along_and_no_others() {
        let tmp = tempfile::tempdir().unwrap();
        let (data, down) = (tmp.path().to_path_buf(), tmp.path().join("down"));
        std::fs::create_dir_all(&down).unwrap();
        let engine = engine(&data).await;
        let target = down.join("f.bin");
        let link = "http://a.example/f";
        // (the address the link led to had expired: the list names the link again)
        for (url, from, goes) in [(link, None, true), ("http://cdn.example/f?old", Some(link), true), ("http://b.example/f", None, false)] {
            std::fs::write(hd_engine::part_of(&target), b"x").unwrap();
            std::fs::write(state_of(&target), serde_json::json!({ "url": url, "link": from, "name": "f.bin", "total": 1, "pieces": [{ "start": 0, "end": 1, "done": 0 }] }).to_string()).unwrap();
            std::fs::write(data.join("jobs.json"), serde_json::json!([{ "gid": 3, "url": link, "dir": down, "target": target, "status": "error", "error": "no" }]).to_string()).unwrap();
            let hub = Hub::new("t".into(), data.clone(), down.clone(), engine.clone());
            assert!(hub.forget(3));
            assert_eq!(hd_engine::part_of(&target).exists(), !goes, "{url}");
            assert_eq!(state_of(&target).exists(), !goes, "{url}");
        }
        engine.shutdown().await;
    }

    async fn engine(data: &Path) -> Arc<Engine> {
        use hd_torrent::engine::{EngineConfig, StorageMode};
        Engine::start(EngineConfig { data_dir: data.join("torrent"), default_download_dir: data.join("down"), storage: StorageMode::Disk, listen_port: 0,
            enable_dht: false, enable_lpd: false, enable_listen: false, enable_upnp: false },
            Arc::new(|_| {})).await.unwrap()
    }

    const MB: usize = 1 << 20;

    /// A server of one 4 MB file, in ranges, about 1 MB/s for each connection.
    fn serve(etag: &'static str) -> (String, Arc<Vec<u8>>) {
        use std::io::{BufRead, Write};
        let file: Arc<Vec<u8>> = Arc::new((0..4 * MB).map(|i| (i * 31 + i / 251) as u8).collect());
        let (l, whole) = (std::net::TcpListener::bind("127.0.0.1:0").unwrap(), file.clone());
        let at = format!("http://{}", l.local_addr().unwrap());
        std::thread::spawn(move || for mut c in l.incoming().flatten() {
            let whole = whole.clone();
            std::thread::spawn(move || {
                let head: Vec<String> = std::io::BufReader::new(c.try_clone().unwrap()).lines().map_while(Result::ok).take_while(|l| !l.is_empty()).collect();
                let range = head.iter().find_map(|l| l.to_ascii_lowercase().strip_prefix("range: bytes=").map(str::to_owned)).unwrap_or("0-".into());
                let (from, to) = range.split_once('-').unwrap();
                let from: usize = from.parse().unwrap();
                let to = to.parse::<usize>().map_or(whole.len(), |t| t + 1);
                let _ = write!(c, "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {from}-{}/{}\r\nContent-Length: {}\r\nETag: {etag}\r\nConnection: close\r\n\r\n", to - 1, whole.len(), to - from);
                for part in whole[from..to].chunks(MB / 50) {
                    if c.write_all(part).is_err() { return; }
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
            });
        });
        (at, file)
    }

    async fn until(what: &str, ok: impl Fn() -> bool) {
        let end = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while !ok() {
            assert!(std::time::Instant::now() < end, "never: {what}");
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    }

    fn listed(data: &Path) -> Vec<serde_json::Value> {
        serde_json::from_slice(&std::fs::read(data.join("jobs.json")).unwrap()).unwrap()
    }

    /// The program ended (or was ended) with downloads running: they came back paused, or as an error when that was in the first
    /// seconds. One that the user paused stays paused.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn what_ran_goes_on_when_the_program_is_started_again() {
        let tmp = tempfile::tempdir().unwrap();
        let (data, down) = (tmp.path().to_path_buf(), tmp.path().join("down"));
        let engine = engine(&data).await;
        let hub = || Hub::new("t".into(), data.clone(), down.clone(), engine.clone());
        let (at, file) = serve("\"v1\"");
        let first = hub();
        let add = |name: &str| first.add_http(Request { url: format!("{at}/{name}"), dir: down.clone(), connections: 2, ..Default::default() }, false, false, 0, false);
        let (runs, held) = (add("runs.bin"), add("held.bin"));
        first.advance().await;
        let done = |gid| first.http(gid).unwrap().status().done;
        until("some of both", || done(runs) > MB as u64 && done(held) > MB as u64 / 4).await;
        first.http(held).unwrap().pause();
        until("paused", || first.http(held).unwrap().phase() == Phase::Paused).await;
        // as `shutdown` does it: the list is written before the downloads are stopped, and not after
        first.close();
        first.http(runs).unwrap().pause();
        until("stopped", || first.http(runs).unwrap().phase() == Phase::Paused).await;
        let kept = done(runs);
        first.save();
        assert_eq!(listed(&data).iter().map(|l| l["status"].as_str().unwrap().to_owned()).collect::<Vec<_>>(), ["active", "paused"]);

        let second = hub();
        assert_eq!(second.http(runs).unwrap().status().done, kept, "from where it was");
        second.advance().await;
        until("the rest of it", || matches!(second.http(runs).unwrap().phase(), Phase::Done(_))).await;
        assert!(std::fs::read(down.join("runs.bin")).unwrap() == *file);
        assert_eq!(second.http(held).unwrap().phase(), Phase::Paused);
        second.http(held).unwrap().cancel();

        // killed before the first state was written: no part of it can be gone on with, and none stays behind
        let third = hub();
        let gid = third.add_http(Request { url: format!("{at}/early.bin"), dir: down.clone(), connections: 2, ..Default::default() }, false, false, 0, false);
        third.advance().await;
        assert_eq!(listed(&data).iter().find(|l| l["gid"] == gid).unwrap()["status"], "active", "written as it starts");
        until("its file", || third.http(gid).unwrap().own_target().is_some()).await;
        third.save();
        third.http(gid).unwrap().pause();
        until("stopped", || third.http(gid).unwrap().phase() == Phase::Paused).await;
        std::fs::remove_file(state_of(&down.join("early.bin"))).unwrap();
        third.closing.store(true, Ordering::SeqCst);
        let fourth = hub();
        fourth.advance().await;
        until("all of it", || matches!(fourth.http(gid).unwrap().phase(), Phase::Done(_))).await;
        assert!(std::fs::read(down.join("early.bin")).unwrap() == *file);
        let left: Vec<_> = std::fs::read_dir(&down).unwrap().flatten().map(|e| e.file_name()).filter(|n| n.to_string_lossy().contains("early")).collect();
        assert_eq!(left, ["early.bin"]);
        engine.shutdown().await;
    }

    /// Killed after its file was made and before the list named it: the file stayed, and the download became "f (1).bin".
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_download_killed_as_it_begins_keeps_its_name() {
        let tmp = tempfile::tempdir().unwrap();
        let (data, down) = (tmp.path().to_path_buf(), tmp.path().join("down"));
        let engine = engine(&data).await;
        let hub = || Hub::new("t".into(), data.clone(), down.clone(), engine.clone());
        let (at, file) = serve("\"v1\"");
        let begun = |gid| data.join("beginning").join(gid_text(gid));
        let first = hub();
        let add = |hub: &Hub, name: &str, paused| hub.add_http(Request { url: format!("{at}/{name}"), dir: down.clone(), connections: 2, ..Default::default() }, paused, false, 0, false);
        let (gid, waits) = (add(&first, "f.bin", false), add(&first, "waits.bin", true));
        first.advance().await;
        until("its file", || first.http(gid).unwrap().own_target().is_some()).await;
        assert!(listed(&data)[0]["target"].is_null() && begun(gid).exists(), "the list does not name it yet");
        first.http(gid).unwrap().pause();
        until("stopped", || first.http(gid).unwrap().phase() == Phase::Paused).await;
        std::fs::remove_file(state_of(&down.join("f.bin"))).unwrap();
        first.closing.store(true, Ordering::SeqCst);
        // (a file in another folder is not what this download was beginning)
        let other = data.join("other.bin.hdpart");
        std::fs::write(&other, "mine").unwrap();
        std::fs::write(begun(waits), serde_json::to_vec(&data.join("other.bin")).unwrap()).unwrap();

        let second = hub();
        assert!(!data.join("beginning").exists());
        second.advance().await;
        until("all of it", || matches!(second.http(gid).unwrap().phase(), Phase::Done(_))).await;
        second.save();
        assert!(!begun(gid).exists(), "the list names it now");
        assert!(std::fs::read(down.join("f.bin")).unwrap() == *file);
        assert_eq!(std::fs::read_dir(&down).unwrap().count(), 1, "nothing beside it");
        assert_eq!(std::fs::read(&other).unwrap(), b"mine");
        engine.shutdown().await;
    }

    /// A state file that a power cut or a disk error left unreadable took its download off the list.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_download_with_a_damaged_state_stays_listed_and_can_start_again() {
        let tmp = tempfile::tempdir().unwrap();
        let (data, down) = (tmp.path().to_path_buf(), tmp.path().join("down"));
        std::fs::create_dir_all(&down).unwrap();
        let engine = engine(&data).await;
        let (at, file) = serve("\"v1\"");
        let piece = |start: usize, end: usize, done: usize| serde_json::json!({ "start": start, "end": end, "done": done });
        let state = |name: &str, pieces: serde_json::Value| serde_json::json!({ "url": format!("{at}/d.bin"), "name": name, "total": 4 * MB, "pieces": pieces }).to_string();
        for (case, bad) in [
            ("empty", String::new()),
            ("half", state("d.bin", serde_json::json!([piece(0, 4 * MB, MB)]))[..40].to_owned()),
            ("a hole", state("d.bin", serde_json::json!([piece(0, MB, MB), piece(2 * MB, 4 * MB, 0)]))),
            ("too much", state("d.bin", serde_json::json!([piece(0, 4 * MB, 5 * MB)]))),
            ("another place", state("..\\d.bin", serde_json::json!([piece(0, 4 * MB, MB)]))),
        ] {
            let target = down.join("d.bin");
            std::fs::write(hd_engine::part_of(&target), vec![0; 4 * MB]).unwrap();
            std::fs::write(state_of(&target), bad).unwrap();
            std::fs::write(data.join("jobs.json"), serde_json::json!([{ "gid": 7, "url": format!("{at}/d.bin"), "dir": down, "target": target, "status": "active" }]).to_string()).unwrap();
            let hub = Hub::new("t".into(), data.clone(), down.clone(), engine.clone());
            assert!(matches!(&hub.ended()[..], [e] if matches!(&e.phase, Phase::Failed(m) if m.contains("can't be read"))), "{case}");
            hub.retry_http(7).unwrap().resume();
            until(case, || matches!(hub.http(7).unwrap().phase(), Phase::Done(_))).await;
            assert!(std::fs::read(&target).unwrap() == *file, "{case}");
            assert_eq!(std::fs::read_dir(&down).unwrap().count(), 1, "{case}: nothing left behind");
            std::fs::remove_file(&target).unwrap();
        }
        engine.shutdown().await;
    }
}
