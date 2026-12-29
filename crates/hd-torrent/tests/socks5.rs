#[path = "support/mod.rs"]
mod support;

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use hd_torrent::engine::{
    AddSource, Engine, EngineConfig, ProxyMode, StorageMode, normalize_socks5_url, redact_proxy_url,
};
use librqbit::dht::Id20;
use librqbit_core::torrent_metainfo::torrent_from_bytes;
use support::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::oneshot;

#[test]
fn socks5_url_normalization_and_credential_redaction() {
    assert_eq!(normalize_socks5_url("127.0.0.1:1080").unwrap(), "socks5h://127.0.0.1:1080");
    assert_eq!(normalize_socks5_url("socks5://proxy.example:1080").unwrap(), "socks5h://proxy.example:1080");
    assert_eq!(
        normalize_socks5_url("socks5h://alice:s3cret@127.0.0.1:1080").unwrap(),
        "socks5h://alice:s3cret@127.0.0.1:1080"
    );
    assert_eq!(normalize_socks5_url("[::1]:9050").unwrap(), "socks5h://[::1]:9050");
    assert_eq!(
        normalize_socks5_url("socks5://user:pass@[::1]:9050/").unwrap(),
        "socks5h://user:pass@[::1]:9050"
    );

    assert!(normalize_socks5_url("").is_err());
    assert!(normalize_socks5_url("   ").is_err());
    assert!(normalize_socks5_url("http://127.0.0.1:8080").is_err());
    assert!(normalize_socks5_url("https://127.0.0.1:8443").is_err());
    assert!(normalize_socks5_url("127.0.0.1").is_err());
    assert!(normalize_socks5_url("127.0.0.1:0").is_err());
    assert!(normalize_socks5_url("socks5h://127.0.0.1:1080/path").is_err());

    assert_eq!(
        redact_proxy_url("socks5h://alice:s3cret@127.0.0.1:1080"),
        "socks5h://***:***@127.0.0.1:1080"
    );
    assert_eq!(redact_proxy_url("socks5h://alice@127.0.0.1:1080"), "socks5h://***@127.0.0.1:1080");
    assert_eq!(redact_proxy_url("127.0.0.1:1080"), "127.0.0.1:1080");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn invalid_or_empty_socks5_starts_fail_closed() {
    let _g = engine_lock().await;
    let sw = Swarm::start(&[MIB]).await;
    for bad_url in [None, Some(String::new()), Some("http://user:pass@127.0.0.1:8080".into())] {
        let dir = tempfile::tempdir().unwrap();
        let cfg = EngineConfig {
            data_dir: dir.path().to_path_buf(),
            default_download_dir: dir.path().join("dl"),
            storage: StorageMode::Disk,
            listen_port: 0,
            enable_dht: true,
            enable_lpd: true,
            enable_listen: true,
            enable_upnp: true,
            proxy_mode: ProxyMode::Socks5,
            proxy_url: bad_url,
        };
        let engine = Engine::start(cfg, Arc::new(|_| {})).await.unwrap();
        assert!(engine.proxy_error().is_some(), "fail-closed error must be recorded");
        assert!(
            !engine.proxy_error().unwrap().contains("user:pass"),
            "credentials must be redacted from proxy error"
        );
        assert!(engine.session.listen_addr().is_none(), "listener must be disabled in SOCKS5 mode");
        assert!(engine.session.get_dht().is_none(), "DHT must be disabled in SOCKS5 mode");

        // Adding directly via add_managed must be rejected fail-closed.
        let err = engine
            .add_managed(sw.torrent_bytes.clone(), None, vec![sw.seeder_addr])
            .await
            .expect_err("add_managed must fail closed");
        assert!(err.to_string().contains("fail-closed"), "unexpected error: {err}");

        // Adding via add_with must surface the fail-closed error on Pending.
        let key = engine.add(AddSource::Bytes {
            name: "test.torrent".into(),
            data: sw.torrent_bytes.clone(),
        });
        let mut saw_error = false;
        for _ in 0..40 {
            let list = engine.pending();
            if let Some(p) = list.iter().find(|p| p.key == key)
                && p.error.is_some()
            {
                saw_error = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(saw_error, "add_with must fail closed on pending queue");

        // No torrent should ever be started or added.
        let count = engine.session.with_torrents(|it| it.count());
        assert_eq!(count, 0, "no torrent may be added when SOCKS5 proxy is invalid");
        engine.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn valid_socks5_to_dead_port_never_falls_back_to_direct() {
    let _g = engine_lock().await;
    let sw = Swarm::start(&[MIB]).await;

    // Reserve and immediately release a local port so it is dead/closed.
    let dead_port = {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        l.local_addr().unwrap().port()
    };

    // Fake direct peer listener: must NEVER receive a direct connection.
    let canary = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let canary_addr = canary.local_addr().unwrap();
    let (hit_tx, mut hit_rx) = oneshot::channel::<()>();
    tokio::spawn(async move {
        if canary.accept().await.is_ok() {
            let _ = hit_tx.send(());
        }
    });

    let dir = tempfile::tempdir().unwrap();
    let cfg = EngineConfig {
        data_dir: dir.path().to_path_buf(),
        default_download_dir: dir.path().join("dl"),
        storage: StorageMode::Disk,
        listen_port: 0,
        proxy_mode: ProxyMode::Socks5,
        proxy_url: Some(format!("socks5h://127.0.0.1:{dead_port}")),
        ..Default::default()
    };
    let engine = Engine::start(cfg, Arc::new(|_| {})).await.unwrap();
    assert!(engine.proxy_error().is_none());
    assert!(engine.session.listen_addr().is_none());
    assert!(engine.session.get_dht().is_none());

    let _id = engine
        .add_managed(sw.torrent_bytes.clone(), None, vec![canary_addr])
        .await
        .unwrap();

    // Wait briefly and verify the direct canary listener was never contacted.
    let contacted = tokio::time::timeout(Duration::from_millis(800), &mut hit_rx).await;
    assert!(contacted.is_err(), "direct peer listener must never be contacted in SOCKS5 mode");
    engine.shutdown().await;
}

/// Minimal torrent bytes with an HTTP tracker URL (for testing SOCKS5 CONNECT for HTTP tracker traffic).
fn make_http_tracker_torrent(tracker_url: &str) -> Bytes {
    let info = format!("d6:lengthi1024e4:name4:test12:piece lengthi16384e6:pieces20:{}e", "a".repeat(20));
    let mut raw = Vec::new();
    raw.extend_from_slice(format!("d8:announce{}:{}4:info", tracker_url.len(), tracker_url).as_bytes());
    raw.extend_from_slice(info.as_bytes());
    raw.push(b'e');
    // Sanity check it parses cleanly.
    let parsed = torrent_from_bytes(&raw).unwrap();
    assert_ne!(parsed.info_hash, Id20::default());
    Bytes::from(raw)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn valid_socks5_routes_http_tracker_through_mock_socks5_listener() {
    let _g = engine_lock().await;
    let proxy = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy_addr: SocketAddr = proxy.local_addr().unwrap();
    let (seen_tx, seen_rx) = oneshot::channel::<String>();

    tokio::spawn(async move {
        let Ok((mut sock, _)) = proxy.accept().await else { return };
        // SOCKS5 greeting: VER=5, NMETHODS, METHODS...
        let mut greeting = [0u8; 2];
        if sock.read_exact(&mut greeting).await.is_err() || greeting[0] != 5 {
            return;
        }
        let mut methods = vec![0u8; greeting[1] as usize];
        if sock.read_exact(&mut methods).await.is_err() {
            return;
        }
        // Reply: VER=5, NO AUTH=0
        if sock.write_all(&[5, 0]).await.is_err() {
            return;
        }
        // SOCKS5 request: VER=5, CMD=1 (CONNECT), RSV=0, ATYP
        let mut req_hdr = [0u8; 4];
        if sock.read_exact(&mut req_hdr).await.is_err() || req_hdr[0] != 5 || req_hdr[1] != 1 {
            return;
        }
        let target = match req_hdr[3] {
            0x01 => {
                let mut ip = [0u8; 4];
                if sock.read_exact(&mut ip).await.is_err() { return; }
                let mut port = [0u8; 2];
                if sock.read_exact(&mut port).await.is_err() { return; }
                format!("{}.{}.{}.{}:{}", ip[0], ip[1], ip[2], ip[3], u16::from_be_bytes(port))
            }
            0x03 => {
                let mut len = [0u8; 1];
                if sock.read_exact(&mut len).await.is_err() { return; }
                let mut host = vec![0u8; len[0] as usize];
                if sock.read_exact(&mut host).await.is_err() { return; }
                let mut port = [0u8; 2];
                if sock.read_exact(&mut port).await.is_err() { return; }
                format!("{}:{}", String::from_utf8_lossy(&host), u16::from_be_bytes(port))
            }
            _ => return,
        };
        // Reply: general failure (0x01) after recording the SOCKS5 target.
        let _ = sock.write_all(&[5, 1, 0, 1, 0, 0, 0, 0, 0, 0]).await;
        let _ = seen_tx.send(target);
    });

    let dir = tempfile::tempdir().unwrap();
    let cfg = EngineConfig {
        data_dir: dir.path().to_path_buf(),
        default_download_dir: dir.path().join("dl"),
        storage: StorageMode::Disk,
        listen_port: 0,
        proxy_mode: ProxyMode::Socks5,
        proxy_url: Some(format!("socks5h://{proxy_addr}")),
        ..Default::default()
    };
    let engine = Engine::start(cfg, Arc::new(|_| {})).await.unwrap();
    assert!(engine.session.listen_addr().is_none());
    assert!(engine.session.get_dht().is_none());

    let torrent = make_http_tracker_torrent("http://tracker.invalid:6969/announce");
    let _id = engine.add_managed(torrent, None, vec![]).await.unwrap();

    let target = tokio::time::timeout(Duration::from_secs(5), seen_rx)
        .await
        .expect("timed out waiting for SOCKS5 CONNECT")
        .expect("mock SOCKS5 listener closed without receiving request");
    assert_eq!(target, "tracker.invalid:6969", "expected remote DNS hostname via socks5h");
    engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn invalid_proxy_mode_starts_fail_closed() {
    let _g = engine_lock().await;
    let sw = Swarm::start(&[MIB]).await;
    let dir = tempfile::tempdir().unwrap();
    let cfg = EngineConfig {
        data_dir: dir.path().to_path_buf(),
        default_download_dir: dir.path().join("dl"),
        storage: StorageMode::Disk,
        listen_port: 0,
        enable_dht: true,
        enable_lpd: true,
        enable_listen: true,
        enable_upnp: true,
        proxy_mode: ProxyMode::Invalid,
        proxy_url: None,
    };
    let engine = Engine::start(cfg, Arc::new(|_| {})).await.unwrap();
    assert!(engine.proxy_error().is_some(), "fail-closed error must be recorded");
    assert!(engine.session.listen_addr().is_none(), "listener must be disabled");
    assert!(engine.session.get_dht().is_none(), "DHT must be disabled");
    let err = engine
        .add_managed(sw.torrent_bytes.clone(), None, vec![sw.seeder_addr])
        .await
        .expect_err("add_managed must fail closed for ProxyMode::Invalid");
    assert!(err.to_string().contains("fail-closed"), "unexpected error: {err}");
    engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn strict_socks5_tracker_comms_reports_real_left_and_decodes_dict_peers() {
    let _g = engine_lock().await;
    let proxy = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy_addr: SocketAddr = proxy.local_addr().unwrap();

    // Reserve a peer port returned in dictionary format; we check that the engine dials it via SOCKS5.
    let peer_port = {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        l.local_addr().unwrap().port()
    };
    let expected_peer = format!("127.0.0.1:{peer_port}");
    let (query_tx, query_rx) = oneshot::channel::<String>();
    let (peer_via_proxy_tx, peer_via_proxy_rx) = oneshot::channel::<String>();

    tokio::spawn(async move {
        let mut query_tx = Some(query_tx);
        let mut peer_via_proxy_tx = Some(peer_via_proxy_tx);
        for _ in 0..8 {
            let Ok((mut sock, _)) = proxy.accept().await else { return };
            let mut greeting = [0u8; 2];
            if sock.read_exact(&mut greeting).await.is_err() || greeting[0] != 5 {
                continue;
            }
            let mut methods = vec![0u8; greeting[1] as usize];
            if sock.read_exact(&mut methods).await.is_err() {
                continue;
            }
            if sock.write_all(&[5, 0]).await.is_err() {
                continue;
            }
            let mut req_hdr = [0u8; 4];
            if sock.read_exact(&mut req_hdr).await.is_err() || req_hdr[0] != 5 || req_hdr[1] != 1 {
                continue;
            }
            let target = match req_hdr[3] {
                0x01 => {
                    let mut ip = [0u8; 4];
                    if sock.read_exact(&mut ip).await.is_err() { continue; }
                    let mut port = [0u8; 2];
                    if sock.read_exact(&mut port).await.is_err() { continue; }
                    format!("{}.{}.{}.{}:{}", ip[0], ip[1], ip[2], ip[3], u16::from_be_bytes(port))
                }
                0x03 => {
                    let mut len = [0u8; 1];
                    if sock.read_exact(&mut len).await.is_err() { continue; }
                    let mut host = vec![0u8; len[0] as usize];
                    if sock.read_exact(&mut host).await.is_err() { continue; }
                    let mut port = [0u8; 2];
                    if sock.read_exact(&mut port).await.is_err() { continue; }
                    format!("{}:{}", String::from_utf8_lossy(&host), u16::from_be_bytes(port))
                }
                _ => continue,
            };

            if target == "tracker.invalid:6969" {
                // Accept SOCKS5 tunnel and serve a dict-format bencoded tracker response.
                let _ = sock.write_all(&[5, 0, 0, 1, 127, 0, 0, 1, 0, 0]).await;
                let mut buf = vec![0u8; 4096];
                let Ok(n) = sock.read(&mut buf).await else { continue };
                let req = String::from_utf8_lossy(&buf[..n]).into_owned();
                if let Some(tx) = query_tx.take() {
                    let _ = tx.send(req);
                }
                let body = format!(
                    "d8:intervali1800e12:min intervali1200e5:peersld2:ip9:127.0.0.14:porti{peer_port}eeee"
                );
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = sock.write_all(resp.as_bytes()).await;
                let _ = sock.shutdown().await;
            } else {
                // Record peer connection attempt routed through SOCKS5 and reject cleanly.
                let _ = sock.write_all(&[5, 1, 0, 1, 0, 0, 0, 0, 0, 0]).await;
                if target == expected_peer
                    && let Some(tx) = peer_via_proxy_tx.take()
                {
                    let _ = tx.send(target);
                    return;
                }
            }
        }
    });

    let dir = tempfile::tempdir().unwrap();
    let cfg = EngineConfig {
        data_dir: dir.path().to_path_buf(),
        default_download_dir: dir.path().join("dl"),
        storage: StorageMode::Disk,
        listen_port: 0,
        proxy_mode: ProxyMode::Socks5,
        proxy_url: Some(format!("socks5h://{proxy_addr}")),
        ..Default::default()
    };
    let engine = Engine::start(cfg, Arc::new(|_| {})).await.unwrap();
    let torrent = make_http_tracker_torrent("http://tracker.invalid:6969/announce");
    let _id = engine.add_managed(torrent, None, vec![]).await.unwrap();

    let req = tokio::time::timeout(Duration::from_secs(5), query_rx)
        .await
        .expect("timed out waiting for HTTP tracker announce")
        .expect("query channel closed");
    assert!(req.contains("left=1024"), "expected real non-zero left=1024, got: {req}");
    assert!(req.contains("uploaded=0"), "expected uploaded=0, got: {req}");
    assert!(req.contains("downloaded=0"), "expected downloaded=0, got: {req}");

    let dialed = tokio::time::timeout(Duration::from_secs(5), peer_via_proxy_rx)
        .await
        .expect("timed out waiting for dict-format peer to be dialed via SOCKS5")
        .expect("peer channel closed");
    assert_eq!(dialed, format!("127.0.0.1:{peer_port}"));
    engine.shutdown().await;
}
