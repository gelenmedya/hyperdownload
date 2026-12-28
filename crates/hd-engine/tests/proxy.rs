use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use hd_engine::{Download, HttpProxy, Phase, Request};

const PAYLOAD: &[u8] = b"hello-through-proxy-engine-verification-payload";

fn serve_origin(body: Vec<u8>) -> (u16, Arc<AtomicUsize>, Arc<AtomicBool>, thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port();
    let hits = Arc::new(AtomicUsize::new(0));
    let stop = Arc::new(AtomicBool::new(false));
    let hits_t = hits.clone();
    let stop_t = stop.clone();

    let handle = thread::spawn(move || {
        while !stop_t.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                    let mut buf = [0u8; 4096];
                    let _ = stream.read(&mut buf);
                    hits_t.fetch_add(1, Ordering::SeqCst);
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = stream.write_all(resp.as_bytes());
                    let _ = stream.write_all(&body);
                    let _ = stream.flush();
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(10));
                }
                Err(_) => break,
            }
        }
    });
    (port, hits, stop, handle)
}

fn serve_http_proxy() -> (u16, Arc<AtomicUsize>, Arc<AtomicBool>, thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port();
    let hits = Arc::new(AtomicUsize::new(0));
    let stop = Arc::new(AtomicBool::new(false));
    let hits_t = hits.clone();
    let stop_t = stop.clone();

    let handle = thread::spawn(move || {
        while !stop_t.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((mut client, _)) => {
                    let _ = client.set_read_timeout(Some(Duration::from_secs(2)));
                    let mut reader = BufReader::new(client.try_clone().unwrap());
                    let mut request_line = String::new();
                    if reader.read_line(&mut request_line).unwrap_or(0) == 0 {
                        continue;
                    }
                    let mut parts = request_line.split_whitespace();
                    let method = parts.next().unwrap_or("");
                    let target = parts.next().unwrap_or("");
                    let mut headers = Vec::new();
                    loop {
                        let mut line = String::new();
                        if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" || line == "\n" {
                            break;
                        }
                        headers.push(line);
                    }
                    if method.eq_ignore_ascii_case("CONNECT") {
                        hits_t.fetch_add(1, Ordering::SeqCst);
                        if let Ok(mut upstream) = TcpStream::connect(target) {
                            let _ = client.write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n");
                            let _ = client.flush();
                            let mut c_read = reader;
                            let mut u_write = upstream.try_clone().unwrap();
                            let t1 = thread::spawn(move || { let _ = std::io::copy(&mut c_read, &mut u_write); });
                            let _ = std::io::copy(&mut upstream, &mut client);
                            let _ = t1.join();
                        }
                        continue;
                    }
                    let Some(rest) = target.strip_prefix("http://") else {
                        continue;
                    };
                    let (host_port, path) = match rest.find('/') {
                        Some(i) => (&rest[..i], &rest[i..]),
                        None => (rest, "/"),
                    };
                    hits_t.fetch_add(1, Ordering::SeqCst);
                    if let Ok(mut upstream) = TcpStream::connect(host_port) {
                        let req = format!("{method} {path} HTTP/1.1\r\n");
                        let _ = upstream.write_all(req.as_bytes());
                        for h in headers {
                            if !h.to_ascii_lowercase().starts_with("proxy-connection:") {
                                let _ = upstream.write_all(h.as_bytes());
                            }
                        }
                        let _ = upstream.write_all(b"Connection: close\r\n\r\n");
                        let _ = upstream.flush();
                        let _ = std::io::copy(&mut upstream, &mut client);
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(10));
                }
                Err(_) => break,
            }
        }
    });
    (port, hits, stop, handle)
}

fn wait_done(dl: &Download, timeout: Duration) -> Phase {
    let deadline = Instant::now() + timeout;
    loop {
        let phase = dl.phase();
        if matches!(phase, Phase::Done(_) | Phase::Failed(_) | Phase::Cancelled) {
            return phase;
        }
        assert!(Instant::now() < deadline, "download timed out in phase {phase:?}");
        thread::sleep(Duration::from_millis(20));
    }
}

