//! The aria2-compatible RPC (https://aria2.github.io/manual/en/html/aria2c.html#rpc-interface): what rustyfiles (or any aria2
//! front end) speaks to the program. The first parameter of every call is `"token:<secret>"`. Numbers in answers are strings, as
//! aria2 sends them. HyperDownload's own calls start with `hd.`.

use std::path::PathBuf;
use std::sync::Arc;

use hd_engine::{Phase, Request};
use hd_torrent::engine::{AddSource, TorrentView};
use hd_torrent::seeding::Overrides;
use serde_json::{Value, json};

use crate::hub::{self, ADDING, Hub, Named, TORRENT, gid_of, gid_text};

pub(crate) type Fail = (i64, String);

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Client {
    Json,
    Xml,
}

fn bad(msg: impl Into<String>) -> Fail {
    (1, msg.into())
}

/// One request (or a batch: an array of them). `None` for a notification (no id).
pub async fn handle(hub: &Arc<Hub>, body: Value) -> Value {
    match body {
        Value::Array(calls) => {
            let mut out = Vec::new();
            for c in calls {
                out.push(one(hub, c).await);
            }
            Value::Array(out)
        }
        call => one(hub, call).await,
    }
}

async fn one(hub: &Arc<Hub>, mut request: Value) -> Value {
    let params = match request.get_mut("params").map(Value::take) {
        Some(Value::Array(params)) => params,
        _ => Vec::new(),
    };
    let id = &request["id"];
    let method = request["method"].as_str().unwrap_or_default();
    match call(hub, method, params, Client::Json).await {
        Ok(v) => json!({ "jsonrpc": "2.0", "id": id, "result": v }),
        Err((code, message)) => json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } }),
    }
}

