//! Pieces in order: with a peer that has only the end of a torrent, nothing is fetched until the pieces before it are there.

mod support;

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use hd_torrent::engine::{Engine, EngineConfig, StorageMode};
use librqbit::{AddTorrent, AddTorrentOptions, ListenerMode, ListenerOptions, Session, SessionOptions};
use support::*;

async fn engine(data: &std::path::Path) -> Arc<Engine> {
    let cfg = EngineConfig { data_dir: data.join("data"), default_download_dir: data.join("downloads"), storage: StorageMode::Disk, listen_port: 0, ..Default::default() };
    Engine::start(cfg, Arc::new(|_| {})).await.expect("engine start")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn later_pieces_wait_for_the_ones_before_them() {
    let _g = engine_lock().await;
    // (the first file ends with a piece, so that the second one's pieces are its own)
    let sw = Swarm::start(&[24 * MIB, 2 * MIB + 999]).await;

    // a peer with only the second file
    let tmp = tempfile::tempdir().unwrap();
    let part = tmp.path().join("part");
    std::fs::create_dir_all(&part).unwrap();
    std::fs::copy(&sw.seed_files[1], part.join("f1.bin")).unwrap();
    let peer = Session::new_with_opts(
        tmp.path().join("out"),
        SessionOptions {
            dht: None,
            disable_trackers: true,
            disable_local_service_discovery: true,
            ipv4_only: true,
            fastresume: false,
            persistence: None,
            listen: Some(ListenerOptions { mode: ListenerMode::TcpOnly, listen_addr: SocketAddr::from(([127, 0, 0, 1], 0)), enable_upnp_port_forwarding: false, ipv4_only: true, ..Default::default() }),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let options = AddTorrentOptions { output_folder: Some(part.to_string_lossy().into_owned()), only_files: Some(vec![1]), overwrite: true, disable_trackers: true, ..Default::default() };
    let h = peer.add_torrent(AddTorrent::from_bytes(sw.torrent_bytes.clone()), Some(options)).await.unwrap().into_handle().unwrap();
    tokio::time::timeout(Duration::from_secs(30), h.wait_until_completed()).await.expect("the peer has its file").unwrap();

    let data = tempfile::tempdir().unwrap();
    let e = engine(data.path()).await;
    let options = AddTorrentOptions { initial_peers: Some(vec![peer.listen_addr().unwrap()]), disable_trackers: true, paused: true, ..Default::default() };
    let h = e.session.add_torrent(AddTorrent::from_bytes(sw.torrent_bytes.clone()), Some(options)).await.unwrap().into_handle().unwrap();
    h.wait_until_initialized().await.unwrap();
    let (id, hash) = (h.id(), h.info_hash().as_string());
    let second = |e: &Engine| e.view(id, true).unwrap().files.unwrap()[1].progress;
    e.set_sequential(id, true).unwrap();
    e.start_torrent(id).await.unwrap();
    assert!(wait_for(20, || e.view(id, false).is_some_and(|v| v.peers > 0)).await, "the peer is there");
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(second(&e), 0, "the end came before the start");
    assert!(!e.view(id, false).unwrap().finished);

    // out of order again: the peer gives what it has, at once
    e.set_sequential(id, false).unwrap();
    assert!(wait_for(20, || second(&e) == 2 * MIB + 999).await);

    // with a peer that has everything it goes on to the end, piece after piece, and it is remembered
    e.set_sequential(id, true).unwrap();
    let port = e.session.listen_addr().unwrap().port();
    let _full = sw.add_seeder_dialing(SocketAddr::from(([127, 0, 0, 1], port))).await;
    assert!(wait_for(60, || e.view(id, false).is_some_and(|v| v.finished)).await, "it stopped on the way");
    drop(h);
    e.shutdown().await;
    drop(e);
    let e = engine(data.path()).await;
    assert!(e.is_sequential(&hash));
    e.remove(id, false).await.unwrap();
    assert!(!e.is_sequential(&hash), "it goes with the torrent");
    e.shutdown().await;
}
