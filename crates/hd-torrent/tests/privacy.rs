#[path = "support/mod.rs"]
mod support;

use std::sync::Arc;

use hd_torrent::engine::{Engine, EngineConfig, StorageMode};
use librqbit::{AddTorrent, AddTorrentOptions};
use support::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn idle_startup_defers_dht_and_skips_dht_json() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = EngineConfig {
        data_dir: dir.path().to_path_buf(),
        default_download_dir: dir.path().join("dl"),
        storage: StorageMode::Disk,
        listen_port: 0,
        ..Default::default()
    };
    let engine = Engine::start(cfg, Arc::new(|_| {})).await.unwrap();
    assert!(engine.session.get_dht().is_none(), "DHT must stay deferred with 0 torrents");
    assert!(!dir.path().join("dht.json").exists(), "dht.json must not be created while idle");
    engine.shutdown().await;
    assert!(!dir.path().join("dht.json").exists(), "dht.json must not be written on idle shutdown");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn privacy_toggles_off_disable_listener_and_dht_even_on_add() {
    let _g = engine_lock().await;
    let sw = Swarm::start(&[MIB]).await;
    let dir = tempfile::tempdir().unwrap();
    let cfg = EngineConfig {
        data_dir: dir.path().to_path_buf(),
        default_download_dir: dir.path().join("dl"),
        storage: StorageMode::Disk,
        listen_port: 0,
        enable_dht: false,
        enable_lpd: false,
        enable_listen: false,
        enable_upnp: false,
        bind_interface: None,
    };
    let engine = Engine::start(cfg, Arc::new(|_| {})).await.unwrap();
    assert!(engine.session.listen_addr().is_none(), "listener must be off when enable_listen=false");
    assert!(engine.session.get_dht().is_none(), "DHT must be off when enable_dht=false");

    // Adding a trackerless magnet must fail cleanly and never initialize DHT or listener.
    let err = engine
        .session
        .add_torrent(
            AddTorrent::from_url("magnet:?xt=urn:btih:0000000000000000000000000000000000000001"),
            Some(AddTorrentOptions { paused: false, ..Default::default() }),
        )
        .await
        .err()
        .expect("trackerless magnet with DHT off must fail");
    assert!(format!("{err:#}").contains("no known way to resolve peers"), "unexpected error: {err:#}");
    assert!(engine.session.get_dht().is_none(), "DHT must stay off after magnet add");

    // Adding a .torrent file must also keep DHT and listener off.
    let added = engine
        .session
        .add_torrent(
            AddTorrent::from_bytes(sw.torrent_bytes.clone()),
            Some(AddTorrentOptions { paused: false, ..Default::default() }),
        )
        .await
        .unwrap();
    assert!(added.into_handle().is_some());
    assert!(engine.session.listen_addr().is_none(), "listener must stay off after torrent add");
    assert!(engine.session.get_dht().is_none(), "DHT must stay off after torrent add");
    assert!(!dir.path().join("dht.json").exists(), "dht.json must not exist when enable_dht=false");
    engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn lazy_dht_stays_off_while_paused_and_wakes_on_unpause() {
    let _g = engine_lock().await;
    let sw = Swarm::start(&[MIB]).await;
    let dir = tempfile::tempdir().unwrap();
    let cfg = EngineConfig {
        data_dir: dir.path().to_path_buf(),
        default_download_dir: dir.path().join("dl"),
        storage: StorageMode::Disk,
        listen_port: 0,
        ..Default::default()
    };
    let engine = Engine::start(cfg, Arc::new(|_| {})).await.unwrap();
    assert!(engine.session.get_dht().is_none(), "DHT must be None at 0-torrent startup");

    let handle = engine
        .session
        .add_torrent(
            AddTorrent::from_bytes(sw.torrent_bytes.clone()),
            Some(AddTorrentOptions { paused: true, ..Default::default() }),
        )
        .await
        .unwrap()
        .into_handle()
        .unwrap();
    assert!(engine.session.get_dht().is_none(), "DHT must stay None while only paused torrents exist");
    assert!(!dir.path().join("dht.json").exists(), "dht.json must not exist while only paused");

    engine.session.unpause(&handle).await.unwrap();
    assert!(engine.session.get_dht().is_some(), "DHT must wake up when a non-private torrent is unpaused");
    engine.shutdown().await;
}