pub(crate) async fn call(hub: &Arc<Hub>, method: &str, params: Vec<Value>, client: Client) -> Result<Value, Fail> {
    // the secret first; system.listMethods is answered without it, as aria2 does
    if method == "system.listMethods" {
        return Ok(json!(METHODS.iter().filter(|m| client == Client::Json || !m.starts_with("hd.")).collect::<Vec<_>>()));
    }
    let secret = params.first().and_then(Value::as_str).and_then(|t| t.strip_prefix("token:"));
    if !secret.is_some_and(|t| constant_time_eq(t.as_bytes(), hub.token.as_bytes())) {
        return Err(bad("Unauthorized"));
    }
    if client == Client::Xml && method.starts_with("hd.") {
        return Err(bad("No such method"));
    }
    dispatch(hub, method, &params[1..], client).await
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

const METHODS: &[&str] = &[
    "aria2.addUri",
    "aria2.addTorrent",
    "aria2.remove",
    "aria2.forceRemove",
    "aria2.pause",
    "aria2.forcePause",
    "aria2.unpause",
    "aria2.tellStatus",
    "aria2.getFiles",
    "aria2.tellActive",
    "aria2.tellWaiting",
    "aria2.tellStopped",
    "aria2.changeOption",
    "aria2.changeGlobalOption",
    "aria2.getOption",
    "aria2.getGlobalOption",
    "aria2.getGlobalStat",
    "aria2.removeDownloadResult",
    "aria2.getVersion",
    "aria2.shutdown",
    "aria2.forceShutdown",
    "system.listMethods",
    "hd.choices",
    "hd.choose",
    "hd.streamUrl",
];

fn param_gid(params: &[Value], i: usize) -> Result<u64, Fail> {
    params.get(i).and_then(Value::as_str).and_then(gid_of).ok_or_else(|| bad("a GID is needed"))
}

fn opt_str(options: &Value, key: &str) -> Option<String> {
    options.get(key).and_then(Value::as_str).map(str::to_string)
}

fn add_torrent(hub: &Hub, source: AddSource, options: &Value, client: Client) -> Result<Value, Fail> {
    let seed = Overrides::from_options(options).map_err(bad)?;
    let key = match client {
        Client::Json => hub.torrent.add(source),
        Client::Xml => {
            let dir = opt_str(options, "dir").filter(|s| !s.is_empty()).map(PathBuf::from).unwrap_or_else(|| hub.downloads.clone());
            let dir = std::path::absolute(dir).map_err(|e| bad(e.to_string()))?;
            hub.torrent.add_all(source, dir).map_err(|e| bad(e.to_string()))?
        }
    };
    hub.seeding.note_pending(key, seed);
    Ok(json!(gid_text(ADDING | key)))
}

async fn dispatch(hub: &Arc<Hub>, method: &str, params: &[Value], client: Client) -> Result<Value, Fail> {
    let empty = json!({});
    match method {
        // XML clients gate their supported calls on the aria2 compatibility version.
        "aria2.getVersion" if client == Client::Xml => Ok(json!({
            "version": "1.34.0", "enabledFeatures": ["BitTorrent", "HTTPS", "XML-RPC", "HyperDownload"],
            "hyperdownloadVersion": env!("CARGO_PKG_VERSION")
        })),
        "aria2.getVersion" => Ok(json!({ "version": env!("CARGO_PKG_VERSION"), "enabledFeatures": ["BitTorrent", "HTTPS", "HyperDownload"] })),
        "aria2.addUri" => {
            let uris = params.first().and_then(Value::as_array).ok_or_else(|| bad("addUri needs a list of URIs"))?;
            let uri = uris.first().and_then(Value::as_str).ok_or_else(|| bad("no URI"))?.trim().to_string();
            let options = params.get(1).unwrap_or(&empty);
            if uri.to_ascii_lowercase().starts_with("magnet:") {
                return add_torrent(hub, AddSource::Url(uri), options, client);
            }
            let dir = opt_str(options, "dir").map(PathBuf::from).unwrap_or_else(|| hub.downloads.clone());
            if !(uri.starts_with("http://") || uri.starts_with("https://")) {
                return Err(bad("only http, https and magnet links"));
            }
            // aria2's "header" option: ["Cookie: …", "User-Agent: …"]
            let mut cookie = None;
            let mut user_agent = opt_str(options, "user-agent");
            if let Some(headers) = options.get("header").and_then(Value::as_array) {
                for h in headers.iter().filter_map(Value::as_str) {
                    if let Some((k, v)) = h.split_once(':') {
                        match k.trim().to_ascii_lowercase().as_str() {
                            "cookie" => cookie = Some(v.trim().to_string()),
                            "user-agent" => user_agent = Some(v.trim().to_string()),
                            _ => {}
                        }
                    }
                }
            }
            let connections = opt_str(options, "split").or_else(|| opt_str(options, "max-connection-per-server")).and_then(|s| s.parse().ok()).unwrap_or(0);
            let _ = hub::ensure_dir(&dir);
            // aria2's "checksum=sha-256=<hex>"
            let sha256 = opt_str(options, "checksum").and_then(|c| c.split_once('=').filter(|(k, _)| k.eq_ignore_ascii_case("sha-256")).map(|(_, v)| v.to_string()));
            // HyperDownload's own: where the browser's download had got to, tried once when the link itself is refused
            let fallback_url = opt_str(options, "hd-fallback-uri").filter(|u| u.starts_with("http://") || u.starts_with("https://"));
            let gid = hub.add_http(Request { url: uri, dir, name: opt_str(options, "out"), referer: opt_str(options, "referer"), cookie, user_agent, connections, sha256, fallback_url });
            Ok(json!(gid_text(gid)))
        }
        "aria2.addTorrent" => {
            use base64::Engine as _;
            let b64 = params.first().and_then(Value::as_str).ok_or_else(|| bad("addTorrent needs the torrent file in base64"))?;
            let data = base64::engine::general_purpose::STANDARD.decode(b64).map_err(|e| bad(format!("not base64: {e}")))?;
            // aria2's addTorrent(torrent, [uris], options)
            let source = AddSource::Bytes { name: "torrent".into(), data: data.into() };
            add_torrent(hub, source, params.get(2).unwrap_or(&empty), client)
        }
        "aria2.tellStatus" => status_of(hub, param_gid(params, 0)?, client).ok_or_else(|| bad("no such download")),
        "aria2.getFiles" => status_of(hub, param_gid(params, 0)?, client).and_then(|s| s.get("files").cloned()).ok_or_else(|| bad("no such download")),
        "aria2.tellActive" => Ok(Value::Array(all(hub, client).into_iter().filter(|s| s["status"] == "active").collect())),
        "aria2.tellWaiting" => Ok(window(all(hub, client).into_iter().filter(|s| s["status"] == "paused" || s["status"] == "waiting").collect(), params)),
        "aria2.tellStopped" => Ok(window(all(hub, client).into_iter().filter(|s| matches!(s["status"].as_str(), Some("complete" | "error" | "removed"))).collect(), params)),
        "aria2.pause" | "aria2.forcePause" => {
            let gid = param_gid(params, 0)?;
            match hub::named(gid) {
                Named::Http(g) => hub.http(g).ok_or_else(|| bad("no such download"))?.pause(),
                Named::Torrent(id) => hub.torrent.pause_torrent(id).await.map_err(|e| bad(e.to_string()))?,
                Named::Adding(key) => match hub.torrent.resolved(key) {
                    Some(id) => hub.torrent.pause_torrent(id).await.map_err(|e| bad(e.to_string()))?,
                    None => return Err(bad("the torrent is still being added")),
                },
            }
            hub.save();
            Ok(json!(gid_text(gid)))
        }
        "aria2.unpause" => {
            let gid = param_gid(params, 0)?;
            // a torrent whose seeding had ended gets a fresh turn
            if let Some(hash) = torrent_hash(hub, gid) {
                hub.seeding.resume(&hash);
            }
            match hub::named(gid) {
                Named::Http(g) => hub.http(g).ok_or_else(|| bad("no such download"))?.resume(),
                Named::Torrent(id) => hub.torrent.start_torrent(id).await.map_err(|e| bad(e.to_string()))?,
                Named::Adding(key) => match hub.torrent.resolved(key) {
                    Some(id) => hub.torrent.start_torrent(id).await.map_err(|e| bad(e.to_string()))?,
                    None => return Err(bad("the torrent is still being added")),
                },
            }
            Ok(json!(gid_text(gid)))
        }
        "aria2.remove" | "aria2.forceRemove" | "aria2.removeDownloadResult" => {
            let gid = param_gid(params, 0)?;
            let forget = method == "aria2.removeDownloadResult";
            if forget {
                if matches!(hub::named(gid), Named::Http(_)) {
                    return if hub.forget(gid) { Ok(json!("OK")) } else { Err(bad("the download is still going")) };
                }
                let status = status_of(hub, gid, client).ok_or_else(|| bad("no such download"))?;
                if !matches!(status["status"].as_str(), Some("complete" | "error" | "removed")) {
                    return Err(bad("the download is still going"));
                }
            }
            // (removing a seeding torrent ends its seeding, and its limits go with it)
            if let Some(hash) = torrent_hash(hub, gid) {
                hub.seeding.forget(&hash);
            }
            match hub::named(gid) {
                // (an HTTP download's unfinished file goes; a finished file stays, as in aria2)
                Named::Http(g) => hub.http(g).ok_or_else(|| bad("no such download"))?.cancel(),
                Named::Torrent(id) => {
                    hub.torrent.remove(id, false).await.map_err(|e| bad(e.to_string()))?;
                }
                Named::Adding(key) => match hub.torrent.resolved(key) {
                    Some(id) => {
                        hub.torrent.remove(id, false).await.map_err(|e| bad(e.to_string()))?;
                    }
                    None => hub.torrent.dismiss_pending(key),
                },
            }
            hub.save();
            Ok(if forget { json!("OK") } else { json!(gid_text(gid)) })
        }
        "aria2.changeOption" => {
            let gid = param_gid(params, 0)?;
            let options = params.get(1).unwrap_or(&empty);
            let seed = Overrides::from_options(options).map_err(bad)?;
            match (torrent_hash(hub, gid), hub::named(gid)) {
                (Some(hash), _) => hub.seeding.set_for(&hash, seed),
                (None, Named::Adding(key)) => hub.seeding.note_pending(key, seed),
                _ => {}
            }
            if let (Named::Torrent(id), Some(sel)) = (hub::named(gid), opt_str(options, "select-file")) {
                // aria2 counts files from 1
                let files: Vec<usize> = sel.split(',').filter_map(|n| n.trim().parse::<usize>().ok()).filter(|n| *n > 0).map(|n| n - 1).collect();
                hub.torrent.select_files(id, &files, true).await.map_err(|e| bad(e.to_string()))?;
            }
            Ok(json!("OK"))
        }
        "aria2.changeGlobalOption" => {
            let options = params.first().unwrap_or(&empty);
            hub.seeding.set_defaults(Overrides::from_options(options).map_err(bad)?);
            Ok(json!("OK"))
        }
        "aria2.getGlobalOption" => {
            let mut options = seed_options(hub.seeding.defaults());
            options["dir"] = json!(std::path::absolute(&hub.downloads).map_err(|e| bad(e.to_string()))?);
            Ok(options)
        }
        "aria2.getOption" => {
            let gid = param_gid(params, 0)?;
            match torrent_hash(hub, gid) {
                Some(hash) => Ok(seed_options(hub.seeding.limits(&hash))),
                None => Ok(json!({})),
            }
        }
        "aria2.getGlobalStat" => {
            let list = all(hub, client);
            let sum = |k: &str| list.iter().filter_map(|s| s[k].as_str()?.parse::<u64>().ok()).sum::<u64>().to_string();
            let count = |f: &dyn Fn(&str) -> bool| list.iter().filter(|s| f(s["status"].as_str().unwrap_or_default())).count().to_string();
            Ok(json!({
                "downloadSpeed": sum("downloadSpeed"),
                "uploadSpeed": sum("uploadSpeed"),
                "numActive": count(&|s| s == "active"),
                "numWaiting": count(&|s| s == "paused" || s == "waiting"),
                "numStopped": count(&|s| matches!(s, "complete" | "error" | "removed")),
                "numStoppedTotal": count(&|s| matches!(s, "complete" | "error" | "removed")),
            }))
        }
        "aria2.shutdown" | "aria2.forceShutdown" => {
            let hub = hub.clone();
            tokio::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                crate::shutdown(&hub).await;
            });
            Ok(json!("OK"))
        }
        // ---- HyperDownload's own
        // the torrents whose file list waits for a choice: [{gid, name, files: [{index, path, length}], suggested: [index]}]
        "hd.choices" => Ok(Value::Array(
            hub.torrent
                .pending()
                .into_iter()
                .filter_map(|p| {
                    let c = p.choice?;
                    Some(json!({
                        "gid": gid_text(ADDING | p.key),
                        "name": p.name,
                        "files": c.files.iter().map(|f| json!({ "index": (f.idx + 1).to_string(), "path": f.name, "length": f.len.to_string() })).collect::<Vec<_>>(),
                        "suggested": c.suggested.iter().map(|i| (i + 1).to_string()).collect::<Vec<_>>(),
                    }))
                })
                .collect(),
        )),
        "hd.choose" => {
            let gid = param_gid(params, 0)?;
            let Named::Adding(key) = hub::named(gid) else { return Err(bad("not a torrent waiting for a choice")) };
            let files: Vec<usize> =
                params.get(1).and_then(Value::as_array).map(|a| a.iter().filter_map(|v| v.as_str().and_then(|s| s.parse::<usize>().ok()).or(v.as_u64().map(|n| n as usize))).filter(|n| *n > 0).map(|n| n - 1).collect()).unwrap_or_default();
            hub.torrent.choose(key, files).map_err(|e| bad(e.to_string()))?;
            Ok(json!("OK"))
        }
        // where a player streams a file of a torrent while it downloads (the program's own address, with the secret)
        "hd.streamUrl" => {
            let gid = param_gid(params, 0)?;
            let file = params.get(1).and_then(|v| v.as_str().and_then(|s| s.parse::<usize>().ok()).or(v.as_u64().map(|n| n as usize))).filter(|n| *n > 0).ok_or_else(|| bad("a file index (from 1) is needed"))?;
            let Named::Torrent(id) = hub::named(gid) else { return Err(bad("only a torrent's files stream")) };
            Ok(json!(format!("{}?token={}", hub.torrent.stream_url(id, file - 1), hub.token)))
        }
        _ => Err((1, format!("No such method: {method}"))),
    }
}

