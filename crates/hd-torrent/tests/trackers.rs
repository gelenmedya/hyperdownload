//! Trackers added to a torrent that is there: they are asked at once, asked again on request, and still there after a restart.

mod support;

use std::io::{Read, Write};
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use hd_torrent::engine::{AddOptions, AddSource, Engine, EngineConfig, StorageMode};
use support::*;

/// An HTTP tracker on 127.0.0.1 that names one peer, and counts how often it is asked.
fn tracker(peer: SocketAddr) -> (String, Arc<AtomicUsize>) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/announce", listener.local_addr().unwrap());
    let asked = Arc::new(AtomicUsize::new(0));
    let count = asked.clone();
    std::thread::spawn(move || {
        for mut s in listener.incoming().flatten() {
            let _ = s.read(&mut [0u8; 4096]);
            count.fetch_add(1, Ordering::SeqCst);
            let SocketAddr::V4(p) = peer else { panic!("the seeder is on 127.0.0.1") };
            let mut body = b"d8:intervali1800e5:peers6:".to_vec();
            body.extend(p.ip().octets());
            body.extend(p.port().to_be_bytes());
            body.push(b'e');
            let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
            let _ = s.write_all(&body);
        }
    });
    (url, asked)
}

async fn engine(data: &std::path::Path) -> Arc<Engine> {
    let cfg = EngineConfig { data_dir: data.join("data"), default_download_dir: data.join("downloads"), storage: StorageMode::Disk, listen_port: 0, ..Default::default() };
    Engine::start(cfg, Arc::new(|_| {})).await.expect("engine start")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_added_tracker_brings_peers_and_is_kept() {
    let _g = engine_lock().await;
    // (a size of its own: an engine of another test with the same files would be found on the local network)
    let sw = Swarm::start(&[2 * MIB + 4321]).await;
    let (url, asked) = tracker(sw.seeder_addr);
    let data = tempfile::tempdir().unwrap();
    let e = engine(data.path()).await;
    // the torrent knows no peer and no tracker
    let key = e.add_with(AddSource::Bytes { name: "x".into(), data: sw.torrent_bytes.clone() }, AddOptions::default());
    assert!(wait_for(30, || e.resolved(key).and_then(|id| e.view(id, false)).is_some_and(|v| v.state == "live")).await);
    let id = e.resolved(key).unwrap();
    assert!(!e.view(id, false).unwrap().finished);

    assert!(e.add_trackers(id, &["not a link".into(), "ftp://x/y".into()]).await.is_err());
    assert_eq!(e.add_trackers(id, &[format!(" {url} "), "ftp://x/y".into()]).await.unwrap(), 1);
    assert_eq!(e.add_trackers(id, &[url.clone()]).await.unwrap(), 0, "it is there already");
    assert!(wait_for(60, || e.view(id, false).is_some_and(|v| v.finished)).await, "the tracker's peer has the files");

    let before = asked.load(Ordering::SeqCst);
    e.reannounce(id).unwrap();
    assert!(wait_for(20, || asked.load(Ordering::SeqCst) > before).await, "asked again");
    e.pause_torrent(id).await.unwrap();
    assert!(e.reannounce(id).is_err(), "a paused torrent does not announce");
    e.shutdown().await;
    drop(e);

    let e = engine(data.path()).await;
    assert_eq!(e.trackers(id).unwrap(), [url]);
    e.shutdown().await;
}