struct TempDir(std::path::PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!("hd-proxy-test-{name}-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn path(&self) -> &std::path::Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn manual_proxy_routes_download_through_proxy_and_saves_exact_bytes() {
    let dir = TempDir::new("manual");
    let (origin_port, origin_hits, origin_stop, origin_h) = serve_origin(PAYLOAD.to_vec());
    let (proxy_port, proxy_hits, proxy_stop, proxy_h) = serve_http_proxy();

    let dl = Download::start(Request {
        url: format!("http://127.0.0.1:{origin_port}/file.bin"),
        dir: dir.path().to_path_buf(),
        name: Some("via-proxy.bin".into()),
        connections: 1,
        proxy: HttpProxy::Manual(format!("http://127.0.0.1:{proxy_port}")),
        ..Default::default()
    });
    let phase = wait_done(&dl, Duration::from_secs(10));

    origin_stop.store(true, Ordering::Relaxed);
    proxy_stop.store(true, Ordering::Relaxed);
    origin_h.join().unwrap();
    proxy_h.join().unwrap();

    match phase {
        Phase::Done(path) => assert_eq!(std::fs::read(path).unwrap(), PAYLOAD),
        other => panic!("expected Done, got {other:?}"),
    }
    assert!(proxy_hits.load(Ordering::SeqCst) > 0, "expected request to pass through proxy");
    assert!(origin_hits.load(Ordering::SeqCst) > 0, "expected origin to receive proxied request");
}

#[test]
fn direct_mode_bypasses_proxy_and_downloads_directly() {
    let dir = TempDir::new("direct");
    let (origin_port, origin_hits, origin_stop, origin_h) = serve_origin(PAYLOAD.to_vec());
    let (proxy_port, proxy_hits, proxy_stop, proxy_h) = serve_http_proxy();

    let dl = Download::start(Request {
        url: format!("http://127.0.0.1:{origin_port}/file.bin"),
        dir: dir.path().to_path_buf(),
        name: Some("direct.bin".into()),
        connections: 1,
        proxy: HttpProxy::Direct,
        ..Default::default()
    });
    let _unused = proxy_port;
    let phase = wait_done(&dl, Duration::from_secs(10));

    origin_stop.store(true, Ordering::Relaxed);
    proxy_stop.store(true, Ordering::Relaxed);
    origin_h.join().unwrap();
    proxy_h.join().unwrap();

    match phase {
        Phase::Done(path) => assert_eq!(std::fs::read(path).unwrap(), PAYLOAD),
        other => panic!("expected Done, got {other:?}"),
    }
    assert_eq!(proxy_hits.load(Ordering::SeqCst), 0, "direct mode must bypass proxy");
    assert!(origin_hits.load(Ordering::SeqCst) > 0, "direct mode must reach origin");
}

#[test]
fn manual_mode_with_empty_invalid_or_dead_proxy_fails_closed() {
    let dir = TempDir::new("fail-closed");
    let (origin_port, origin_hits, origin_stop, origin_h) = serve_origin(PAYLOAD.to_vec());

    // Bind and immediately release to obtain a dead local port.
    let dead_port = {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    };

    for (label, proxy) in [
        ("empty", HttpProxy::Manual(String::new())),
        ("invalid", HttpProxy::Manual("ftp://user:secret@127.0.0.1:21".into())),
        ("dead", HttpProxy::Manual(format!("http://127.0.0.1:{dead_port}"))),
    ] {
        let dl = Download::start(Request {
            url: format!("http://127.0.0.1:{origin_port}/file.bin"),
            dir: dir.path().to_path_buf(),
            name: Some(format!("{label}.bin")),
            connections: 1,
            proxy,
            ..Default::default()
        });
        let phase = wait_done(&dl, Duration::from_secs(45));
        match phase {
            Phase::Failed(msg) => assert!(!msg.contains("secret"), "{label}: error leaked secret: {msg}"),
            other => panic!("{label}: expected Failed, got {other:?}"),
        }
    }

    origin_stop.store(true, Ordering::Relaxed);
    origin_h.join().unwrap();
    assert_eq!(origin_hits.load(Ordering::SeqCst), 0, "fail-closed manual mode must never contact origin directly");
}

#[test]
fn invalid_mode_fails_closed_without_contacting_origin() {
    let dir = TempDir::new("invalid-mode");
    let (origin_port, origin_hits, origin_stop, origin_h) = serve_origin(PAYLOAD.to_vec());

    let dl = Download::start(Request {
        url: format!("http://127.0.0.1:{origin_port}/file.bin"),
        dir: dir.path().to_path_buf(),
        name: Some("invalid-mode.bin".into()),
        connections: 1,
        proxy: HttpProxy::Invalid("bogus".into()),
        ..Default::default()
    });
    let phase = wait_done(&dl, Duration::from_secs(10));

    origin_stop.store(true, Ordering::Relaxed);
    origin_h.join().unwrap();

    match phase {
        Phase::Failed(msg) => {
            assert!(msg.contains("bogus"), "expected invalid mode in error: {msg}");
            assert!(msg.contains("fail-closed"), "expected fail-closed in error: {msg}");
        }
        other => panic!("expected Failed, got {other:?}"),
    }
    assert_eq!(origin_hits.load(Ordering::SeqCst), 0, "invalid proxy mode must never contact origin");
}
