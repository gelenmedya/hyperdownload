//! hyperdownload, the download manager add-on of rustyfiles.
//!
//!   hyperdownload serve [--data <folder>] [--downloads <folder>]
//!       The program rustyfiles starts: a local server on 127.0.0.1 (a free port) with the aria2-compatible JSON-RPC at `/jsonrpc`
//!       and the torrent engine's streams under `/api/...`. Its port and its secret are written to `<data>\rpc.json`.
//!   hyperdownload get <url> [folder]          one download on the command line (to try the engine)
//!   hyperdownload continue <file.hdpart.json> goes on with one
//!   hyperdownload <file.torrent | magnet:...> adds it to the running program (what "Open with" and magnet links run)
//!   hyperdownload --register / --unregister   the browser host, "Open with" for .torrent and the magnet: link, for this user
//!
//! A GUI-subsystem program: started by the shell, the browser or rustyfiles it opens no console window. From a terminal it joins
//! that terminal's console (see `console`), so the command line works as before.
#![windows_subsystem = "windows"]

mod console;
mod host;
mod hub;
mod launch;
#[cfg(any(windows, test))]
mod notify;
#[cfg(windows)]
mod tray;
#[cfg(windows)]
mod win {
    pub mod activator;
    pub mod toast;
}
mod options;
mod player_routes;
mod players;
mod register;
mod rpc;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::extract::{Request as HttpRequest, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use hd_engine::{Download, Phase, Request};
use hd_torrent::engine::{Engine, EngineConfig, StorageMode};

use crate::hub::Hub;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    // the browser's host talks over its own pipes; everything else may print, and needs the terminal it was started from
    if host::is_native_host(&args) {
        host::run();
        return;
    }
    let has_console = console::attach();
    match args.first().map(String::as_str) {
        Some("serve") => serve(&args[1..]),
        Some("--startup") => {
            // A browser or rustyfiles may already have started this session.
            let _ = host::connect(&host::places());
        }
        Some("--register") => match register::register() {
            Ok(r) => {
                println!("registered for Chrome, Edge, Brave, Chromium and Firefox: {}", r.manifest.display());
                println!("listed in Open with for .torrent files and in Settings > Default apps");
                println!("{}", if r.magnet { "handles magnet: links (nothing else did)" } else { "magnet: links are left to the program that handles them now" });
            }
            Err(e) => {
                console::fail(has_console, &format!("not registered: {e}"));
                std::process::exit(1);
            }
        },
        #[cfg(windows)]
        Some(win::activator::ARG) => {
            if let Some(action) = win::activator::receive(Duration::from_secs(10)) {
                win::toast::activate(&action);
            }
        }
        Some("--unregister" | "--uninstall") => {
            register::unregister();
            println!("unregistered");
        }
        Some(_) if !launch::targets(&args).is_empty() => std::process::exit(launch::run(&args, has_console)),
        Some("get") if args.len() >= 2 => {
            let dir = args.get(2).map(PathBuf::from).unwrap_or_else(|| std::env::current_dir().unwrap_or_default());
            follow(Download::start(Request { url: args[1].clone(), dir, ..Default::default() }));
        }
        Some("continue") if args.len() >= 2 => match Download::continue_from(std::path::Path::new(&args[1]), Request::default()) {
            Ok(d) => follow(d),
            Err(e) => {
                eprintln!("{}: {e}", args[1]);
                std::process::exit(2);
            }
        },
        _ => {
            console::fail(has_console, "hyperdownload serve [--data <folder>] [--downloads <folder>]\nhyperdownload get <url> [folder]\nhyperdownload continue <file.hdpart.json>\nhyperdownload <file.torrent | magnet:...>\nhyperdownload --register | --unregister\n\nhyperdownload is the download manager add-on of rustyfiles.");
            std::process::exit(2);
        }
    }
}

/// The value after `--name` among the arguments.
fn arg_value(args: &[String], name: &str) -> Option<String> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned()
}

