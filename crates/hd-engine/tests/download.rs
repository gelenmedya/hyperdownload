//! The engine against a small HTTP server of the test's own on 127.0.0.1: ranges or none, a lost connection, a pause and a resume
//! (also after a "restart"), a file changed on the server, a refusal.

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use hd_engine::{Download, Phase, Request, part_of, state_of, take_over_state};

/// What the test server does.
#[derive(Default)]
struct Rules {
    ranges: bool,
    /// Sent as the file's name.
    disposition: Option<String>,
    etag: Mutex<Option<String>>,
    /// Each answer stops after this many bytes, once per answer number below `cut_answers` (a lost connection).
    cut_after: Option<u64>,
    cut_answers: usize,
    /// Bytes a second for each answer (0: as fast as it goes).
    rate: u64,
    /// While set, each answer sends this many bytes and then nothing more, with the connection open (0: not even the head).
    hang_after: Mutex<Option<u64>>,
    /// Answers with this status and nothing else.
    status: Option<u16>,
    /// Answers with 403 once this many answers have already been served (simulates a 1-connection / rate-limited server).
    refuse_after: Option<usize>,
    /// While set the server is away: a connection is closed without an answer, and a running answer is cut.
    away: AtomicBool,
    /// Answers after this many send their head and then close.
    only_heads_after: Option<usize>,
}

struct Server {
    port: u16,
    body: Arc<Vec<u8>>,
    rules: Arc<Rules>,
    /// Bytes of the file sent in all.
    sent: Arc<AtomicU64>,
    answers: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect(("127.0.0.1", self.port));
    }
}

fn body(len: usize) -> Vec<u8> {
    // a pattern that is not the same at any two nearby places: a byte written at a wrong offset shows
    let mut x: u32 = 2_463_534_242;
    (0..len)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            (x >> 24) as u8
        })
        .collect()
}

fn serve(len: usize, rules: Rules) -> Server {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let s = Server { port, body: Arc::new(body(len)), rules: Arc::new(rules), sent: Arc::default(), answers: Arc::default(), stop: Arc::default() };
    let (body, rules, sent, answers, stop) = (s.body.clone(), s.rules.clone(), s.sent.clone(), s.answers.clone(), s.stop.clone());
    thread::spawn(move || {
        for conn in listener.incoming() {
            if stop.load(Ordering::SeqCst) {
                break;
            }
            let Ok(conn) = conn else { continue };
            let (body, rules, sent, answers) = (body.clone(), rules.clone(), sent.clone(), answers.clone());
            thread::spawn(move || answer(conn, &body, &rules, &sent, &answers));
        }
    });
    s
}

