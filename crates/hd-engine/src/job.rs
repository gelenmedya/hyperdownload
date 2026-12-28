//! One download: a leader thread that looks at the file, makes the pieces and keeps the books, and a worker thread per connection that
//! fetches a piece and writes it in its place. A worker that has finished its piece takes half of the biggest piece left.

use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, RwLock, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use crate::net::{self, Fail};
use crate::pieces::{self, Piece, Saved};
use crate::{DEFAULT_CONNECTIONS, PART_EXT, Request, names};

/// Where a download is.
#[derive(Clone, Debug, PartialEq)]
pub enum Phase {
    /// Looking at the file (its size, its name).
    Starting,
    Running,
    Paused,
    Done(PathBuf),
    Failed(String),
    Cancelled,
}

/// A look at a download.
#[derive(Clone, Debug)]
pub struct Status {
    pub phase: Phase,
    /// The file's name, once known.
    pub name: Option<String>,
    pub total: Option<u64>,
    pub done: u64,
    /// Bytes a second, over the last seconds.
    pub speed: u64,
    pub connections: usize,
    /// Whether a pause keeps what was fetched (the server answers ranges and said the size).
    pub resumable: bool,
    /// The file's pieces in order, each with what is written of it and whether a connection is on it now: what a progress bar draws
    /// the connections' work from. One piece from 0 for a download without ranges.
    pub segments: Vec<Segment>,
    /// The connection was lost and is being tried again: the last error.
    pub trying_again: Option<String>,
}

/// One piece of a download: its bytes `start..end`, how many of them are written from `start`, and whether a connection works on it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Segment {
    pub start: u64,
    pub end: u64,
    pub done: u64,
    pub active: bool,
}

/// The pieces as [`Status::segments`] gives them, in the file's order.
fn segments_of(b: &Book) -> Vec<Segment> {
    if b.pieces.is_empty() {
        let end = b.total.unwrap_or(b.streamed).max(b.streamed);
        return if end == 0 { Vec::new() } else { vec![Segment { start: 0, end, done: b.streamed, active: b.phase == Phase::Running }] };
    }
    let mut out: Vec<Segment> = b
        .pieces
        .iter()
        .enumerate()
        .map(|(i, p)| Segment { start: p.start, end: p.end, done: p.done.min(p.end - p.start), active: b.busy.get(i).copied().unwrap_or(false) })
        .collect();
    out.sort_by_key(|s| s.start);
    out
}

struct Book {
    phase: Phase,
    finished: Option<std::time::SystemTime>,
    url: String,
    /// The URL the current cookie belongs to (kept separate from redirected/fallback `url`).
    cookie_url: String,
    /// The address was replaced by the user and has not yet proved to give the same file (see [`Download::replace_url`]).
    replaced: bool,
    cookie: Option<String>,
    referer: Option<String>,
    name: Option<String>,
    /// The finished file's path, chosen once the name is known.
    target: Option<PathBuf>,
    /// The unfinished file beside `target` is this download's. Not once it was removed: another download may have the name by then.
    owns_part: bool,
    total: Option<u64>,
    ranges: bool,
    validator: Option<String>,
    pieces: Vec<Piece>,
    busy: Vec<bool>,
    /// The bytes of a download without ranges (one stream).
    streamed: u64,
    workers: usize,
    /// True once the server rejected extra concurrent connections (403/429), so no more workers are added.
    capped: bool,
    /// The last error a worker met.
    last_error: Option<String>,
    /// When bytes last came on any connection (or the run began), and whether a worker found that asking again will not help.
    progress_at: Instant,
    gave_up: bool,
    /// ... because the server refused.
    refused: bool,
    /// The last try brought nothing, and no connection got anything since.
    trying_again: bool,
    /// Resume was asked for while a pause was still stopping the connections: the download goes on once they have stopped.
    resume_wanted: bool,
    speed: u64,
}

struct Shared {
    global: std::sync::OnceLock<crate::Limit>,
    on_place: std::sync::OnceLock<Box<dyn Fn() + Send + Sync>>,
    limit: crate::Limit,
    req: Request,
    book: Mutex<Book>,
    changed: Condvar,
    pause: AtomicBool,
    cancel: AtomicBool,
    /// The run the book belongs to. A pause or a cancel does not wait for a connection that hangs (a read gives up after 30 s,
    /// issue 42): it goes on to the next run, and a worker of an earlier one touches neither the book nor the file any more.
    run: AtomicU64,
    /// Held shared while a worker writes, so that no run is left in the middle of a write.
    writing: RwLock<()>,
}

impl Shared {
    fn new(req: Request) -> Shared {
        Shared {
            global: Default::default(),
            on_place: Default::default(),
            limit: crate::Limit::new(0),
            book: Mutex::new(Book::new(req.url.clone(), req.cookie.clone(), req.referer.clone())),
            req,
            changed: Condvar::new(),
            pause: AtomicBool::new(false),
            cancel: AtomicBool::new(false),
            run: AtomicU64::new(0),
            writing: RwLock::new(()),
        }
    }

    fn stopped(&self) -> bool {
        self.cancel.load(Ordering::SeqCst) || self.pause.load(Ordering::SeqCst)
    }

    /// The book, for a worker of `run`: none once that run was left.
    fn book_of(&self, run: u64) -> Option<MutexGuard<'_, Book>> {
        let b = self.book.lock().unwrap();
        (self.run.load(Ordering::SeqCst) == run).then_some(b)
    }

    /// Leaves the workers of this run behind: what they still get is thrown away.
    fn leave_run(&self) {
        let _writing = self.writing.write().unwrap();
        let _book = self.book.lock().unwrap();
        self.run.fetch_add(1, Ordering::SeqCst);
    }

    /// Removes this download's unfinished file and its state, when it has one.
    fn discard_part(&self) {
        self.book.lock().unwrap().discard_part();
    }
}

/// A running (or paused, or finished) download. Clones steer the same download.
#[derive(Clone)]
pub struct Download {
    shared: Arc<Shared>,
}

/// After this many tries in a row that brought nothing the first look gives up, and a connection may (see [`gives_up`]).
const MAX_FRUITLESS: u32 = 6;
/// A download is given up only when no connection got anything for this long. The tries were counted for all connections together:
/// four of them losing the same server used up four of the six at once, and a server away for 3 s ended the download.
const GIVE_UP_AFTER: Duration = Duration::from_secs(20);
/// ... and for this long when part of the file is here already: the address is good, so it is the network that is away (a router that
/// starts again, a laptop between two networks).
const RECONNECT_FOR: Duration = Duration::from_secs(10 * 60);
/// ... and after this many tries in this time when the server answers and refuses. (Not at the first one: some refuse a connection
/// that comes too soon after another, and one of several servers behind an address may be the odd one out.)
const REFUSED_TRIES: u32 = 4;
const REFUSED_FOR: Duration = Duration::from_secs(5);
/// An answer that ended with less than this counts as a try that brought nothing: it is waited before the next. Without that a server
/// that closes right after its answer's head was asked again thousands of times a second.
const LITTLE: u64 = 64 * 1024;
const BUF: usize = 256 * 1024;
/// How long a pause or a cancel waits for the connections to end by themselves.
const LEAVE_AFTER: Duration = Duration::from_millis(500);
/// How often something that waits for the network looks whether it was paused or cancelled.
const LOOK_EVERY: Duration = Duration::from_millis(100);

impl Download {
    /// A new paused job has no partial file and must not contact the server until Resume.
    pub fn paused(req: Request) -> Download {
        let d = Download::new(req);
        d.shared.book.lock().unwrap().phase = Phase::Paused;
        d
    }

    /// Starts a new download.
    pub fn start(req: Request) -> Download {
        let d = Download::new(req);
        d.spawn_leader(None);
        d
    }

    /// Goes on with a download from its `<file>.hdpart.json`: what was fetched is kept when the file on the server is still the same
    /// (its size and its `ETag` or date); else it starts again. `req.url` and `req.dir` may be left empty (the saved ones are used).
    pub fn continue_from(state: &Path, mut req: Request) -> std::io::Result<Download> {
        let saved = Saved::read(state)?;
        req.url = saved.url.clone();
        if req.dir.as_os_str().is_empty() {
            req.dir = state.parent().map(Path::to_path_buf).unwrap_or_default();
        }
        let d = Download::new(req);
        {
            let mut b = d.shared.book.lock().unwrap();
            b.target = Some(d.shared.req.dir.join(&saved.name));
            b.owns_part = true;
        }
        d.spawn_leader(Some(saved));
        Ok(d)
    }

    /// A download from its `<file>.hdpart.json`, paused: it shows what it has and goes on at [`Download::resume`] (a program that
    /// starts again lists its unfinished downloads without fetching anything yet).
    pub fn paused_from(state: &Path, mut req: Request) -> std::io::Result<Download> {
        let saved = Saved::read(state)?;
        req.url = saved.url.clone();
        if req.dir.as_os_str().is_empty() {
            req.dir = state.parent().map(Path::to_path_buf).unwrap_or_default();
        }
        let d = Download::new(req);
        {
            let mut b = d.shared.book.lock().unwrap();
            b.phase = Phase::Paused;
            if let Some(link) = saved.link {
                b.cookie_url = link;
            }
            b.name = Some(saved.name.clone());
            b.target = Some(d.shared.req.dir.join(&saved.name));
            b.owns_part = true;
            b.total = saved.total;
            b.ranges = true;
            b.validator = saved.validator.clone();
            b.replaced = saved.replaced;
            b.busy = vec![false; saved.pieces.len()];
            b.pieces = saved.pieces;
        }
        Ok(d)
    }

    /// The file it is (or will be) saved as, once known.
    pub fn target(&self) -> Option<PathBuf> {
        self.shared.book.lock().unwrap().target.clone()
    }

    /// The same while its unfinished file is there: another download may have the name of one that keeps nothing.
    pub fn own_target(&self) -> Option<PathBuf> {
        let b = self.shared.book.lock().unwrap();
        b.target.clone().filter(|_| b.owns_part)
    }

    /// Whether it is running, and nobody asked it to stop.
    pub fn is_going(&self) -> bool {
        let b = self.shared.book.lock().unwrap();
        matches!(b.phase, Phase::Starting | Phase::Running)
            && !self.shared.cancel.load(Ordering::SeqCst)
            && (b.resume_wanted || !self.shared.pause.load(Ordering::SeqCst))
    }

    pub fn url(&self) -> String {
        self.shared.book.lock().unwrap().url.clone()
    }

