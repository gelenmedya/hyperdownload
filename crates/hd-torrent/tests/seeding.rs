//! Seeding after a download: a finished torrent keeps uploading until its ratio or its time limit is reached, then stops, and stays
//! stopped after a restart until it is started again. All on 127.0.0.1 with a seeder session of the test's own.

mod support;

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use hd_torrent::engine::{Engine, EngineConfig, StorageMode};
use hd_torrent::seeding::{Overrides, Seeding};
use librqbit::{AddTorrent, AddTorrentOptions, ListenerMode, ListenerOptions, Session, SessionOptions};
use support::*;

async fn disk_engine(data: &std::path::Path) -> Arc<Engine> {
    let cfg = EngineConfig { data_dir: data.to_path_buf(), default_download_dir: data.join("downloads"), storage: StorageMode::Disk, listen_port: 0 };
    Engine::start(cfg, Arc::new(|_| {})).await.expect("engine start")
}

/// The torrent downloaded by the engine from the test's seeder, finished and still running (seeding).
async fn finished_torrent(sw: &Swarm, engine: &Arc<Engine>) -> usize {
    let r = engine
        .session
        .add_torrent(
            AddTorrent::from_bytes(sw.torrent_bytes.clone()),
            Some(AddTorrentOptions { initial_peers: Some(vec![sw.seeder_addr]), disable_trackers: true, overwrite: true, ..Default::default() }),
        )
        .await
        .expect("engine add");
    let h = r.into_handle().expect("handle");
    tokio::time::timeout(Duration::from_secs(90), h.wait_until_completed()).await.expect("download timeout").expect("download");
    let id = h.id();
    assert!(wait_for(20, || engine.view(id, false).is_some_and(|v| v.finished && v.state == "live")).await, "finished and live");
    id
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_time_limit_ends_seeding_and_it_stays_ended_after_a_restart() {
    let _g = engine_lock().await;
    let sw = Swarm::start(&[2 * MIB]).await;
    let data = tempfile::tempdir().unwrap();
    let engine = disk_engine(data.path()).await;
    let id = finished_torrent(&sw, &engine).await;
    let hash = engine.view(id, false).unwrap().info_hash;

    // no ratio limit, three seconds of seeding
    let seeding = Seeding::new(engine.clone(), data.path());
    seeding.set_defaults(Overrides { ratio: Some(0.0), time_minutes: Some(0.05) });
    seeding.tick().await;
    let v = engine.view(id, false).unwrap();
    assert!(seeding.is_seeding(&v), "a finished torrent seeds: {}", v.state);

    tokio::time::sleep(Duration::from_millis(3500)).await;
    seeding.tick().await;
    let v = engine.view(id, false).unwrap();
    assert_eq!(v.state, "paused", "the time limit paused it");
    assert!(!seeding.is_seeding(&v));
    assert!(v.finished, "it is still a finished download");

    // a program started again reads the file: the torrent stays ended even when it comes back running
    let again = Seeding::new(engine.clone(), data.path());
    assert!(std::fs::read_to_string(data.path().join("seeding.json")).unwrap().contains(&hash));
    engine.start_torrent(id).await.unwrap();
    assert!(wait_for(20, || engine.view(id, false).is_some_and(|v| v.state == "live")).await);
    assert!(!again.is_seeding(&engine.view(id, false).unwrap()), "stopped torrents are not seeding");
    again.tick().await;
    assert_eq!(engine.view(id, false).unwrap().state, "paused", "a stopped torrent that was started by anything else is paused again");

    // the user starts it: a fresh turn
    again.resume(&hash, engine.view(id, false).unwrap().uploaded);
    engine.start_torrent(id).await.unwrap();
    assert!(wait_for(20, || engine.view(id, false).is_some_and(|v| v.state == "live")).await);
    again.tick().await;
    assert!(again.is_seeding(&engine.view(id, false).unwrap()));
    engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_ratio_limit_ends_seeding_once_enough_has_been_uploaded() {
    let _g = engine_lock().await;
    let total = 4 * MIB;
    let sw = Swarm::start(&[total]).await;
    let data = tempfile::tempdir().unwrap();
    let engine = disk_engine(data.path()).await;
    let id = finished_torrent(&sw, &engine).await;

    // seed until half of the torrent has gone out
    let seeding = Seeding::new(engine.clone(), data.path());
    seeding.set_defaults(Overrides { ratio: Some(0.5), time_minutes: None });
    seeding.tick().await;
    assert!(seeding.is_seeding(&engine.view(id, false).unwrap()));
    assert_eq!(engine.view(id, false).unwrap().state, "live", "nothing has been uploaded yet");

    // a peer that knows only this engine downloads from it
    let tmp = tempfile::tempdir().unwrap();
    let leecher = Session::new_with_opts(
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
    .expect("leecher session");
    let port = engine.session.listen_addr().expect("engine listen address").port();
    leecher
        .add_torrent(
            AddTorrent::from_bytes(sw.torrent_bytes.clone()),
            Some(AddTorrentOptions { initial_peers: Some(vec![SocketAddr::from(([127, 0, 0, 1], port))]), disable_trackers: true, ..Default::default() }),
        )
        .await
        .expect("leecher add");

    let (mut stopped, mut peak) = (false, 0u64);
    for _ in 0..300 {
        peak = peak.max(engine.view(id, false).unwrap().uploaded);
        seeding.tick().await;
        let v = engine.view(id, false).unwrap();
        if v.state == "paused" {
            stopped = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    let v = engine.view(id, false).unwrap();
    assert!(stopped, "the ratio limit was never reached: uploaded {peak} of {}", v.total_bytes);
    assert!(!seeding.is_seeding(&v));
    assert!(peak > 0, "it stopped without anything having gone out");
    assert!(v.uploaded >= peak, "what went out is still known once it is paused: {} of {peak}", v.uploaded);

    // started again by the user, the ratio counts from here: the old uploads do not end it at once
    leecher.stop().await;
    seeding.resume(&v.info_hash, v.uploaded);
    engine.start_torrent(id).await.unwrap();
    assert!(wait_for(20, || engine.view(id, false).is_some_and(|v| v.state == "live")).await);
    seeding.tick().await;
    assert!(seeding.is_seeding(&engine.view(id, false).unwrap()), "a fresh turn");
    engine.shutdown().await;
    drop(seeding);
    drop(engine);

    // the program started again: the total is there, and so is the turn
    let engine = disk_engine(data.path()).await;
    assert!(wait_for(30, || engine.view(id, false).is_some_and(|v| v.state == "live")).await);
    assert!(engine.view(id, false).unwrap().uploaded >= v.uploaded);
    let seeding = Seeding::new(engine.clone(), data.path());
    seeding.tick().await;
    assert!(seeding.is_seeding(&engine.view(id, false).unwrap()), "the turn goes on after a restart");
    engine.shutdown().await;
}