/// The info hash of the torrent a GID names (also once an addition has become one); `None` for anything else.
fn torrent_hash(hub: &Hub, gid: u64) -> Option<String> {
    let id = match hub::named(gid) {
        Named::Torrent(id) => id,
        Named::Adding(key) => hub.torrent.resolved(key)?,
        Named::Http(_) => return None,
    };
    hub.torrent.view(id, false).map(|t| t.info_hash)
}

/// The seeding limits as aria2 writes its options.
fn seed_options(l: hd_torrent::seeding::Limits) -> Value {
    let mut o = json!({ "seed-ratio": format!("{:.1}", l.ratio) });
    if let Some(m) = l.time_minutes {
        o["seed-time"] = json!(m.to_string());
    }
    o
}

/// aria2's `offset, num` paging of tellWaiting and tellStopped.
fn window(list: Vec<Value>, params: &[Value]) -> Value {
    let offset = params.first().and_then(Value::as_i64).unwrap_or(0).max(0) as usize;
    let num = params.get(1).and_then(Value::as_u64).unwrap_or(1000) as usize;
    Value::Array(list.into_iter().skip(offset).take(num).collect())
}

/// Every download, as tellStatus answers.
fn all(hub: &Hub, client: Client) -> Vec<Value> {
    let mut out: Vec<Value> = hub.http_jobs().into_iter().map(|(gid, d, dir)| http_status(gid, &d.status(), &d.url(), &dir, d.target())).collect();
    for e in hub.ended() {
        let s = hd_engine::Status { phase: e.phase.clone(), name: e.target.as_ref().and_then(|t| t.file_name()).map(|n| n.to_string_lossy().into_owned()), total: None, done: 0, speed: 0, connections: 0, resumable: false, segments: Vec::new() };
        out.push(http_status(e.gid, &s, &e.url, &e.dir, e.target.clone()));
    }
    for t in hub.torrent.list_with_files(client == Client::Xml) {
        out.push(torrent_status(hub, &t, client));
    }
    for p in hub.torrent.pending() {
        out.push(adding_status(&p, client));
    }
    out
}