    /// Replaces the download URL (e.g. for expired links) while keeping saved `.hdpart` progress.
    /// Keeps `cookie` on same-host requests and `http` -> `https` upgrades; clears it on cross-host,
    /// cross-port, or `https` -> `http` changes. Only allowed while paused or failed.
    pub fn replace_url(&self, new_url: String) -> bool {
        let mut b = self.shared.book.lock().unwrap();
        if !matches!(b.phase, Phase::Paused | Phase::Failed(_)) {
            return false;
        }
        let keep_cookie = cookie_allowed(&b.cookie_url, &new_url);
        let new_scope = url_scope(&new_url);
        let ref_downgrade = b
            .referer
            .as_deref()
            .is_some_and(|r| r.get(..8).is_some_and(|p| p.eq_ignore_ascii_case("https://")))
            && new_scope.as_ref().is_some_and(|(s, _, _)| s == "http");
        if !keep_cookie {
            b.cookie = None;
            b.referer = None;
        } else if ref_downgrade {
            b.referer = None;
        }
        b.url = new_url.clone();
        b.cookie_url = new_url.clone();
        b.replaced = true;
        b.last_error = None;
        let target_opt = b.target.clone();
        drop(b);
        if let Some(target) = target_opt {
            let dest = state_of(&target);
            if let Ok(bytes) = std::fs::read(&dest)
                && let Ok(mut saved) = serde_json::from_slice::<Saved>(&bytes)
            {
                saved.url = new_url;
                saved.link = None;
                saved.replaced = true;
                let _ = write_state(&target, &saved);
            }
        }
        true
    }

    /// The same link was asked for again: a paused or failed download goes on from the link itself (where it led to before may have
    /// expired) and with the session the browser sent this time, when it sent one.
    pub fn ask_again(&self, req: &Request) {
        let mut b = self.shared.book.lock().unwrap();
        if !matches!(b.phase, Phase::Paused | Phase::Failed(_)) {
            return;
        }
        if req.cookie.is_some() || !cookie_allowed(&b.cookie_url, &req.url) {
            b.cookie = req.cookie.clone();
        }
        if req.referer.is_some() {
            b.referer = req.referer.clone();
        }
        b.url = req.url.clone();
        b.cookie_url = req.url.clone();
        b.last_error = None;
    }

    pub fn verified_sha256(&self) -> Option<&str> {
        let expected = self.shared.req.sha256.as_deref()?;
        matches!(self.shared.book.lock().unwrap().phase, Phase::Done(_)).then(|| expected.trim())
    }

    pub fn finished(&self) -> Option<std::time::SystemTime> {
        self.shared.book.lock().unwrap().finished
    }

    fn new(req: Request) -> Download {
        Download { shared: Arc::new(Shared::new(req)) }
    }

    /// Attach the shared budget before the first resume. Later changes use the same handle.
    pub fn share_limit(&self, global: crate::Limit) {
        let _ = self.shared.global.set(global);
    }

    /// Called on the download's own thread each time it has its file: `own_target` says which. Whoever keeps a list writes it down
    /// then, or the file is nobody's when the program is ended a moment later.
    pub fn on_place(&self, tell: impl Fn() + Send + Sync + 'static) {
        let _ = self.shared.on_place.set(Box::new(tell));
    }

    pub fn set_limit(&self, rate: u32) { self.shared.limit.set(rate); }

    pub fn limit(&self) -> u32 { self.shared.limit.rate() }

    pub fn requested_name(&self) -> Option<&str> { self.shared.req.name.as_deref() }

    pub fn expected_sha256(&self) -> Option<&str> { self.shared.req.sha256.as_deref() }

    pub fn phase(&self) -> Phase { self.shared.book.lock().unwrap().phase.clone() }

    pub fn status(&self) -> Status {
        let b = self.shared.book.lock().unwrap();
        Status {
            phase: b.phase.clone(),
            name: b.name.clone(),
            total: b.total,
            done: b.done(),
            speed: if b.phase == Phase::Running { b.speed } else { 0 },
            connections: b.workers,
            resumable: b.ranges && b.total.is_some(),
            segments: segments_of(&b),
            trying_again: b.last_error.clone().filter(|_| b.trying_again && matches!(b.phase, Phase::Starting | Phase::Running)),
        }
    }

    /// The page the link was on.
    pub fn referer(&self) -> Option<String> { self.shared.book.lock().unwrap().referer.clone() }

    /// Where the browser's own download had got to.
    pub fn fallback_url(&self) -> Option<&str> { self.shared.req.fallback_url.as_deref() }

    /// Whether it was added paused and nothing of it is there yet.
    pub fn is_new(&self) -> bool {
        let b = self.shared.book.lock().unwrap();
        b.phase == Phase::Paused && b.target.is_none()
    }

    /// The same request for another folder, while nothing of it is there yet.
    pub fn into_folder(&self, dir: PathBuf) -> Option<Download> {
        let b = self.shared.book.lock().unwrap();
        if b.phase != Phase::Paused || b.target.is_some() { return None; }
        let moved = Download::paused(Request { dir, ..self.shared.req.clone() });
        {
            let mut to = moved.shared.book.lock().unwrap();
            (to.name, to.total) = (b.name.clone(), b.total);
            (to.url, to.cookie_url, to.cookie, to.referer) = (b.url.clone(), b.cookie_url.clone(), b.cookie.clone(), b.referer.clone());
        }
        moved.set_limit(self.limit());
        Some(moved)
    }

    /// The same request, going on with the unfinished file of `target` that is on the disk (one the user took back out of the
    /// Recycle Bin), while nothing of its own is there yet. As always, what is there is kept only when the server's file is the same.
    pub fn go_on_with(&self, target: &Path) -> Option<Download> {
        let b = self.shared.book.lock().unwrap();
        if b.phase != Phase::Paused || b.target.is_some() || !part_of(target).is_file() { return None; }
        let taken = Download::paused_from(&state_of(target), Request { dir: target.parent()?.to_path_buf(), ..self.shared.req.clone() }).ok()?;
        // (the state names its file itself: it must be this one)
        if taken.target().as_deref() != Some(target) { return None; }
        {
            let mut to = taken.shared.book.lock().unwrap();
            to.replaced |= to.url != b.url;
            (to.url, to.cookie_url, to.cookie, to.referer) = (b.url.clone(), b.cookie_url.clone(), b.cookie.clone(), b.referer.clone());
        }
        taken.set_limit(self.limit());
        Some(taken)
    }

    /// Asks the server for the name and the size of a download that was added paused and has not started, so that the user can be
    /// shown them first. Nothing is written, and no answer changes nothing: the download asks again when it starts.
    pub fn look(&self) {
        let new = |b: &Book| b.phase == Phase::Paused && b.target.is_none() && b.total.is_none();
        let url = {
            let b = self.shared.book.lock().unwrap();
            if !new(&b) { return; }
            prepare_probe(&b.url, None, gdrive_download_url).0
        };
        let req = for_url(&effective_req(&self.shared), &url);
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let _ = tx.send(net::probe(&net::agent(), &req));
        });
        // (whoever asked is waiting with a window open)
        let Ok(Ok(probe)) = rx.recv_timeout(Duration::from_secs(8)) else { return };
        let mut b = self.shared.book.lock().unwrap();
        // (started, or given another link, meanwhile)
        if !new(&b) { return; }
        if b.name.is_none() {
            b.name = Some(names::safe(self.shared.req.name.as_deref().or(probe.name.as_deref()).unwrap_or("download")));
        }
        b.total = probe.total;
    }

    /// Stops the connections; what was fetched stays (when the server answers ranges). [`Download::resume`] goes on.
    pub fn pause(&self) {
        let mut b = self.shared.book.lock().unwrap();
        if matches!(b.phase, Phase::Running | Phase::Starting) {
            self.shared.pause.store(true, Ordering::SeqCst);
            b.resume_wanted = false;
        }
    }

    /// Whether it can be resumed: paused, failed, or still stopping after a pause.
    pub fn can_resume(&self) -> bool {
        let b = self.shared.book.lock().unwrap();
        matches!(b.phase, Phase::Paused | Phase::Failed(_)) || self.stopping(&b)
    }

    /// Whether a pause is stopping the connections (`b` is the locked book).
    fn stopping(&self, b: &Book) -> bool {
        matches!(b.phase, Phase::Starting | Phase::Running) && self.shared.pause.load(Ordering::SeqCst)
    }

    /// Goes on after a pause, or tries again after a failure.
    pub fn resume(&self) {
        let saved = {
            let mut b = self.shared.book.lock().unwrap();
            if self.stopping(&b) {
                b.resume_wanted = true;
                return;
            }
            if !matches!(b.phase, Phase::Paused | Phase::Failed(_)) {
                return;
            }
            b.phase = Phase::Starting;
            b.last_error = None;
            self.shared.pause.store(false, Ordering::SeqCst);
            b.saved()
        };
        self.spawn_leader(saved);
    }

    /// Stops it and removes the unfinished file.
    pub fn cancel(&self) {
        self.shared.cancel.store(true, Ordering::SeqCst);
        let mut b = self.shared.book.lock().unwrap();
        // (a paused or failed download has no leader to clean up after it: done here)
        if matches!(b.phase, Phase::Paused | Phase::Failed(_)) {
            b.discard_part();
            b.phase = Phase::Cancelled;
            self.shared.changed.notify_all();
        }
    }

    /// Waits until it is no longer starting or running.
    pub fn wait(&self) -> Status {
        let mut b = self.shared.book.lock().unwrap();
        while matches!(b.phase, Phase::Starting | Phase::Running) {
            b = self.shared.changed.wait(b).unwrap();
        }
        drop(b);
        self.status()
    }

    fn spawn_leader(&self, saved: Option<Saved>) {
        let shared = self.shared.clone();
        thread::spawn(move || {
            let mut had = saved.as_ref().map_or(0, Saved::done);
            let mut end = lead(&shared, saved);
            let mut b = shared.book.lock().unwrap();
            loop {
                // The address a link led to can expire while the file comes: the link is asked for a new one. Only when something
                // came since the last time, so that a server that always refuses is not asked without end.
                let refused = std::mem::take(&mut b.refused) && matches!(end, Phase::Failed(_)) && b.cookie_url != b.url && b.done() > had;
                if refused {
                    b.url = b.cookie_url.clone();
                    b.replaced = true;
                } else if end == Phase::Paused && std::mem::take(&mut b.resume_wanted) {
                    shared.pause.store(false, Ordering::SeqCst);
                } else {
                    break;
                }
                had = b.done();
                b.phase = Phase::Starting;
                b.workers = 0;
                let saved = b.saved();
                drop(b);
                end = lead(&shared, saved);
                b = shared.book.lock().unwrap();
            }
            b.resume_wanted = false;
            if matches!(end, Phase::Done(_)) { b.finished = Some(std::time::SystemTime::now()); }
            b.phase = end;
            b.workers = 0;
            shared.changed.notify_all();
        });
    }
}

impl Book {
    fn new(url: String, cookie: Option<String>, referer: Option<String>) -> Book {
        Book {
            phase: Phase::Starting,
            finished: None,
            cookie_url: url.clone(),
            replaced: false,
            url,
            cookie,
            referer,
            name: None,
            target: None,
            owns_part: false,
            total: None,
            ranges: false,
            validator: None,
            pieces: Vec::new(),
            busy: Vec::new(),
            streamed: 0,
            workers: 0,
            capped: false,
            last_error: None,
            progress_at: Instant::now(),
            gave_up: false,
            refused: false,
            trying_again: false,
            resume_wanted: false,
            speed: 0,
        }
    }

    fn done(&self) -> u64 {
        if self.pieces.is_empty() { self.streamed } else { self.pieces.iter().map(|p| p.done).sum() }
    }

