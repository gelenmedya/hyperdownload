use std::sync::Arc;
use std::time::Duration;

use hd_torrent::engine::{AddOptions, AddSource, Engine, EngineConfig, StorageMode};

fn loopback_name() -> String {
    "Loopback Pseudo-Interface 1".to_string()
}

fn test_config(dir: &std::path::Path, bind_interface: Option<String>) -> EngineConfig {
    EngineConfig {
        data_dir: dir.join("torrent"),
        default_download_dir: dir.join("downloads"),
        storage: StorageMode::Disk,
        listen_port: 0,
        enable_dht: false,
        enable_lpd: false,
        enable_listen: false,
        enable_upnp: false,
        bind_interface,
    }
}

#[cfg(windows)]
#[tokio::test]
async fn windows_bind_device_resolves_loopback_and_rejects_bogus() {
    use librqbit_dualstack_sockets::{BindDevice, ConnectOpts, tcp_connect};

    assert!(BindDevice::new_from_name("").is_err());
    assert!(BindDevice::new_from_name("   ").is_err());
    assert!(BindDevice::new_from_name("NonExistentAdapter_XYZ_99999").is_err());

    let name = loopback_name();
    let bd = BindDevice::new_from_name(&name).expect("loopback adapter should resolve");
    assert!(bd.index().get() > 0);
    assert!(
        bd.ipv4_addr().is_some() || bd.ipv6_addr().is_some(),
        "loopback adapter should expose an IP address"
    );

    let bd_lower = BindDevice::new_from_name(&name.to_lowercase())
        .expect("case-insensitive adapter lookup should succeed");
    assert_eq!(bd.index(), bd_lower.index());

    // Connecting to a local loopback listener with BindDevice succeeds.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let stream = tokio::time::timeout(
        Duration::from_secs(2),
        tcp_connect(
            addr,
            ConnectOpts {
                bind_device: Some(&bd),
                ..Default::default()
            },
        ),
    )
    .await
    .expect("loopback connect timed out")
    .expect("loopback connect with BindDevice should succeed");
    drop(stream);
}

#[tokio::test]
async fn engine_fails_closed_when_bind_interface_missing() {
    let dir = tempfile::tempdir().unwrap();
    let missing = "NonExistentAdapter_XYZ_99999".to_string();
    let engine = Engine::start(test_config(dir.path(), Some(missing.clone())), Arc::new(|_| {}))
        .await
        .expect("engine startup must stay alive even when bind interface is missing");

    let status = engine.bind_status();
    assert_eq!(status.state, "blocked");
    assert_eq!(status.interface, missing);
    assert!(!status.restart_needed);
    let err = status.error.expect("blocked status must explain why");
    assert!(err.contains(&missing), "error should name missing interface: {err}");
    assert!(engine.bind_blocked_message().is_some());

    // Adding a torrent while blocked must fail without inserting it into the session.
    let key = engine.add_with(
        AddSource::Url("magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567".into()),
        AddOptions::default(),
    );
    let mut failed_msg = None;
    for _ in 0..40 {
        if let Some(p) = engine.pending().into_iter().find(|p| p.key == key) {
            if p.error.is_some() {
                failed_msg = p.error;
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let failed_msg = failed_msg.expect("blocked add_with should record an error");
    assert!(
        failed_msg.contains(&missing) || failed_msg.to_lowercase().contains("interface"),
        "expected interface-blocked error, got: {failed_msg}"
    );
    assert_eq!(engine.session.with_torrents(|it| it.count()), 0);

    engine.shutdown().await;
}

#[tokio::test]
async fn engine_live_apply_missing_interface_fails_closed_and_clear_restores() {
    let dir = tempfile::tempdir().unwrap();
    let engine = Engine::start(test_config(dir.path(), None), Arc::new(|_| {}))
        .await
        .unwrap();

    assert_eq!(engine.bind_status().state, "unbound");
    assert!(!engine.bind_status().restart_needed);

    let blocked = engine
        .apply_bind_interface(Some("NonExistentAdapter_XYZ_99999".into()))
        .await;
    assert_eq!(blocked.state, "blocked");
    assert!(blocked.restart_needed);
    assert!(blocked.error.is_some());
    assert!(engine.bind_blocked_message().is_some());

    // Clearing back to unbound on an originally-unbound session clears the block.
    let cleared = engine.apply_bind_interface(None).await;
    assert_eq!(cleared.state, "unbound");
    assert!(!cleared.restart_needed);
    assert!(cleared.error.is_none());
    assert!(engine.bind_blocked_message().is_none());

    engine.shutdown().await;
}

#[cfg(windows)]
#[tokio::test]
async fn engine_starts_bound_to_loopback_and_blocks_on_interface_switch() {
    let dir = tempfile::tempdir().unwrap();
    let name = loopback_name();
    let engine = Engine::start(test_config(dir.path(), Some(name.clone())), Arc::new(|_| {}))
        .await
        .expect("engine should bind to loopback interface");

    let status = engine.bind_status();
    assert_eq!(status.state, "bound");
    assert_eq!(status.interface, name);
    assert!(status.error.is_none());
    assert!(!status.restart_needed);

    // Re-applying the same interface (case-insensitive) stays bound without restart.
    let same = engine.apply_bind_interface(Some(name.to_lowercase())).await;
    assert_eq!(same.state, "bound");
    assert!(!same.restart_needed);

    // Switching to another valid interface (or from unbound) must block until restart.
    let dir2 = tempfile::tempdir().unwrap();
    let unbound = Engine::start(test_config(dir2.path(), None), Arc::new(|_| {}))
        .await
        .unwrap();
    let switched = unbound.apply_bind_interface(Some(name)).await;
    assert_eq!(switched.state, "blocked");
    assert!(switched.restart_needed);
    assert!(switched.error.unwrap().to_lowercase().contains("restart"));

    engine.shutdown().await;
    unbound.shutdown().await;
}