/// A torrent's status with its piece map ("hdMap": [`piece_map`] of 120 stretches), asked for one torrent at a time.
fn with_map(hub: &Hub, id: usize, mut v: Value) -> Value {
    if let Some(have) = hub.torrent.have_pieces(id) {
        v["hdMap"] = json!(piece_map(&have, 120));
    }
    v
}

fn status_of(hub: &Hub, gid: u64, client: Client) -> Option<Value> {
    let id = match hub::named(gid) {
        Named::Http(g) => return match hub.http(g) {
            Some(d) => Some(http_status(g, &d.status(), &d.url(), &hub.http_dir(g).unwrap_or_default(), d.target())),
            None => all(hub, client).into_iter().find(|s| s["gid"] == gid_text(g)),
        },
        Named::Torrent(id) => id,
        // (an addition that has become a torrent answers as that torrent: the caller follows one GID from the link to the end)
        Named::Adding(key) => {
            // Resolution publishes the id before removing the pending entry.
            if let Some(p) = hub.torrent.pending().into_iter().find(|p| p.key == key) {
                return Some(adding_status(&p, client));
            }
            hub.torrent.resolved(key)?
        }
    };
    let t = hub.torrent.view(id, true)?;
    let status = torrent_status(hub, &t, client);
    Some(if client == Client::Json { with_map(hub, id, status) } else { status })
}