    fn discard_part(&mut self) {
        if std::mem::take(&mut self.owns_part)
            && let Some(t) = &self.target
        {
            remove_part(t);
        }
    }

    /// What lets this download go on later (only one with ranges and a known size).
    fn saved(&self) -> Option<Saved> {
        (self.ranges && self.total.is_some() && !self.pieces.is_empty()).then(|| Saved {
            url: self.url.clone(),
            link: Some(self.cookie_url.clone()).filter(|l| *l != self.url),
            name: self.name.clone().unwrap_or_default(),
            total: self.total,
            pieces: self.pieces.clone(),
            validator: self.validator.clone(),
            replaced: self.replaced,
        })
    }
}

/// Removes what an unfinished download from one of `urls` (its address, its link) left for `target`: nothing when the state there is
/// another download's.
pub fn discard_unfinished(target: &Path, urls: &[&str]) {
    let state = std::fs::read(state_of(target)).ok().and_then(|b| serde_json::from_slice::<Saved>(&b).ok());
    if state.is_some_and(|s| urls.contains(&s.url.as_str()) || s.link.is_some_and(|l| urls.contains(&l.as_str()))) {
        remove_part(target);
    }
}

/// Removes what an unfinished download left for `target`, when it can't be gone on with. The caller knows that it was its own.
pub fn discard_left(target: &Path) {
    remove_part(target);
}

/// `<target>.hdpart`, the file while it downloads.
pub fn part_of(target: &Path) -> PathBuf {
    let mut s = target.as_os_str().to_owned();
    s.push(".");
    s.push(PART_EXT);
    PathBuf::from(s)
}

/// `<target>.hdpart.json`, what lets it go on later.
pub fn state_of(target: &Path) -> PathBuf {
    let mut s = part_of(target).into_os_string();
    s.push(".json");
    PathBuf::from(s)
}

/// Some builds kept the state of an unfinished download in a folder of their own (`kept`), named after a hash of the target. It is
/// moved to its place beside the file, so that the download goes on instead of starting again; a newer one that is there stays.
pub fn take_over_state(target: &Path, kept: &Path) {
    use sha2::{Digest, Sha256};
    let hash = Sha256::digest(target.to_string_lossy().to_ascii_lowercase().as_bytes());
    let old = kept.join(format!("{}.hdpart.json", hash.iter().take(12).map(|b| format!("{b:02x}")).collect::<String>()));
    let written = |p: &Path| std::fs::metadata(p).and_then(|m| m.modified()).ok();
    let Some(at) = written(&old).filter(|_| part_of(target).exists()) else { return };
    if written(&state_of(target)).is_some_and(|t| t >= at) {
        return;
    }
    let read = |p: &Path| std::fs::read(p).ok().and_then(|b| serde_json::from_slice::<Saved>(&b).ok());
    if let Some(saved) = read(&old) {
        write_state(target, &saved);
        // (only once it is there for certain)
        if read(&state_of(target)).as_ref() == Some(&saved) {
            let _ = std::fs::remove_file(old);
        }
    }
}

/// A name in `dir` that is free, and its unfinished file, made for this download alone. (Two that started at once saw the same name
/// free, wrote into one file, and both said they were complete.)
fn claim(dir: &Path, name: &str) -> Result<(PathBuf, File), (PathBuf, std::io::Error)> {
    loop {
        let target = names::free_path(dir, name, |p| p.exists() || part_of(p).exists());
        match OpenOptions::new().create_new(true).write(true).open(part_of(&target)) {
            // (the other one got its whole file between the look and the claim)
            Ok(file) if target.exists() => {
                drop(file);
                let _ = std::fs::remove_file(part_of(&target));
            }
            Ok(file) => return Ok((target, file)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err((target, e)),
        }
    }
}

/// Whether the unfinished file is there with every byte that `saved` says was written.
fn part_holds(part: &Path, saved: &Saved) -> bool {
    let written = saved.pieces.iter().filter(|p| p.done > 0).map(Piece::next).max().unwrap_or(0);
    std::fs::metadata(part).is_ok_and(|m| m.is_file() && m.len() >= written)
}

fn remove_part(target: &Path) {
    let _ = std::fs::remove_file(part_of(target));
    let _ = std::fs::remove_file(state_of(target));
}

fn write_state(target: &Path, saved: &Saved) {
    if let Ok(bytes) = serde_json::to_vec(saved) {
        let mut tmp = state_of(target).into_os_string();
        tmp.push(".tmp");
        // (on the disk before it takes the old one's place: after a power cut the new name could stand for an empty file)
        if File::create(&tmp).and_then(|mut f| f.write_all(&bytes).and_then(|()| f.sync_all())).is_ok() {
            let _ = std::fs::rename(&tmp, state_of(target));
        }
    }
}

#[cfg(windows)]
fn write_at(f: &File, mut buf: &[u8], mut at: u64) -> std::io::Result<()> {
    use std::os::windows::fs::FileExt;
    while !buf.is_empty() {
        let n = f.seek_write(buf, at)?;
        if n == 0 {
            return Err(std::io::ErrorKind::WriteZero.into());
        }
        buf = &buf[n..];
        at += n as u64;
    }
    Ok(())
}

/// Has NTFS keep the parts not written yet as holes, as librqbit does for a torrent's files. A file system without sparse files
/// refuses, and the file is written as before.
#[cfg(windows)]
fn mark_sparse(f: &File) {
    use std::ffi::c_void;
    use std::os::windows::io::AsRawHandle;
    const FSCTL_SET_SPARSE: u32 = 0x0009_00c4;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn DeviceIoControl(device: *mut c_void, code: u32, input: *const c_void, input_len: u32, output: *mut c_void, output_len: u32, returned: *mut u32, overlapped: *mut c_void) -> i32;
    }
    let mut returned = 0u32;
    // SAFETY: the handle is open for as long as `f` is borrowed, the call takes no buffers, and `returned` outlives it
    unsafe { DeviceIoControl(f.as_raw_handle(), FSCTL_SET_SPARSE, std::ptr::null(), 0, std::ptr::null_mut(), 0, &mut returned, std::ptr::null_mut()) };
}

#[cfg(not(windows))]
fn mark_sparse(_: &File) {}

#[cfg(unix)]
fn write_at(f: &File, buf: &[u8], at: u64) -> std::io::Result<()> {
    use std::os::unix::fs::FileExt;
    f.write_all_at(buf, at)
}

/// Normalized `(scheme, host, non_default_port)` tuple for cookie scope comparisons.
/// Default ports (`:80` for `http`, `:443` for `https`) normalize to `None` so an
/// `http://host/a` -> `https://host/b` upgrade keeps matching.
pub(crate) fn url_scope(url: &str) -> Option<(String, String, Option<u16>)> {
    let (scheme, rest) = url.trim().split_once("://")?;
    let scheme = scheme.to_ascii_lowercase();
    let default_port = match scheme.as_str() {
        "http" => 80,
        "https" => 443,
        _ => return None,
    };
    let auth = rest.split(['/', '?', '#']).next()?;
    let hostport = auth.rsplit('@').next().unwrap_or(auth);
    let (host, port) = if let Some(after) = hostport.strip_prefix('[') {
        let (h, tail) = after.split_once(']')?;
        let p = tail.strip_prefix(':').and_then(|s| s.parse().ok()).unwrap_or(default_port);
        (format!("[{}]", h.to_ascii_lowercase()), p)
    } else if let Some((h, p)) = hostport.rsplit_once(':')
        && let Ok(port) = p.parse::<u16>()
    {
        (h.to_ascii_lowercase(), port)
    } else {
        (hostport.to_ascii_lowercase(), default_port)
    };
    if host.is_empty() {
        None
    } else {
        Some((scheme, host, (port != default_port).then_some(port)))
    }
}

/// Whether two addresses are one link. Everything counts but the part after `#`, which is never sent: two files often differ only in
/// their query (`?id=1`, `?id=2`).
pub fn same_link(a: &str, b: &str) -> bool {
    fn rest(url: &str) -> Option<&str> {
        let after = url.trim().split_once("://")?.1.split('#').next()?;
        Some(after.find(['/', '?']).map_or("", |i| &after[i..])).map(|r| if r == "/" { "" } else { r })
    }
    url_scope(a).is_some_and(|s| Some(s) == url_scope(b)) && rest(a) == rest(b)
}

/// Returns whether a cookie obtained from `from_url` may be sent to `to_url`.
/// Allows same host and port with the same scheme or an `http` -> `https` upgrade;
/// rejects `https` -> `http` downgrades, different hosts, and different ports.
pub(crate) fn cookie_allowed(from_url: &str, to_url: &str) -> bool {
    let (Some((s1, h1, p1)), Some((s2, h2, p2))) = (url_scope(from_url), url_scope(to_url)) else {
        return false;
    };
    h1 == h2 && p1 == p2 && (s1 == s2 || (s1 == "http" && s2 == "https"))
}

/// Request built from `shared.req` with the cookie's own URL, cookie, and referer from `Book`.
/// Keeping `url: b.cookie_url` ensures redirects and fallbacks never widen cookie scope.
fn effective_req(shared: &Shared) -> Request {
    let b = shared.book.lock().unwrap();
    Request { url: b.cookie_url.clone(), cookie: b.cookie.clone(), referer: b.referer.clone(), ..shared.req.clone() }
}

/// The request as sent to `url`: the site's cookies go only to the site they belong to (the browser's final address, tried when
/// the link is refused, may be another one).
fn for_url(req: &Request, url: &str) -> Request {
    let same = cookie_allowed(&req.url, url);
    Request { url: url.to_string(), cookie: if same { req.cookie.clone() } else { None }, ..req.clone() }
}

/// Returns available bytes for the user on the volume holding `dir` (walks up to the nearest existing ancestor).
#[cfg(windows)]
fn free_space(dir: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetDiskFreeSpaceExW(
            directory: *const u16,
            free_bytes_available: *mut u64,
            total_bytes: *mut u64,
            total_free_bytes: *mut u64,
        ) -> i32;
    }
    let existing = dir.ancestors().find(|p| p.exists())?;
    let wide: Vec<u16> = existing.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    let mut avail: u64 = 0;
    let ok = unsafe { GetDiskFreeSpaceExW(wide.as_ptr(), &mut avail, std::ptr::null_mut(), std::ptr::null_mut()) };
    (ok != 0).then_some(avail)
}

#[cfg(not(windows))]
fn free_space(_dir: &Path) -> Option<u64> {
    None
}

/// The bytes a file takes on the disk: of a sparse one, only what was written.
#[cfg(windows)]
fn on_disk(path: &Path) -> u64 {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCompressedFileSizeW(name: *const u16, high: *mut u32) -> u32;
        fn SetLastError(code: u32);
    }
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    let mut high = 0u32;
    // SAFETY: the name ends with a zero, and both live through the call. The low half may be 0xFFFFFFFF and right: the error tells.
    let low = unsafe {
        SetLastError(0);
        GetCompressedFileSizeW(wide.as_ptr(), &mut high)
    };
    if low == u32::MAX && std::io::Error::last_os_error().raw_os_error() != Some(0) { 0 } else { u64::from(high) << 32 | u64::from(low) }
}

