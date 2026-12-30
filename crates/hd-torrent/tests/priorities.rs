//! File priorities: a file that is to come first does, nothing else changes about the torrent, and it is remembered.

mod support;

use std::sync::Arc;
use std::time::Duration;

use hd_torrent::engine::{Engine, EngineConfig, StorageMode};
use support::*;

async fn disk_engine(data: &std::path::Path) -> Arc<Engine> {
    let cfg = EngineConfig { data_dir: data.to_path_buf(), default_download_dir: data.join("downloads"), storage: StorageMode::Disk, listen_port: 0, ..Default::default() };
    Engine::start(cfg, Arc::new(|_| {})).await.expect("engine start")
}

fn priorities(engine: &Engine, id: usize) -> Vec<u8> {
    engine.view(id, true).unwrap().files.unwrap().iter().map(|f| f.priority).collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_important_file_comes_first_and_the_torrent_is_not_done_with_it() {
    let _g = engine_lock().await;
    let sw = Swarm::start(&[3 * MIB, 3 * MIB, 3 * MIB]).await;
    let data = tempfile::tempdir().unwrap();
    let engine = disk_engine(data.path()).await;
    // slow enough to see the order
    engine.set_rates(MIB as u32, 0);
    let (id, _h) = sw.engine_add(&engine).await;
    engine.set_file_priorities(id, &[(2, 2)]).await.unwrap();
    assert_eq!(priorities(&engine, id), [1, 1, 2]);

    let mut seen = None;
    for _ in 0..600 {
        let v = engine.view(id, true).unwrap();
        let files = v.files.as_ref().unwrap();
        if files[2].progress == files[2].len {
            seen = Some((files[0].progress + files[1].progress, v.finished));
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let (others, finished) = seen.expect("the important file never finished");
    assert!(others < 4 * MIB, "the others had {others} bytes when the important file was done");
    assert!(!finished, "the torrent has more to download");
    engine.set_rates(0, 0);
    assert!(wait_for(60, || engine.view(id, false).is_some_and(|v| v.finished)).await, "the rest comes too");
    engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn priorities_are_remembered_and_checked() {
    let _g = engine_lock().await;
    let sw = Swarm::start(&[MIB, MIB, MIB]).await;
    let data = tempfile::tempdir().unwrap();
    let engine = disk_engine(data.path()).await;
    let (id, _h) = sw.engine_add(&engine).await;
    assert!(wait_for(60, || engine.view(id, false).is_some_and(|v| v.finished)).await);
    engine.pause_torrent(id).await.unwrap();
    engine.set_file_priorities(id, &[(0, 2), (1, 0)]).await.unwrap();
    assert_eq!(priorities(&engine, id), [2, 0, 1]);
    assert!(engine.set_file_priorities(id, &[(3, 1)]).await.is_err(), "no such file");
    assert!(engine.set_file_priorities(id, &[(0, 3)]).await.is_err(), "no such priority");
    assert!(engine.set_file_priorities(id, &[(0, 0), (2, 0)]).await.is_err(), "nothing left to download");
    assert_eq!(priorities(&engine, id), [2, 0, 1], "a refused change changes nothing");
    engine.shutdown().await;
    drop(engine);

    let engine = disk_engine(data.path()).await;
    assert!(wait_for(30, || engine.view(id, true).is_some_and(|v| v.state == "paused")).await);
    assert_eq!(priorities(&engine, id), [2, 0, 1], "after a restart");
    engine.select_files(id, &[1, 2], true).await.unwrap();
    engine.select_files(id, &[0, 1, 2], true).await.unwrap();
    assert_eq!(priorities(&engine, id), [1, 1, 1], "a file that was left out comes back as a normal one");
    engine.shutdown().await;
}