fn http_status(gid: u64, s: &hd_engine::Status, url: &str, dir: &std::path::Path, target: Option<PathBuf>) -> Value {
    let status = match &s.phase {
        Phase::Starting | Phase::Running => "active",
        Phase::Paused => "paused",
        Phase::Done(_) => "complete",
        Phase::Failed(_) => "error",
        Phase::Cancelled => "removed",
    };
    let error = if let Phase::Failed(e) = &s.phase { Some(e.clone()) } else { None };
    let total = s.total.unwrap_or(if matches!(s.phase, Phase::Done(_)) { s.done } else { 0 });
    let path = target.map(|t| t.display().to_string()).unwrap_or_default();
    json!({
        "gid": gid_text(gid),
        "status": status,
        "totalLength": total.to_string(),
        "completedLength": s.done.to_string(),
        "uploadLength": "0",
        "downloadSpeed": s.speed.to_string(),
        "uploadSpeed": "0",
        "connections": s.connections.to_string(),
        "dir": dir.display().to_string(),
        "errorCode": if error.is_some() { "1" } else { "0" },
        "errorMessage": error.unwrap_or_default(),
        "files": [{ "index": "1", "path": path, "length": total.to_string(), "completedLength": s.done.to_string(), "selected": "true", "uris": [{ "uri": url, "status": "used" }] }],
        "hdKind": "http",
        "hdResumable": s.resumable,
        // the pieces, each [start, end, written, a connection on it]: the progress bar's segments (at most 64; more are merged)
        "hdSegments": segments_json(&s.segments),
    })
}