#[cfg(unix)]
fn on_disk(path: &Path) -> u64 {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata(path).map_or(0, |m| m.blocks() * 512)
}

fn fmt_bytes(n: u64) -> String {
    if n >= 1 << 30 {
        format!("{:.2} GB", n as f64 / (1u64 << 30) as f64)
    } else if n >= 1 << 20 {
        format!("{:.1} MB", n as f64 / (1u64 << 20) as f64)
    } else if n >= 1 << 10 {
        format!("{} KB", n >> 10)
    } else {
        format!("{n} B")
    }
}

/// Checks whether `free` bytes can cover the remaining `total - existing` bytes before creating/growing a `.hdpart` file.
/// Unknown free space (`None`) never blocks a download.
fn check_free_space(dir: &Path, total: u64, existing: u64, free: Option<u64>) -> Result<(), String> {
    let needed = total.saturating_sub(existing);
    if needed > 0
        && let Some(avail) = free
        && needed > avail
    {
        return Err(format!("not enough disk space on {} (need {}, {} available)", dir.display(), fmt_bytes(needed), fmt_bytes(avail)));
    }
    Ok(())
}

/// Returns the value of `key` in a URL query string without decoding it, so values like `resourcekey` stay intact.
fn query_param<'a>(query: &'a str, key: &str) -> Option<&'a str> {
    query.split('&').find_map(|pair| {
        let (k, v) = pair.split_once('=')?;
        (k == key).then_some(v)
    })
}

/// Rewrites the three common Google Drive share link forms to the direct download endpoint so the engine skips the HTML viewer
/// or virus-scan warning page. Everything else is left untouched (`None`).
fn gdrive_download_url(url: &str) -> Option<String> {
    let (scheme, rest) = url.split_once("://")?;
    if !scheme.eq_ignore_ascii_case("https") {
        return None;
    }
    let no_frag = rest.split('#').next().unwrap_or(rest);
    let (path_part, query) = match no_frag.split_once('?') {
        Some((p, q)) => (p, q),
        None => (no_frag, ""),
    };
    let (host, path) = match path_part.split_once('/') {
        Some((h, p)) => (h, p),
        None => (path_part, ""),
    };
    if !host.eq_ignore_ascii_case("drive.google.com") {
        return None;
    }
    let id = if let Some(after) = path.strip_prefix("file/d/") {
        after.split('/').next().filter(|s| !s.is_empty())?
    } else if path == "open" {
        query_param(query, "id").filter(|s| !s.is_empty())?
    } else if path == "uc" {
        if let Some(export) = query_param(query, "export")
            && export != "download"
        {
            return None;
        }
        query_param(query, "id").filter(|s| !s.is_empty())?
    } else {
        return None;
    };
    let mut out = format!("https://drive.usercontent.google.com/download?id={id}&export=download&confirm=t");
    if let Some(rk) = query_param(query, "resourcekey").filter(|s| !s.is_empty()) {
        out.push_str("&resourcekey=");
        out.push_str(rk);
    }
    Some(out)
}

/// Prepares the first probe address and fallback. When a link is rewritten, the address the user pasted stays as the fallback
/// unless the caller already supplied one (such as where the browser got to).
fn prepare_probe(url: &str, fallback_url: Option<&str>, rewrite: impl Fn(&str) -> Option<String>) -> (String, Option<String>) {
    match rewrite(url) {
        Some(direct) => (direct, fallback_url.map(str::to_string).or_else(|| Some(url.to_string()))),
        None => (url.to_string(), fallback_url.map(str::to_string)),
    }
}

fn connections(req: &Request) -> usize {
    if req.connections == 0 { DEFAULT_CONNECTIONS } else { req.connections }
}

/// The leader: everything from the first look to the finished file. Returns how it ended.
/// Whether the first look gives up on an address that has failed `tries` times without an answer and turns to the browser's own
/// (`fallback_url`): from the second failure on, so one lost packet does not change the address, and only when there is one.
fn tries_fallback(tries: u32, has_fallback: bool) -> bool {
    has_fallback && tries >= 2
}

/// Another address for the same file. What is there of it goes on only when that one gives the same file: it may answer with a page
/// that asks to sign in, which was then saved as the download.
fn turn_to(shared: &Shared, url: String) {
    let mut b = shared.book.lock().unwrap();
    b.url = url;
    b.replaced = true;
}

fn probe_with_fallback(shared: &Arc<Shared>, agent: &ureq::Agent, rewrite: impl Fn(&str) -> Option<String>) -> Result<net::Probe, Phase> {
    let req = &shared.req;
    // What is asked when the address refuses: the link that was given, when it led there (a site makes a new address for it each
    // time, and the old one expires), then where the browser had got to.
    let mut others: std::collections::VecDeque<String> = {
        let mut b = shared.book.lock().unwrap();
        let given = (b.cookie_url != b.url).then(|| rewrite(&b.cookie_url).unwrap_or_else(|| b.cookie_url.clone()));
        let (first, fb) = prepare_probe(&b.url, req.fallback_url.as_deref(), rewrite);
        b.url = first;
        let given = given.filter(|g| *g != b.url);
        let fb = fb.filter(|f| Some(f) != given.as_ref());
        given.into_iter().chain(fb).collect()
    };
    let mut retried_403 = false;
    let mut tries = 0;
    loop {
        let url = shared.book.lock().unwrap().url.clone();
        let eff = effective_req(shared);
        let Some(looked) = probe_or_stop(shared, agent, for_url(&eff, &url)) else { return Err(stop_phase(shared)) };
        match looked {
            Ok(p) => return Ok(p),
            // refused: once more from the link itself, or from the address the browser's own download had reached (a link only a browser may follow, or
            // one it has used up), or from the pasted URL when the rewritten one was refused, without the cookies when that is another site
            Err(Fail::Refused(_) | Fail::Useless(_)) if !others.is_empty() => {
                turn_to(shared, others.pop_front().unwrap_or_default());
                continue;
            }
            // A server that limits concurrent/rapid requests (e.g. Dropbox) may return 403 right after the browser's own
            // connection was cancelled; wait briefly and try once more before giving up.
            Err(Fail::Refused(403)) if !retried_403 => {
                retried_403 = true;
                if rest(shared, 2) {
                    return Err(stop_phase(shared));
                }
                continue;
            }
            Err(f @ (Fail::Refused(_) | Fail::Useless(_))) => return Err(Phase::Failed(f.to_string())),
            Err(Fail::Again(e)) => {
                tries += 1;
                // An address that fails before it answers at all, twice in a row (a redirect without a Location header, a link tied to
                // the browser's session): the address the browser's own download had reached is tried instead, once. Only a refusal
                // did that, so such a link was asked six times and failed without the other address ever being tried (issue 21).
                if tries_fallback(tries, !others.is_empty()) {
                    turn_to(shared, others.pop_front().unwrap_or_default());
                    tries = 0;
                    continue;
                }
                if tries >= MAX_FRUITLESS {
                    return Err(Phase::Failed(e));
                }
                if rest(shared, tries) {
                    return Err(stop_phase(shared));
                }
            }
        }
    }
}

/// The first look on a thread of its own, so that a pause or a cancel does not wait for a server that does not answer: none when
/// one came first (the answer is then thrown away).
fn probe_or_stop(shared: &Shared, agent: &ureq::Agent, req: Request) -> Option<Result<net::Probe, Fail>> {
    let (tx, rx) = mpsc::channel();
    let agent = agent.clone();
    thread::spawn(move || {
        let _ = tx.send(net::probe(&agent, &req));
    });
    loop {
        match rx.recv_timeout(LOOK_EVERY) {
            Ok(looked) => return Some(looked),
            Err(mpsc::RecvTimeoutError::Timeout) if shared.stopped() => return None,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => return Some(Err(Fail::Again("the first look at the file ended early".into()))),
        }
    }
}

