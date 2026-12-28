use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex};

use axum::{
    Json, Router,
    extract::{Path, State},
    http::{StatusCode, header},
    response::IntoResponse,
    routing::{get, post},
};
use hd_torrent::{history::write_atomic, media::{FileKind, kind_of}, server::{R, not_found}};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{hub::{self, Hub, Named}, players};

pub fn routes(hub: Arc<Hub>) -> Router {
    Router::new()
        .route("/player/", get(index))
        .route("/player/app.css", get(|| async { asset("text/css", include_str!("../../hd-window/player-web/app.css")) }))
        .route("/player/app.js", get(|| async { asset("text/javascript", include_str!("../../hd-window/player-web/app.js")) }))
        .route("/player/i18n.js", get(player_i18n))
        .route("/player/look", get(look))
        .route("/player/preferences", post(preference))
        .route("/player/passthrough", post(passthrough))
        .route("/player/session/{gid}/{number}", post(session))
        .route("/player/{id}/open-folder/{file}", post(open_folder))
        .route("/player/{id}/play-external/{file}", post(play_external))
        .with_state(hub)
}

async fn passthrough(State(hub): State<Arc<Hub>>, Json(on): Json<bool>) -> R<Json<Value>> {
    crate::rpc::dispatch(&hub, "aria2.changeGlobalOption", &[json!({"hd-passthrough": on})])
        .await.map_err(|(_, message)| message)?;
    Ok(Json(json!({"passthrough": hub.torrent.settings().passthrough})))
}

fn asset(mime: &'static str, body: &'static str) -> impl IntoResponse {
    ([(header::CONTENT_TYPE, mime), (header::CACHE_CONTROL, "no-store")], body)
}

async fn index(State(hub): State<Arc<Hub>>) -> impl IntoResponse {
    let mut page = include_str!("../../hd-window/player-web/index.html")
        .replace("__TOKEN__", &hub.token).replace("__LANG__", hd_i18n::language().tag());
    for label in ["Back to downloads", "Minimize", "Maximize or restore", "Close", "Media player", "Opening video…"] {
        page = page.replace(label, hd_i18n::tr(label));
    }
    ([
        ("content-type", "text/html; charset=utf-8"),
        ("cache-control", "no-store"),
        ("referrer-policy", "strict-origin"),
        ("content-security-policy", "default-src 'self'; style-src 'self' 'unsafe-inline'; frame-ancestors 'none'; base-uri 'none'; object-src 'none'; form-action 'none'"),
    ], page)
}

async fn player_i18n() -> impl IntoResponse {
    let messages: Value = serde_json::from_str(hd_i18n::catalog(hd_i18n::language())).expect("compiled translations");
    let payload = json!({"language": hd_i18n::language().tag(), "messages": messages});
    ([(header::CONTENT_TYPE, "text/javascript; charset=utf-8"), (header::CACHE_CONTROL, "no-store")],
        format!("window.HD_I18N = {payload};"))
}

async fn look() -> R<impl IntoResponse> {
    let value = tokio::task::spawn_blocking(|| {
        // (the window's order: rustyfiles' variable, the add-ons folder above the program, else the installed rustyfiles' one)
        let path = std::env::var_os("RUSTYFILES_LOOK").filter(|s| !s.is_empty()).map(std::path::PathBuf::from)
            .or_else(|| Some(std::env::current_exe().ok()?.ancestors().nth(3)?.to_path_buf().join("look.json")))
            .filter(|p| p.is_file())
            .or_else(|| Some(std::path::PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("rustyfiles-addons").join("look.json")))?;
        let v: Value = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
        (v["version"] == 1 && v["colors"].is_object()).then_some(v)
    }).await?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(value)))
}

// The loopback port changes at every start, so WebView storage cannot carry preferences across sessions.
type Preferences = BTreeMap<String, Value>;