fn serve(args: &[String]) {
    let places = host::places();
    let data = arg_value(args, "--data").map(PathBuf::from).unwrap_or(places.data);
    let downloads = arg_value(args, "--downloads").map(PathBuf::from).unwrap_or(places.downloads);
    let options = options::Options::read(&data);
    if let Err(e) = hub::ensure_dir(&data) {
        eprintln!("{}: {e}", data.display());
        std::process::exit(1);
    }
    // Two engines on one data folder write over each other's lists and torrent session. One that finds another there ends; whoever
    // started it finds the other by its `rpc.json`, which that one writes again when it was removed (below).
    let Some(_lock) = only_one(&data, Duration::from_secs(5)) else {
        eprintln!("another hyperdownload is running with {}", data.display());
        return;
    };
    let rt = tokio::runtime::Runtime::new().expect("tokio");
    rt.block_on(async move {
        let engine = match Engine::start(
            EngineConfig {
                data_dir: data.join("torrent"),
                default_download_dir: downloads.clone(),
                storage: StorageMode::Disk,
                listen_port: options.port(),
                enable_dht: options.flag("enable-dht", true),
                enable_lpd: options.flag("bt-enable-lpd", true),
                enable_listen: options.flag("hd-bt-listen", true),
                enable_upnp: options.flag("hd-enable-upnp", true),
                proxy_mode: options.torrent_proxy_mode(),
                proxy_url: options.torrent_proxy_url(),
            },
            Arc::new(|_| {}),
        )
        .await
        {
            Ok(e) => e,
            Err(e) => {
                eprintln!("the torrent engine did not start: {e:#}");
                std::process::exit(1);
            }
        };
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.expect("a local port");
        let port = listener.local_addr().expect("its port").port();
        let _ = engine.port.set(port);
        let hub = Arc::new(Hub::new(secret(), data.clone(), downloads, engine.clone()));
        write_rpc_file(&data, port, &hub.token);
        // finished torrents keep seeding until their ratio or time limit
        hub.seeding.spawn();
        hub.spawn_queue();
        #[cfg(windows)]
        notify::spawn(hub.clone());

        // the list on the disk follows the downloads while they run
        let saver = hub.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(5)).await;
                saver.save();
                // (removed by a program that took this one for dead: it was only busy)
                if !saver.data.join("rpc.json").exists() {
                    write_rpc_file(&saver.data, port, &saver.token);
                }
            }
        });

        let app = Router::new()
            .route("/jsonrpc", post(jsonrpc))
            // A 64 MiB torrent crosses the RPC boundary as base64.
            .layer(axum::extract::DefaultBodyLimit::max(86 << 20))
            .with_state(hub.clone())
            .merge(hd_torrent::server::router(engine))
            .merge(player_routes::routes(hub.clone()))
            .layer(middleware::from_fn_with_state((hub.clone(), port), guard));
        eprintln!("hyperdownload {} on 127.0.0.1:{port}", env!("CARGO_PKG_VERSION"));
        if let Err(e) = axum::serve(listener, app).await {
            eprintln!("the server stopped: {e}");
        }
    });
}

/// The lock on the data folder, held for as long as the file is open; none when another engine has it. One that is just ending gets
/// `patience` to let it go. Where the file can't be made or locked at all, the engine runs without.
fn only_one(data: &std::path::Path, patience: Duration) -> Option<Option<std::fs::File>> {
    let Ok(file) = std::fs::OpenOptions::new().create(true).write(true).truncate(false).open(data.join("engine.lock")) else { return Some(None) };
    let until = std::time::Instant::now() + patience;
    loop {
        match file.try_lock() {
            Ok(()) => return Some(Some(file)),
            Err(std::fs::TryLockError::Error(_)) => return Some(None),
            Err(std::fs::TryLockError::WouldBlock) if std::time::Instant::now() >= until => return None,
            Err(std::fs::TryLockError::WouldBlock) => std::thread::sleep(Duration::from_millis(100)),
        }
    }
}