/// [`http_status`]'s segments, at most [`MAX_SEGMENTS`]: neighbours are merged when there are more (their written bytes added, active
/// when either is).
fn segments_json(segs: &[hd_engine::Segment]) -> Value {
    let mut v: Vec<hd_engine::Segment> = segs.to_vec();
    while v.len() > MAX_SEGMENTS {
        // the smallest neighbouring pair goes together
        let i = (0..v.len() - 1).min_by_key(|&i| v[i + 1].end - v[i].start).unwrap_or(0);
        let (a, b) = (v[i], v[i + 1]);
        v[i] = hd_engine::Segment { start: a.start, end: b.end, done: a.done + b.done, active: a.active || b.active };
        v.remove(i + 1);
    }
    Value::Array(v.iter().map(|s| json!([s.start, s.end, s.done, s.active])).collect())
}

const MAX_SEGMENTS: usize = 64;

/// A torrent's pieces as `buckets` digits '0'..='9': how much of each stretch of the torrent is here (the progress bar's map).
pub fn piece_map(have: &[bool], buckets: usize) -> String {
    if have.is_empty() || buckets == 0 {
        return String::new();
    }
    let n = have.len();
    (0..buckets.min(n))
        .map(|b| {
            let (from, to) = (b * n / buckets.min(n), ((b + 1) * n / buckets.min(n)).max(b * n / buckets.min(n) + 1));
            let got = have[from..to].iter().filter(|h| **h).count();
            char::from(b'0' + (got * 9 / (to - from)) as u8)
        })
        .collect()
}