fn lead(shared: &Arc<Shared>, saved: Option<Saved>) -> Phase {
    let agent = net::agent();
    let req = &shared.req;
    let run = shared.run.load(Ordering::SeqCst);
    let stopped = || shared.stopped();

    // ---- the first look
    let mut probe = match probe_with_fallback(shared, &agent, gdrive_download_url) {
        Ok(p) => p,
        Err(phase) => return phase,
    };

    // ---- the name, the file, the pieces
    let same_file = saved.as_ref().is_some_and(|s| probe.ranges && s.total == probe.total && (s.validator.is_none() || s.validator == probe.validator));
    // (the unfinished file can be gone, or cut short, while its state still says what was written in it: the holes were then
    // filled with zeros and the download ended as complete)
    let same = same_file && saved.as_ref().is_some_and(|s| part_holds(&part_of(&req.dir.join(&s.name)), s));
    let name = match (&saved, &req.name) {
        (Some(s), _) if same_file && !s.name.is_empty() => s.name.clone(),
        (_, Some(n)) => names::safe(n),
        _ => names::safe(probe.name.as_deref().unwrap_or("download")),
    };
    // A link the user put in the place of an expired one, or the next address after a refusal, for another file or for a page that asks to sign in: what was fetched stays,
    // for a better link. (A file that changed behind its own link starts again, below.)
    if !same_file && saved.is_some() && shared.book.lock().unwrap().replaced {
        return Phase::Failed("the new link gives another file than the one started; what was downloaded is kept".into());
    }
    // An answer without ranges where there were some, and of another size: most often a page that asks to sign in. It was saved beside
    // the unfinished file ("f (1).bin") and the download said it was complete.
    if saved.as_ref().is_some_and(|s| !probe.ranges && s.total != probe.total) {
        return Phase::Failed("the server sent something else than the file that was started (it may ask to sign in); what was downloaded is kept".into());
    }
    if !same {
        // It starts again: what an earlier run left is no use, and it kept its own name from the new file ("f (1).bin").
        shared.discard_part();
    }
    // (deleted while the download was paused: it failed with "cannot find the path")
    if !req.dir.is_dir()
        && let Err(e) = std::fs::create_dir_all(&req.dir)
    {
        return Phase::Failed(format!("{}: {e}", req.dir.display()));
    }
    if let Some(total) = probe.total {
        // (what it takes on the disk, not its length: that is the whole size from the start)
        let existing = if same { on_disk(&part_of(&req.dir.join(&name))) } else { 0 };
        if let Err(msg) = check_free_space(&req.dir, total, existing, free_space(&req.dir)) {
            return Phase::Failed(msg);
        }
    }
    let place = match same {
        true => {
            let target = req.dir.join(&name);
            OpenOptions::new().write(true).open(part_of(&target)).map_err(|e| (target.clone(), e)).map(|f| (target, f))
        }
        false => claim(&req.dir, &name),
    };
    let (target, file) = match place {
        Ok((target, file)) => (target, Arc::new(file)),
        Err((target, e)) => return Phase::Failed(format!("{}: {e}", part_of(&target).display())),
    };
    if let Some(total) = probe.total.filter(|_| probe.ranges) {
        // (the whole size at once: the pieces are written where they belong. Sparse first: NTFS fills an ordinary file with zeros up to
        // the first byte written, and the first pieces taken are the last ones of the file)
        if !same {
            mark_sparse(&file);
        }
        let _ = file.set_len(total);
    }
    let pieces = match (&saved, probe.total) {
        (Some(s), _) if same => s.pieces.clone(),
        (_, Some(total)) if probe.ranges => pieces::plan(total, connections(req)),
        _ => Vec::new(),
    };
    {
        let mut b = shared.book.lock().unwrap();
        b.url = probe.url.clone();
        b.name = target.file_name().map(|n| n.to_string_lossy().into_owned());
        b.target = Some(target.clone());
        b.owns_part = true;
        b.replaced = false;
        b.total = probe.total;
        b.ranges = probe.ranges;
        b.validator = probe.validator.clone();
        b.busy = vec![false; pieces.len()];
        b.pieces = pieces;
        b.streamed = 0;
        b.progress_at = Instant::now();
        b.gave_up = false;
        b.refused = false;
        b.trying_again = false;
        b.phase = Phase::Running;
        shared.changed.notify_all();
    }
    if let Some(tell) = shared.on_place.get() { tell(); }

    // ---- no ranges: the first answer is the download, in one stream
    if !probe.ranges {
        let Some(mut body) = probe.body else { return Phase::Failed("the server sent no file".into()) };
        shared.book.lock().unwrap().workers = 1;
        // read on a thread of its own: a pause or a cancel does not wait for a stream that hangs
        let (tx, rx) = mpsc::sync_channel::<std::io::Result<Vec<u8>>>(0);
        let sh = shared.clone();
        thread::spawn(move || {
            loop {
                let global = sh.global.get_or_init(|| crate::Limit::new(0));
                let mut buf = vec![0u8; net::read_size(BUF, global, &sh.limit)];
                let got = body.read(&mut buf).map(|n| {
                    buf.truncate(n);
                    buf
                });
                let more = got.as_ref().is_ok_and(|b| !b.is_empty());
                if tx.send(got).is_err() || !more {
                    break;
                }
            }
        });
        let mut at = 0u64;
        let mut meter = Meter::new();
        loop {
            if stopped() {
                // (nothing can be kept without ranges: a resume starts it again)
                drop(file);
                shared.discard_part();
                return stop_phase(shared);
            }
            let global = shared.global.get_or_init(|| crate::Limit::new(0));
            let got = match rx.recv_timeout(LOOK_EVERY) {
                Ok(got) => got,
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => Err(std::io::ErrorKind::UnexpectedEof.into()),
            };
            match got {
                Ok(buf) if buf.is_empty() => break,
                Ok(buf) => {
                    if !global.charge(&shared.limit, buf.len(), stopped) { continue; }
                    if let Err(e) = write_at(&file, &buf, at) {
                        return Phase::Failed(e.to_string());
                    }
                    at += buf.len() as u64;
                    let mut b = shared.book.lock().unwrap();
                    b.streamed = at;
                    b.speed = meter.add(at);
                }
                Err(e) => {
                    drop(file);
                    shared.discard_part();
                    return Phase::Failed(format!("the connection was lost, and this server cannot go on from where it was: {e}"));
                }
            }
        }
        if probe.total.is_some_and(|t| t != at) {
            drop(file);
            shared.discard_part();
            return Phase::Failed("the file arrived shorter than the server said".into());
        }
        return finish(shared, file, &target);
    }
    // ---- ranges: the workers
    // Reuse the probe's already-open 206 stream (bytes=0-) for the first worker on a fresh download:
    // avoids a redundant request and lets servers that reject concurrent connections (e.g. Dropbox 403)
    // complete the whole file on that single open stream.
    let mut initial = if !same { probe.body.take() } else { None };
    drop(probe.body);

    // With no count asked for, a few connections first, then more while the added ones still make it faster (`Grower`); a
    // count the caller asked for is used as it is.
    let count = shared.book.lock().unwrap().pieces.len();
    let mut grower = (req.connections == 0).then(Grower::new);
    let first = if grower.is_some() { START_CONNECTIONS } else { connections(req) };
    let n = first.min(count.max(1));
    let claimed_zero = {
        let mut b = shared.book.lock().unwrap();
        b.workers = n;
        if initial.is_some() && !b.pieces.is_empty() && b.pieces[0].next() == 0 {
            b.busy[0] = true;
            true
        } else {
            false
        }
    };
    let mut handles = Vec::new();
    for i in 0..n {
        let (shared, file, agent) = (shared.clone(), file.clone(), agent.clone());
        let stream = if i == 0 && claimed_zero { initial.take().map(|r| (0usize, r)) } else { None };
        handles.push(thread::spawn(move || work(&shared, run, &file, &agent, stream)));
    }
    // the books: the speed, the state on the disk now and then
    let mut meter = Meter::new();
    let mut saved_at = Instant::now();
    let mut keeper = Keeper::new();
    let mut stopped_at: Option<Instant> = None;
    loop {
        let (finished, saved, speed, workers, left, capped) = {
            let b = shared.book.lock().unwrap();
            let (mut b, _) = shared.changed.wait_timeout(b, Duration::from_millis(250)).unwrap();
            let done = b.done();
            b.speed = meter.add(done);
            let left = b.total.map_or(0, |t| t.saturating_sub(done));
            (b.workers == 0 || b.pieces.iter().all(Piece::finished), b.saved(), b.speed, b.workers, left, b.capped)
        };
        if let Some(g) = grower.as_mut()
            && !finished
            && !stopped()
            && !capped
        {
            for _ in 0..g.wants_more(Instant::now(), speed, workers, left) {
                let (sh, file, agent) = (shared.clone(), file.clone(), agent.clone());
                shared.book.lock().unwrap().workers += 1;
                handles.push(thread::spawn(move || work(&sh, run, &file, &agent, None)));
            }
        }
        if saved_at.elapsed() >= Duration::from_secs(2) && keeper.idle() {
            if let Some(s) = saved {
                keeper.keep(&file, &target, s);
            }
            saved_at = Instant::now();
        }
        if finished {
            break;
        }
        // (they hang in a read, a connect or an answer that does not come: not waited for)
        if stopped() && stopped_at.get_or_insert_with(Instant::now).elapsed() >= LEAVE_AFTER {
            shared.leave_run();
            handles.clear();
            break;
        }
    }
    for h in handles {
        let _ = h.join();
    }
    keeper.close();
    let (finished, error, saved) = {
        let b = shared.book.lock().unwrap();
        (b.pieces.iter().all(Piece::finished), b.last_error.clone(), b.saved())
    };
    if finished {
        return finish(shared, file, &target);
    }
    // (a cancel removes both files: nothing to keep)
    if let Some(s) = saved.filter(|_| !shared.cancel.load(Ordering::SeqCst)) {
        let _ = file.sync_data();
        write_state(&target, &s);
    }
    drop(file);
    if stopped() {
        return stop_phase(shared);
    }
    Phase::Failed(error.unwrap_or_else(|| "the download stopped".into()))
}

/// Paused, or cancelled (a cancel removes the unfinished file, also what an earlier run left of it).
fn stop_phase(shared: &Shared) -> Phase {
    if shared.cancel.load(Ordering::SeqCst) {
        shared.discard_part();
        Phase::Cancelled
    } else {
        Phase::Paused
    }
}

/// Waits before try `tries` (1, 2, 4, 8 s); true when a pause or a cancel came meanwhile.
fn rest(shared: &Shared, tries: u32) -> bool {
    let until = Instant::now() + Duration::from_secs(1 << tries.clamp(1, 4).saturating_sub(1));
    while Instant::now() < until {
        if shared.cancel.load(Ordering::SeqCst) || shared.pause.load(Ordering::SeqCst) {
            return true;
        }
        thread::sleep(Duration::from_millis(50));
    }
    false
}

/// The finished file gets its name (a free one, if the name was taken meanwhile); the state beside it goes.
fn finish(shared: &Shared, file: Arc<File>, target: &Path) -> Phase {
    // (a disk that could not take the last bytes says so here: the file is not whole then)
    let synced = file.sync_all();
    drop(file);
    let cancelled = || shared.cancel.load(Ordering::SeqCst);
    if cancelled() {
        return stop_phase(shared);
    }
    if let Err(e) = synced {
        return Phase::Failed(e.to_string());
    }
    // the checksum the caller knows: a file that is not it is not given its name
    if let Some(want) = &shared.req.sha256 {
        match crate::check::sha256_unless(&part_of(target), cancelled) {
            Ok(None) => return stop_phase(shared),
            Ok(Some(got)) if got.eq_ignore_ascii_case(want.trim()) => {}
            Ok(Some(got)) => {
                shared.discard_part();
                return Phase::Failed(format!("the file arrived different from the expected one (SHA-256 {got}, expected {want})"));
            }
            Err(e) => return Phase::Failed(e.to_string()),
        }
    }
    let to = if target.exists() {
        let name = target.file_name().unwrap_or_default().to_string_lossy().into_owned();
        names::free_path(target.parent().unwrap_or(Path::new("")), &name, |p| p.exists())
    } else {
        target.to_path_buf()
    };
    match std::fs::rename(part_of(target), &to) {
        Ok(()) => {
            let _ = std::fs::remove_file(state_of(target));
            // marked as coming from the internet, as browsers mark their downloads (Defender and SmartScreen look at it)
            let (motw_url, motw_ref) = {
                // (the link that was given, not where it led: that address may carry a token)
                let b = shared.book.lock().unwrap();
                (b.cookie_url.clone(), b.referer.clone())
            };
            crate::check::mark_of_the_web(&to, &motw_url, motw_ref.as_deref());
            let mut b = shared.book.lock().unwrap();
            b.name = to.file_name().map(|n| n.to_string_lossy().into_owned());
            b.target = Some(to.clone());
            b.owns_part = false;
            Phase::Done(to)
        }
        Err(e) => Phase::Failed(format!("{}: {e}", to.display())),
    }
}

/// Whether a connection's failure ends the download: it tried often enough, and no other connection got anything for long either.
/// A server that `answered` is not away: one that keeps refusing said "Reconnecting" for ten minutes before its error was shown.
fn gives_up(tries: u32, since_progress: Duration, has_part: bool, answered: bool) -> bool {
    match answered {
        true => tries >= REFUSED_TRIES && since_progress >= REFUSED_FOR,
        false => tries >= MAX_FRUITLESS && since_progress >= if has_part { RECONNECT_FOR } else { GIVE_UP_AFTER },
    }
}

/// Writes down a try that brought nothing; true when the download is given up with it.
fn failed_try(b: &mut Book, error: String, tries: u32, answered: bool) -> bool {
    b.last_error = Some(error);
    b.trying_again = true;
    b.gave_up |= gives_up(tries, b.progress_at.elapsed(), b.done() > 0, answered);
    b.refused = b.gave_up && answered;
    b.gave_up
}

