//! The aria2-compatible JSON-RPC (https://aria2.github.io/manual/en/html/aria2c.html#rpc-interface): what rustyfiles (or any aria2
//! front end) speaks to the program. The first parameter of every call is `"token:<secret>"`. Numbers in answers are strings, as
//! aria2 sends them. HyperDownload's own calls start with `hd.`.

use std::path::PathBuf;
use std::sync::Arc;

use hd_engine::{Phase, Request};
use hd_torrent::engine::{AddOptions, AddSource, Pending, TorrentView};
use hd_torrent::seeding::{Limits, Overrides};
use serde_json::{Value, json};

use crate::hub::{self, ADDING, Hub, Named, TORRENT, gid_of, gid_text};

/// A JSON-RPC error: (code, message).
type Fail = (i64, String);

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

async fn one(hub: &Arc<Hub>, call: Value) -> Value {
    let id = call.get("id").cloned().unwrap_or(Value::Null);
    let method = call.get("method").and_then(Value::as_str).unwrap_or_default().to_string();
    let mut params: Vec<Value> = call.get("params").and_then(Value::as_array).cloned().unwrap_or_default();
    // the secret first; system.listMethods is answered without it, as aria2 does
    let authorised = match params.first().and_then(Value::as_str).and_then(|t| t.strip_prefix("token:")) {
        Some(t) if constant_time_eq(t.as_bytes(), hub.token.as_bytes()) => {
            params.remove(0);
            true
        }
        _ => false,
    };
    let result = if method == "system.listMethods" {
        Ok(json!(METHODS))
    } else if !authorised {
        Err((1, "Unauthorized".to_string()))
    } else {
        dispatch(hub, &method, &params).await
    };
    match result {
        Ok(v) => {
            let mut reply = json!({ "jsonrpc": "2.0", "id": id });
            reply["result"] = v;
            reply
        }
        Err((code, message)) => json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } }),
    }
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
    "aria2.pauseAll",
    "aria2.unpauseAll",
    "aria2.forceStart",
    "aria2.changePosition",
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
    "hd.state",
    "hd.peers",
    "hd.trackers",
    "hd.popupStatus",
    "hd.getTurtle",
    "hd.setTurtle",
    "hd.reannounce",
    "hd.addTrackers",
    "hd.setFilePriorities",
    "hd.setSequential",
    "hd.choices",
    "hd.claimChoice",
    "hd.previewStatus",
    "hd.discardPreview",
    "hd.acceptPreview",
    "hd.disk",
    "hd.choose",
    "hd.streamUrl",
    "hd.setUrl",
    "hd.probe",
    "hd.goOnWith",
    "hd.removeWithFiles",
    "hd.getProxy",
    "hd.setProxy",
    "hd.testProxy",
];

fn param_gid(params: &[Value], i: usize) -> Result<u64, Fail> {
    params.get(i).and_then(Value::as_str).and_then(gid_of).ok_or_else(|| bad("a GID is needed"))
}

fn opt_str(options: &Value, key: &str) -> Option<String> {
    options.get(key).and_then(Value::as_str).map(str::to_string)
}

fn flag(options: &Value, key: &str) -> bool {
    options[key] == true || options[key] == "true"
}

/// "hd-own-folder": "false" with a "dir": a torrent of several files goes into that folder itself, not into one with its name there.
fn is_flat(options: &Value) -> bool {
    options.get("dir").is_some() && options.get("hd-own-folder").is_some() && !flag(options, "hd-own-folder")
}

// The Add sheet sends an explicit false for Start now. Ordinary aria2 callers omit
// the option and follow the configured concurrency limit.
fn force_on_add(options: &Value) -> bool {
    flag(options, "hd-force-start") || options["hd-queue"] == false || options["hd-queue"] == "false"
}

fn add_options(options: &Value) -> AddOptions {
    AddOptions {
        dir: opt_str(options, "dir").map(PathBuf::from),
        sort_by_kind: flag(options, "hd-sort-by-kind"),
        flat: is_flat(options),
        // (an app that asks for itself says "hd-ask-files": "false": the suggested files then, without a question here. A preview is
        // a question, whatever the rest says.)
        use_suggested: options.get("hd-ask-files").is_some_and(|_| !flag(options, "hd-ask-files")) && !flag(options, "hd-preview"),
        paused: flag(options, "pause"),
        preview: flag(options, "hd-preview"),
        ask: flag(options, "hd-ask"),
        files: chosen_files(options),
    }
}

/// aria2's "select-file": "1,3". It counts files from 1.
fn chosen_files(options: &Value) -> Option<Vec<usize>> {
    let list = opt_str(options, "select-file")?;
    Some(list.split(',').filter_map(|n| n.trim().parse::<usize>().ok()?.checked_sub(1)).collect())
}

fn destination(hub: &Hub, options: &Value) -> AddOptions {
    let mut add = add_options(options);
    if add.dir.is_none() {
        add.dir = Some(hub.options.folder(&hub.downloads));
        if options.get("hd-sort-by-kind").is_none() { add.sort_by_kind = hub.options.sort_by_kind(); }
    }
    add
}

fn choice(p: &Pending) -> Value {
    let Some(c) = &p.choice else { return Value::Null };
    json!({
        "gid": gid_text(ADDING | p.key), "name": p.name, "dir": p.options().dir, "paused": p.options().paused,
        "files": c.files.iter().map(|f| json!({ "index": (f.idx + 1).to_string(), "path": f.name, "length": f.len.to_string(), "kind": f.kind })).collect::<Vec<_>>(),
        "suggested": c.suggested.iter().map(|i| (i + 1).to_string()).collect::<Vec<_>>(),
    })
}

pub(crate) async fn dispatch(hub: &Arc<Hub>, method: &str, params: &[Value]) -> Result<Value, Fail> {
    if matches!(method, "aria2.addUri" | "aria2.addTorrent" | "hd.acceptPreview" | "hd.choose" |
        "aria2.pause" | "aria2.forcePause" | "aria2.unpause" | "aria2.forceStart" | "aria2.changePosition" |
        "aria2.remove" | "aria2.forceRemove" | "hd.removeWithFiles" | "aria2.changeGlobalOption" | "hd.setTurtle") {
        let _guard = hub.admission.lock().await;
        hub.resolve_additions();
        let result = call_method(hub, method, params).await;
        hub.advance().await;
        return result;
    }
    if matches!(method, "aria2.pauseAll" | "aria2.unpauseAll") {
        pause_all(hub, method == "aria2.pauseAll").await;
        return Ok(json!("OK"));
    }
    call_method(hub, method, params).await
}

fn add_torrent(hub: &Hub, source: AddSource, options: &Value) -> Result<Value, Fail> {
    let seed = Overrides::from_options(options).map_err(bad)?;
    let rate = crate::options::job_rate(options).map_err(bad)?;
    let key = hub.torrent.add_with(source, destination(hub, options));
    if !flag(options, "hd-preview") {
        hub.note_addition(key, force_on_add(options), rate, flag(options, "hd-from-sheet"));
    }
    hub.seeding.note_pending(key, seed);
    Ok(json!(gid_text(ADDING | key)))
}

