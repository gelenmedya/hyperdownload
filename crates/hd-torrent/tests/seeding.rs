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
    let cfg = EngineConfig { data_dir: data.to_path_buf(), default_download_dir: data.join("downloads"), storage: StorageMode::Disk, listen_port: 0, ..Default::default() };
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
    again.resume(&hash);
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

    // (a paused torrent reports no upload counter, so the most seen while it ran is what is looked at)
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
    assert!(seeding.uploaded(&v.info_hash, v.uploaded) >= peak, "uploaded total is kept after pausing");
    engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ratio_and_seeding_time_persist_across_restarts() {
    let _g = engine_lock().await;
    let total = 2 * MIB;
    let sw = Swarm::start(&[total]).await;
    let data = tempfile::tempdir().unwrap();
    let engine = disk_engine(data.path()).await;
    let id = finished_torrent(&sw, &engine).await;
    let hash = engine.view(id, false).unwrap().info_hash;

    // Run 1: seed for ~1.8s out of a 3.0s limit, flush to disk, and drop Seeding (simulating a restart).
    {
        let seeding = Seeding::new(engine.clone(), data.path());
        seeding.set_defaults(Overrides { ratio: Some(1.5), time_minutes: Some(0.05) });
        seeding.tick().await;
        tokio::time::sleep(Duration::from_millis(1800)).await;
        seeding.tick().await;
        seeding.flush();
        assert!(seeding.is_seeding(&engine.view(id, false).unwrap()), "not yet at 3.0s");
    }

    // Run 2: reload from seeding.json — another 1.6s should cross 3.0s cumulatively (without needing a full 3.0s).
    {
        let seeding = Seeding::new(engine.clone(), data.path());
        seeding.tick().await;
        tokio::time::sleep(Duration::from_millis(1600)).await;
        seeding.tick().await;
        let v = engine.view(id, false).unwrap();
        assert_eq!(v.state, "paused", "cumulative seeding time across restarts should pause it");
        assert!(!seeding.is_seeding(&v));
    }

    // Pre-populate uploaded bytes just below ratio 1.0 (as if uploaded in a prior run), then verify ratio survives restart.
    let saved_json = serde_json::json!({
        "defaults": { "ratio": 1.0, "time_minutes": null },
        "per": {},
        "stopped": [],
        "uploaded": { hash.clone(): total },
        "seeded_secs": {}
    });
    std::fs::write(data.path().join("seeding.json"), serde_json::to_vec_pretty(&saved_json).unwrap()).unwrap();
    engine.start_torrent(id).await.unwrap();
    assert!(wait_for(20, || engine.view(id, false).is_some_and(|v| v.state == "live")).await);

    let seeding = Seeding::new(engine.clone(), data.path());
    assert_eq!(seeding.uploaded(&hash, 0), total);
    seeding.tick().await;
    let v = engine.view(id, false).unwrap();
    assert_eq!(v.state, "paused", "persisted uploaded bytes should trigger ratio limit after restart");
    assert!(!seeding.is_seeding(&v));

    // Explicit resume gives a fresh turn and clears persisted counters.
    seeding.resume(&hash);
    assert_eq!(seeding.uploaded(&hash, 0), 0);
    engine.start_torrent(id).await.unwrap();
    assert!(wait_for(20, || engine.view(id, false).is_some_and(|v| v.state == "live")).await);
    seeding.tick().await;
    assert!(seeding.is_seeding(&engine.view(id, false).unwrap()));

    engine.shutdown().await;
}

/// Another file chosen after the limit ended the seeding: when that one is there too, the seeding begins anew instead of ending at once.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn more_files_chosen_after_the_limit_begin_a_new_turn() {
    let _g = engine_lock().await;
    let sw = Swarm::start(&[MIB, MIB]).await;
    let data = tempfile::tempdir().unwrap();
    let engine = disk_engine(data.path()).await;
    let options = AddTorrentOptions { initial_peers: Some(vec![sw.seeder_addr]), disable_trackers: true, overwrite: true, only_files: Some(vec![0]), ..Default::default() };
    let h = engine.session.add_torrent(AddTorrent::from_bytes(sw.torrent_bytes.clone()), Some(options)).await.unwrap().into_handle().unwrap();
    let id = h.id();
    assert!(wait_for(60, || engine.view(id, false).is_some_and(|v| v.finished && v.state == "live")).await, "the first file is there");
    let hash = engine.view(id, false).unwrap().info_hash;

    // (what an earlier run had uploaded, below the ratio)
    let before = serde_json::json!({ "defaults": { "ratio": 0.0, "time_minutes": 0.01 }, "uploaded": { hash.clone(): 1000 } });
    std::fs::write(data.path().join("seeding.json"), before.to_string()).unwrap();
    let seeding = Seeding::new(engine.clone(), data.path());
    seeding.tick().await;
    tokio::time::sleep(Duration::from_millis(900)).await;
    seeding.tick().await;
    let kept = || serde_json::from_slice::<serde_json::Value>(&std::fs::read(data.path().join("seeding.json")).unwrap()).unwrap();
    assert_eq!(kept()["stopped"][0], hash.as_str(), "the time limit ended it");
    assert!(kept()["seeded_secs"][&hash].as_f64().unwrap() > 0.5);

    engine.select_files(id, &[0, 1], true).await.unwrap();
    assert!(wait_for(20, || engine.view(id, false).is_some_and(|v| !v.finished)).await);
    seeding.tick().await;
    assert!(kept()["stopped"].as_array().unwrap().is_empty());
    assert!(kept()["seeded_secs"][&hash].is_null(), "the time of the turn before does not count");
    assert!(kept()["uploaded"][&hash].is_null(), "nor what it had uploaded");
    engine.shutdown().await;
}