/// A worker: takes a piece (a free one, else half of the biggest), fetches it, until nothing is left or it is told to stop.
/// Its run is over once the leader left it ([`Shared::leave_run`]): it then ends without touching anything.
fn work(shared: &Arc<Shared>, run: u64, file: &File, agent: &ureq::Agent, initial_claim: Option<(usize, ureq::BodyReader<'static>)>) {
    let stopped = || shared.stopped() || shared.run.load(Ordering::SeqCst) != run;
    let mut buf = vec![0u8; BUF];
    let (mut claimed_ix, mut initial) = match initial_claim {
        Some((ix, r)) => (Some(ix), Some(r)),
        None => (None, None),
    };
    let mut initial_at: u64 = 0;
    let mut counted = true;
    // this connection's tries in a row that brought (next to) nothing
    let mut tries = 0;
    'pieces: loop {
        if stopped() {
            if let Some(ix) = claimed_ix.take() {
                let Some(mut b) = shared.book_of(run) else { return };
                b.busy[ix] = false;
                shared.changed.notify_all();
            }
            break;
        }
        // ---- a piece
        let (ix, url, validator, from, to) = {
            let Some(mut b) = shared.book_of(run) else { return };
            if b.gave_up {
                if let Some(ix) = claimed_ix.take() {
                    b.busy[ix] = false;
                    shared.changed.notify_all();
                }
                break;
            }
            let ix = if let Some(ix) = claimed_ix.take() {
                ix
            } else {
                let free = if initial.is_some() {
                    (0..b.pieces.len())
                        .find(|&i| !b.busy[i] && !b.pieces[i].finished() && b.pieces[i].next() == initial_at)
                        .or_else(|| (0..b.pieces.len()).find(|&i| !b.busy[i] && !b.pieces[i].finished()))
                } else {
                    // Take from the back so extra workers do not punch holes ahead of worker 0's open probe stream.
                    (0..b.pieces.len()).rfind(|&i| !b.busy[i] && !b.pieces[i].finished())
                };
                match free {
                    Some(i) => {
                        b.busy[i] = true;
                        i
                    }
                    None => match pieces::split_biggest(&mut b.pieces) {
                        Some(i) => {
                            b.busy.push(true);
                            i
                        }
                        None => break,
                    },
                }
            };
            (ix, b.url.clone(), b.validator.clone(), b.pieces[ix].next(), b.pieces[ix].end)
        };
        let release = || {
            let Some(mut b) = shared.book_of(run) else { return };
            b.busy[ix] = false;
            shared.changed.notify_all();
        };
        // ---- its bytes
        let use_initial = initial.is_some() && from == initial_at;
        let mut fetched = if use_initial {
            None
        } else {
            initial = None;
            match net::fetch(agent, &url, &for_url(&effective_req(shared), &url), from, to, validator.as_deref()) {
                Ok(r) => Some(r),
                Err(f) => {
                    // When a server throttles or limits concurrent connections (403/429), shed extra workers
                    // instead of aborting active ones; if this is the last worker, back off and retry since
                    // probe() already confirmed the URL is valid.
                    let throttle = matches!(f, Fail::Refused(403)) || matches!(f, Fail::Again(ref e) if e.contains("429"));
                    let (shed, over) = {
                        let Some(mut b) = shared.book_of(run) else { return };
                        if throttle && b.workers > 1 {
                            b.capped = true;
                            b.workers -= 1;
                            (true, false)
                        } else {
                            tries += 1;
                            b.gave_up |= matches!(f, Fail::Refused(_)) && !throttle;
                            (false, failed_try(&mut b, f.to_string(), tries, matches!(f, Fail::Refused(_) | Fail::Useless(_))))
                        }
                    };
                    release();
                    if shed {
                        counted = false;
                        break 'pieces;
                    }
                    if over || rest(shared, tries) {
                        break;
                    }
                    continue;
                }
            }
        };
        let mut got = 0u64;
        // why the answer ended before its piece did
        let early = loop {
            if stopped() {
                release();
                break 'pieces;
            }
            // (the piece may have been shortened by a worker that took half of it)
            let (at, end) = {
                let Some(b) = shared.book_of(run) else { return };
                (b.pieces[ix].next(), b.pieces[ix].end)
            };
            if at >= end {
                break None;
            }
            let room = usize::try_from(end - at).unwrap_or(usize::MAX).min(buf.len());
            let global = shared.global.get_or_init(|| crate::Limit::new(0));
            let room = net::read_size(room, global, &shared.limit);
            let read_res = if use_initial {
                initial.as_mut().unwrap().read(&mut buf[..room])
            } else {
                fetched.as_mut().unwrap().read(&mut buf[..room])
            };
            match read_res {
                // the server ended early: the rest is asked for again
                Ok(0) => {
                    if use_initial {
                        initial = None;
                    }
                    break Some("the server ended the answer early".to_string());
                }
                Ok(n) => {
                    if !global.charge(&shared.limit, n, stopped) { continue; }
                    if use_initial {
                        initial_at += n as u64;
                    }
                    let written = {
                        let _writing = shared.writing.read().unwrap();
                        if shared.run.load(Ordering::SeqCst) != run {
                            return;
                        }
                        write_at(file, &buf[..n], at)
                    };
                    if let Err(e) = written {
                        let Some(mut b) = shared.book_of(run) else { return };
                        b.last_error = Some(e.to_string());
                        b.gave_up = true;
                        b.busy[ix] = false;
                        shared.changed.notify_all();
                        break 'pieces;
                    }
                    let Some(mut b) = shared.book_of(run) else { return };
                    let p = &mut b.pieces[ix];
                    // (the end may have moved while writing: count only up to it)
                    p.done += (n as u64).min(p.end.saturating_sub(p.next()));
                    b.progress_at = Instant::now();
                    b.trying_again = false;
                    got += n as u64;
                }
                Err(e) => {
                    if use_initial {
                        initial = None;
                    }
                    break Some(e.to_string());
                }
            }
        };
        let over = match early {
            Some(e) if got < LITTLE => {
                tries += 1;
                let Some(mut b) = shared.book_of(run) else { return };
                Some(failed_try(&mut b, e, tries, false))
            }
            Some(e) => {
                tries = 0;
                let Some(mut b) = shared.book_of(run) else { return };
                b.last_error = Some(e);
                None
            }
            None => {
                tries = 0;
                None
            }
        };
        release();
        if over.is_some_and(|over| over || rest(shared, tries)) {
            break;
        }
    }
    if counted {
        let Some(mut b) = shared.book_of(run) else { return };
        b.workers = b.workers.saturating_sub(1);
        shared.changed.notify_all();
    }
}

/// Writes the state beside the file while the download runs, after the bytes it speaks of are on the disk: after a power cut the state
/// said more than the file held, and a resume left zeros in it. On a thread of its own, since a flush can take a while.
struct Keeper {
    /// Held while the state is written; false once the leader is done with it.
    open: Arc<Mutex<bool>>,
    busy: Option<thread::JoinHandle<()>>,
}

impl Keeper {
    fn new() -> Keeper {
        Keeper { open: Arc::new(Mutex::new(true)), busy: None }
    }

    /// Whether the last state has been written, so that another may be.
    fn idle(&self) -> bool {
        self.busy.as_ref().is_none_or(|h| h.is_finished())
    }

    fn keep(&mut self, file: &Arc<File>, target: &Path, saved: Saved) {
        let (open, file, target) = (self.open.clone(), file.clone(), target.to_path_buf());
        self.busy = Some(thread::spawn(move || {
            if file.sync_data().is_err() {
                return;
            }
            // (the file is let go before the lock: the leader may rename it right after)
            drop(file);
            let open = open.lock().unwrap();
            if *open {
                write_state(&target, &saved);
            }
        }));
    }

    /// Nothing is written after this, and the file is let go.
    fn close(self) {
        *self.open.lock().unwrap() = false;
        if let Some(h) = self.busy {
            let _ = h.join();
        }
    }
}

/// Connections a download starts with when the caller asked for no count, and the most it grows to.
const START_CONNECTIONS: usize = 4;
const MOST_CONNECTIONS: usize = 16;
/// How long a connection count is given before the speed is compared.
const GROW_EVERY: Duration = Duration::from_secs(3);
/// The part of the gain that added connections would bring at best (one more beside ten: a tenth) that makes more of them worth it.
/// It was a gain of 10% whatever the count, which the twelfth connection cannot bring: a download never had more than 13.
const GROW_GAIN: f64 = 0.4;
/// The most connections added at once: one, then two, then this many while each addition helps.
const GROW_STEP: usize = 4;
/// An added connection gets at least this much of what is left.
const GROW_LEFT_EACH: u64 = 4 * 1024 * 1024;

/// More connections while the added ones still made the download faster: a server or a line that is the limit gets no more
/// connections than help (two additions in a row that brought too little end the growing). Pure, given the times.
struct Grower {
    since: Option<Instant>,
    speed_before: u64,
    /// How many were added last.
    step: usize,
    misses: u8,
}

impl Grower {
    fn new() -> Grower {
        Grower { since: None, speed_before: 0, step: 0, misses: 0 }
    }

    /// How many connections to add now to the `workers` there are.
    fn wants_more(&mut self, now: Instant, speed: u64, workers: usize, left: u64) -> usize {
        let Some(since) = self.since else {
            // (the first look: the clock starts with the first workers)
            self.since = Some(now);
            return 0;
        };
        if self.misses >= 2 || now.duration_since(since) < GROW_EVERY || speed == 0 {
            return 0;
        }
        let mut step = 1;
        if self.speed_before > 0 {
            let best = self.step as f64 / workers.saturating_sub(self.step).max(1) as f64;
            if (speed as f64) < self.speed_before as f64 * (1. + best * GROW_GAIN) {
                self.misses += 1;
            } else {
                self.misses = 0;
                step = (self.step * 2).min(GROW_STEP);
            }
            if self.misses >= 2 {
                return 0;
            }
        }
        self.since = Some(now);
        let worth = usize::try_from(left / GROW_LEFT_EACH).unwrap_or(usize::MAX).min(MOST_CONNECTIONS);
        let step = step.min(worth.saturating_sub(workers));
        if step > 0 {
            self.speed_before = speed;
            self.step = step;
        }
        step
    }
}

/// Bytes a second over the last few seconds.
struct Meter {
    samples: std::collections::VecDeque<(Instant, u64)>,
}

impl Meter {
    fn new() -> Meter {
        Meter { samples: std::collections::VecDeque::new() }
    }

    fn add(&mut self, total: u64) -> u64 {
        let now = Instant::now();
        self.samples.push_back((now, total));
        while self.samples.len() > 2 && now.duration_since(self.samples[0].0) > Duration::from_secs(4) {
            self.samples.pop_front();
        }
        let (t0, b0) = self.samples[0];
        let secs = now.duration_since(t0).as_secs_f64();
        if secs < 0.2 { 0 } else { (total.saturating_sub(b0) as f64 / secs) as u64 }
    }
}

#[cfg(test)]
mod grow_tests {
    /// Issue 21: an address that keeps failing without an answer gives way to the browser's own, from the second failure on.
    #[test]
    fn an_address_that_never_answers_gives_way_to_the_browsers_own() {
        assert!(!super::tries_fallback(1, true), "one failure may be a lost packet");
        assert!(super::tries_fallback(2, true));
        assert!(super::tries_fallback(5, true));
        assert!(!super::tries_fallback(2, false), "nothing to turn to");
    }