/// A torrent as tellStatus answers. One that has finished and is still uploading is "active" with everything downloaded and
/// `hdSeeding: true` (aria2 says the same with `seeder: "true"`); once its limit is reached, or when it was paused, it is "complete".
fn torrent_status(hub: &Hub, t: &TorrentView, client: Client) -> Value {
    let seeding = hub.seeding.is_seeding(t);
    let limits = hub.seeding.limits(&t.info_hash);
    let status = match (t.state, t.finished) {
        ("error", _) => "error",
        ("initializing", _) if client == Client::Xml => "waiting",
        _ if seeding => "active",
        ("paused", true) => "complete",
        ("paused", false) => "paused",
        (_, true) => "complete",
        _ => "active",
    };
    let root = PathBuf::from(&t.output_folder);
    let files: Vec<Value> = t.files.iter().flatten().map(|f| {
        let path = match client {
            Client::Xml => root.join(&f.path),
            Client::Json => PathBuf::from(&f.path),
        };
        json!({ "index": (f.idx + 1).to_string(), "path": path, "length": f.len.to_string(), "completedLength": f.progress.to_string(), "selected": f.included.to_string() })
    }).collect();
    json!({
        "gid": gid_text(TORRENT | t.id as u64),
        "status": status,
        "totalLength": t.total_bytes.to_string(),
        "completedLength": t.progress_bytes.to_string(),
        "uploadLength": t.uploaded.to_string(),
        "seeder": seeding.to_string(),
        "hdSeeding": seeding,
        // the limits seeding ends at (aria2's seed-ratio, 0 for none; seed-time in minutes, null for none)
        "hdSeedRatio": format!("{:.1}", limits.ratio),
        "hdSeedTime": limits.time_minutes.map(|m| m.to_string()),
        "downloadSpeed": ((t.down * 1024.0 * 1024.0) as u64).to_string(),
        "uploadSpeed": ((t.up * 1024.0 * 1024.0) as u64).to_string(),
        "connections": t.peers.to_string(),
        "numSeeders": "0",
        "infoHash": t.info_hash,
        "dir": t.output_folder,
        "errorCode": if t.error.is_some() { "1" } else { "0" },
        "errorMessage": t.error.clone().unwrap_or_default(),
        "bittorrent": { "info": { "name": t.name } },
        "files": files,
        "hdKind": "torrent",
        "hdTitle": t.display_title,
        "hdMainFile": t.main_file.map(|i| (i + 1).to_string()),
        "hdEta": t.eta,
    })
}

fn adding_status(p: &hd_torrent::engine::Pending, client: Client) -> Value {
    let mut status = json!({
        "gid": gid_text(ADDING | p.key),
        "status": if p.error.is_some() { "error" } else { "waiting" },
        "totalLength": "0",
        "completedLength": "0",
        "downloadSpeed": "0",
        "uploadSpeed": "0",
        "connections": "0",
        "errorCode": if p.error.is_some() { "1" } else { "0" },
        "errorMessage": p.error.clone().unwrap_or_default(),
        "bittorrent": { "info": { "name": p.name } },
        "files": [],
        "hdKind": "torrent",
        // the file list is waiting for the user's choice (hd.choices / hd.choose)
        "hdChoice": p.choice.is_some(),
    });
    if client == Client::Xml {
        status["uploadLength"] = json!("0");
        status["infoHash"] = json!(p.info_hash);
        status["files"] = json!([{ "index": "1", "path": format!("[METADATA]{}", p.name) }]);
    }
    status
}

#[cfg(test)]
mod map_tests {
    use super::*;

    #[test]
    fn a_torrent_map_and_an_http_bar_stay_small() {
        // ten pieces, the first half here
        let have: Vec<bool> = (0..10).map(|i| i < 5).collect();
        assert_eq!(piece_map(&have, 10), "9999900000");
        assert_eq!(piece_map(&have, 5), "99400", "the middle stretch is half here");
        assert_eq!(piece_map(&have, 50), "9999900000", "never more stretches than pieces");
        assert_eq!(piece_map(&[], 10), "");
        let segs: Vec<hd_engine::Segment> = (0..100).map(|i| hd_engine::Segment { start: i * 10, end: i * 10 + 10, done: 5, active: i == 3 }).collect();
        let v = segments_json(&segs);
        let a = v.as_array().unwrap();
        assert_eq!(a.len(), MAX_SEGMENTS);
        let written: u64 = a.iter().map(|s| s[2].as_u64().unwrap()).sum();
        assert_eq!(written, 500, "nothing written is lost in the merge");
        assert_eq!(a.last().unwrap()[1].as_u64(), Some(1000));
    }
}
