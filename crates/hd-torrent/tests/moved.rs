//! A seeding torrent whose files were moved: taken off the list, its files put elsewhere, and added again with the new folder. It
//! seeds from there and fetches nothing again. (This is what "Move to…" in rustyfiles does.)

mod support;

use std::sync::Arc;

use hd_torrent::engine::{AddOptions, AddSource, Engine, EngineConfig, StorageMode};
use support::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_moved_torrent_seeds_from_its_new_folder_without_downloading_again() {
    let _g = engine_lock().await;
    // (sizes of its own: an engine of another test with the same files would be found on the local network)
    let sw = Swarm::start(&[MIB + 77, MIB + 78, MIB + 79]).await;
    let data = tempfile::tempdir().unwrap();
    let cfg = EngineConfig { data_dir: data.path().join("data"), default_download_dir: data.path().join("downloads"), storage: StorageMode::Disk, listen_port: 0, enable_dht: false, enable_lpd: false, enable_listen: true, enable_upnp: false, bind_interface: None };
    let engine = Engine::start(cfg, Arc::new(|_| {})).await.expect("engine start");
    let (id, _h) = sw.engine_add(&engine).await;
    engine.select_files(id, &[0, 2], true).await.unwrap();
    assert!(wait_for(60, || engine.view(id, false).is_some_and(|v| v.finished && v.state == "live")).await);
    let old = std::path::PathBuf::from(engine.view(id, false).unwrap().output_folder);
    let torrent = sw.torrent_bytes.clone();
    drop(_h);
    engine.remove(id, false).await.unwrap();
    // nobody else has the files from here on
    drop(sw);

    let elsewhere = data.path().join("elsewhere");
    std::fs::create_dir_all(&elsewhere).unwrap();
    let new = elsewhere.join(old.file_name().unwrap());
    std::fs::rename(&old, &new).expect("nothing holds the files any more");

    let options = AddOptions { dir: Some(elsewhere.clone()), files: Some(vec![0, 2]), ..Default::default() };
    let key = engine.add_with(AddSource::Bytes { name: "moved".into(), data: torrent }, options);
    assert!(wait_for(30, || engine.resolved(key).is_some()).await, "{:?}", engine.pending().first().and_then(|p| p.error.clone()));
    let id = engine.resolved(key).unwrap();
    assert!(wait_for(30, || engine.view(id, false).is_some_and(|v| v.finished && v.state == "live")).await, "it is not seeding again");
    let fetched = engine.handle(id).unwrap().stats().live.unwrap().snapshot.fetched_bytes;
    assert_eq!(fetched, 0, "it was downloaded again");
    let v = engine.view(id, true).unwrap();
    assert_eq!(std::path::PathBuf::from(&v.output_folder), new);
    assert_eq!(v.files.unwrap().iter().map(|f| f.included).collect::<Vec<_>>(), [true, false, true], "the file that was not wanted stays that way");
    assert!(!old.exists(), "nothing was made in the old folder");
    engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_addition_that_names_no_file_of_the_torrent_says_so() {
    let _g = engine_lock().await;
    let sw = Swarm::start(&[MIB, MIB]).await;
    let data = tempfile::tempdir().unwrap();
    let engine = sw.window_engine(data.path()).await;
    let options = AddOptions { files: Some(vec![7]), ..Default::default() };
    engine.add_with(AddSource::Bytes { name: "x".into(), data: sw.torrent_bytes.clone() }, options);
    assert!(wait_for(30, || engine.pending().iter().any(|p| p.error.as_deref().is_some_and(|e| e.contains("chosen files")))).await);
    engine.shutdown().await;
}