    use super::*;

    const MB: u64 = 1024 * 1024;

    #[test]
    fn connections_are_added_while_they_make_it_faster() {
        let t0 = Instant::now();
        let at = |s: u64| t0 + Duration::from_secs(s);
        let mut g = Grower::new();
        assert_eq!(g.wants_more(at(0), 0, 4, 500 * MB), 0, "the first look only starts the clock");
        assert_eq!(g.wants_more(at(1), 10 * MB, 4, 500 * MB), 0, "too soon");
        assert_eq!(g.wants_more(at(3), 10 * MB, 4, 500 * MB), 1, "a fifth");
        assert_eq!(g.wants_more(at(6), 12 * MB, 5, 500 * MB), 2, "it helped: two more");
        assert_eq!(g.wants_more(at(9), 12 * MB, 7, 500 * MB), 1, "one miss is not the end");
        assert_eq!(g.wants_more(at(12), 12 * MB, 8, 500 * MB), 0, "two misses in a row: the line is the limit");
        assert_eq!(g.wants_more(at(30), 40 * MB, 8, 500 * MB), 0, "and it stays so");
    }

    /// Each connection as fast as the others: all sixteen come (it ended at 13, and took 27 s to get there).
    #[test]
    fn a_server_that_limits_each_connection_gets_the_most() {
        let t0 = Instant::now();
        let mut g = Grower::new();
        let mut workers = START_CONNECTIONS;
        for s in 0..=15 {
            workers += g.wants_more(t0 + Duration::from_secs(s), workers as u64 * MB, workers, 5000 * MB);
        }
        assert_eq!(workers, MOST_CONNECTIONS);
    }

    #[test]
    fn no_more_than_the_most_nor_for_little_left() {
        let t0 = Instant::now();
        let asked = |workers, left| {
            let mut g = Grower::new();
            g.wants_more(t0, 0, workers, left);
            g.wants_more(t0 + Duration::from_secs(3), 10 * MB, workers, left)
        };
        assert_eq!(asked(MOST_CONNECTIONS, 500 * MB), 0);
        assert_eq!(asked(4, 10 * MB), 0, "10 MB left is no work for five");
    }
}

