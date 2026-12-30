//! Removing a torrent with its files: only its own files go, whatever else is in the folder.

mod support;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use hd_torrent::engine::{AddOptions, AddSource, Engine, EngineConfig, StorageMode};
use support::*;

async fn disk_engine(data: &Path) -> Arc<Engine> {
    let cfg = EngineConfig { data_dir: data.join("data"), default_download_dir: data.join("downloads"), storage: StorageMode::Disk, listen_port: 0, ..Default::default() };
    Engine::start(cfg, Arc::new(|_| {})).await.expect("engine start")
}

async fn add(engine: &Arc<Engine>, sw: &Swarm, dir: &Path, files: &[usize]) -> usize {
    let options = AddOptions { dir: Some(dir.to_path_buf()), files: Some(files.to_vec()), ..Default::default() };
    let key = engine.add_with(AddSource::Bytes { name: "t".into(), data: sw.torrent_bytes.clone() }, options);
    assert!(wait_for(30, || engine.resolved(key).is_some()).await, "{:?}", engine.pending().first().and_then(|p| p.error.clone()));
    let id = engine.resolved(key).unwrap();
    engine.handle(id).unwrap().wait_until_initialized().await.unwrap();
    id
}

fn paths(engine: &Arc<Engine>, id: usize) -> (PathBuf, Vec<PathBuf>) {
    let v = engine.view(id, true).unwrap();
    (PathBuf::from(&v.output_folder), (0..v.file_count).map(|f| engine.file_path(id, f).unwrap()).collect())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn only_the_torrents_own_files_are_deleted() {
    let _g = engine_lock().await;
    // (sizes of its own: an engine of another test with the same files would be found on the local network)
    let sw = Swarm::start(&[MIB + 177, MIB + 178, MIB + 179]).await;
    let data = tempfile::tempdir().unwrap();
    let engine = disk_engine(data.path()).await;
    let save = data.path().join("save");

    // where the files will be: found out by adding it once and taking it off again
    let id = add(&engine, &sw, &save, &[0]).await;
    let (root, files) = paths(&engine, id);
    engine.remove(id, true).await.unwrap();
    assert!(!root.exists(), "the torrent's own folder goes when it is empty");
    assert!(save.is_dir(), "the folder it was saved in stays");

    // a file of the user's with the name of one that is not chosen, another file, and an empty folder
    std::fs::create_dir_all(root.join("mine")).unwrap();
    std::fs::create_dir_all(save.join("empty")).unwrap();
    std::fs::write(&files[2], b"the user's own").unwrap();
    std::fs::write(root.join("notes.txt"), b"notes").unwrap();
    let id = add(&engine, &sw, &save, &[0]).await;
    assert!(files[1].exists(), "the engine makes a file for each");
    engine.remove(id, true).await.unwrap();
    assert!(!files[0].exists(), "the chosen file goes");
    assert!(!files[1].exists(), "and what the engine made for another");
    assert!(files[2].exists(), "a file that was there and was not chosen stays");
    assert_eq!(std::fs::read(root.join("notes.txt")).unwrap(), b"notes");
    assert!(root.join("mine").is_dir() && save.join("empty").is_dir(), "other empty folders stay");

    // without files: everything stays
    let id = add(&engine, &sw, &save, &[0]).await;
    engine.remove(id, false).await.unwrap();
    assert!(files[0].exists() && files[1].exists());
    engine.shutdown().await;
}

#[cfg(windows)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_folder_that_leads_elsewhere_is_not_followed() {
    let _g = engine_lock().await;
    let sw = Swarm::start(&[MIB + 277, MIB + 278]).await;
    let data = tempfile::tempdir().unwrap();
    let engine = disk_engine(data.path()).await;
    let save = data.path().join("save");
    let id = add(&engine, &sw, &save, &[0, 1]).await;
    let (root, files) = paths(&engine, id);
    engine.pause_torrent(id).await.unwrap();

    // the torrent's folder holds a junction where a file was: what is behind it is not the torrent's
    let elsewhere = data.path().join("elsewhere");
    std::fs::create_dir_all(&elsewhere).unwrap();
    std::fs::write(elsewhere.join("keep.txt"), b"keep").unwrap();
    std::fs::remove_file(&files[1]).unwrap();
    let made = std::process::Command::new("cmd").args(["/c", "mklink", "/J"]).arg(&files[1]).arg(&elsewhere).output().unwrap();
    assert!(made.status.success(), "{made:?}");
    engine.remove(id, true).await.unwrap();
    assert!(!files[0].exists());
    assert_eq!(std::fs::read(elsewhere.join("keep.txt")).unwrap(), b"keep");
    assert!(root.exists());
    engine.shutdown().await;
}