fn preferences(hub: &Hub) -> Preferences {
    std::fs::read(hub.data.join("player.json")).ok()
        .and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

#[derive(Deserialize)]
struct Preference {
    key: String,
    value: Value,
}

async fn preference(State(hub): State<Arc<Hub>>, Json(p): Json<Preference>) -> R<StatusCode> {
    if p.key.len() > 512 || p.value.to_string().len() > 128 {
        return Ok(StatusCode::BAD_REQUEST);
    }
    tokio::task::spawn_blocking(move || -> anyhow::Result<()> {
        static WRITER: Mutex<()> = Mutex::new(());
        let _lock = WRITER.lock().unwrap();
        let mut all = preferences(&hub);
        all.insert(p.key, p.value);
        write_atomic(&hub.data.join("player.json"), &serde_json::to_vec(&all)?)?;
        Ok(())
    }).await??;
    Ok(StatusCode::NO_CONTENT)
}

// The clipboard and other programs only need one file. Keep the RPC secret out of both.
#[derive(Default)]
pub struct Links(Mutex<VecDeque<(String, String, String)>>);

impl Links {
    fn url(&self, hub: &Hub, hash: &str, id: usize, kind: &str, file: usize) -> String {
        let path = format!("/api/torrents/{id}/{kind}/{file}");
        let mut links = self.0.lock().unwrap();
        links.retain(|(p, h, _)| p != &path || h == hash);
        if !links.iter().any(|(p, _, _)| p == &path) {
            if links.len() >= 256 { links.pop_front(); }
            links.push_back((path.clone(), hash.into(), crate::secret()));
        }
        let token = &links.iter().find(|(p, _, _)| p == &path).unwrap().2;
        format!("{}{path}?token={token}", hub.torrent.base_url())
    }

    pub fn token(&self, hub: &Hub, path: &str) -> Option<String> {
        let id = path.strip_prefix("/api/torrents/")?.split('/').next()?.parse().ok()?;
        let (_, hash, token) = self.0.lock().unwrap().iter().find(|(p, _, _)| p == path)?.clone();
        (hub.torrent.handle(id).ok()?.info_hash().as_string() == hash).then_some(token)
    }
}

async fn session(State(hub): State<Arc<Hub>>, Path((gid, number)): Path<(String, usize)>) -> R<Json<Value>> {
    let e = &hub.torrent;
    let id = match hub::named(hub::gid_of(&gid).ok_or_else(not_found)?) {
        Named::Torrent(id) => id,
        Named::Adding(key) => e.resolved(key).ok_or_else(not_found)?,
        _ => return Err(not_found()),
    };
    let file = number.checked_sub(1).ok_or_else(not_found)?;
    let view = e.view(id, true).ok_or_else(not_found)?;
    let f = view.files.as_ref().and_then(|files| files.iter().find(|f| f.idx == file))
        .filter(|f| matches!(f.kind, FileKind::Video | FileKind::Audio)).ok_or_else(not_found)?;
    e.select_files(id, &[file], false).await?;
    if !(view.finished && f.included) && f.progress < f.len {
        hub.start_for_watch(id).await?;
    }
    let options = hub.options.export(json!({}));
    let remember = options["hd-remember-position"] == "true";
    let saved = remember.then(|| e.history.position(&view.info_hash, file));
    let link = hub.links.url(&hub, &view.info_hash, id, "stream", file);
    let (players, prefs) = tokio::task::spawn_blocking({
        let hub = hub.clone();
        move || (players::players(), preferences(&hub))
    }).await?;
    Ok(Json(json!({
        "torrent": view, "file": file, "link": link, "preferences": prefs,
        "position": saved, "players": players,
        "remember": remember, "player": options["hd-player"], "language": options["hd-subtitle-language"],
        "passthrough": e.settings().passthrough, "rust_audio": hd_torrent::audio::RUST_AUDIO_CODECS,
    })))
}

async fn open_folder(State(hub): State<Arc<Hub>>, Path((id, file)): Path<(usize, usize)>) -> R<StatusCode> {
    let path = hub.torrent.file_path(id, file).ok_or_else(not_found)?;
    tokio::task::spawn_blocking(move || {
        let mut cmd = std::process::Command::new("explorer.exe");
        if path.is_file() {
            cmd.arg(format!("/select,{}", path.display()));
        } else if let Some(dir) = path.parent() {
            cmd.arg(dir);
        }
        cmd.spawn()
    }).await??;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct ExternalPlay {
    player: String,
    sub: Option<usize>,
}

async fn play_external(State(hub): State<Arc<Hub>>, Path((id, file)): Path<(usize, usize)>, Json(b): Json<ExternalPlay>) -> R<StatusCode> {
    let e = &hub.torrent;
    let name = e.file_name(id, file).filter(|n| matches!(kind_of(n), FileKind::Video | FileKind::Audio)).ok_or_else(not_found)?;
    let hash = e.handle(id)?.info_hash().as_string();
    let sub = match b.sub {
        Some(s) => {
            e.file_name(id, s).filter(|n| kind_of(n) == FileKind::Subtitle).ok_or_else(not_found)?;
            Some(hub.links.url(&hub, &hash, id, "subtitle", s))
        }
        None => None,
    };
    e.select_files(id, &[file], false).await?;
    let url = hub.links.url(&hub, &hash, id, "stream", file);
    let pass = e.settings().passthrough;
    tokio::task::spawn_blocking(move || players::launch_player(&b.player, &url, &name, sub.as_deref(), pass)).await??;
    Ok(StatusCode::NO_CONTENT)
}