#[cfg(test)]
mod gdrive_tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::net::TcpListener;

    #[test]
    fn rewrites_file_d_share_links() {
        let want = "https://drive.usercontent.google.com/download?id=1AbC_dEf-123&export=download&confirm=t";
        assert_eq!(gdrive_download_url("https://drive.google.com/file/d/1AbC_dEf-123/view?usp=sharing").as_deref(), Some(want));
        assert_eq!(gdrive_download_url("https://drive.google.com/file/d/1AbC_dEf-123/view").as_deref(), Some(want));
        assert_eq!(gdrive_download_url("https://drive.google.com/file/d/1AbC_dEf-123/edit").as_deref(), Some(want));
        assert_eq!(gdrive_download_url("https://drive.google.com/file/d/1AbC_dEf-123/preview#top").as_deref(), Some(want));
        assert_eq!(gdrive_download_url("https://drive.google.com/file/d/1AbC_dEf-123/").as_deref(), Some(want));
        assert_eq!(gdrive_download_url("https://drive.google.com/file/d/1AbC_dEf-123").as_deref(), Some(want));
        assert_eq!(
            gdrive_download_url("https://drive.google.com/file/d/1AbC_dEf-123/view?usp=drive_link&resourcekey=0-xyz_12").as_deref(),
            Some("https://drive.usercontent.google.com/download?id=1AbC_dEf-123&export=download&confirm=t&resourcekey=0-xyz_12"),
        );
    }

    #[test]
    fn rewrites_open_share_links() {
        let want = "https://drive.usercontent.google.com/download?id=1AbC_dEf-123&export=download&confirm=t";
        assert_eq!(gdrive_download_url("https://drive.google.com/open?id=1AbC_dEf-123").as_deref(), Some(want));
        assert_eq!(gdrive_download_url("https://drive.google.com/open?usp=drive_fs&id=1AbC_dEf-123").as_deref(), Some(want));
        assert_eq!(
            gdrive_download_url("https://drive.google.com/open?id=1AbC_dEf-123&resourcekey=0-rk99").as_deref(),
            Some("https://drive.usercontent.google.com/download?id=1AbC_dEf-123&export=download&confirm=t&resourcekey=0-rk99"),
        );
    }

    #[test]
    fn rewrites_uc_share_links() {
        let want = "https://drive.usercontent.google.com/download?id=1AbC_dEf-123&export=download&confirm=t";
        assert_eq!(gdrive_download_url("https://drive.google.com/uc?id=1AbC_dEf-123").as_deref(), Some(want));
        assert_eq!(gdrive_download_url("https://drive.google.com/uc?id=1AbC_dEf-123&export=download").as_deref(), Some(want));
        assert_eq!(gdrive_download_url("https://drive.google.com/uc?export=download&id=1AbC_dEf-123").as_deref(), Some(want));
        assert_eq!(
            gdrive_download_url("https://drive.google.com/uc?export=download&id=1AbC_dEf-123&resourcekey=0-ucKey").as_deref(),
            Some("https://drive.usercontent.google.com/download?id=1AbC_dEf-123&export=download&confirm=t&resourcekey=0-ucKey"),
        );
    }

    #[test]
    fn leaves_other_urls_untouched() {
        for url in [
            "https://example.com/file/d/123/view",
            "https://drive.google.com.evil.com/file/d/123/view",
            "https://user@drive.google.com/file/d/123/view",
            "https://drive.usercontent.google.com/download?id=123&export=download&confirm=t",
            "https://drive.google.com/drive/folders/123",
            "https://drive.google.com/drive/u/0/folders/123",
            "https://docs.google.com/document/d/123/edit",
            "https://drive.google.com/open?authuser=0",
            "https://drive.google.com/open?id=",
            "https://drive.google.com/uc?export=download",
            "https://drive.google.com/uc?id=123&export=view",
            "https://drive.google.com/file/d//view",
            "http://drive.google.com/file/d/123/view",
        ] {
            assert_eq!(gdrive_download_url(url), None, "should not rewrite {url}");
        }
    }

    #[test]
    fn prepare_probe_keeps_pasted_url_as_fallback() {
        let orig = "https://drive.google.com/file/d/1AbC/view?usp=sharing";
        let (first, fb) = prepare_probe(orig, None, gdrive_download_url);
        assert_eq!(first, "https://drive.usercontent.google.com/download?id=1AbC&export=download&confirm=t");
        assert_eq!(fb.as_deref(), Some(orig));

        let browser_fb = "https://example.com/final";
        let (first, fb) = prepare_probe(orig, Some(browser_fb), gdrive_download_url);
        assert_eq!(first, "https://drive.usercontent.google.com/download?id=1AbC&export=download&confirm=t");
        assert_eq!(fb.as_deref(), Some(browser_fb));

        let plain = "https://example.com/archive.zip";
        let (first, fb) = prepare_probe(plain, None, gdrive_download_url);
        assert_eq!(first, plain);
        assert_eq!(fb, None);
    }

    fn serve_routes(routes: Vec<(&'static str, u16, &'static [u8])>) -> (u16, Arc<Mutex<Vec<String>>>, thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let seen_bg = seen.clone();
        let handle = thread::spawn(move || {
            let mut count = 0usize;
            while count < 4 {
                let Ok((mut stream, _)) = listener.accept() else { break };
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut req_line = String::new();
                if reader.read_line(&mut req_line).unwrap_or(0) == 0 {
                    continue;
                }
                let path = req_line.split_whitespace().nth(1).unwrap_or("").to_string();
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line.trim().is_empty() {
                        break;
                    }
                }
                seen_bg.lock().unwrap().push(path.clone());
                let (status, body) = routes.iter().find(|(p, _, _)| *p == path).map(|(_, s, b)| (*s, *b)).unwrap_or((404, b""));
                let _ = write!(stream, "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                let _ = stream.write_all(body);
                count += 1;
                if status == 200 {
                    break;
                }
            }
        });
        (port, seen, handle)
    }

    #[test]
    fn refused_rewritten_url_falls_back_to_original_once() {
        let (port, seen, handle) = serve_routes(vec![("/direct", 403, b""), ("/orig", 200, b"ok")]);
        let orig = format!("http://127.0.0.1:{port}/orig");
        let direct = format!("http://127.0.0.1:{port}/direct");
        let shared = Arc::new(Shared::new(Request { url: orig.clone(), ..Default::default() }));
        let agent = net::agent();
        let direct_for_closure = direct.clone();
        let probe = probe_with_fallback(&shared, &agent, move |u| (u == orig).then(|| direct_for_closure.clone())).unwrap();
        assert_eq!(probe.url, format!("http://127.0.0.1:{port}/orig"));
        handle.join().unwrap();
        assert_eq!(*seen.lock().unwrap(), vec!["/direct", "/orig"]);
    }

    #[test]
    fn refused_rewritten_and_original_url_fails_without_looping() {
        let (port, seen, handle) = serve_routes(vec![("/direct", 403, b""), ("/orig", 404, b"")]);
        let orig = format!("http://127.0.0.1:{port}/orig");
        let direct = format!("http://127.0.0.1:{port}/direct");
        let shared = Arc::new(Shared::new(Request { url: orig.clone(), ..Default::default() }));
        let agent = net::agent();
        let direct_for_closure = direct.clone();
        let err = probe_with_fallback(&shared, &agent, move |u| (u == orig).then(|| direct_for_closure.clone())).err().unwrap();
        assert!(matches!(err, Phase::Failed(ref msg) if msg.contains("404")), "{err:?}");
        drop(handle);
        assert_eq!(*seen.lock().unwrap(), vec!["/direct", "/orig"]);
    }

    #[test]
    fn replace_url_keeps_target_and_strips_cross_origin_cookie() {
        let d = Download::paused(Request {
            url: "https://old.example.com/a.zip".into(),
            dir: std::env::temp_dir(),
            cookie: Some("sid=secret".into()),
            referer: Some("https://old.example.com/page".into()),
            ..Default::default()
        });
        assert!(d.replace_url("https://new.cdn.example.net/fresh.zip".into()));
        assert_eq!(d.url(), "https://new.cdn.example.net/fresh.zip");
        let b = d.shared.book.lock().unwrap();
        assert_eq!(b.cookie, None);
        assert_eq!(b.referer, None);
    }

    #[test]
    fn replace_url_preserves_same_origin_cookie_and_refuses_while_running() {
        let d = Download::paused(Request {
            url: "https://cdn.example.com/old.zip".into(),
            dir: std::env::temp_dir(),
            cookie: Some("sid=ok".into()),
            referer: Some("https://cdn.example.com/page".into()),
            ..Default::default()
        });
        assert!(d.replace_url("https://cdn.example.com/new.zip".into()));
        {
            let mut b = d.shared.book.lock().unwrap();
            assert_eq!(b.cookie.as_deref(), Some("sid=ok"));
            assert_eq!(b.referer.as_deref(), Some("https://cdn.example.com/page"));
            b.phase = Phase::Running;
        }
        assert!(!d.replace_url("https://cdn.example.com/third.zip".into()));
        assert_eq!(d.url(), "https://cdn.example.com/new.zip");
    }

    #[test]
    fn a_link_is_the_same_only_when_all_that_is_sent_is() {
        let link = "https://example.com/get?id=1";
        for same in ["https://example.com/get?id=1", "HTTPS://Example.com:443/get?id=1#top"] {
            assert!(same_link(link, same), "{same}");
        }
        for other in ["https://example.com/get?id=2", "https://example.com/get", "https://example.com/Get?id=1", "http://example.com/get?id=1", "https://a.example.com/get?id=1"] {
            assert!(!same_link(link, other), "{other}");
        }
        assert!(same_link("http://example.com", "http://example.com/"));
        assert!(!same_link("magnet:?xt=1", "magnet:?xt=1"));
    }

    #[test]
    fn asking_again_takes_the_new_session_and_the_link_itself() {
        let d = Download::paused(Request { url: "https://example.com/f".into(), cookie: Some("sid=old".into()), referer: Some("https://example.com/".into()), ..Default::default() });
        d.shared.book.lock().unwrap().url = "https://cdn.example.net/f?expired".into();
        d.ask_again(&Request { url: "https://example.com/f".into(), ..Default::default() });
        assert_eq!((d.url().as_str(), effective_req(&d.shared).cookie.as_deref()), ("https://example.com/f", Some("sid=old")));
        d.ask_again(&Request { url: "https://example.com/f".into(), cookie: Some("sid=new".into()), ..Default::default() });
        let req = effective_req(&d.shared);
        assert_eq!((req.cookie.as_deref(), req.referer.as_deref()), (Some("sid=new"), Some("https://example.com/")));
    }

    #[test]
    fn for_url_keeps_cookie_on_http_to_https_and_drops_on_downgrade_or_other_host() {
        let http_req = Request { url: "http://example.com/a.zip".into(), cookie: Some("sid=ok".into()), ..Default::default() };
        assert_eq!(for_url(&http_req, "https://example.com/b.zip").cookie.as_deref(), Some("sid=ok"));
        assert_eq!(for_url(&http_req, "https://example.com:443/b.zip").cookie.as_deref(), Some("sid=ok"));
        assert_eq!(for_url(&http_req, "http://example.com:80/b.zip").cookie.as_deref(), Some("sid=ok"));
        assert_eq!(for_url(&http_req, "https://cdn.example.net/b.zip").cookie, None);
        assert_eq!(for_url(&http_req, "http://example.com:8080/b.zip").cookie, None);

        let http_port_req = Request { url: "http://example.com:8080/a.zip".into(), cookie: Some("sid=ok".into()), ..Default::default() };
        assert_eq!(for_url(&http_port_req, "https://example.com/b.zip").cookie, None);

        let https_req = Request { url: "https://example.com/a.zip".into(), cookie: Some("sid=ok".into()), ..Default::default() };
        assert_eq!(for_url(&https_req, "http://example.com/b.zip").cookie, None);
        assert_eq!(for_url(&https_req, "https://cdn.example.net/b.zip").cookie, None);
        assert_eq!(for_url(&https_req, "http://127.0.0.1:2222/b.zip").cookie, None);

        let host1 = Request { url: "http://127.0.0.1:1111/a".into(), cookie: Some("sid=ok".into()), ..Default::default() };
        assert_eq!(for_url(&host1, "http://127.0.0.1:2222/b").cookie, None);
    }

    #[test]
    fn redirect_to_another_host_does_not_send_cookie() {
        let total = 2 * (1usize << 20);
        let payload: Arc<Vec<u8>> = Arc::new((0..total).map(|i| (i % 251) as u8).collect());

        // Host 2: serves the 2 MiB file with Range support and records every request's Cookie header.
        let host2_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let p2 = host2_listener.local_addr().unwrap().port();
        host2_listener.set_nonblocking(true).unwrap();
        let host2_cookies = Arc::new(Mutex::new(Vec::<(String, Option<String>)>::new()));
        let host2_stop = Arc::new(AtomicBool::new(false));
        let h2_cookies_bg = host2_cookies.clone();
        let h2_stop_bg = host2_stop.clone();
        let h2_payload = payload.clone();
        let host2_thread = thread::spawn(move || {
            let mut conns = Vec::new();
            while !h2_stop_bg.load(Ordering::Relaxed) {
                match host2_listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let cookies = h2_cookies_bg.clone();
                        let data = h2_payload.clone();
                        conns.push(thread::spawn(move || {
                            let mut reader = BufReader::new(stream.try_clone().unwrap());
                            let mut req_line = String::new();
                            if reader.read_line(&mut req_line).unwrap_or(0) == 0 {
                                return;
                            }
                            let path = req_line.split_whitespace().nth(1).unwrap_or("").to_string();
                            let mut cookie = None;
                            let mut range = None;
                            loop {
                                let mut line = String::new();
                                if reader.read_line(&mut line).unwrap_or(0) == 0 || line.trim().is_empty() {
                                    break;
                                }
                                if let Some((k, v)) = line.split_once(':') {
                                    if k.eq_ignore_ascii_case("cookie") {
                                        cookie = Some(v.trim().to_string());
                                    } else if k.eq_ignore_ascii_case("range") {
                                        range = Some(v.trim().to_string());
                                    }
                                }
                            }
                            cookies.lock().unwrap().push((path, cookie));
                            let (start, end) = range
                                .as_deref()
                                .and_then(|r| r.strip_prefix("bytes="))
                                .and_then(|r| r.split_once('-'))
                                .map(|(s, e)| {
                                    let st = s.parse::<usize>().unwrap_or(0);
                                    let en = if e.is_empty() {
                                        data.len() - 1
                                    } else {
                                        e.parse::<usize>().unwrap_or(data.len() - 1).min(data.len() - 1)
                                    };
                                    (st, en)
                                })
                                .unwrap_or((0, data.len() - 1));
                            let slice = &data[start..=end];
                            let _ = write!(
                                stream,
                                "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {start}-{end}/{}\r\nAccept-Ranges: bytes\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                data.len(),
                                slice.len()
                            );
                            let _ = stream.write_all(slice);
                        }));
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
            for c in conns {
                let _ = c.join();
            }
        });

        // Host 1: records Cookie header on /start and redirects to Host 2.
        let host1_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let p1 = host1_listener.local_addr().unwrap().port();
        let host1_cookies = Arc::new(Mutex::new(Vec::<Option<String>>::new()));
        let h1_cookies_bg = host1_cookies.clone();
        let redirect_to = format!("http://127.0.0.1:{p2}/payload.bin");
        let redirect_bg = redirect_to.clone();
        let host1_thread = thread::spawn(move || {
            let (mut stream, _) = host1_listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut req_line = String::new();
            let _ = reader.read_line(&mut req_line);
            let mut cookie = None;
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 || line.trim().is_empty() {
                    break;
                }
                if let Some((k, v)) = line.split_once(':')
                    && k.eq_ignore_ascii_case("cookie")
                {
                    cookie = Some(v.trim().to_string());
                }
            }
            h1_cookies_bg.lock().unwrap().push(cookie);
            let _ = write!(
                stream,
                "HTTP/1.1 302 Found\r\nLocation: {redirect_bg}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
        });

        let start_url = format!("http://127.0.0.1:{p1}/start");
        assert!(!cookie_allowed(&start_url, &redirect_to));

        let tmp_dir = std::env::temp_dir().join(format!("hd-redirect-cookie-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp_dir);
        std::fs::create_dir_all(&tmp_dir).unwrap();

        let dl = Download::start(Request {
            url: start_url,
            dir: tmp_dir.clone(),
            cookie: Some("sid=secret".into()),
            connections: 2,
            ..Default::default()
        });

        let deadline = std::time::Instant::now() + Duration::from_secs(15);
        let done_path = loop {
            match dl.phase() {
                Phase::Done(p) => break p,
                Phase::Failed(e) => panic!("download failed: {e}"),
                _ if std::time::Instant::now() >= deadline => panic!("download timed out"),
                _ => thread::sleep(Duration::from_millis(20)),
            }
        };

        host2_stop.store(true, Ordering::Relaxed);
        host1_thread.join().unwrap();
        host2_thread.join().unwrap();

        let meta = std::fs::metadata(&done_path).unwrap();
        assert_eq!(meta.len() as usize, total);
        let _ = std::fs::remove_dir_all(&tmp_dir);

        assert_eq!(*host1_cookies.lock().unwrap(), vec![Some("sid=secret".to_string())]);
        let h2 = host2_cookies.lock().unwrap();
        assert!(h2.len() >= 2, "expected probe + worker requests on host 2, got {}", h2.len());
        for (path, cookie) in h2.iter() {
            assert_eq!(cookie, &None, "host 2 request {path} unexpectedly carried cookie {cookie:?}");
        }
    }

    /// The unfinished file has its whole length from the start: counted as there, a resume on a full disk was let through.
    #[test]
    fn a_file_counts_by_what_it_takes_on_the_disk() {
        let p = std::env::temp_dir().join(format!("hd-on-disk-{}", std::process::id()));
        let f = File::create(&p).unwrap();
        mark_sparse(&f);
        f.set_len(1 << 30).unwrap();
        write_at(&f, &[1; 100_000], 0).unwrap();
        f.sync_all().unwrap();
        assert!((100_000..10 << 20).contains(&on_disk(&p)), "{}", on_disk(&p));
        drop(f);
        let _ = std::fs::remove_file(&p);
        assert_eq!(on_disk(&p), 0);
    }

    #[test]
    fn free_space_check_accounts_for_existing_partial_file() {
        let dir = Path::new(r"C:\Downloads");
        assert!(check_free_space(dir, 1000, 0, None).is_ok());
        assert!(check_free_space(dir, 1000, 0, Some(1000)).is_ok());
        assert!(check_free_space(dir, 1000, 600, Some(400)).is_ok());
        let err = check_free_space(dir, 2 << 20, 512 << 10, Some(1 << 20)).unwrap_err();
        assert!(err.contains("not enough disk space") && err.contains("1.5 MB") && err.contains("1.0 MB"), "{err}");
    }
}

#[cfg(all(test, windows))]
mod sparse_tests {
    /// The end of a big sparse file is written without the zeros before it: the file takes next to nothing on the disk.
    #[test]
    fn a_new_part_file_is_sparse() {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_SPARSE_FILE: u32 = 0x200;
        let p = std::env::temp_dir().join(format!("hd-sparse-{}", std::process::id()));
        let f = std::fs::File::create(&p).unwrap();
        super::mark_sparse(&f);
        f.set_len(1 << 30).unwrap();
        super::write_at(&f, b"end", (1 << 30) - 3).unwrap();
        assert!(f.metadata().unwrap().file_attributes() & FILE_ATTRIBUTE_SPARSE_FILE != 0);
        drop(f);
        let _ = std::fs::remove_file(&p);
    }
}