fn answer(conn: TcpStream, body: &[u8], rules: &Rules, sent: &AtomicU64, answers: &AtomicUsize) {
    let mut reader = BufReader::new(conn.try_clone().unwrap());
    let mut range: Option<(u64, Option<u64>)> = None;
    let mut if_range: Option<String> = None;
    let mut line = String::new();
    loop {
        line.clear();
        if reader.read_line(&mut line).unwrap_or(0) == 0 {
            return;
        }
        let l = line.trim_end();
        if l.is_empty() {
            break;
        }
        if let Some((k, v)) = l.split_once(':') {
            let v = v.trim();
            match k.trim().to_ascii_lowercase().as_str() {
                "range" => {
                    if let Some((a, b)) = v.strip_prefix("bytes=").and_then(|r| r.split_once('-')) {
                        range = Some((a.parse().unwrap(), if b.is_empty() { None } else { Some(b.parse().unwrap()) }));
                    }
                }
                "if-range" => if_range = Some(v.to_string()),
                _ => {}
            }
        }
    }
    let n = answers.fetch_add(1, Ordering::SeqCst);
    let mut out = conn;
    if rules.away.load(Ordering::SeqCst) {
        return;
    }
    let hang_after = *rules.hang_after.lock().unwrap();
    let hang = || thread::sleep(Duration::from_secs(20));
    if hang_after == Some(0) {
        return hang();
    }
    if let Some(code) = rules.status {
        let _ = write!(out, "HTTP/1.1 {code} No\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        return;
    }
    if rules.refuse_after.is_some_and(|limit| n >= limit) {
        let _ = write!(out, "HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        return;
    }
    let etag = rules.etag.lock().unwrap().clone();
    let len = body.len() as u64;
    // a range only when ranges are done and the file is the one the client started (If-Range)
    let honoured = rules.ranges && range.is_some() && (if_range.is_none() || if_range == etag);
    let (status, from, to) = match range {
        Some((a, b)) if honoured => (206, a, b.map_or(len - 1, |b| b.min(len - 1))),
        _ => (200, 0, len - 1),
    };
    let mut head = format!("HTTP/1.1 {} X\r\nContent-Length: {}\r\nConnection: close\r\n", if status == 206 { "206" } else { "200" }, to + 1 - from);
    if status == 206 {
        head.push_str(&format!("Content-Range: bytes {from}-{to}/{len}\r\n"));
    }
    if rules.ranges {
        head.push_str("Accept-Ranges: bytes\r\n");
    }
    if let Some(e) = &etag {
        head.push_str(&format!("ETag: {e}\r\n"));
    }
    if let Some(d) = &rules.disposition {
        head.push_str(&format!("Content-Disposition: {d}\r\n"));
    }
    head.push_str("\r\n");
    if out.write_all(head.as_bytes()).is_err() {
        return;
    }
    if rules.only_heads_after.is_some_and(|limit| n >= limit) {
        return;
    }
    let mut at = from;
    let started = Instant::now();
    let limit = if n < rules.cut_answers { rules.cut_after } else { None };
    while at <= to {
        let chunk_end = (at + 16 * 1024).min(to + 1);
        let chunk_end = match limit {
            Some(l) if chunk_end - from > l => from + l,
            _ => chunk_end,
        };
        if hang_after.is_some_and(|l| at - from >= l) {
            return hang();
        }
        if rules.away.load(Ordering::SeqCst) {
            return;
        }
        if chunk_end <= at {
            // the connection is "lost"
            return;
        }
        if out.write_all(&body[at as usize..chunk_end as usize]).is_err() {
            return;
        }
        sent.fetch_add(chunk_end - at, Ordering::SeqCst);
        at = chunk_end;
        if rules.rate > 0 {
            let due = Duration::from_secs_f64((at - from) as f64 / rules.rate as f64);
            if let Some(wait) = due.checked_sub(started.elapsed()) {
                thread::sleep(wait);
            }
        }
    }
    let _ = out.flush();
}

fn folder(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join("hd-engine-tests").join(name);
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn url(s: &Server, path: &str) -> String {
    format!("http://127.0.0.1:{}/{path}", s.port)
}

fn done_path(d: &Download) -> PathBuf {
    match d.wait().phase {
        Phase::Done(p) => p,
        other => panic!("not done: {other:?}"),
    }
}

const MB: usize = 1 << 20;

#[test]
fn one_megabyte_per_second_across_connections() {
    let s = serve(3 * MB, Rules { ranges: true, ..Default::default() });
    let d = Download::paused(Request { url: url(&s, "limited.bin"), dir: folder("limited"), connections: 4, ..Default::default() });
    d.share_limit(hd_engine::Limit::new(MB as u32));
    d.set_limit(2 * MB as u32);
    let start = Instant::now();
    d.resume();
    let file = done_path(&d);
    let elapsed = start.elapsed();
    assert!(elapsed >= Duration::from_secs_f64(3. * 0.9), "3 MB took {elapsed:?}");
    assert_eq!(std::fs::read(file).unwrap(), *s.body);
}

#[test]
fn a_single_stream_obeys_its_own_limit_and_can_be_unlimited_live() {
    let s = serve(MB, Rules::default());
    let d = Download::paused(Request { url: url(&s, "plain.bin"), dir: folder("limited-plain"), ..Default::default() });
    d.set_limit(1024);
    d.resume();
    let start = Instant::now();
    while d.status().done == 0 && start.elapsed() < Duration::from_secs(5) {
        thread::sleep(Duration::from_millis(20));
    }
    let done = d.status().done;
    d.set_limit(0);
    assert!(done > 0 && done <= 1024 * 6, "received {done} bytes at 1 KB/s");
    assert_eq!(std::fs::read(done_path(&d)).unwrap(), *s.body);
}

#[test]
fn added_paused_makes_no_request_until_resumed() {
    let s = serve(1024, Rules::default());
    let d = Download::paused(Request { url: url(&s, "test.bin"), dir: folder("added-paused"), ..Default::default() });
    assert_eq!(d.status().phase, Phase::Paused);
    assert_eq!(s.answers.load(Ordering::SeqCst), 0);
    assert!(d.target().is_none());
    d.resume();
    assert_eq!(std::fs::read(done_path(&d)).unwrap(), *s.body);
}

#[test]
fn a_look_at_a_paused_download_gives_its_name_and_size_and_starts_nothing() {
    let len = 300_000;
    let s = serve(len, Rules { ranges: true, ..Default::default() });
    let dir = folder("look");
    let d = Download::paused(Request { url: url(&s, "/get?id=1"), dir: dir.clone(), ..Default::default() });
    d.look();
    let st = d.status();
    assert_eq!((st.phase.clone(), st.total), (Phase::Paused, Some(len as u64)));
    assert!(st.name.is_some_and(|n| !n.is_empty()));
    assert!(d.target().is_none());
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0, "nothing is written");
    let asked = s.answers.load(Ordering::SeqCst);
    d.look();
    assert_eq!(s.answers.load(Ordering::SeqCst), asked, "what is known is not asked for again");
    d.resume();
    assert!(matches!(d.wait().phase, Phase::Done(_)));
    assert_eq!(std::fs::read(done_path(&d)).unwrap(), body(len));

    // a server that is not there: the download is as it was
    let d = Download::paused(Request { url: "http://127.0.0.1:9/x.bin".into(), dir, ..Default::default() });
    d.look();
    assert_eq!((d.status().phase, d.status().total), (Phase::Paused, None));
}

#[test]
fn a_file_comes_in_pieces_through_several_connections_and_takes_the_servers_name() {
    let s = serve(9 * MB + 123, Rules { ranges: true, disposition: Some(r#"attachment; filename="büyük dosya.bin""#.into()), ..Default::default() });
    let dir = folder("ranges");
    let d = Download::start(Request { url: url(&s, "file?x=1"), dir: dir.clone(), connections: 4, ..Default::default() });
    let p = done_path(&d);
    assert_eq!(p, dir.join("büyük dosya.bin"));
    assert_eq!(std::fs::read(&p).unwrap(), *s.body);
    assert!(s.answers.load(Ordering::SeqCst) >= 4, "the first look reused for piece 0 plus the remaining connections");
    assert!(!part_of(&p).exists() && !state_of(&p).exists(), "nothing left beside it");
}

#[test]
fn a_server_without_ranges_sends_the_file_in_one_stream() {
    let s = serve(3 * MB + 7, Rules::default());
    let dir = folder("noranges");
    let d = Download::start(Request { url: url(&s, "dir/plain%20name.zip"), dir: dir.clone(), ..Default::default() });
    let p = done_path(&d);
    assert_eq!(p, dir.join("plain name.zip"), "the name from the URL");
    assert_eq!(std::fs::read(&p).unwrap(), *s.body);
    assert_eq!(s.answers.load(Ordering::SeqCst), 1, "the first answer was the download");
    assert!(!d.status().resumable);
}

#[test]
fn lost_connections_are_asked_for_again_from_where_they_stopped() {
    // the first six answers (the look and the pieces) break after 300 KB
    let s = serve(6 * MB, Rules { ranges: true, cut_after: Some(300 * 1024), cut_answers: 6, ..Default::default() });
    let dir = folder("lost");
    let d = Download::start(Request { url: url(&s, "lost.bin"), dir: dir.clone(), connections: 4, ..Default::default() });
    let p = done_path(&d);
    assert_eq!(std::fs::read(&p).unwrap(), *s.body);
    // nothing fetched twice beyond the broken answers' own bytes
    assert!(s.sent.load(Ordering::SeqCst) < 6 * MB as u64 + 6 * 300 * 1024 + MB as u64, "sent {}", s.sent.load(Ordering::SeqCst));
}

/// Four connections losing the same server at once counted as four of the six tries: the download failed though the server was back.
#[test]
fn a_server_that_is_away_for_a_moment_does_not_end_the_download() {
    let s = serve(8 * MB, Rules { ranges: true, rate: MB as u64 / 2, ..Default::default() });
    let d = Download::start(Request { url: url(&s, "away.bin"), dir: folder("away"), connections: 8, ..Default::default() });
    while d.status().done < MB as u64 {
        thread::sleep(Duration::from_millis(20));
    }
    s.rules.away.store(true, Ordering::SeqCst);
    thread::sleep(Duration::from_secs(4));
    assert!(d.status().trying_again.is_some(), "it says that it is reconnecting");
    s.rules.away.store(false, Ordering::SeqCst);
    assert_eq!(std::fs::read(done_path(&d)).unwrap(), *s.body);
    assert_eq!(d.status().trying_again, None);
}

/// A server that closes after the head of each answer was asked again without a pause, for ever.
#[test]
fn a_server_that_sends_only_heads_is_not_asked_without_end() {
    let s = serve(8 * MB, Rules { ranges: true, only_heads_after: Some(0), ..Default::default() });
    let d = Download::start(Request { url: url(&s, "heads.bin"), dir: folder("heads"), connections: 4, ..Default::default() });
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(40) && !matches!(d.phase(), Phase::Failed(_)) {
        thread::sleep(Duration::from_millis(50));
    }
    let answers = s.answers.load(Ordering::SeqCst);
    assert!(matches!(d.phase(), Phase::Failed(_)), "{:?}", d.phase());
    assert!(answers < 60, "asked {answers} times");
}

#[test]
fn a_pause_keeps_what_came_and_a_restart_goes_on_from_it() {
    // 8 MB at 4 MB/s a connection: long enough to pause in the middle
    let s = serve(8 * MB, Rules { ranges: true, etag: Mutex::new(Some("\"v1\"".into())), rate: 4 * MB as u64, ..Default::default() });
    let dir = folder("pause");
    let d = Download::start(Request { url: url(&s, "big.bin"), dir: dir.clone(), connections: 2, ..Default::default() });
    let started = Instant::now();
    while d.status().done < 2 * MB as u64 {
        assert!(started.elapsed() < Duration::from_secs(20), "no progress");
        thread::sleep(Duration::from_millis(20));
    }
    d.pause();
    let st = d.wait();
    assert_eq!(st.phase, Phase::Paused);
    assert!(st.resumable);
    let target = dir.join("big.bin");
    assert!(part_of(&target).exists() && state_of(&target).exists(), "the unfinished file and its state are kept");
    let kept = st.done;
    let sent_before = s.sent.load(Ordering::SeqCst);
    // "a restart": a new download from the state on the disk
    let again = Download::continue_from(&state_of(&target), Request::default()).unwrap();
    let p = done_path(&again);
    assert_eq!(p, target);
    assert_eq!(std::fs::read(&p).unwrap(), *s.body);
    let sent_after = s.sent.load(Ordering::SeqCst) - sent_before;
    assert!(sent_after <= 8 * MB as u64 - kept + 2 * 256 * 1024, "only the rest was fetched: {sent_after} after {kept}");
}

/// The unfinished file came back from the Recycle Bin, and its link was asked for again.
#[test]
fn a_waiting_download_goes_on_with_an_unfinished_file_on_the_disk() {
    let s = serve(8 * MB, Rules { ranges: true, etag: Mutex::new(Some("\"v1\"".into())), rate: 4 * MB as u64, ..Default::default() });
    let dir = folder("taken");
    let first = Download::start(Request { url: url(&s, "t.bin"), dir: dir.clone(), connections: 2, ..Default::default() });
    let started = Instant::now();
    while first.status().done < 2 * MB as u64 {
        assert!(started.elapsed() < Duration::from_secs(20), "no progress");
        thread::sleep(Duration::from_millis(20));
    }
    first.pause();
    let kept = first.wait().done;
    let (target, sent) = (dir.join("t.bin"), s.sent.load(Ordering::SeqCst));
    let waiting = Download::paused(Request { url: format!("{}?again", url(&s, "t.bin")), dir: folder("taken-elsewhere"), connections: 2, ..Default::default() });
    assert!(waiting.go_on_with(&dir.join("other.bin")).is_none(), "there is no such unfinished file");
    let taken = waiting.go_on_with(&target).unwrap();
    assert_eq!((taken.phase(), taken.status().done, taken.url()), (Phase::Paused, kept, waiting.url()));
    assert!(taken.go_on_with(&target).is_none(), "it has a file of its own now");
    taken.resume();
    let p = done_path(&taken);
    assert_eq!((p.as_path(), std::fs::read(&p).unwrap() == *s.body), (target.as_path(), true));
    let more = s.sent.load(Ordering::SeqCst) - sent;
    assert!(more <= 8 * MB as u64 - kept + 2 * 256 * 1024, "only the rest was fetched: {more} after {kept}");
}

#[test]
fn a_file_changed_on_the_server_meanwhile_starts_again() {
    let s = serve(6 * MB, Rules { ranges: true, etag: Mutex::new(Some("\"v1\"".into())), rate: 4 * MB as u64, ..Default::default() });
    let dir = folder("changed");
    let d = Download::start(Request { url: url(&s, "c.bin"), dir: dir.clone(), connections: 2, ..Default::default() });
    while d.status().done < MB as u64 {
        thread::sleep(Duration::from_millis(20));
    }
    d.pause();
    d.wait();
    *s.rules.etag.lock().unwrap() = Some("\"v2\"".into());
    let target = dir.join("c.bin");
    let again = Download::continue_from(&state_of(&target), Request::default()).unwrap();
    let p = done_path(&again);
    assert_eq!(p, target, "it keeps its name");
    assert_eq!(std::fs::read(&p).unwrap(), *s.body);
    assert!(!part_of(&target).exists() && !state_of(&target).exists(), "the old unfinished file is gone");
}

/// A download of `name` paused with `at_least` bytes of it here.
fn paused_part_way(s: &Server, dir: &std::path::Path, name: &str, at_least: usize) -> Download {
    let d = Download::start(Request { url: url(s, name), dir: dir.to_path_buf(), connections: 2, ..Default::default() });
    let started = Instant::now();
    while d.status().done < at_least as u64 {
        assert!(started.elapsed() < Duration::from_secs(20), "no progress");
        thread::sleep(Duration::from_millis(20));
    }
    d.pause();
    assert_eq!(d.wait().phase, Phase::Paused);
    d
}

/// A steady server whose file can be fetched in ranges.
fn steady() -> Rules {
    Rules { ranges: true, etag: Mutex::new(Some("\"v1\"".into())), rate: 4 * MB as u64, ..Default::default() }
}

/// What was fetched is gone while the state still speaks of it: it ended as complete, with zeros where that had been.
#[test]
fn an_unfinished_file_that_is_gone_or_cut_short_is_fetched_from_the_start() {
    let s = serve(6 * MB, steady());
    for (case, restarted) in [("gone", false), ("gone-restart", true), ("short", false), ("short-restart", true)] {
        let dir = folder(&format!("part-{case}"));
        let mut d = paused_part_way(&s, &dir, "g.bin", 2 * MB);
        let target = dir.join("g.bin");
        if case.starts_with("gone") {
            std::fs::remove_file(part_of(&target)).unwrap();
        } else {
            std::fs::OpenOptions::new().write(true).open(part_of(&target)).unwrap().set_len(1000).unwrap();
        }
        if restarted {
            d = Download::paused_from(&state_of(&target), Request::default()).unwrap();
        }
        d.resume();
        assert_eq!(done_path(&d), target, "{case}: it keeps its name");
        assert!(std::fs::read(&target).unwrap() == *s.body, "{case}: the whole file");
        assert!(!part_of(&target).exists() && !state_of(&target).exists(), "{case}");
    }
}

/// A server that gives each request (its head, and how many came before it) the whole answer it is told to.
fn scripted(answer: impl Fn(&str, usize) -> Vec<u8> + Send + Sync + 'static) -> (String, Arc<Mutex<Vec<String>>>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let at = format!("http://{}", l.local_addr().unwrap());
    let (asked, seen) = (Arc::new(Mutex::new(Vec::<String>::new())), Arc::new(Mutex::new(Vec::new())));
    let (answer, out) = (Arc::new(answer), seen.clone());
    thread::spawn(move || {
        for c in l.incoming().flatten() {
            let (answer, asked, out) = (answer.clone(), asked.clone(), out.clone());
            thread::spawn(move || {
                let mut c = c;
                let head: String = BufReader::new(c.try_clone().unwrap()).lines().map_while(Result::ok).take_while(|l| !l.is_empty()).map(|l| l + "\n").collect();
                if head.is_empty() { return; }
                let n = { let mut a = asked.lock().unwrap(); a.push(head.clone()); a.len() - 1 };
                out.lock().unwrap().push(head.clone());
                let _ = c.write_all(&answer(&head, n));
            });
        }
    });
    (at, seen)
}

fn plain(status: &str, headers: &str, body: &[u8]) -> Vec<u8> {
    let mut a = format!("HTTP/1.1 {status}\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n", body.len()).into_bytes();
    a.extend_from_slice(body);
    a
}

/// A site that sends a signed-in user on to another page of its own: that request came without the cookie, and got the sign-in page.
#[test]
fn a_cookie_follows_a_redirect_on_its_own_site_and_to_no_other() {
    let (other, there) = scripted(|_, _| plain("200 OK", "", b"elsewhere"));
    let (at, here) = scripted(move |head, _| {
        if head.starts_with("GET /away") { return plain("302 Found", &format!("Location: {other}/f.bin\r\n"), b""); }
        if head.starts_with("GET /start") { return plain("302 Found", "Location: /f.bin\r\n", b""); }
        if head.contains("sid=1") { plain("200 OK", "", b"the file") } else { plain("200 OK", "", b"please sign in") }
    });
    let get = |path: &str, name: &str| done_path(&Download::start(Request { url: format!("{at}{path}"), dir: folder(name), cookie: Some("sid=1".into()), ..Default::default() }));
    assert_eq!(std::fs::read(get("/start", "cookie-same")).unwrap(), b"the file");
    assert!(here.lock().unwrap().iter().all(|h| h.contains("sid=1")));
    assert_eq!(std::fs::read(get("/away", "cookie-other")).unwrap(), b"elsewhere");
    assert!(there.lock().unwrap().iter().all(|h| !h.contains("sid=1")), "another site never gets it");
}

/// It was asked again and again, for more than twenty seconds, as if the network were away.
#[test]
fn a_link_that_only_leads_in_a_circle_is_an_error_at_once() {
    let (at, _) = scripted(|_, _| plain("302 Found", "Location: /round\r\n", b""));
    let started = Instant::now();
    let d = Download::start(Request { url: format!("{at}/round"), dir: folder("circle"), ..Default::default() });
    assert!(matches!(d.wait().phase, Phase::Failed(ref e) if e.contains("too many redirects")), "{:?}", d.phase());
    assert!(started.elapsed() < Duration::from_secs(5), "{:?}", started.elapsed());
}

#[test]
fn an_empty_file_arrives_as_an_empty_file() {
    let (at, _) = scripted(|head, _| match head.to_ascii_lowercase().contains("range:") {
        true => plain("416 Range Not Satisfiable", "Content-Range: bytes */0\r\n", b""),
        false => plain("200 OK", "", b""),
    });
    let p = done_path(&Download::start(Request { url: format!("{at}/none.txt"), dir: folder("empty"), ..Default::default() }));
    assert_eq!((p.file_name().unwrap().to_str(), std::fs::metadata(&p).unwrap().len()), (Some("none.txt"), 0));
    assert!(!part_of(&p).exists());
}

#[test]
fn a_folder_deleted_while_paused_is_made_again() {
    let s = serve(4 * MB, steady());
    let dir = folder("folder-gone").join("in").join("here");
    std::fs::create_dir_all(&dir).unwrap();
    let d = paused_part_way(&s, &dir, "d.bin", MB);
    std::fs::remove_dir_all(dir.parent().unwrap()).unwrap();
    d.resume();
    assert_eq!(done_path(&d), dir.join("d.bin"));
    assert!(std::fs::read(dir.join("d.bin")).unwrap() == *s.body);
}

/// The range of `body` that `head` asks for, cut off after `send` bytes (a lost connection).
fn ranged(head: &str, body: &[u8], etag: &str, send: usize) -> Vec<u8> {
    let head = head.to_ascii_lowercase();
    let range = head.lines().find_map(|l| l.strip_prefix("range: bytes=")).unwrap_or("0-");
    let (from, to) = range.trim().split_once('-').unwrap();
    let from: usize = from.parse().unwrap();
    let to = to.parse::<usize>().map_or(body.len(), |t| t + 1).min(body.len());
    let mut a = format!("HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {from}-{}/{}\r\nContent-Length: {}\r\nETag: {etag}\r\nConnection: close\r\n\r\n", to - 1, body.len(), to - from).into_bytes();
    a.extend_from_slice(&body[from..to.min(from + send)]);
    a
}

/// The server answers and refuses in the middle of a download: "Reconnecting" was shown for ten minutes before the error was.
#[test]
fn a_refusal_in_the_middle_is_shown_soon_and_keeps_what_came() {
    let file = Arc::new(body(8 * MB));
    for (case, says) in [("403", "403"), ("410", "410"), ("200", "may have changed")] {
        let refusing = Arc::new(AtomicBool::new(true));
        let (no, whole) = (refusing.clone(), file.clone());
        let (at, _) = scripted(move |head, n| match case {
            _ if n < 3 || !no.load(Ordering::SeqCst) => ranged(head, &whole, "\"v1\"", 512 * 1024),
            "403" => plain("403 Forbidden", "", b""),
            "410" => plain("410 Gone", "", b""),
            _ => plain("200 OK", "", b"another file"),
        });
        let started = Instant::now();
        let d = Download::start(Request { url: format!("{at}/f.bin"), dir: folder(&format!("refused-{case}")), connections: 2, ..Default::default() });
        let st = d.wait();
        assert!(matches!(st.phase, Phase::Failed(ref e) if e.contains(says)), "{case}: {:?}", st.phase);
        assert!(started.elapsed() < Duration::from_secs(15), "{case}: {:?}", started.elapsed());
        assert!(st.done >= 512 * 1024, "{case}: what came stays");
        refusing.store(false, Ordering::SeqCst);
        d.resume();
        assert!(std::fs::read(done_path(&d)).unwrap() == *file, "{case}");
    }
}

/// A link that leads to an address which works for some answers only, as sites do that sign their addresses.
#[test]
fn an_address_that_expired_is_asked_of_the_link_again() {
    let file = Arc::new(body(8 * MB));
    // (`uses`: how many answers an address gives before it expires)
    let site = |uses: usize| {
        let (whole, given, used) = (file.clone(), Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
        let now = given.clone();
        let (at, seen) = scripted(move |head, _| {
            if head.starts_with("GET /link") {
                used.store(0, Ordering::SeqCst);
                let n = given.fetch_add(1, Ordering::SeqCst) + 1;
                return plain("302 Found", &format!("Location: /f.bin?key={n}\r\n"), b"");
            }
            let good = head.contains(&format!("?key={} ", given.load(Ordering::SeqCst))) && used.fetch_add(1, Ordering::SeqCst) < uses;
            if good { ranged(head, &whole, "\"v1\"", MB) } else { plain("403 Forbidden", "", b"") }
        });
        (at, now, seen)
    };
    // while it runs: each address is good for 1 MB or so, three answers of it
    let (at, given, _) = site(3);
    let d = Download::start(Request { url: format!("{at}/link"), dir: folder("expires-running"), connections: 1, ..Default::default() });
    assert!(std::fs::read(done_path(&d)).unwrap() == *file);
    assert!(given.load(Ordering::SeqCst) > 1);
    // while it is paused
    let (at, given, _) = site(1000);
    let d = Download::paused(Request { url: format!("{at}/link"), dir: folder("expires-paused"), connections: 1, ..Default::default() });
    d.set_limit(2 * MB as u32);
    d.resume();
    while d.status().done < MB as u64 {
        thread::sleep(Duration::from_millis(20));
    }
    d.pause();
    let kept = d.wait().done;
    given.fetch_add(1, Ordering::SeqCst);
    d.set_limit(0);
    d.resume();
    assert!(std::fs::read(done_path(&d)).unwrap() == *file);
    assert!(kept >= MB as u64);
    // an address that never works is not asked for without end
    let (at, _, seen) = site(0);
    let d = Download::start(Request { url: format!("{at}/link"), dir: folder("expires-always"), connections: 1, ..Default::default() });
    assert!(matches!(d.wait().phase, Phase::Failed(ref e) if e.contains("403")), "{:?}", d.phase());
    assert!(seen.lock().unwrap().len() < 10);
}

/// Two that started at the same moment took the same free name: one file for both, and one of them wrong.
#[test]
fn downloads_that_start_together_never_share_a_file() {
    let (at, _) = scripted(|head, _| {
        let n: usize = head[5..].split(' ').next().unwrap().parse().unwrap();
        plain("200 OK", "Content-Disposition: attachment; filename=\"same.bin\"\r\n", &vec![n as u8; 40_000 + n])
    });
    let dir = folder("together");
    let all: Vec<_> = (0..200).map(|n| (n, Download::paused(Request { url: format!("{at}/{n}"), dir: dir.clone(), ..Default::default() }))).collect();
    for group in all.chunks(20) {
        group.iter().for_each(|(_, d)| d.resume());
        group.iter().for_each(|(_, d)| { d.wait(); });
    }
    let mut paths: Vec<_> = all.iter().map(|(n, d)| {
        let p = done_path(d);
        assert!(std::fs::read(&p).unwrap() == vec![*n as u8; 40_000 + n], "{}", p.display());
        p
    }).collect();
    paths.sort();
    paths.dedup();
    assert_eq!((paths.len(), std::fs::read_dir(&dir).unwrap().count()), (200, 200));
}

#[test]
fn whoever_keeps_the_list_hears_when_a_download_has_its_file() {
    let s = serve(4 * MB, steady());
    let d = Download::paused(Request { url: url(&s, "p.bin"), dir: folder("place"), ..Default::default() });
    let (tx, rx) = std::sync::mpsc::channel();
    let of = d.clone();
    d.on_place(move || tx.send((of.own_target(), of.status().done)).unwrap());
    assert_eq!(d.own_target(), None);
    d.resume();
    let (target, done) = rx.recv_timeout(Duration::from_secs(10)).unwrap();
    assert!(target.is_some_and(|t| t.ends_with("p.bin")));
    assert!(done < MB as u64, "at the start of it");
    done_path(&d);
}

/// The session ended while the download was paused: the page that asks to sign in was saved as "s (1).bin", and called complete.
#[test]
fn a_page_in_the_place_of_a_file_that_was_started_is_not_saved_as_it() {
    let (s, page) = (serve(6 * MB, steady()), serve(5000, Rules::default()));
    let dir = folder("sign-in");
    let kept = paused_part_way(&s, &dir, "s.bin", 2 * MB).status().done;
    let target = dir.join("s.bin");
    let state = std::fs::read_to_string(state_of(&target)).unwrap();
    std::fs::write(state_of(&target), state.replace(&url(&s, "s.bin"), &url(&page, "s.bin"))).unwrap();
    let d = Download::paused_from(&state_of(&target), Request::default()).unwrap();
    d.resume();
    assert!(matches!(d.wait().phase, Phase::Failed(ref e) if e.contains("sign in")), "{:?}", d.phase());
    assert_eq!(d.status().done, kept, "nothing is lost");
    assert!(part_of(&target).exists() && !target.exists() && !dir.join("s (1).bin").exists());
    // signed in again: it goes on
    std::fs::write(state_of(&target), state).unwrap();
    let d = Download::paused_from(&state_of(&target), Request::default()).unwrap();
    d.resume();
    assert_eq!(done_path(&d), target);
    assert!(std::fs::read(&target).unwrap() == *s.body);
}

#[test]
fn a_download_without_ranges_leaves_no_unfinished_file_and_touches_no_other() {
    let s = serve(4 * MB, Rules { rate: 2 * MB as u64, ..Default::default() });
    let dir = folder("noranges-paused");
    let target = dir.join("n.bin");
    let start = || Download::start(Request { url: url(&s, "n.bin"), dir: dir.clone(), ..Default::default() });
    let under_way = |d: &Download| {
        while d.status().done < MB as u64 / 2 {
            thread::sleep(Duration::from_millis(20));
        }
    };
    let first = start();
    under_way(&first);
    first.pause();
    assert_eq!(first.wait().phase, Phase::Paused);
    assert!(!part_of(&target).exists());
    // another download takes the name meanwhile: neither the first one's cancel nor its resume may remove that file
    let second = start();
    under_way(&second);
    first.cancel();
    assert!(part_of(&target).exists());
    assert_eq!(done_path(&second), target);
    assert_eq!(std::fs::read(&target).unwrap(), *s.body);
}

/// Where the other build kept the state of `target`.
fn kept_state(kept: &std::path::Path, target: &std::path::Path) -> PathBuf {
    use sha2::{Digest, Sha256};
    let hash = Sha256::digest(target.to_string_lossy().to_ascii_lowercase().as_bytes());
    kept.join(format!("{}.hdpart.json", hash.iter().take(12).map(|b| format!("{b:02x}")).collect::<String>()))
}

/// A state file as each build writes it, with 2 of the 6 MB fetched: from either, only the rest is fetched. The other build kept it in
/// a folder of its own and wrote more into it.
#[test]
fn the_state_files_of_both_builds_go_on() {
    for other_build in [false, true] {
        // (a rate: without one the first look's answer runs far ahead of its reader, and counts as sent)
        let s = serve(6 * MB, Rules { ranges: true, etag: Mutex::new(Some("\"v1\"".into())), rate: 8 * MB as u64, ..Default::default() });
        let dir = folder(if other_build { "state-other" } else { "state-own" });
        let kept = dir.join("state");
        std::fs::create_dir_all(&kept).unwrap();
        let target = dir.join("Film.bin");
        let mut part = vec![0u8; 6 * MB];
        part[..2 * MB].copy_from_slice(&s.body[..2 * MB]);
        std::fs::write(part_of(&target), part).unwrap();
        let common = format!(
            r#""url":"{}","name":"Film.bin","total":6291456,"pieces":[{{"start":0,"end":3145728,"done":2097152}},{{"start":3145728,"end":6291456,"done":0}}],"validator":"\"v1\"""#,
            url(&s, "Film.bin")
        );
        let old = kept_state(&kept, &target);
        if other_build {
            std::fs::write(&old, format!(r#"{{{common},"dir":{:?},"original_url":null}}"#, dir.display().to_string())).unwrap();
        } else {
            std::fs::write(state_of(&target), format!("{{{common}}}")).unwrap();
        }
        take_over_state(&target, &kept);
        assert!(!old.exists() && state_of(&target).exists());
        let d = Download::paused_from(&state_of(&target), Request::default()).unwrap();
        assert_eq!(d.status().done, 2 * MB as u64);
        d.resume();
        assert_eq!(done_path(&d), target);
        assert_eq!(std::fs::read(&target).unwrap(), *s.body);
        let sent = s.sent.load(Ordering::SeqCst);
        assert!(sent < 5 * MB as u64, "only the rest was fetched: {sent}");
    }
}

#[test]
fn a_newer_state_beside_the_file_is_not_replaced_by_an_old_one() {
    let dir = folder("state-newer");
    let target = dir.join("n.bin");
    std::fs::write(part_of(&target), b"").unwrap();
    let old = kept_state(&dir, &target);
    std::fs::write(&old, r#"{"url":"http://old/","name":"n.bin","total":1,"pieces":[]}"#).unwrap();
    thread::sleep(Duration::from_millis(50));
    std::fs::write(state_of(&target), "newer").unwrap();
    take_over_state(&target, &dir);
    assert_eq!(std::fs::read_to_string(state_of(&target)).unwrap(), "newer");
    // one that cannot be read is not taken, and not removed
    std::fs::remove_file(state_of(&target)).unwrap();
    std::fs::write(&old, "{").unwrap();
    take_over_state(&target, &dir);
    assert!(old.exists() && !state_of(&target).exists());
}

/// Started again, the address a link led to has expired: the link is asked. A page in the place of the file is not taken for it.
#[test]
fn an_expired_address_goes_back_to_the_link_and_only_for_the_same_file() {
    let v1 = || Rules { ranges: true, etag: Mutex::new(Some("\"v1\"".into())), rate: 4 * MB as u64, ..Default::default() };
    let (link, page) = (serve(6 * MB, v1()), serve(5000, Rules::default()));
    let expired = serve(1, Rules { status: Some(403), ..Default::default() });
    let dir = folder("expired");
    let target = dir.join("x.bin");
    let d = Download::start(Request { url: url(&link, "x.bin"), dir: dir.clone(), connections: 2, ..Default::default() });
    while d.status().done < 2 * MB as u64 {
        thread::sleep(Duration::from_millis(20));
    }
    d.pause();
    let kept = d.wait().done;
    let saved = std::fs::read_to_string(state_of(&target)).unwrap().replace(&url(&link, "x.bin"), &url(&expired, "x.bin"));
    let after_restart = |to: &Server| {
        std::fs::write(state_of(&target), &saved).unwrap();
        let d = Download::paused_from(&state_of(&target), Request { fallback_url: Some(url(to, "x.bin")), ..Default::default() }).unwrap();
        d.resume();
        d
    };
    let d = after_restart(&page);
    assert!(matches!(d.wait().phase, Phase::Failed(ref e) if e.contains("another file")), "{:?}", d.status());
    assert_eq!(d.status().done, kept);
    assert!(part_of(&target).exists() && !target.exists());
    let d = after_restart(&link);
    assert_eq!(done_path(&d), target);
    assert_eq!(std::fs::read(&target).unwrap(), *link.body);
}

/// A fresh link goes on from what is there; one for another file loses nothing, also after the program was started again.
#[test]
fn a_replaced_link_must_give_the_same_file() {
    let v1 = || Rules { ranges: true, etag: Mutex::new(Some("\"v1\"".into())), rate: 4 * MB as u64, ..Default::default() };
    let (old, fresh, other) = (serve(6 * MB, v1()), serve(6 * MB, v1()), serve(5 * MB, v1()));
    let dir = folder("fresh-link");
    let target = dir.join("e.bin");
    let d = Download::start(Request { url: url(&old, "e.bin"), dir: dir.clone(), connections: 2, ..Default::default() });
    while d.status().done < 2 * MB as u64 {
        thread::sleep(Duration::from_millis(20));
    }
    d.pause();
    let kept = d.wait().done;
    assert!(d.replace_url(url(&other, "e.bin")));
    d.resume();
    assert!(matches!(d.wait().phase, Phase::Failed(ref e) if e.contains("another file")));
    assert!(part_of(&target).exists());
    let again = Download::paused_from(&state_of(&target), Request::default()).unwrap();
    again.resume();
    assert!(matches!(again.wait().phase, Phase::Failed(ref e) if e.contains("another file")));
    assert_eq!(again.status().done, kept);
    assert!(again.replace_url(url(&fresh, "e.bin")));
    again.resume();
    assert_eq!(done_path(&again), target);
    assert_eq!(std::fs::read(&target).unwrap(), *fresh.body);
    assert!(fresh.sent.load(Ordering::SeqCst) < 6 * MB as u64 - kept + MB as u64, "only the rest was fetched");
}

#[test]
fn a_resume_in_the_same_run_and_a_cancel_that_removes_the_unfinished_file() {
    let s = serve(6 * MB, Rules { ranges: true, rate: 4 * MB as u64, ..Default::default() });
    let dir = folder("resume");
    let d = Download::start(Request { url: url(&s, "r.bin"), dir: dir.clone(), connections: 2, ..Default::default() });
    while d.status().done < MB as u64 {
        thread::sleep(Duration::from_millis(20));
    }
    d.pause();
    assert_eq!(d.wait().phase, Phase::Paused);
    d.resume();
    let p = done_path(&d);
    assert_eq!(std::fs::read(&p).unwrap(), *s.body);

    let d = Download::start(Request { url: url(&s, "r.bin"), dir: dir.clone(), connections: 2, ..Default::default() });
    while d.status().done < MB as u64 {
        thread::sleep(Duration::from_millis(20));
    }
    d.cancel();
    assert_eq!(d.wait().phase, Phase::Cancelled);
    let second = dir.join("r (1).bin");
    assert!(!part_of(&second).exists() && !state_of(&second).exists(), "the cancelled download's files are gone");
}

/// Issue 42: "it takes effect too late (like 1 minute)".
#[test]
fn a_pause_and_a_cancel_do_not_wait_for_connections_that_hang() {
    let soon = |d: &Download| {
        let t = Instant::now();
        let st = d.wait();
        assert!(t.elapsed() < Duration::from_secs(5), "it took {:?}", t.elapsed());
        st
    };
    let s = serve(6 * MB, Rules { ranges: true, hang_after: Mutex::new(Some(MB as u64 / 2)), ..Default::default() });
    let dir = folder("hang");
    let start = |name: &str| Download::start(Request { url: url(&s, name), dir: dir.clone(), connections: 3, ..Default::default() });
    let until = |d: &Download, done: u64| {
        let t = Instant::now();
        while d.status().done < done {
            assert!(t.elapsed() < Duration::from_secs(15), "no progress");
            thread::sleep(Duration::from_millis(20));
        }
        thread::sleep(Duration::from_millis(200));
    };

    // in the middle: paused at once, and the rest comes when the server answers again
    let d = start("h.bin");
    until(&d, 3 * MB as u64 / 2);
    d.pause();
    let st = soon(&d);
    assert_eq!((st.phase, st.connections), (Phase::Paused, 0));
    *s.rules.hang_after.lock().unwrap() = None;
    d.resume();
    let p = done_path(&d);
    assert_eq!(std::fs::read(&p).unwrap(), *s.body);

    // cancelled in the middle: its files are gone
    *s.rules.hang_after.lock().unwrap() = Some(MB as u64 / 2);
    let d = start("c.bin");
    until(&d, 3 * MB as u64 / 2);
    d.cancel();
    assert_eq!(soon(&d).phase, Phase::Cancelled);
    let target = dir.join("c.bin");
    assert!(!part_of(&target).exists() && !state_of(&target).exists());

    // before the first answer
    *s.rules.hang_after.lock().unwrap() = Some(0);
    let d = start("f.bin");
    thread::sleep(Duration::from_millis(300));
    d.pause();
    assert_eq!(soon(&d).phase, Phase::Paused);

    // a server without ranges
    let s = serve(6 * MB, Rules { hang_after: Mutex::new(Some(MB as u64)), ..Default::default() });
    let d = Download::start(Request { url: url(&s, "n.bin"), dir: dir.clone(), ..Default::default() });
    until(&d, MB as u64);
    d.cancel();
    assert_eq!(soon(&d).phase, Phase::Cancelled);
}

/// A resume that came while the pause was still stopping the connections was dropped, and the download stayed paused.
#[test]
fn a_resume_right_after_a_pause_is_not_lost() {
    let s = serve(4 * MB, Rules { ranges: true, hang_after: Mutex::new(Some(MB as u64 / 4)), ..Default::default() });
    let d = Download::start(Request { url: url(&s, "again.bin"), dir: folder("again"), connections: 2, ..Default::default() });
    while d.status().done < MB as u64 / 2 {
        thread::sleep(Duration::from_millis(20));
    }
    *s.rules.hang_after.lock().unwrap() = None;
    d.pause();
    assert!(d.can_resume());
    d.resume();
    assert_eq!(std::fs::read(done_path(&d)).unwrap(), *s.body);

    // paused, resumed and paused again: the last word counts
    let s = serve(4 * MB, Rules { ranges: true, rate: MB as u64 / 2, ..Default::default() });
    let d = Download::start(Request { url: url(&s, "last.bin"), dir: folder("last-word"), connections: 2, ..Default::default() });
    while d.status().done < MB as u64 / 4 {
        thread::sleep(Duration::from_millis(20));
    }
    d.pause();
    d.resume();
    d.pause();
    assert_eq!(d.wait().phase, Phase::Paused);
}

#[test]
fn a_refusal_fails_at_once_and_a_taken_name_gets_a_number() {
    let s = serve(10, Rules { status: Some(404), ..Default::default() });
    let dir = folder("refused");
    let d = Download::start(Request { url: url(&s, "missing.bin"), dir: dir.clone(), ..Default::default() });
    let started = Instant::now();
    let st = d.wait();
    assert!(matches!(st.phase, Phase::Failed(ref e) if e.contains("404")), "{:?}", st.phase);
    assert!(started.elapsed() < Duration::from_secs(2), "no retries for a refusal");

    let s = serve(1000, Rules { ranges: true, ..Default::default() });
    std::fs::write(dir.join("same.bin"), b"old").unwrap();
    let d = Download::start(Request { url: url(&s, "same.bin"), dir: dir.clone(), ..Default::default() });
    assert_eq!(done_path(&d), dir.join("same (1).bin"));
    assert_eq!(std::fs::read(dir.join("same.bin")).unwrap(), b"old");
}

#[test]
fn a_program_started_again_lists_an_unfinished_download_paused_and_it_goes_on_when_asked() {
    let s = serve(6 * MB, Rules { ranges: true, rate: 4 * MB as u64, ..Default::default() });
    let dir = folder("listed");
    let d = Download::start(Request { url: url(&s, "l.bin"), dir: dir.clone(), connections: 2, ..Default::default() });
    while d.status().done < MB as u64 {
        thread::sleep(Duration::from_millis(20));
    }
    d.pause();
    let kept = d.wait().done;
    let target = dir.join("l.bin");
    let listed = Download::paused_from(&state_of(&target), Request::default()).unwrap();
    let st = listed.status();
    assert_eq!(st.phase, Phase::Paused);
    assert_eq!(st.done, kept, "it shows what it has");
    assert_eq!(listed.target(), Some(target.clone()));
    thread::sleep(Duration::from_millis(300));
    assert_eq!(listed.status().done, kept, "nothing is fetched before a resume");
    listed.resume();
    assert_eq!(done_path(&listed), target);
    assert_eq!(std::fs::read(&target).unwrap(), *s.body);
}

#[test]
fn a_known_checksum_is_checked_and_the_file_is_marked_as_from_the_internet() {
    let s = serve(2 * MB, Rules { ranges: true, ..Default::default() });
    let dir = folder("check");
    // the wrong checksum: no file is left under its name
    let d = Download::start(Request { url: url(&s, "c.bin"), dir: dir.clone(), sha256: Some("00".repeat(32)), ..Default::default() });
    assert!(matches!(d.wait().phase, Phase::Failed(ref e) if e.contains("SHA-256")));
    assert!(!dir.join("c.bin").exists() && !part_of(&dir.join("c.bin")).exists());
    // the right one, in capitals
    let right = hd_engine::check::sha256_of(&{
        let p = dir.join("expected.bin");
        std::fs::write(&p, &*s.body).unwrap();
        p
    })
    .unwrap()
    .to_uppercase();
    let d = Download::start(Request { url: url(&s, "c.bin"), dir: dir.clone(), sha256: Some(right), referer: Some("https://example.com/page".into()), ..Default::default() });
    let p = done_path(&d);
    assert_eq!(std::fs::read(&p).unwrap(), *s.body);
    #[cfg(windows)]
    {
        let mut zone = p.as_os_str().to_owned();
        zone.push(":Zone.Identifier");
        let text = std::fs::read_to_string(zone).expect("the Zone.Identifier stream");
        assert!(text.contains("ZoneId=3") && text.contains("ReferrerUrl=https://example.com/page") && text.contains("/c.bin"), "{text}");
    }
}

/// Where a link led to may carry a token: the finished file's mark names the link that was given, also after the program was
/// started again on the way.
#[cfg(windows)]
#[test]
fn the_mark_of_the_web_names_the_given_link_and_not_where_it_led() {
    let s = serve(6 * MB, Rules { ranges: true, rate: 4 * MB as u64, ..Default::default() });
    let to = url(&s, "m.bin?token=secret");
    let hop = TcpListener::bind("127.0.0.1:0").unwrap();
    let link = format!("http://{}/given", hop.local_addr().unwrap());
    thread::spawn(move || {
        for stream in hop.incoming() {
            let Ok(mut stream) = stream else { return };
            let mut lines = BufReader::new(stream.try_clone().unwrap()).lines();
            while lines.next().is_some_and(|l| l.is_ok_and(|l| !l.is_empty())) {}
            let _ = write!(stream, "HTTP/1.1 302 Found\r\nLocation: {to}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        }
    });
    let mark = |p: PathBuf| {
        let mut zone = p.into_os_string();
        zone.push(":Zone.Identifier");
        std::fs::read_to_string(zone).expect("the Zone.Identifier stream")
    };
    let start = |dir: PathBuf| Download::start(Request { url: link.clone(), dir, connections: 2, ..Default::default() });
    let text = mark(done_path(&start(folder("mark"))));
    assert!(text.contains(&link) && !text.contains("secret"), "{text}");
    let d = start(folder("mark-again"));
    while d.status().done < MB as u64 {
        thread::sleep(Duration::from_millis(20));
    }
    d.pause();
    d.wait();
    let again = Download::paused_from(&state_of(&d.target().unwrap()), Request::default()).unwrap();
    again.resume();
    let p = done_path(&again);
    assert_eq!(std::fs::read(&p).unwrap(), *s.body);
    let text = mark(p);
    assert!(text.contains(&link) && !text.contains("secret"), "{text}");
}

#[test]
fn a_refused_link_is_tried_once_from_where_the_browser_got_to() {
    let refusing = serve(10, Rules { status: Some(403), ..Default::default() });
    let good = serve(MB, Rules { ranges: true, ..Default::default() });
    let dir = folder("fallback");
    let d = Download::start(Request {
        url: url(&refusing, "one-time.bin"),
        fallback_url: Some(url(&good, "final.bin")),
        dir: dir.clone(),
        cookie: Some("session=1".into()),
        ..Default::default()
    });
    let p = done_path(&d);
    assert_eq!(std::fs::read(&p).unwrap(), *good.body);
    // without a second address the refusal stands
    let d = Download::start(Request { url: url(&refusing, "one-time.bin"), dir: dir.clone(), ..Default::default() });
    assert!(matches!(d.wait().phase, Phase::Failed(ref e) if e.contains("403")));
}

#[test]
fn a_server_that_refuses_extra_connections_finishes_on_the_first_stream() {
    let s = serve(
        9 * MB + 123,
        Rules {
            ranges: true,
            etag: Mutex::new(Some("1797744000438904d".into())),
            refuse_after: Some(1),
            ..Default::default()
        },
    );
    let dir = folder("single-conn-403");
    let d = Download::start(Request { url: url(&s, "dropbox.zip"), dir: dir.clone(), connections: 4, ..Default::default() });
    let p = done_path(&d);
    assert_eq!(std::fs::read(&p).unwrap(), *s.body);
    assert!(!part_of(&p).exists() && !state_of(&p).exists());
}