async fn call_method(hub: &Arc<Hub>, method: &str, params: &[Value]) -> Result<Value, Fail> {
    let empty = json!({});
    match method {
        "aria2.getVersion" => Ok(json!({ "version": env!("CARGO_PKG_VERSION"), "enabledFeatures": ["BitTorrent", "HTTPS", "HyperDownload", "window", "player"] })),
        "aria2.addUri" => {
            let uris = params.first().and_then(Value::as_array).ok_or_else(|| bad("addUri needs a list of URIs"))?;
            let uri = uris.first().and_then(Value::as_str).ok_or_else(|| bad("no URI"))?.trim().to_string();
            let options = params.get(1).unwrap_or(&empty);
            if uri.to_ascii_lowercase().starts_with("magnet:") {
                return add_torrent(hub, AddSource::Url(uri), options);
            }
            if !crate::host::is_web(&uri) {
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
            let connections = options.get("split").or_else(|| options.get("max-connection-per-server"))
                .and_then(|n| n.as_str().and_then(|s| s.parse().ok()).or_else(|| n.as_u64().map(|n| n as usize)))
                .unwrap_or_else(|| hub.options.connections());
            let add = destination(hub, options);
            let mut dir = add.dir.unwrap_or_else(|| hub.downloads.clone());
            if add.sort_by_kind {
                let name = opt_str(options, "out").or_else(|| hd_engine::names::from_url(&uri));
                if let Some(kind) = name.as_deref().and_then(hd_torrent::folders::by_kind) { dir.push(kind); }
            }
            let _ = hub::ensure_dir(&dir);
            // aria2's "checksum=sha-256=<hex>"
            let sha256 = opt_str(options, "checksum").and_then(|c| c.split_once('=').filter(|(k, _)| k.eq_ignore_ascii_case("sha-256")).map(|(_, v)| v.to_string()));
            // HyperDownload's own: where the browser's download had got to, tried once when the link itself is refused
            let fallback_url = opt_str(options, "hd-fallback-uri").filter(|u| crate::host::is_web(u));
            let rate = crate::options::job_rate(options).map_err(bad)?.unwrap_or(0);
            let gid = hub.add_http(Request { url: uri, dir, name: opt_str(options, "out"), referer: opt_str(options, "referer"), cookie, user_agent, connections, sha256, fallback_url },
                flag(options, "pause"), force_on_add(options), rate, flag(options, "hd-from-sheet"));
            // (rustyfiles is going to ask where it goes: `hdAwaitingDir` until it is started)
            if flag(options, "pause") && flag(options, "hd-ask-dir") { hub.ask_where(gid); }
            Ok(json!(gid_text(gid)))
        }
        "aria2.addTorrent" => {
            use base64::Engine as _;
            let b64 = params.first().and_then(Value::as_str).ok_or_else(|| bad("addTorrent needs the torrent file in base64"))?;
            let data = base64::engine::general_purpose::STANDARD.decode(b64).map_err(|e| bad(format!("not base64: {e}")))?;
            // aria2's addTorrent(torrent, [uris], options)
            let options = params.get(2).unwrap_or(&empty);
            let source = AddSource::Bytes { name: opt_str(options, "out").unwrap_or_else(|| "torrent".into()), data: data.into() };
            add_torrent(hub, source, options)
        }
        "aria2.tellStatus" => status_of(hub, param_gid(params, 0)?).ok_or_else(|| bad("no such download")),
        "aria2.getFiles" => status_of(hub, param_gid(params, 0)?).and_then(|s| s.get("files").cloned()).ok_or_else(|| bad("no such download")),
        "aria2.tellActive" => Ok(Value::Array(all(hub).into_iter().filter(|s| s["status"] == "active").collect())),
        "aria2.tellWaiting" => {
            let mut waiting: Vec<_> = all(hub).into_iter().filter(|s| s["status"] == "paused" || s["status"] == "waiting").collect();
            waiting.sort_by_key(|s| s["hdQueuePosition"].as_u64().unwrap_or(u64::MAX));
            Ok(window(waiting, params))
        }
        "aria2.changePosition" => {
            let gid = param_gid(params, 0)?;
            let offset = params.get(1).and_then(|v| v.as_i64().or_else(|| v.as_str()?.parse().ok())).ok_or_else(|| bad("Expected a position."))?;
            let how = params.get(2).and_then(Value::as_str).unwrap_or_default();
            Ok(json!(hub.change_position(gid, offset, how).map_err(bad)?))
        }
        "aria2.tellStopped" => Ok(window(all(hub).into_iter().filter(|s| matches!(s["status"].as_str(), Some("complete" | "error" | "removed"))).collect(), params)),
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
            hub.dequeue(hub.canonical(gid), false);
            hub.save();
            Ok(json!(gid_text(gid)))
        }
        "aria2.unpause" | "aria2.forceStart" => {
            let gid = param_gid(params, 0)?;
            let actual = hub.canonical(gid);
            let force = method == "aria2.forceStart";
            match hub::named(actual) {
                Named::Http(g) => {
                    let job = hub.http(g).or_else(|| hub.retry_http(g)).ok_or_else(|| bad("no such download"))?;
                    hub.asked(g);
                    if job.can_resume() { hub.enqueue(g, force); }
                }
                Named::Torrent(id) => {
                    let handle = hub.torrent.handle(id).map_err(|e| bad(e.to_string()))?;
                    let stats = handle.stats();
                    hub.seeding.resume(&handle.info_hash().as_string(), hub.torrent.view(id, false).map_or(0, |v| v.uploaded));
                    if handle.is_paused() || stats.error.is_some() { hub.enqueue(actual, force || stats.finished); }
                },
                Named::Adding(key) => {
                    hub.torrent.retry_pending(key).map_err(|e| bad(e.to_string()))?;
                    #[cfg(windows)]
                    hub.notices.resumed(actual);
                }
            }
            Ok(json!(gid_text(gid)))
        }
        "aria2.remove" | "aria2.forceRemove" | "hd.removeWithFiles" => {
            let gid = param_gid(params, 0)?;
            // (a torrent's files, finished ones too; the engine sees to it that nothing but its own files goes)
            let files = method == "hd.removeWithFiles";
            hub.dequeue(hub.canonical(gid), true);
            // (removing a seeding torrent ends its seeding, and its limits go with it)
            if let Some(hash) = torrent_hash(hub, gid) {
                hub.seeding.forget(&hash);
            }
            match hub::named(gid) {
                // (an HTTP download's unfinished file goes; a finished file stays, as in aria2)
                Named::Http(g) => match hub.http(g) {
                    Some(d) => d.cancel(),
                    // (one from before the program was started again: only listed, and it could not be taken off)
                    None if hub.forget(g) => {}
                    None => return Err(bad("no such download")),
                },
                Named::Torrent(id) => {
                    hub.torrent.remove(id, files).await.map_err(|e| bad(e.to_string()))?;
                }
                Named::Adding(key) => match hub.torrent.resolved(key) {
                    Some(id) => {
                        hub.torrent.remove(id, files).await.map_err(|e| bad(e.to_string()))?;
                    }
                    None => hub.torrent.dismiss_pending(key),
                },
            }
            hub.save();
            Ok(json!(gid_text(gid)))
        }
        "aria2.removeDownloadResult" => {
            let gid = param_gid(params, 0)?;
            if hub.forget(gid) { Ok(json!("OK")) } else { Err(bad("the download is still going")) }
        }
        "aria2.changeOption" => {
            let gid = param_gid(params, 0)?;
            let options = params.get(1).unwrap_or(&empty);
            let seed = Overrides::from_options(options).map_err(bad)?;
            if let Some(rate) = crate::options::job_rate(options).map_err(bad)? {
                let _guard = hub.admission.lock().await;
                hub.resolve_additions();
                hub.set_limit(gid, rate).map_err(bad)?;
                hub.advance().await;
            }
            match (torrent_hash(hub, gid), hub::named(gid)) {
                (Some(hash), _) => hub.seeding.set_for(&hash, seed),
                (None, Named::Adding(key)) => hub.seeding.note_pending(key, seed),
                _ => {}
            }
            if let (Named::Http(g), Some(dir)) = (hub::named(gid), opt_str(options, "dir").filter(|d| !d.trim().is_empty())) {
                let dir = PathBuf::from(dir);
                if !dir.is_absolute() { return Err(bad("Choose an absolute download folder.")); }
                hub::ensure_dir(&dir).map_err(|e| bad(format!("{}: {e}", dir.display())))?;
                if !hub.set_http_dir(g, dir) { return Err(bad("The download has started: its folder stays.")); }
            }
            if let (Named::Torrent(id), Some(files)) = (hub::named(gid), chosen_files(options)) {
                hub.torrent.select_files(id, &files, true).await.map_err(|e| bad(e.to_string()))?;
            }
            Ok(json!("OK"))
        }
        "aria2.changeGlobalOption" => {
            let options = params.first().unwrap_or(&empty);
            if !options.is_object() { return Err(bad("Expected an options object.")); }
            let hub = hub.clone();
            let options = options.clone();
            tokio::task::spawn_blocking(move || {
                hub.options.change(&hub.data, &options)?;
                hub.options.apply(&hub.torrent, &hub.seeding);
                Ok::<_, String>(())
            }).await.map_err(|e| bad(e.to_string()))?.map_err(bad)?;
            Ok(json!("OK"))
        }
        "aria2.getGlobalOption" => Ok(hub.options.export(global_options(hub.seeding.defaults(), &hub.downloads))),
        "aria2.getOption" => {
            let gid = param_gid(params, 0)?;
            let mut options = torrent_hash(hub, gid).map(|hash| seed_options(hub.seeding.limits(&hash))).unwrap_or_else(|| json!({}));
            options["max-download-limit"] = json!(hub.limit(gid).to_string());
            Ok(options)
        }
        "aria2.getGlobalStat" => Ok(global_stat(&all(hub))),
        "aria2.shutdown" | "aria2.forceShutdown" => {
            let hub = hub.clone();
            tokio::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                crate::shutdown(&hub).await;
            });
            Ok(json!("OK"))
        }
        // ---- HyperDownload's own
        "hd.probe" => {
            let gid = param_gid(params, 0)?;
            if let Named::Http(g) = hub::named(gid) && let Some(d) = hub.http(g) {
                tokio::task::spawn_blocking(move || d.look()).await.map_err(|e| bad(e.to_string()))?;
            }
            status_of(hub, gid).ok_or_else(|| bad("no such download"))
        }
        // A waiting download goes on with an unfinished file on the disk (the whole path of the file it becomes).
        "hd.goOnWith" => {
            let gid = param_gid(params, 0)?;
            let target = params.get(1).and_then(Value::as_str).map(PathBuf::from).filter(|p| p.is_absolute()).ok_or_else(|| bad("a whole path is needed"))?;
            match hub::named(gid) {
                Named::Http(g) if hub.go_on_with(g, &target) => Ok(json!("OK")),
                _ => Err(bad("there is no unfinished file it can go on with")),
            }
        }
        "hd.popupStatus" => Ok(popup_status(&all(hub), hub.options.turtle())),
        "hd.getTurtle" => Ok(hub.options.turtle()),
        "hd.setTurtle" => {
            let changes = params.first().filter(|v| v.is_object()).cloned().ok_or_else(|| bad("Expected an options object."))?;
            let hub = hub.clone();
            tokio::task::spawn_blocking(move || {
                hub.options.set_turtle(&hub.data, &changes)?;
                Ok(hub.options.turtle())
            }).await.map_err(|e| bad(e.to_string()))?.map_err(|e: String| bad(e))
        }
        "hd.reannounce" | "hd.addTrackers" => {
            let Named::Torrent(id) = hub::named(hub.canonical(param_gid(params, 0)?)) else { return Err(bad("Only a torrent has trackers.")) };
            if method == "hd.reannounce" {
                hub.torrent.reannounce(id).map_err(|e| bad(e.to_string()))?;
                return Ok(json!("OK"));
            }
            let urls = params.get(1).and_then(Value::as_array).ok_or_else(|| bad("Expected a list of tracker addresses."))?
                .iter().filter_map(Value::as_str).map(str::to_string).collect::<Vec<_>>();
            let added = hub.torrent.add_trackers(id, &urls).await.map_err(|e| bad(e.to_string()))?;
            Ok(json!({ "added": added }))
        }
        "hd.setSequential" => {
            let Named::Torrent(id) = hub::named(hub.canonical(param_gid(params, 0)?)) else { return Err(bad("Only a torrent has pieces to put in order.")) };
            let on = params.get(1).and_then(Value::as_bool).ok_or_else(|| bad("Expected true or false."))?;
            hub.torrent.set_sequential(id, on).map_err(|e| bad(e.to_string()))?;
            Ok(json!({ "sequential": on }))
        }
        "hd.setFilePriorities" => {
            // [[file, priority], …]: files count from 1; 0 is not downloaded, 1 normal, 2 before the others
            let pairs = params.get(1).and_then(Value::as_array).ok_or_else(|| bad("Expected a list of [file, priority]."))?;
            let updates = pairs.iter().map(|pair| {
                let n = |i: usize| pair.get(i).and_then(|v| v.as_u64().or_else(|| v.as_str()?.trim().parse().ok()));
                match (n(0), n(1)) {
                    (Some(file @ 1..), Some(priority @ 0..=2)) => Ok((file as usize - 1, priority as u8)),
                    _ => Err(bad("Expected a file number from 1 and a priority of 0, 1 or 2.")),
                }
            }).collect::<Result<Vec<_>, _>>()?;
            let actual = hub.canonical(param_gid(params, 0)?);
            let Named::Torrent(id) = hub::named(actual) else { return Err(bad("Only a torrent has files to choose from.")) };
            let before = hub.torrent.view(id, false).ok_or_else(|| bad("Torrent unavailable."))?;
            hub.torrent.set_file_priorities(id, &updates).await.map_err(|e| bad(e.to_string()))?;
            // more files of a torrent that was done and had stopped: there is something to download again
            if before.finished && before.state == "paused" && hub.torrent.view(id, false).is_some_and(|v| !v.finished) {
                hub.seeding.resume(&before.info_hash, before.uploaded);
                hub.enqueue(actual, false);
            }
            Ok(json!("OK"))
        }
        "hd.peers" | "hd.trackers" => {
            let id = match hub::named(param_gid(params, 0)?) {
                Named::Torrent(id) => id,
                Named::Adding(key) => hub.torrent.resolved(key).ok_or_else(|| bad("Waiting for torrent metadata."))?,
                Named::Http(_) => return Err(bad("A torrent GID is required.")),
            };
            if method == "hd.peers" {
                Ok(json!(hub.torrent.peers(id).map_err(|_| bad("Torrent unavailable."))?))
            } else {
                Ok(json!(hub.torrent.trackers(id).map_err(|_| bad("Torrent unavailable."))?))
            }
        }
        "hd.state" => {
            // Player discovery may touch network shares on PATH.
            let (disk, players) = tokio::join!(hub.download_disk(), tokio::task::spawn_blocking(crate::players::players));
            let options = hub.options.export(global_options(hub.seeding.defaults(), &hub.downloads));
            let mut snapshot = state(downloads(hub, true), options, disk);
            snapshot["version"] = json!(env!("CARGO_PKG_VERSION"));
            snapshot["players"] = json!(players.unwrap_or_default());
            Ok(snapshot)
        }
        "hd.disk" => {
            let dir = PathBuf::from(params.first().and_then(Value::as_str).ok_or_else(|| bad("Choose a folder."))?);
            Ok(tokio::task::spawn_blocking(move || {
                let existing = dir.ancestors().find(|p| p.is_dir()).unwrap_or(&dir);
                hd_torrent::engine::Engine::disk_for(existing)
            }).await.unwrap_or_default())
        }
        "hd.previewStatus" | "hd.discardPreview" | "hd.claimChoice" => {
            let Named::Adding(key) = hub::named(param_gid(params, 0)?) else { return Err(bad("Expected a pending torrent.")) };
            if method == "hd.discardPreview" {
                hub.torrent.discard_preview(key);
                return Ok(json!("OK"));
            }
            if method == "hd.claimChoice" {
                let owner = params.get(1).and_then(Value::as_str).unwrap_or_default();
                return Ok(json!(hub.torrent.claim_choice(key, owner, params.get(2) == Some(&Value::Bool(true)))));
            }
            let p = hub.torrent.preview(key).ok_or_else(|| bad("The preview has expired. Try again."))?;
            if p.error.is_some() { return Err(bad("Could not read the torrent. Check the file or link.")); }
            if params.get(1).and_then(Value::as_bool) == Some(true) { return Ok(Value::Null); }
            Ok(choice(&p))
        }
        "hd.choices" => Ok(Value::Array(
            hub.torrent
                .pending()
                .into_iter()
                .filter(|p| p.choice.is_some() && !p.claimed())
                .map(|p| choice(&p))
                .collect(),
        )),
        "hd.choose" | "hd.acceptPreview" => {
            let gid = param_gid(params, 0)?;
            let Named::Adding(key) = hub::named(gid) else { return Err(bad("not a torrent waiting for a choice")) };
            let files: Vec<usize> =
                params.get(1).and_then(Value::as_array).map(|a| a.iter().filter_map(|v| v.as_str().and_then(|s| s.parse::<usize>().ok()).or(v.as_u64().map(|n| n as usize))).filter(|n| *n > 0).map(|n| n - 1).collect()).unwrap_or_default();
            let preview = method == "hd.acceptPreview";
            let options = preview.then(|| {
                let opts = params.get(2).unwrap_or(&empty);
                let ask = opts.get("hd-ask-files").map_or_else(|| hub.torrent.settings().ask_files, |_| flag(opts, "hd-ask-files"));
                AddOptions { ask, preview: false, use_suggested: !ask, ..destination(hub, opts) }
            });
            let owner = params.get(2).and_then(Value::as_str).unwrap_or_default();
            // (`hd.choose` may name the folder too: {"dir": …})
            let dir = params.get(2).filter(|_| !preview).and_then(|o| opt_str(o, "dir")).map(PathBuf::from);
            if dir.as_ref().is_some_and(|d| !d.is_absolute()) { return Err(bad("Choose an absolute download folder.")); }
            let later = preview && params.get(1).is_some_and(Value::is_null);
            let rate = crate::options::job_rate(params.get(2).unwrap_or(&empty)).map_err(bad)?;
            if let Some(dir) = dir { hub.torrent.set_pending_dir(key, dir, is_flat(params.get(2).unwrap_or(&empty))); }
            hub.torrent.accept(key, (!later).then_some(files), options, owner).map_err(|e| bad(e.to_string()))?;
            if preview {
                let opts = params.get(2).unwrap_or(&empty);
                hub.note_addition(key, force_on_add(opts), rate, flag(opts, "hd-from-sheet"));
            }
            Ok(json!("OK"))
        }
        // where a player streams a file of a torrent while it downloads (the program's own address, with the secret)
        "hd.streamUrl" => {
            let gid = param_gid(params, 0)?;
            let file = params.get(1).and_then(|v| v.as_str().and_then(|s| s.parse::<usize>().ok()).or(v.as_u64().map(|n| n as usize))).filter(|n| *n > 0).ok_or_else(|| bad("a file index (from 1) is needed"))?;
            let Named::Torrent(id) = hub::named(gid) else { return Err(bad("only a torrent's files stream")) };
            Ok(json!(format!("{}?token={}", hub.torrent.stream_url(id, file - 1), hub.token)))
        }
        // Replaces the URL of a paused or failed HTTP download while keeping saved `.hdpart` progress.
        "hd.setUrl" => {
            let gid = param_gid(params, 0)?;
            let url = params
                .get(1)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|u| {
                    u.get(..7).is_some_and(|p| p.eq_ignore_ascii_case("http://"))
                        || u.get(..8).is_some_and(|p| p.eq_ignore_ascii_case("https://"))
                })
                .ok_or_else(|| bad("an http or https URL is needed"))?;
            let Named::Http(g) = hub::named(gid) else {
                return Err(bad("only HTTP downloads support replacing the URL"));
            };
            if hub.set_http_url(g, url.to_string()) {
                Ok(json!("OK"))
            } else {
                Err(bad("pause or stop the download before changing its URL"))
            }
        }
        "hd.getProxy" => Ok(crate::proxy::to_show(&hub.options.proxy())),
        "hd.setProxy" => {
            let cfg = crate::proxy::from_params(params.first().unwrap_or(&Value::Null), &hub.options.proxy()).map_err(bad)?;
            hub.options.set_proxy(&hub.data, &cfg).map_err(bad)?;
            hd_engine::set_proxy(cfg);
            Ok(json!("OK"))
        }
        // (the settings in the call, before they are saved; without any, the ones in use)
        "hd.testProxy" => {
            let asked = params.first().unwrap_or(&empty);
            let now = hub.options.proxy();
            let cfg = if asked.get("mode").is_some() { crate::proxy::from_params(asked, &now).map_err(bad)? } else { now };
            let url = opt_str(asked, "testUrl").unwrap_or_else(|| "https://example.com/".into());
            let tried = tokio::task::spawn_blocking(move || hd_engine::test_proxy(&cfg, &url)).await.map_err(|e| bad(e.to_string()))?;
            Ok(match tried {
                Ok((status, ms, through)) => json!({ "ok": true, "status": status, "elapsedMs": ms, "effectiveProxy": through }),
                Err(e) => json!({ "ok": false, "error": e }),
            })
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
fn seed_options(l: Limits) -> Value {
    let ratio = if l.ratio.fract() == 0.0 { format!("{:.1}", l.ratio) } else { l.ratio.to_string() };
    let mut o = json!({ "seed-ratio": ratio });
    if let Some(m) = l.time_minutes {
        o["seed-time"] = json!(m.to_string());
    }
    o
}

fn global_options(limits: Limits, dir: &std::path::Path) -> Value {
    let mut options = seed_options(limits);
    options["dir"] = json!(dir.display().to_string());
    // Zero means unlimited.
    options["max-overall-download-limit"] = json!("0");
    options["max-overall-upload-limit"] = json!("0");
    options["max-concurrent-downloads"] = json!("0");
    options
}

fn global_stat(list: &[Value]) -> Value {
    let (mut down, mut up) = (0u64, 0u64);
    let (mut active, mut waiting, mut stopped) = (0, 0, 0);
    for row in list {
        let speed = |key: &str| row[key].as_str().and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
        down += speed("downloadSpeed");
        up += speed("uploadSpeed");
        match row["status"].as_str() {
            Some("active") => active += 1,
            Some("paused" | "waiting") => waiting += 1,
            Some("complete" | "error" | "removed") => stopped += 1,
            _ => {}
        }
    }
    json!({
        "downloadSpeed": down.to_string(),
        "uploadSpeed": up.to_string(),
        "numActive": active.to_string(),
        "numWaiting": waiting.to_string(),
        "numStopped": stopped.to_string(),
        "numStoppedTotal": stopped.to_string(),
    })
}

fn state(downloads: Vec<Value>, options: Value, disk: Value) -> Value {
    // A second look at the engine could count jobs that changed since we built the rows.
    let mut result = json!({ "stat": global_stat(&downloads), "options": options, "disk": disk });
    result["downloads"] = Value::Array(downloads);
    result
}

/// aria2's `offset, num` paging of tellWaiting and tellStopped.
fn window(list: Vec<Value>, params: &[Value]) -> Value {
    let offset = params.first().and_then(Value::as_i64).unwrap_or(0).max(0) as usize;
    let num = params.get(1).and_then(Value::as_u64).unwrap_or(1000) as usize;
    Value::Array(list.into_iter().skip(offset).take(num).collect())
}

/// Every download, as tellStatus answers.
fn all(hub: &Hub) -> Vec<Value> {
    downloads(hub, false)
}

pub async fn pause_all(hub: &Arc<Hub>, pause: bool) {
    // Hold admission across the whole batch so a pause doesn't immediately fill the slot again.
    let _guard = hub.admission.lock().await;
    hub.resolve_additions();
    for row in all(hub) {
        let method = if pause && ((row["status"] == "active" && row["hdSeeding"] != true)
            || row["hdQueuePosition"].is_number()) {
            "aria2.pause"
        } else if !pause && row["status"] == "paused" && row["hdAwaitingDir"] != true {
            "aria2.unpause"
        } else { continue };
        if let Err((_, e)) = call_method(hub, method, &[row["gid"].clone()]).await { eprintln!("{e}"); }
    }
    hub.advance().await;
}

// Only the window needs the piece maps for the whole list on every poll.
fn downloads(hub: &Hub, maps: bool) -> Vec<Value> {
    let mut out: Vec<Value> = hub.http_jobs().into_iter().map(|j| http_row(hub, j)).collect();
    for e in hub.ended() {
        let s = hd_engine::Status { phase: e.phase.clone(), name: e.target.as_ref().and_then(|t| t.file_name()).map(|n| n.to_string_lossy().into_owned()), total: None, done: 0, speed: 0, connections: 0, resumable: false, segments: Vec::new(), trying_again: None };
        out.push(http_status(e.gid, &s, &e.url, &e.dir, e.target.clone()));
    }
    for t in hub.torrent.list() {
        out.push(torrent_status(hub, &t, maps));
    }
    for p in hub.torrent.pending() {
        out.push(adding_status(&p));
    }
    hub.mark_waiting(&mut out);
    out
}

#[cfg(windows)]
pub fn notice_row(hub: &Hub, gid: u64) -> Option<Value> {
    // Only the window needs a map of every piece. A toast needs the selected file names.
    match hub::named(gid) {
        Named::Torrent(id) => hub.torrent.view(id, true).map(|t| torrent_status(hub, &t, false)),
        _ => status_of(hub, gid),
    }
}

fn status_of(hub: &Hub, gid: u64) -> Option<Value> {
    let mut row = match hub::named(gid) {
        Named::Http(g) => match hub.http_job(g) {
            Some(job) => Some(http_row(hub, job)),
            None => all(hub).into_iter().find(|s| s["gid"] == gid_text(g)),
        },
        Named::Torrent(id) => hub.torrent.view(id, true).map(|t| torrent_status(hub, &t, true)),
        // (an addition that has become a torrent answers as that torrent: the caller follows one GID from the link to the end)
        Named::Adding(key) => match hub.torrent.resolved(key) {
            Some(id) => hub.torrent.view(id, true).map(|t| torrent_status(hub, &t, true)),
            None => hub.torrent.pending().into_iter().find(|p| p.key == key).map(|p| adding_status(&p)),
        },
    }?;
    hub.mark_waiting(std::slice::from_mut(&mut row));
    Some(row)
}

/// What the browser extension's popup shows, in one small answer: slow mode, and the first downloads that are not finished.
fn popup_status(rows: &[Value], turtle: Value) -> Value {
    let number = |row: &Value, key: &str| row[key].as_str().and_then(|n| n.parse::<u64>().ok()).unwrap_or(0);
    let short = |s: &str, max: usize| s.chars().take(max).collect::<String>();
    let open: Vec<&Value> = rows.iter()
        .filter(|r| r["hdSeeding"] != true && matches!(r["status"].as_str(), Some("active" | "paused" | "waiting" | "error"))).collect();
    let count = |status: &str| open.iter().filter(|r| r["status"] == status).count();
    let items: Vec<Value> = open.iter().take(8).map(|r| {
        let path = r["files"][0]["path"].as_str().and_then(|p| p.rsplit(['\\', '/']).next());
        let url = r["files"][0]["uris"][0]["uri"].as_str();
        let name = [r["hdTitle"].as_str(), r["bittorrent"]["info"]["name"].as_str(), path, url].into_iter().flatten().find(|n| !n.is_empty());
        let (done, total, speed) = (number(r, "completedLength"), number(r, "totalLength"), number(r, "downloadSpeed"));
        json!({
            "gid": r["gid"], "status": r["status"], "name": short(name.unwrap_or("download"), 180), "done": done, "total": total, "speed": speed,
            "eta": r["hdEta"].as_u64().or_else(|| (speed > 0 && total > done).then(|| (total - done) / speed)),
            "error": short(r["errorMessage"].as_str().unwrap_or_default(), 240),
        })
    }).collect();
    json!({
        "ok": true, "running": true, "version": env!("CARGO_PKG_VERSION"),
        "active": count("active"), "waiting": count("waiting"), "runningCount": count("active"), "pausedCount": count("paused"), "totalItems": open.len(),
        "speed": open.iter().map(|r| number(r, "downloadSpeed")).sum::<u64>(),
        "turtle": turtle, "items": items,
    })
}

fn http_row(hub: &Hub, job: hub::HttpJob) -> Value {
    let d = job.download;
    let status = d.status();
    // (one that was only looked at has a name and no file yet)
    let target = d.target().or_else(|| status.name.as_ref().map(|n| job.dir.join(n)));
    let mut row = http_status(job.gid, &status, &d.url(), &job.dir, target);
    row["hdDownloadLimit"] = json!(d.limit());
    row["hdAwaitingDir"] = json!(hub.is_asking(job.gid) && row["status"] == "paused");
    row["hdReferer"] = json!(d.referer());
    row["hdFallbackUri"] = json!(d.fallback_url());
    row["hdAdded"] = json!(job.added);
    row["hdFinished"] = json!(d.finished().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs()));
    if row["status"] == "complete" && let Some(hash) = d.verified_sha256() {
        row["hdSha256"] = json!(hash);
    }
    row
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
        // (the connection was lost, and it goes on by itself once the network is back)
        "hdReconnecting": s.trying_again.is_some(),
        "hdLastError": s.trying_again.as_deref().unwrap_or_default(),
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
fn torrent_status(hub: &Hub, t: &TorrentView, map: bool) -> Value {
    let seeding = hub.seeding.is_seeding(t);
    let limits = hub.seeding.limits(&t.info_hash);
    let have = if map { hub.torrent.have_pieces(t.id) } else { None };
    let mut row = torrent_row(t, seeding, limits, have.as_deref());
    row["hdDownloadLimit"] = json!(hub.limit(TORRENT | t.id as u64));
    row["hdSequential"] = json!(hub.torrent.is_sequential(&t.info_hash));
    // (its seeding was paused by hand, and can go on)
    row["hdSeedPaused"] = json!(t.state == "paused" && t.finished && !hub.seeding.has_ended(&t.info_hash));
    row
}

fn torrent_row(t: &TorrentView, seeding: bool, limits: Limits, have: Option<&[bool]>) -> Value {
    let status = match (t.state, t.finished) {
        ("error", _) => "error",
        _ if seeding => "active",
        ("paused", true) => "complete",
        ("paused", false) => "paused",
        (_, true) => "complete",
        _ => "active",
    };
    let files: Vec<Value> = t
        .files
        .as_ref()
        .map(|fs| fs.iter().map(|f| json!({ "index": (f.idx + 1).to_string(), "path": f.path, "kind": f.kind, "length": f.len.to_string(), "completedLength": f.progress.to_string(), "selected": f.included.to_string(), "hdPriority": f.priority })).collect())
        .unwrap_or_default();
    let mut row = json!({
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
        "hdSeenPeers": t.seen_peers,
        "hdAdded": t.added_at,
        "hdFinished": t.finished_at,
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
    });
    if let Some(files) = &t.files {
        let names = files.iter().map(|f| (f.path.clone(), f.len)).collect::<Vec<_>>();
        let suggested = hd_torrent::media::pick_files(&names).unwrap_or_else(|| (0..files.len()).collect());
        row["suggested"] = json!(suggested.iter().map(|i| (i + 1).to_string()).collect::<Vec<_>>());
    }
    if let Some(have) = have {
        row["hdMap"] = json!(piece_map(have, 120));
    }
    row
}

fn adding_status(p: &hd_torrent::engine::Pending) -> Value {
    adding_row(p.key, &p.name, p.error.as_deref(), p.choice.is_some())
}

fn adding_row(key: u64, name: &str, error: Option<&str>, choosing: bool) -> Value {
    json!({
        "gid": gid_text(ADDING | key),
        "status": if error.is_some() { "error" } else { "waiting" },
        "totalLength": "0",
        "completedLength": "0",
        "downloadSpeed": "0",
        "uploadSpeed": "0",
        "connections": "0",
        "errorCode": if error.is_some() { "1" } else { "0" },
        "errorMessage": error.unwrap_or_default(),
        "bittorrent": { "info": { "name": name } },
        "files": [],
        "hdKind": "torrent",
        // the file list is waiting for the user's choice (hd.choices / hd.choose)
        "hdChoice": choosing,
    })
}

#[cfg(test)]
#[path = "../../hd-torrent/tests/support/swarm.rs"]
mod swarm;

#[cfg(test)]
mod state_tests {
    use super::*;

    #[test]
    fn an_app_that_asks_for_itself_gets_the_suggested_files() {
        let suggested = |v: Value| add_options(&v).use_suggested;
        assert!(suggested(json!({ "hd-ask-files": "false" })) && suggested(json!({ "hd-ask-files": false })));
        assert!(!suggested(json!({})) && !suggested(json!({ "hd-ask-files": "true" })));
        // the Add sheet's preview is the question itself
        assert!(!suggested(json!({ "hd-ask-files": false, "hd-preview": true })));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn global_options_round_trip_and_override_legacy_host_only_after_a_folder_change() {
        use hd_torrent::engine::{Engine, EngineConfig, StorageMode};
        let _lock = swarm::engine_lock().await;
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("data");
        let legacy = tmp.path().join("Old downloads");
        let chosen = tmp.path().join("İndirilenler");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::write(tmp.path().join("host.json"), json!({"data":data,"downloads":legacy}).to_string()).unwrap();
        let places = crate::host::places_in(tmp.path());
        let engine = Engine::start(EngineConfig {
            data_dir: data.join("torrent"), default_download_dir: legacy.clone(), storage: StorageMode::Disk, listen_port: 0,
        }, Arc::new(|_| {})).await.unwrap();
        let make = || Arc::new(Hub::new("test".into(), places.data.clone(), places.downloads.clone(), engine.clone()));
        let hub = make();
        let defaults = dispatch(&hub, "aria2.getGlobalOption", &[]).await.unwrap();
        assert_eq!(defaults["dir"], json!(legacy));
        assert_eq!(defaults["hd-start-with-windows"], "false");
        assert_eq!(defaults["hd-sort-by-kind"], "false");
        assert_eq!(defaults["hd-ask-files"], "true");
        assert_eq!(defaults["listen-port"], "6891");
        assert_eq!(defaults["split"], "0");
        assert_eq!(destination(&hub, &json!({})).dir.as_ref(), Some(&legacy));
        drop(hub);

        let file = data.join("options.json");
        std::fs::write(&file, json!({"hd-sort-by-kind":true,"seed-time":"15","future-key":"keep"}).to_string()).unwrap();
        let hub = make();
        let initial = dispatch(&hub, "aria2.getGlobalOption", &[]).await.unwrap();
        assert_eq!(initial["dir"], json!(legacy));
        assert_eq!(initial["seed-time"], "15");
        let reply = handle(&hub, json!({"id":1, "method":"aria2.changeGlobalOption","params":["token:test",{
            "dir":chosen,"hd-video-sites":"true","split":"12","listen-port":6900,
            "hd-ask-files":false,"hd-player":"mpv","hd-passthrough":"true",
            "hd-subtitle-language":"EN","hd-remember-position":false,"hd-directlook":true,
            "seed-ratio":"1.25","seed-time":""
        }]})).await;
        assert_eq!(reply["result"], "OK");
        let now = dispatch(&hub, "aria2.getGlobalOption", &[]).await.unwrap();
        assert_eq!(now["dir"], json!(chosen));
        assert_eq!(now["hd-video-sites"], "true");
        assert_eq!(now["hd-subtitle-language"], "en");
        assert_eq!(now["max-connection-per-server"], "12");
        assert_eq!(now["seed-ratio"], "1.25");
        assert!(now.get("seed-time").is_none());
        assert!(engine.settings().passthrough && !engine.settings().ask_files);
        assert_eq!(dispatch(&hub, "hd.state", &[]).await.unwrap()["options"], now);
        let saved: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        assert_eq!(saved["future-key"], "keep");
        assert_eq!(saved["listen-port"], 6900);
        assert_eq!(saved["hd-video-sites"], true);
        assert_eq!(saved["dir"], json!(chosen));
        assert!(saved["seed-time"].is_null());
        drop(hub);
        let hub = make();
        assert_eq!(dispatch(&hub, "aria2.getGlobalOption", &[]).await.unwrap(), now);
        assert_eq!(hub.options.port(), 6900);
        assert_eq!(hub.options.connections(), 12);
        let default = destination(&hub, &json!({}));
        assert_eq!(default.dir.as_ref(), Some(&chosen));
        assert!(default.sort_by_kind);
        let add = |opts: Value| [json!(["https://example.org/movie.MKV?download=1"]), opts];
        for (opts, expected) in [
            (json!({"pause":true}), chosen.join("Videos")),
            (json!({"pause":true,"dir":legacy}), legacy.clone()),
            (json!({"pause":true,"out":"book.pdf"}), chosen.join("Documents")),
            (json!({"pause":true,"out":"data.bin"}), chosen.clone()),
        ] {
            let gid = dispatch(&hub, "aria2.addUri", &add(opts)).await.unwrap();
            let job = hub.http_job(gid_of(gid.as_str().unwrap()).unwrap()).unwrap();
            assert_eq!(job.dir, expected);
        }
        engine.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn retry_keeps_the_request_and_the_pending_torrent_id() {
        use hd_torrent::engine::{Engine, EngineConfig, StorageMode};
        let _lock = swarm::engine_lock().await;
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().to_path_buf();
        let downloads = data.join("downloads");
        let engine = Engine::start(EngineConfig {
            data_dir: data.clone(), default_download_dir: downloads.clone(), storage: StorageMode::Disk, listen_port: 0,
        }, Arc::new(|_| {})).await.unwrap();
        let checksum = "a".repeat(64);
        std::fs::write(data.join("jobs.json"), json!([{
            "gid":1, "url":"https://example.org/file", "dir":downloads, "name":"report.pdf",
            "sha256":checksum, "limit":2048, "target":null, "status":"error", "error":"Timed out"
        }]).to_string()).unwrap();
        let hub = Arc::new(Hub::new("test".into(), data, downloads, engine.clone()));
        let job = hub.retry_http(1).unwrap();
        assert!(hub.ended().is_empty());
        assert_eq!(job.requested_name(), Some("report.pdf"));
        assert_eq!(job.expected_sha256(), Some(checksum.as_str()));
        assert_eq!(job.limit(), 2048);
        assert!(matches!(job.phase(), Phase::Paused));
        assert!(hub.retry_http(1).is_none());

        let id = add_torrent(&hub, AddSource::Bytes {
            name: "invalid.torrent".into(), data: bytes::Bytes::from_static(b"invalid"),
        }, &json!({"max-download-limit":"64K"})).unwrap();
        let gid = gid_of(id.as_str().unwrap()).unwrap();
        let failed = || status_of(&hub, gid).is_some_and(|row| row["status"] == "error");
        assert!(swarm::wait_for(10, failed).await);
        assert_eq!(dispatch(&hub, "aria2.unpause", std::slice::from_ref(&id)).await.unwrap(), id);
        assert!(swarm::wait_for(10, failed).await);
        assert_eq!(hub.limit(gid), 64 << 10);
        engine.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn queue_admits_one_at_a_time_and_obeys_rpc_changes() {
        use hd_torrent::engine::{Engine, EngineConfig, StorageMode};
        let _lock = swarm::engine_lock().await;
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().to_path_buf();
        let downloads = data.join("downloads");
        let engine = Engine::start(EngineConfig {
            data_dir: data.clone(), default_download_dir: downloads.clone(), storage: StorageMode::Disk, listen_port: 0,
        }, Arc::new(|_| {})).await.unwrap();
        let hub = Arc::new(Hub::new("test".into(), data.clone(), downloads.clone(), engine.clone()));
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let addr = listener.local_addr().unwrap();
        // Only complete a response when the test grants it a permit.
        let permits = Arc::new(tokio::sync::Semaphore::new(0));
        let gate = permits.clone();
        let app = axum::Router::new().fallback(move || {
            let gate = gate.clone();
            async move {
                gate.acquire().await.unwrap().forget();
                "payload"
            }
        });
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap(); });
        dispatch(&hub, "aria2.changeGlobalOption", &[json!({"max-concurrent-downloads":1, "hd-slow-mode":true})]).await.unwrap();
        assert_eq!(engine.session.ratelimits.get_download_bps().unwrap().get(), 1 << 20);
        let mut ids = Vec::new();
        for name in ["first", "second", "third", "fourth"] {
            ids.push(dispatch(&hub, "aria2.addUri", &[json!([format!("http://{addr}/{name}")]), json!({"max-download-limit":"64K"})]).await.unwrap());
        }
        let status = |i: usize| status_of(&hub, gid_of(ids[i].as_str().unwrap()).unwrap()).unwrap();
        assert_eq!(status(0)["status"], "active");
        assert_eq!(status(1)["status"], "waiting");
        assert_eq!(dispatch(&hub, "aria2.changePosition", &[ids[2].clone(), json!(-1), json!("POS_CUR")]).await.unwrap(), 0);
        assert_eq!(dispatch(&hub, "aria2.tellWaiting", &[]).await.unwrap()[0]["gid"], ids[2]);
        dispatch(&hub, "aria2.changeOption", &[ids[2].clone(), json!({"max-download-limit":"128K"})]).await.unwrap();
        let restored = Arc::new(Hub::new("test".into(), data, downloads, engine.clone()));
        // (the one that ran comes first)
        let waiting = dispatch(&restored, "aria2.tellWaiting", &[]).await.unwrap();
        assert_eq!((&waiting[0]["gid"], &waiting[1]["gid"]), (&ids[0], &ids[2]));
        assert_eq!(dispatch(&restored, "aria2.getOption", &ids[2..3]).await.unwrap()["max-download-limit"], "131072");
        drop(restored);
        dispatch(&hub, "aria2.pause", &ids[1..2]).await.unwrap();
        permits.add_permits(1);
        assert!(swarm::wait_for(10, || status(0)["status"] == "complete").await);
        hub.advance().await;
        assert_eq!(status(2)["status"], "active");
        assert_eq!(status(1)["status"], "paused");
        assert_eq!(status(3)["status"], "waiting");
        dispatch(&hub, "aria2.forceStart", &ids[3..]).await.unwrap();
        assert_eq!(status(3)["status"], "active");
        let swarm = swarm::Swarm::start(&[swarm::MIB]).await;
        let addition = add_torrent(&hub, AddSource::Bytes {
            name: "queued.torrent".into(), data: swarm.torrent_bytes.clone(),
        }, &json!({"max-download-limit":"256K"})).unwrap();
        let gid = gid_of(addition.as_str().unwrap()).unwrap();
        assert!(swarm::wait_for(30, || hub.canonical(gid) != gid).await);
        let Named::Torrent(id) = hub::named(hub.canonical(gid)) else { unreachable!() };
        let handle = engine.handle(id).unwrap();
        handle.wait_until_initialized().await.unwrap();
        hub.advance().await;
        assert!(handle.is_paused());
        assert_eq!(status_of(&hub, gid).unwrap()["hdQueuePosition"], 0);
        assert_eq!(hub.limit(gid), 256 << 10);
        dispatch(&hub, "aria2.forceStart", &[addition.clone()]).await.unwrap();
        assert!(!handle.is_paused());
        assert_eq!(hub.limit(gid), 256 << 10);
        dispatch(&hub, "aria2.pause", std::slice::from_ref(&addition)).await.unwrap();
        dispatch(&hub, "aria2.unpause", &[addition]).await.unwrap();
        assert_eq!(status_of(&hub, gid).unwrap()["status"], "waiting");
        hub.start_for_watch(id).await.unwrap();
        assert!(!handle.is_paused());
        assert_eq!(status_of(&hub, gid).unwrap()["status"], "active");
        permits.add_permits(2);
        assert!(swarm::wait_for(10, || status(2)["status"] == "complete" && status(3)["status"] == "complete").await);
        server.abort();
        engine.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn player_routes_require_a_token_and_scope_external_links_to_one_file() {
        use hd_torrent::engine::{Engine, EngineConfig, StorageMode};

        let _lock = swarm::engine_lock().await;
        let sw = swarm::Swarm::start_video(&[swarm::MIB, swarm::MIB]).await;
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().to_path_buf();
        let downloads = data.join("downloads");
        let e = Engine::start(EngineConfig {
            data_dir: data.clone(), default_download_dir: downloads.clone(), storage: StorageMode::Disk, listen_port: 0,
        }, Arc::new(|_| {})).await.unwrap();
        let (id, _) = sw.engine_add(&e).await;
        e.select_files(id, &[0], true).await.unwrap();
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        e.port.set(port).unwrap();
        let hub = Arc::new(Hub::new("test".into(), data, downloads, e.clone()));
        let version = handle(&hub, json!({"id":1,"method":"aria2.getVersion","params":["token:test"]})).await;
        let features = version["result"]["enabledFeatures"].as_array().unwrap();
        for feature in ["BitTorrent", "HTTPS", "HyperDownload", "window", "player"] {
            assert!(features.iter().any(|v| v == feature), "missing {feature}");
        }
        let app = crate::player_routes::routes(hub.clone())
            .merge(hd_torrent::server::router(e.clone()))
            .layer(axum::middleware::from_fn_with_state((hub, port), crate::guard));
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap(); });
        let origin = e.base_url();
        let gid = gid_text(TORRENT | id as u64);
        tokio::task::spawn_blocking(move || {
            let agent: ureq::Agent = ureq::Agent::config_builder().proxy(None).http_status_as_error(false)
                .timeout_global(Some(std::time::Duration::from_secs(15))).build().into();
            for path in ["/player/", "/player/app.js", "/player/app.css", "/player/look"] {
                let url = format!("{origin}{path}");
                let missing = agent.get(&url).header("Origin", &origin).call().unwrap();
                assert_eq!(missing.status().as_u16(), 401);
                let ok = agent.get(&format!("{url}?token=test")).header("Origin", &origin).call().unwrap();
                assert_eq!(ok.status().as_u16(), 200);
            }
            let session = format!("{origin}/player/session/{gid}/2");
            let open = || {
                let reply = agent.post(&session).header("Origin", &origin).header("x-hd-token", "test").send("{}").unwrap();
                assert_eq!(reply.status().as_u16(), 200);
                serde_json::from_str::<Value>(&reply.into_body().read_to_string().unwrap()).unwrap()
            };
            assert_eq!(agent.post(&session).header("Origin", &origin).send("{}").unwrap().status().as_u16(), 401);
            let state = open();
            assert_eq!(state["file"], 1);
            let link = state["link"].as_str().unwrap();
            let scoped = link.split_once("?token=").unwrap().1;
            assert_ne!(scoped, "test");
            assert_eq!(agent.get(link).header("Range", "bytes=0-1").call().unwrap().status().as_u16(), 206);
            let other = format!("{origin}/api/torrents/{id}/stream/0?token={scoped}");
            assert_eq!(agent.get(&other).call().unwrap().status().as_u16(), 401);
            assert_eq!(agent.get(link).header("Origin", "https://example.org").call().unwrap().status().as_u16(), 403);
            let pos = format!("{origin}/api/torrents/{id}/position");
            let saved = agent.post(&pos).header("Origin", &origin).header("x-hd-token", "test")
                .header("Content-Type", "application/json").send(r#"{"file":1,"secs":124,"duration_secs":1080}"#).unwrap();
            assert_eq!(saved.status().as_u16(), 204);
            assert_eq!(open()["position"], 124.0);
        }).await.unwrap();
        assert!(e.view(id, true).unwrap().files.unwrap().iter().all(|f| f.included));
        server.abort();
        e.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn removing_with_files_takes_the_torrents_files_and_no_finished_download() {
        use hd_torrent::engine::{Engine, EngineConfig, StorageMode};
        let _lock = swarm::engine_lock().await;
        let sw = swarm::Swarm::start(&[swarm::MIB + 377, swarm::MIB + 378]).await;
        let tmp = tempfile::tempdir().unwrap();
        let (data, downloads) = (tmp.path().join("data"), tmp.path().join("downloads"));
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(&downloads).unwrap();
        let finished = downloads.join("finished.zip");
        std::fs::write(&finished, b"zip").unwrap();
        let jobs = json!([{"gid":7,"url":"http://127.0.0.1:9/finished.zip","dir":downloads,"target":finished,"status":"complete","error":null}]);
        std::fs::write(data.join("jobs.json"), jobs.to_string()).unwrap();
        let e = Engine::start(EngineConfig {
            data_dir: data.clone(), default_download_dir: downloads.clone(), storage: StorageMode::Disk, listen_port: 0,
        }, Arc::new(|_| {})).await.unwrap();
        let hub = Arc::new(Hub::new("test".into(), data, downloads, e.clone()));
        for method in ["hd.removeWithFiles", "aria2.remove"] {
            let (id, _) = sw.engine_add(&e).await;
            assert!(swarm::wait_for(60, || e.view(id, false).is_some_and(|v| v.finished)).await);
            let paths: Vec<PathBuf> = (0..2).map(|f| e.file_path(id, f).unwrap()).collect();
            dispatch(&hub, method, &[json!(gid_text(TORRENT | id as u64))]).await.unwrap();
            assert!(e.view(id, false).is_none());
            assert_eq!(paths.iter().all(|p| p.exists()), method == "aria2.remove", "{method}");
        }
        // (rustyfiles moves a finished file to the Recycle Bin itself)
        dispatch(&hub, "hd.removeWithFiles", &[json!(gid_text(7))]).await.unwrap();
        assert!(status_of(&hub, 7).is_none() && finished.exists());
        assert!(dispatch(&hub, "hd.removeWithFiles", &[json!(gid_text(7))]).await.is_err());
        e.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn everything_is_paused_and_goes_on_at_once() {
        use hd_torrent::engine::{Engine, EngineConfig, StorageMode};
        let _lock = swarm::engine_lock().await;
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().to_path_buf();
        let engine = Engine::start(EngineConfig {
            data_dir: data.clone(), default_download_dir: data.join("downloads"), storage: StorageMode::Disk, listen_port: 0,
        }, Arc::new(|_| {})).await.unwrap();
        let hub = Arc::new(Hub::new("test".into(), data.clone(), data.join("downloads"), engine.clone()));
        // (it takes connections and never answers)
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let addr = listener.local_addr().unwrap();
        dispatch(&hub, "aria2.changeGlobalOption", &[json!({"max-concurrent-downloads":1})]).await.unwrap();
        for name in ["first", "second", "third"] {
            dispatch(&hub, "aria2.addUri", &[json!([format!("http://{addr}/{name}")])]).await.unwrap();
        }
        let count = |status: &str| all(&hub).iter().filter(|r| r["status"] == status).count();
        for _ in 0..2 {
            assert!(swarm::wait_for(10, || (count("active"), count("waiting")) == (1, 2)).await);
            assert_eq!(dispatch(&hub, "aria2.pauseAll", &[]).await.unwrap(), "OK");
            assert!(swarm::wait_for(10, || count("paused") == 3).await, "a paused download leaves no slot to the next");
            dispatch(&hub, "aria2.unpauseAll", &[]).await.unwrap();
        }
        engine.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn two_local_peers_and_a_change_from_the_files_tab() {
        use hd_torrent::engine::{Engine, EngineConfig, StorageMode};
        let _lock = swarm::engine_lock().await;
        let sw = swarm::Swarm::start(&[4 * swarm::MIB, 4 * swarm::MIB]).await;
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().to_path_buf();
        let downloads = data.join("downloads");
        let e = Engine::start(EngineConfig {
            data_dir: data.clone(), default_download_dir: downloads.clone(), storage: StorageMode::Disk, listen_port: 0,
        }, Arc::new(|_| {})).await.unwrap();
        let hub = Arc::new(Hub::new("test".into(), data, downloads, e.clone()));
        // Keep the first connection alive until the second local seed joins.
        e.session.ratelimits.set_download_bps(std::num::NonZeroU32::new(128 * 1024));
        let (id, _) = sw.engine_add(&e).await;
        let gid = gid_text(TORRENT | id as u64);
        let target = std::net::SocketAddr::from(([127, 0, 0, 1], e.session.listen_addr().unwrap().port()));
        let _seed = sw.add_seeder_dialing(target).await;
        let request = |method: &str| json!({"id":1,"method":method,"params":["token:test",gid]});
        assert!(swarm::wait_for(30, || e.peers(id).unwrap().len() >= 2).await);
        let reply = handle(&hub, request("hd.peers")).await;
        let peers = reply["result"].as_array().unwrap();
        assert!(peers.len() >= 2);
        assert_ne!(peers[0]["address"], peers[1]["address"]);
        assert!(peers[0]["downloaded"].is_u64());
        assert_eq!(handle(&hub, request("hd.trackers")).await["result"], json!([]));
        let mut change = request("aria2.changeOption");
        change["params"].as_array_mut().unwrap().push(json!({"select-file":"2"}));
        assert_eq!(handle(&hub, change).await["result"], "OK");
        let status = handle(&hub, request("aria2.tellStatus")).await;
        let files = &status["result"]["files"];
        assert_eq!(files[0]["selected"], "false");
        assert_eq!(files[1]["selected"], "true");
        assert_eq!(files[1]["index"], "2");
        assert!(files[1]["kind"].is_string());
        e.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_link_asked_for_twice_is_one_download() {
        use hd_torrent::engine::{Engine, EngineConfig, StorageMode};
        let dir = tempfile::tempdir().unwrap();
        let (data, downloads) = (dir.path().join("data"), dir.path().join("out"));
        std::fs::create_dir_all(&data).unwrap();
        let e = Engine::start(EngineConfig {
            data_dir: data.clone(), default_download_dir: downloads.clone(), storage: StorageMode::Disk, listen_port: 0,
        }, Arc::new(|_| {})).await.unwrap();
        async fn add(hub: &Arc<Hub>, url: &str, options: Value) -> String {
            let mut options = options;
            options["pause"] = json!(true);
            let reply = handle(hub, json!({"id":1,"method":"aria2.addUri","params":["token:test",[url],options]})).await;
            reply["result"].as_str().unwrap_or_else(|| panic!("{reply}")).to_string()
        }
        let file = axum::Router::new().fallback(|| async { ([("content-disposition", "attachment; filename=\"report.pdf\"")], "payload") });
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let asked = format!("http://{}/get", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, file).await.unwrap(); });
        let hub = Arc::new(Hub::new("test".into(), data.clone(), downloads.clone(), e.clone()));
        let looked = add(&hub, &asked, json!({})).await;
        let row = dispatch(&hub, "hd.probe", &[json!(looked)]).await.unwrap();
        assert_eq!((&row["status"], &row["totalLength"]), (&json!("paused"), &json!("7")));
        assert_eq!(row["files"][0]["path"], json!(downloads.join("report.pdf")));
        assert!(!downloads.join("report.pdf").exists());
        dispatch(&hub, "aria2.remove", &[json!(looked)]).await.unwrap();

        // rustyfiles asks where a browser download goes: it waits, also for "Resume all", and then goes there
        let elsewhere = dir.path().join("elsewhere");
        let asks = add(&hub, &asked, json!({"pause":true,"hd-ask-dir":true,"referer":"https://site.example/list"})).await;
        pause_all(&hub, false).await;
        let row = dispatch(&hub, "aria2.tellStatus", &[json!(asks)]).await.unwrap();
        assert_eq!((&row["status"], &row["hdAwaitingDir"], &row["hdReferer"]), (&json!("paused"), &json!(true), &json!("https://site.example/list")));
        assert!(dispatch(&hub, "aria2.changeOption", &[json!(asks), json!({"dir":"elsewhere"})]).await.is_err(), "a whole path only");
        assert!(dispatch(&hub, "hd.goOnWith", &[json!(asks), json!("report.pdf")]).await.is_err(), "a whole path only");
        assert!(dispatch(&hub, "hd.goOnWith", &[json!(asks), json!(downloads.join("report.pdf"))]).await.is_err(), "nothing is there");
        dispatch(&hub, "aria2.changeOption", &[json!(asks), json!({"dir":elsewhere})]).await.unwrap();
        handle(&hub, json!({"id":1,"method":"aria2.unpause","params":["token:test",asks]})).await;
        for _ in 0..200 {
            if elsewhere.join("report.pdf").exists() { break; }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        assert_eq!(std::fs::read_to_string(elsewhere.join("report.pdf")).unwrap(), "payload");
        assert!(!downloads.join("report.pdf").exists());
        assert!(!hub.is_asking(gid_of(&asks).unwrap()));
        for _ in 0..200 {
            if hub.forget(gid_of(&asks).unwrap()) { break; }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        server.abort();
        drop(hub);

        // (port 9 answers nobody: nothing here is started)
        let link = "http://127.0.0.1:9/get?id=1";
        let hub = Arc::new(Hub::new("test".into(), data.clone(), downloads.clone(), e.clone()));
        let first = add(&hub, link, json!({})).await;
        assert_eq!(add(&hub, "http://127.0.0.1:9/get?id=1#again", json!({})).await, first);
        assert_ne!(add(&hub, "http://127.0.0.1:9/get?id=2", json!({})).await, first, "another file of the same page");
        assert_ne!(add(&hub, link, json!({"out":"other.zip"})).await, first, "a copy the user named");
        assert_ne!(add(&hub, link, json!({"dir":dir.path().join("else")})).await, first, "a copy in another folder");
        assert_eq!(hub.http_jobs().len(), 4);
        let fresh = "http://127.0.0.1:9/get?id=3";
        assert!(hub.set_http_url(gid_of(&first).unwrap(), fresh.into()));
        assert_eq!(add(&hub, fresh, json!({})).await, first, "the link that took its place");
        drop(hub);

        let hub = Arc::new(Hub::new("test".into(), data.clone(), downloads.clone(), e.clone()));
        assert_eq!(add(&hub, fresh, json!({})).await, first, "also after a restart");
        // cancelled: the link is a new download
        handle(&hub, json!({"id":1,"method":"aria2.remove","params":["token:test",first]})).await;
        assert_ne!(add(&hub, fresh, json!({})).await, first);
        drop(hub);

        // one that failed in an earlier run, from a list written before the link was kept
        let failed = json!([{"gid":7,"url":link,"dir":downloads,"target":null,"status":"error","error":"HTTP 403"}]);
        std::fs::write(data.join("jobs.json"), failed.to_string()).unwrap();
        let hub = Arc::new(Hub::new("test".into(), data, downloads, e.clone()));
        assert_eq!(add(&hub, link, json!({})).await, gid_text(7));
        assert!(hub.ended().is_empty());
        e.shutdown().await;
    }

    #[test]
    fn pause_accepts_aria2_strings_and_json_booleans() {
        assert!(!force_on_add(&json!({})));
        assert!(!force_on_add(&json!({"hd-queue":true})));
        assert!(force_on_add(&json!({"hd-queue":false})));
        assert!(add_options(&json!({"pause":"true"})).paused);
        assert!(add_options(&json!({"pause":true})).paused);
        assert!(!add_options(&json!({"pause":"false"})).paused);
        assert!(!add_options(&json!({})).paused);
        assert!(METHODS.contains(&"hd.claimChoice"));
        assert!(METHODS.contains(&"hd.setUrl"));
    }

    #[test]
    fn the_popup_gets_the_unfinished_downloads_only_and_few_of_them() {
        let http = |status: &str, name: &str, speed: u64| json!({"gid":"01","status":status,"totalLength":"1000","completedLength":"400",
            "downloadSpeed":speed.to_string(),"errorMessage":"","files":[{"path":format!("C:\\\\dl\\\\{name}"),"uris":[{"uri":"https://e.com/x?token=1"}]}]});
        let mut rows = vec![http("active", "a.zip", 100), http("complete", "b.zip", 0), http("error", "c.zip", 0), http("removed", "d.zip", 0)];
        let mut seeding = http("active", "e.mkv", 0);
        seeding["hdSeeding"] = json!(true);
        rows.push(seeding);
        let s = popup_status(&rows, json!({"enabled": true}));
        assert_eq!(s["items"].as_array().unwrap().iter().map(|i| i["name"].as_str().unwrap()).collect::<Vec<_>>(), ["a.zip", "c.zip"]);
        assert_eq!((&s["active"], &s["speed"], &s["totalItems"], &s["items"][0]["eta"]), (&json!(1), &json!(100), &json!(2), &json!(6)));
        assert_eq!(s["turtle"]["enabled"], true);
        let many = vec![http("paused", &"n".repeat(400), 0); 20];
        let s = popup_status(&many, Value::Null);
        assert_eq!((s["items"].as_array().unwrap().len(), &s["pausedCount"], &s["totalItems"]), (8, &json!(20), &json!(20)));
        assert_eq!(s["items"][0]["name"].as_str().unwrap().len(), 180);
    }

    #[test]
    fn hd_state_includes_http_torrent_adding_and_video_with_their_bars() {
        assert!(METHODS.contains(&"hd.state"));
        assert!(METHODS.contains(&"hd.peers"));
        assert!(METHODS.contains(&"hd.trackers"));
        let dir = PathBuf::from("Downloads");
        let limits = Limits { ratio: 1.5, time_minutes: Some(30.0) };
        let http = hd_engine::Status {
            phase: Phase::Running, name: Some("book.pdf".into()), total: Some(100), done: 25,
            speed: 1024, connections: 1, resumable: true,
            segments: vec![hd_engine::Segment { start: 0, end: 100, done: 25, active: true }], trying_again: None,
        };
        let torrent = TorrentView {
            id: 2, info_hash: "a".repeat(40), name: "archive.iso".into(), state: "live", error: None,
            progress_bytes: 50, total_bytes: 100, torrent_bytes: 100, finished: false, uploaded: 10,
            added_at: Some(10), finished_at: None,
            down: 1.0, up: 0.5, eta: Some(1), peers: 3, seen_peers: 5, file_count: 1, main_file: None,
            output_folder: "Downloads".into(), files: None, display_title: "archive.iso".into(), year: None, quality: None,
        };
        let plain = torrent_row(&torrent, false, limits, Some(&[true, false]));
        let video = TorrentView {
            id: 4, info_hash: "b".repeat(40), name: "Film.2026.mkv".into(), display_title: "Film (2026)".into(),
            state: "paused", finished: true, progress_bytes: 100, down: 0.0, up: 0.0, eta: None,
            main_file: Some(0), ..torrent
        };
        let rows = vec![
            http_status(1, &http, "https://example.org/book.pdf", &dir, Some(dir.join("book.pdf"))),
            plain,
            adding_row(3, "magnet", None, false),
            torrent_row(&video, false, limits, Some(&[true, true])),
        ];
        let answer = state(rows, global_options(limits, &dir), json!({ "free": 5_000_000_000u64, "drive": "D:" }));
        let downloads = answer["downloads"].as_array().unwrap();
        assert_eq!(downloads.len(), 4);
        assert_eq!(downloads[0]["hdKind"], "http");
        assert_eq!(downloads[0]["hdSegments"], json!([[0, 100, 25, true]]));
        assert_eq!(downloads[1]["hdKind"], "torrent");
        assert_eq!(downloads[1]["hdMap"], "90");
        assert_eq!(downloads[1]["hdSeenPeers"], 5);
        assert!(downloads[1]["hdMainFile"].is_null());
        assert_eq!(downloads[2]["gid"], gid_text(ADDING | 3));
        assert_eq!(downloads[2]["status"], "waiting");
        assert_eq!(downloads[2]["hdChoice"], false);
        assert_eq!(downloads[3]["status"], "complete");
        assert_eq!(downloads[3]["hdTitle"], "Film (2026)");
        assert_eq!(downloads[3]["hdMainFile"], "1");
        assert_eq!(downloads[3]["hdMap"], "99");
        assert_eq!(answer["stat"], json!({
            "downloadSpeed": "1049600", "uploadSpeed": "524288", "numActive": "2",
            "numWaiting": "1", "numStopped": "1", "numStoppedTotal": "1"
        }));
        assert_eq!(answer["options"], json!({
            "dir": "Downloads", "seed-ratio": "1.5", "seed-time": "30",
            "max-overall-download-limit": "0", "max-overall-upload-limit": "0", "max-concurrent-downloads": "0"
        }));
        assert_eq!(answer["disk"]["free"], 5_000_000_000u64);
    }

    #[test]
    fn paused_and_failed_jobs_stay_visible_when_disk_space_is_unknown() {
        let dir = PathBuf::from("Downloads");
        let paused = hd_engine::Status {
            phase: Phase::Paused, name: Some("clip.mp4".into()), total: Some(200), done: 50,
            speed: 0, connections: 0, resumable: true, segments: vec![], trying_again: None,
        };
        let rows = vec![
            http_status(1, &paused, "https://example.org/clip.mp4", &dir, Some(dir.join("clip.mp4"))),
            adding_row(1, "magnet", Some("no peers"), false),
        ];
        let answer = state(rows, json!({}), json!({ "free": null }));
        assert_eq!(answer["stat"]["numWaiting"], "1");
        assert_eq!(answer["stat"]["numStopped"], "1");
        assert_eq!(answer["downloads"][0]["files"][0]["path"], dir.join("clip.mp4").display().to_string());
        assert_eq!(answer["downloads"][1]["errorMessage"], "no peers");
        assert!(answer["disk"]["free"].is_null());
    }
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
