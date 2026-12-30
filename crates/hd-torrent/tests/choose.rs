//! HyperDownload's file choice: a torrent with more than one file waits for the choice (also when its files are not videos), the
//! addition is followed to the torrent it became, and only the chosen file is downloaded.

mod support;

use std::sync::Arc;

use hd_torrent::engine::{AddOptions, AddSource, Engine, EngineConfig, StorageMode};
use support::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn suggested_files_can_be_accepted_after_metadata_without_another_prompt() {
    let _g = engine_lock().await;
    let sw = Swarm::start_video(&[MIB, MIB]).await;
    let data = tempfile::tempdir().unwrap();
    let dir = data.path().join("downloads");
    let e = Engine::start(EngineConfig {
        data_dir: data.path().to_owned(), default_download_dir: dir.clone(), storage: StorageMode::Disk, listen_port: 0,
        ..Default::default()
    }, Arc::new(|_| {})).await.unwrap();
    e.apply_preferences(false, false);
    let key = e.add_with(AddSource::Bytes { name: "movie.torrent".into(), data: sw.torrent_bytes.clone() },
        AddOptions { preview: true, ..Default::default() });
    assert!(wait_for(30, || e.preview(key).is_some_and(|p| p.choice.is_some())).await);
    e.accept(key, None, Some(AddOptions {
        dir: Some(dir.clone()), sort_by_kind: true, use_suggested: true, paused: true, ..Default::default()
    }), "").unwrap();
    assert!(wait_for(30, || e.resolved(key).is_some()).await);
    let view = e.view(e.resolved(key).unwrap(), false).unwrap();
    assert!(std::path::Path::new(&view.output_folder).starts_with(dir.join("Videos")));
    e.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn private_preview_can_be_discarded_or_claimed_later_and_added_paused() {
    let _g = engine_lock().await;
    let sw = Swarm::start(&[MIB]).await;
    let data = tempfile::tempdir().unwrap();
    let cfg = EngineConfig { data_dir: data.path().to_owned(), default_download_dir: data.path().join("dl"), storage: StorageMode::Disk, listen_port: 0, ..Default::default() };
    let e = Engine::start(cfg, Arc::new(|_| {})).await.unwrap();
    let preview = || e.add_with(AddSource::Bytes { name: "film.torrent".into(), data: sw.torrent_bytes.clone() },
        AddOptions { preview: true, ..Default::default() });
    let first = preview();
    assert!(wait_for(30, || e.preview(first).is_some_and(|p| p.choice.is_some())).await);
    assert!(e.pending().is_empty());
    assert!(e.list().is_empty());
    assert!(e.choose(first, vec![0]).is_err());
    e.discard_preview(first);
    assert!(e.preview(first).is_none());

    let key = preview();
    let dir = data.path().join("chosen");
    let options = AddOptions { dir: Some(dir.clone()), paused: true, ask: true, ..Default::default() };
    e.accept(key, None, Some(options), "").unwrap();
    assert!(wait_for(30, || e.pending().iter().any(|p| p.key == key && p.choice.is_some())).await);
    assert!(e.claim_choice(key, "one", false));
    assert!(!e.claim_choice(key, "two", false));
    assert!(e.choose(key, vec![0]).is_err());
    assert!(e.claim_choice(key, "one", true));
    assert!(e.claim_choice(key, "two", false));
    assert!(e.accept(key, Some(vec![10]), None, "two").is_err());
    e.accept(key, Some(vec![0]), None, "two").unwrap();
    assert!(wait_for(30, || e.resolved(key).and_then(|id| e.view(id, false)).is_some_and(|v| v.state == "paused")).await);
    let view = e.view(e.resolved(key).unwrap(), false).unwrap();
    assert!(std::path::Path::new(&view.output_folder).starts_with(dir));
    assert!(e.resolved(first).is_none());
    e.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_torrent_of_two_files_waits_for_the_choice_and_downloads_only_the_chosen_one() {
    let _g = engine_lock().await;
    let files = vec![("a.bin".to_string(), random_bytes(3 * MIB, 1)), ("b.bin".to_string(), random_bytes(2 * MIB, 2))];
    let sw = Swarm::start_named(&files).await;
    let data = tempfile::tempdir().unwrap();
    let cfg = EngineConfig { data_dir: data.path().to_path_buf(), default_download_dir: data.path().join("dl"), storage: StorageMode::Disk, listen_port: 0, ..Default::default() };
    let e: Arc<Engine> = Engine::start(cfg, Arc::new(|_| {})).await.expect("engine");
    e.set_ask_files(true).unwrap();
    e.set_ask_all_files(true).unwrap();

    let key = e.add(AddSource::Bytes { name: "t.torrent".into(), data: sw.torrent_bytes.clone() });
    assert!(wait_for(30, || e.pending().iter().any(|p| p.key == key && p.choice.is_some())).await, "the file list waits for a choice");
    let choice = e.pending().into_iter().find(|p| p.key == key).unwrap().choice.unwrap();
    assert_eq!(choice.files.len(), 2);
    assert!(e.resolved(key).is_none(), "not a torrent yet");

    e.choose(key, vec![1]).unwrap();
    assert!(wait_for(30, || e.resolved(key).is_some()).await, "the addition became a torrent");
    let id = e.resolved(key).unwrap();
    let included: Vec<bool> = e.view(id, true).unwrap().files.unwrap().iter().map(|f| f.included).collect();
    assert_eq!(included, vec![false, true]);

    // a peer that has it all dials the engine (no trackers, no DHT in the test)
    let addr = e.session.listen_addr().expect("engine listens");
    let _seed = sw.add_seeder_dialing(std::net::SocketAddr::from(([127, 0, 0, 1], addr.port()))).await;
    let want = files[1].1.len() as u64;
    assert!(
        wait_for(90, || e.view(id, true).and_then(|v| v.files).is_some_and(|f| f[1].progress == want)).await,
        "the chosen file came"
    );
    let v = e.view(id, true).unwrap();
    let dir = std::path::PathBuf::from(&v.output_folder);
    assert_eq!(std::fs::read(dir.join("b.bin")).unwrap(), files[1].1);
    let a_len = std::fs::metadata(dir.join("a.bin")).map(|m| m.len()).unwrap_or(0);
    assert!(a_len == 0 || v.files.unwrap()[0].progress < files[0].1.len() as u64, "the file not chosen was not downloaded");
    e.shutdown().await;
}

/// Several torrents that are opened together all arrive: two at the same moment got the same number, and one of them was gone.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn torrents_added_at_the_same_moment_all_arrive() {
    let _g = engine_lock().await;
    let data = tempfile::tempdir().unwrap();
    let cfg = EngineConfig { data_dir: data.path().join("data"), default_download_dir: data.path().join("dl"), storage: StorageMode::Disk, listen_port: 0, ..Default::default() };
    let e = Engine::start(cfg, Arc::new(|_| {})).await.unwrap();
    e.apply_preferences(false, false);
    let keys: Vec<(String, u64)> = (0..12)
        .map(|n| {
            let name = format!("f{n:02}.bin");
            let mut file = format!("d4:infod6:lengthi1000e4:name{}:{name}12:piece lengthi16384e6:pieces20:", name.len()).into_bytes();
            file.extend([n as u8; 20]);
            file.extend(b"ee");
            let options = AddOptions { paused: true, ..Default::default() };
            (name, e.add_with(AddSource::Bytes { name: "t.torrent".into(), data: file.into() }, options))
        })
        .collect();
    assert!(wait_for(30, || keys.iter().all(|(_, k)| e.resolved(*k).is_some())).await);
    for (name, key) in &keys {
        assert_eq!(&e.view(e.resolved(*key).unwrap(), false).unwrap().name, name, "taken for another one");
    }
    assert_eq!(e.list().len(), keys.len());
    e.shutdown().await;
}