/// 32 random bytes as hex: the secret every request carries.
fn secret() -> String {
    let mut b = [0u8; 32];
    getrandom::fill(&mut b).expect("random bytes");
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// `<data>\rpc.json`: where rustyfiles finds the program (in the user's own local app data, which other users cannot read).
fn write_rpc_file(data: &std::path::Path, port: u16, token: &str) {
    let v = serde_json::json!({ "port": port, "token": token, "pid": std::process::id(), "version": env!("CARGO_PKG_VERSION") });
    let tmp = data.join("rpc.json.tmp");
    if std::fs::write(&tmp, serde_json::to_vec_pretty(&v).unwrap_or_default()).is_ok() {
        let _ = std::fs::rename(&tmp, data.join("rpc.json"));
    }
}

/// Ends the program cleanly: the lists written, the torrents paused, `rpc.json` removed.
pub async fn shutdown(hub: &Hub) {
    let _guard = hub.admission.lock().await;
    hub.save();
    for job in hub.http_jobs() {
        job.download.pause();
    }
    hub.torrent.shutdown().await;
    // (each writes how far it is as it stops: ended before that, the last seconds were fetched again)
    let until = std::time::Instant::now() + Duration::from_secs(3);
    while std::time::Instant::now() < until && hub.http_jobs().iter().any(|j| matches!(j.download.phase(), Phase::Starting | Phase::Running)) {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    #[cfg(windows)]
    tray::remove();
    let _ = std::fs::remove_file(hub.data.join("rpc.json"));
    std::process::exit(0);
}

async fn guard(State((hub, port)): State<(Arc<Hub>, u16)>, req: HttpRequest, next: Next) -> Response {
    if let Err(status) = check_request(&req, port, &hub.token) {
        let media = status == StatusCode::UNAUTHORIZED && matches!(req.method().as_str(), "GET" | "HEAD")
            && hub.links.token(&hub, req.uri().path()).is_some_and(|key| token_given(req.headers(), req.uri().query(), &key));
        if !media { return status.into_response(); }
    }
    next.run(req).await
}

// Check the listener's address independently of Host. The player's WebView sends Origin on POST,
// while native clients usually omit it. Neither gets to skip the token.
fn check_request(req: &HttpRequest, port: u16, token: &str) -> Result<(), StatusCode> {
    let headers = req.headers();
    let address = format!("127.0.0.1:{port}");
    let mut hosts = headers.get_all(header::HOST).iter();
    let host_ok = hosts.next().and_then(|h| h.to_str().ok()).is_some_and(|h| h == address || h == format!("localhost:{port}"));
    if !host_ok || hosts.next().is_some() {
        return Err(StatusCode::FORBIDDEN);
    }
    let mut origins = headers.get_all(header::ORIGIN).iter();
    if let Some(origin) = origins.next() {
        if origin.as_bytes() != format!("http://{address}").as_bytes() || origins.next().is_some() {
            return Err(StatusCode::FORBIDDEN);
        }
    }
    // JSON-RPC checks the first parameter of each call, including calls in a batch.
    if req.uri().path() != "/jsonrpc" && !token_given(headers, req.uri().query(), token) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    Ok(())
}

fn token_given(headers: &HeaderMap, query: Option<&str>, token: &str) -> bool {
    let in_header = headers.get("x-hd-token").and_then(|v| v.to_str().ok()) == Some(token);
    let in_query = query.is_some_and(|q| q.split('&').any(|kv| kv.strip_prefix("token=") == Some(token)));
    in_header || in_query
}

#[cfg(test)]
mod lock_tests {
    use super::*;

    #[test]
    fn one_engine_for_a_data_folder_and_the_next_once_it_ended() {
        let data = tempfile::tempdir().unwrap();
        let first = only_one(data.path(), Duration::ZERO).expect("free");
        assert!(first.is_some());
        assert!(only_one(data.path(), Duration::from_millis(150)).is_none(), "taken");
        drop(first);
        assert!(only_one(data.path(), Duration::ZERO).is_some_and(|l| l.is_some()), "free again");
    }
}

#[cfg(test)]
mod guard_tests {
    use super::*;
    use axum::body::Body;

    const OWN: &str = "http://127.0.0.1:4711";

    fn post() -> axum::http::request::Builder {
        axum::http::Request::post("/api/torrents/1/position").header(header::HOST, "127.0.0.1:4711")
    }

    #[test]
    fn the_player_and_native_clients_need_the_token() {
        let player = post().header(header::ORIGIN, OWN).header("x-hd-token", "secret").body(Body::empty()).unwrap();
        assert_eq!(check_request(&player, 4711, "secret"), Ok(()));
        let native = post().uri("/api/state?token=secret").body(Body::empty()).unwrap();
        assert_eq!(check_request(&native, 4711, "secret"), Ok(()));
        let missing = post().header(header::ORIGIN, OWN).body(Body::empty()).unwrap();
        assert_eq!(check_request(&missing, 4711, "secret"), Err(StatusCode::UNAUTHORIZED));
        assert_eq!(check_request(&player, 4711, "different"), Err(StatusCode::UNAUTHORIZED));
    }

    #[test]
    fn only_the_listener_origin_is_allowed_even_with_the_token() {
        for origin in ["http://127.0.0.1:4712", "http://localhost:4711", "https://127.0.0.1:4711", "https://example.org", "null"] {
            let req = post().header(header::ORIGIN, origin).header("x-hd-token", "secret").body(Body::empty()).unwrap();
            assert_eq!(check_request(&req, 4711, "secret"), Err(StatusCode::FORBIDDEN), "{origin}");
        }
        let duplicate = post().header(header::ORIGIN, OWN).header(header::ORIGIN, OWN).header("x-hd-token", "secret").body(Body::empty()).unwrap();
        assert_eq!(check_request(&duplicate, 4711, "secret"), Err(StatusCode::FORBIDDEN));
        let wrong_host = axum::http::Request::post("/jsonrpc").header(header::HOST, "example.org:4711").header(header::ORIGIN, OWN).body(Body::empty()).unwrap();
        assert_eq!(check_request(&wrong_host, 4711, "secret"), Err(StatusCode::FORBIDDEN));
    }
}

async fn jsonrpc(State(hub): State<Arc<Hub>>, body: bytes::Bytes) -> Response {
    match serde_json::from_slice::<serde_json::Value>(&body) {
        Ok(v) => axum::Json(rpc::handle(&hub, v).await).into_response(),
        Err(e) => axum::Json(serde_json::json!({ "jsonrpc": "2.0", "id": null, "error": { "code": -32700, "message": format!("Parse error: {e}") } })).into_response(),
    }
}

/// The command line's download: its progress on one line until it ends.
fn follow(download: Download) {
    loop {
        let s = download.status();
        match &s.phase {
            Phase::Done(path) => {
                println!("\ndone: {}", path.display());
                return;
            }
            Phase::Failed(e) => {
                eprintln!("\nfailed: {e}");
                std::process::exit(1);
            }
            Phase::Paused | Phase::Cancelled => return,
            _ => {
                let total = s.total.map(|t| format!("{:.1} MB", t as f64 / 1e6)).unwrap_or_else(|| "?".into());
                eprint!("\r{} {:.1} MB / {total} · {:.1} MB/s · {} connections   ", s.name.as_deref().unwrap_or("…"), s.done as f64 / 1e6, s.speed as f64 / 1e6, s.connections);
            }
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}
