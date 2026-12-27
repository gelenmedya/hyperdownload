//! The native messaging host: what the browser extension talks to (`hyperdownload.exe --native-host`, started by Chrome or Edge with
//! the extension's origin as its argument). Messages are JSON, each after its length (4 bytes, little-endian), on stdin and stdout.
//!
//!   {"type":"ping"}                          -> {"ok":true,"version":"0.1.0"}
//!   {"type":"add","url":…,"name":…,"referer":…,"cookie":…,"userAgent":…}
//!                                            -> {"ok":true,"gid":"…"} or {"ok":false,"error":"…"}
//!   {"type":"status"}                        -> what the popup shows (`hd.popupStatus`); "running":false when it is not running
//!   {"type":"control","action":…,"gid":…}    -> {"ok":true} (see `action_call`)
//!
//! Where the program keeps its data, where downloads go and which rustyfiles shows them come from `host.json` beside the exe,
//! written by rustyfiles when it installs the add-on (`{"data": …, "downloads": …, "rustyfiles": …}`). The running program is found by
//! its `rpc.json` there, and started when it is not running; once a download is added, rustyfiles is asked to show it
//! (`rustyfiles.exe --hd-follow=<gid>`, which a running rustyfiles takes as a message to its window). `"askFirst": true` there has a
//! web download wait, paused, until rustyfiles has asked where it goes; `"opensLinks": true` hands magnet links and .torrent files to it.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

pub struct Places {
    pub data: PathBuf,
    pub downloads: PathBuf,
    pub rustyfiles: Option<PathBuf>,
    /// rustyfiles asks before a browser download starts (where it goes, a file that is there already).
    pub ask_first: bool,
    /// rustyfiles shows the choice of files for magnet links and .torrent files (`--hd-open=`).
    pub opens_links: bool,
}

pub fn places() -> Places {
    let exe_dir = std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf)).unwrap_or_default();
    places_in(&exe_dir)
}

pub(crate) fn places_in(exe_dir: &Path) -> Places {
    let v: Value = std::fs::read(exe_dir.join("host.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or(Value::Null);
    let path = |k: &str| v.get(k).and_then(Value::as_str).filter(|s| !s.is_empty()).map(PathBuf::from);
    Places {
        data: path("data").unwrap_or_else(crate::hub::default_data_dir),
        downloads: path("downloads").unwrap_or_else(crate::hub::default_downloads),
        rustyfiles: path("rustyfiles").filter(|p| p.is_file()),
        ask_first: v["askFirst"] == true,
        opens_links: v["opensLinks"] == true,
    }
}

/// Whether the program was started as a browser's native messaging host: by Chrome or Edge (the extension's origin as the argument,
/// or `--native-host`), or by Firefox (the path of the host's manifest, then the id of the extension that asked).
pub fn is_native_host(args: &[String]) -> bool {
    match args.first().map(String::as_str) {
        Some("--native-host") => true,
        Some(a) if a.starts_with("chrome-extension://") => true,
        Some(a) if a.to_ascii_lowercase().ends_with(".json") => args.get(1).is_some_and(|id| id.contains('@') || id.starts_with('{')),
        _ => false,
    }
}

fn read_message(input: &mut impl Read) -> Option<Value> {
    let mut len = [0u8; 4];
    input.read_exact(&mut len).ok()?;
    let n = u32::from_le_bytes(len) as usize;
    // (the browser sends at most 4 GB; anything over 1 MB is not one of ours)
    if n > 1 << 20 {
        return None;
    }
    let mut buf = vec![0u8; n];
    input.read_exact(&mut buf).ok()?;
    serde_json::from_slice(&buf).ok()
}

fn write_message(out: &mut impl Write, v: &Value) {
    let bytes = serde_json::to_vec(v).unwrap_or_default();
    let _ = out.write_all(&(bytes.len() as u32).to_le_bytes());
    let _ = out.write_all(&bytes);
    let _ = out.flush();
}

/// A JSON-RPC call to the running program.
pub fn call(port: u16, token: &str, method: &str, mut params: Vec<Value>) -> Result<Value, String> {
    params.insert(0, json!(format!("token:{token}")));
    let body = json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params }).to_string();
    let agent: ureq::Agent = ureq::Agent::config_builder().proxy(None).timeout_global(Some(Duration::from_secs(10))).http_status_as_error(false).build().into();
    let text = agent
        .post(&format!("http://127.0.0.1:{port}/jsonrpc"))
        .header("Content-Type", "application/json")
        .send(body)
        .map_err(|e| e.to_string())?
        .into_body()
        .read_to_string()
        .map_err(|e| e.to_string())?;
    let v: Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    match v.get("error") {
        Some(e) => Err(e.get("message").and_then(Value::as_str).unwrap_or("error").to_string()),
        None => Ok(v.get("result").cloned().unwrap_or(Value::Null)),
    }
}

/// The program that `rpc.json` names, when it is there. One that is too busy to answer in time is there too: it was taken for a
/// dead one, its `rpc.json` was removed, and from then on nobody found it ("did not start", issue 35).
fn running(data: &Path) -> Option<(u16, String)> {
    let v: Value = serde_json::from_slice(&std::fs::read(data.join("rpc.json")).ok()?).ok()?;
    let port = u16::try_from(v.get("port")?.as_u64()?).ok()?;
    let token = v.get("token")?.as_str()?.to_string();
    match call(port, &token, "aria2.getVersion", vec![]) {
        Ok(_) => Some((port, token)),
        Err(e) if e.starts_with("timeout") => Some((port, token)),
        Err(_) => None,
    }
}

/// The running program, started first when it is not running.
pub fn connect(p: &Places) -> Result<(u16, String), String> {
    if let Some(r) = running(&p.data) {
        return Ok(r);
    }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let _ = std::fs::create_dir_all(&p.data);
    let _ = std::fs::remove_file(p.data.join("rpc.json"));
    let start = |breakaway: bool| {
        let mut cmd = std::process::Command::new(&exe);
        cmd.arg("serve").arg("--data").arg(&p.data).arg("--downloads").arg(&p.downloads);
        cmd.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            // its own process, apart from the browser's (it goes on when the browser closes); no console
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            const DETACHED_PROCESS: u32 = 0x0000_0008;
            const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
            cmd.creation_flags(CREATE_NO_WINDOW | DETACHED_PROCESS | if breakaway { CREATE_BREAKAWAY_FROM_JOB } else { 0 });
        }
        #[cfg(not(windows))]
        let _ = breakaway;
        cmd.spawn()
    };
    // A job that does not allow leaving it (the one a double-clicked .torrent was started in, on a fresh Windows 11) refuses
    // the breakaway with "Access is denied" (os error 5), and the download never began: the engine then starts inside that job.
    if let Err(e) = start(true) {
        if e.raw_os_error() != Some(5) {
            return Err(e.to_string());
        }
        start(false).map_err(|e| e.to_string())?;
    }
    let until = Instant::now() + Duration::from_secs(15);
    while Instant::now() < until {
        std::thread::sleep(Duration::from_millis(150));
        if let Some(r) = running(&p.data) {
            return Ok(r);
        }
    }
    Err("hyperdownload did not start".into())
}

/// Whether it is an http or https address, however its scheme is written ("HTTPS://" is one too).
pub fn is_web(url: &str) -> bool {
    url.split_once("://").is_some_and(|(s, _)| s.eq_ignore_ascii_case("http") || s.eq_ignore_ascii_case("https"))
}

/// What the extension may hand over: a web link, or a magnet link (from the right-click menu).
fn is_addable(url: &str) -> bool {
    is_web(url) || url.get(..7).is_some_and(|p| p.eq_ignore_ascii_case("magnet:"))
}

/// rustyfiles shows a download as a card of its Status Center (a running one takes the message to its window).
pub fn show_in_rustyfiles(p: &Places, gid: &str) -> bool {
    start_rustyfiles(p, &[format!("--hd-follow={gid}")])
}

/// Hands a magnet link or a .torrent file to rustyfiles, which shows its files and asks where they go. `page`: where the link was
/// (rustyfiles sorts by site). False when it is not set up for that, or did not start.
pub fn open_in_rustyfiles(p: &Places, target: &str, page: Option<&str>) -> bool {
    p.opens_links && open_args(target, page).is_some_and(|args| start_rustyfiles(p, &args))
}

/// The arguments for [`open_in_rustyfiles`]: a text from a web page, so nothing but a link of a sane length passes. Pure.
fn open_args(target: &str, page: Option<&str>) -> Option<Vec<String>> {
    let plain = |s: &str, most: usize| !s.is_empty() && s.len() <= most && !s.chars().any(char::is_control);
    if !plain(target, 8192) { return None; }
    let mut args = vec![format!("--hd-open={target}")];
    args.extend(page.filter(|u| plain(u, 2048) && is_web(u)).map(|u| format!("--hd-ref={u}")));
    Some(args)
}

fn start_rustyfiles(p: &Places, args: &[String]) -> bool {
    let Some(rf) = &p.rustyfiles else { return false };
    let mut cmd = std::process::Command::new(rf);
    cmd.args(args);
    cmd.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const DETACHED: u32 = 0x0800_0000 | 0x0000_0008; // CREATE_NO_WINDOW | DETACHED_PROCESS
        const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
        // (a job that may not be left refuses the breakaway, as in `connect`: started inside it then)
        if cmd.creation_flags(DETACHED | CREATE_BREAKAWAY_FROM_JOB).spawn().is_ok() {
            return true;
        }
        cmd.creation_flags(DETACHED);
    }
    cmd.spawn().is_ok()
}

fn add(p: &Places, msg: &Value) -> Value {
    let Some(url) = msg.get("url").and_then(Value::as_str).filter(|u| is_addable(u)) else {
        return json!({ "ok": false, "error": "no http, https or magnet link" });
    };
    let page = msg["page"].as_str().or_else(|| msg["referer"].as_str());
    if !is_web(url) && open_in_rustyfiles(p, url, page) {
        return json!({ "ok": true });
    }
    let (port, token) = match connect(p) {
        Ok(r) => r,
        Err(e) => return json!({ "ok": false, "error": e }),
    };
    let mut headers = Vec::new();
    if let Some(c) = msg.get("cookie").and_then(Value::as_str).filter(|c| !c.is_empty()) {
        headers.push(json!(format!("Cookie: {c}")));
    }
    if let Some(ua) = msg.get("userAgent").and_then(Value::as_str).filter(|u| !u.is_empty()) {
        headers.push(json!(format!("User-Agent: {ua}")));
    }
    // Let the running engine choose the current folder, even for an older host.json.
    let mut options = json!({ "header": headers });
    if let Some(n) = msg.get("name").and_then(Value::as_str).filter(|n| !n.is_empty()) {
        options["out"] = json!(n);
    }
    if let Some(r) = msg.get("referer").and_then(Value::as_str).filter(|r| !r.is_empty()) {
        options["referer"] = json!(r);
    }
    if let Some(f) = msg.get("finalUrl").and_then(Value::as_str).filter(|f| *f != url) {
        options["hd-fallback-uri"] = json!(f);
    }
    let ask = p.ask_first && p.rustyfiles.is_some() && is_web(url);
    if ask {
        (options["pause"], options["hd-ask-dir"]) = (json!(true), json!(true));
    }
    match call(port, &token, "aria2.addUri", vec![json!([url]), options]) {
        Ok(gid) => {
            if let Some(g) = gid.as_str()
                && !show_in_rustyfiles(p, g)
                && ask
            {
                // (nobody is going to ask: it must not stay paused for good)
                let _ = call(port, &token, "aria2.unpause", vec![json!(g)]);
            }
            json!({ "ok": true, "gid": gid })
        }
        Err(e) => json!({ "ok": false, "error": e }),
    }
}

/// What the popup shows. Looking at it does not start the program.
fn status(p: &Places) -> Value {
    let Some((port, token)) = running(&p.data) else { return json!({ "ok": true, "running": false, "version": env!("CARGO_PKG_VERSION") }) };
    let mut reply = call(port, &token, "hd.popupStatus", vec![]).unwrap_or_else(|e| json!({ "ok": false, "error": e }));
    reply["opens"] = json!(p.rustyfiles.is_some());
    reply
}

/// The popup's buttons, as calls to the program: only these.
fn action_call(msg: &Value) -> Option<(&'static str, Vec<Value>)> {
    let gid = || msg["gid"].as_str().and_then(crate::hub::gid_of).map(|gid| (gid, vec![msg["gid"].clone()]));
    Some(match msg["action"].as_str()? {
        "pauseAll" => ("aria2.pauseAll", vec![]),
        "resumeAll" => ("aria2.unpauseAll", vec![]),
        "pause" => ("aria2.pause", gid()?.1),
        "resume" => ("aria2.unpause", gid()?.1),
        // (a torrent that failed is taken off the list, and its files stay)
        "dismiss" => {
            let (gid, params) = gid()?;
            (if matches!(crate::hub::named(gid), crate::hub::Named::Http(_)) { "aria2.removeDownloadResult" } else { "aria2.remove" }, params)
        }
        "setTurtle" => ("hd.setTurtle", vec![json!({ "enabled": msg["enabled"].as_bool()? })]),
        _ => return None,
    })
}

fn control(p: &Places, msg: &Value) -> Value {
    if msg["action"] == "open" {
        return json!({ "ok": start_rustyfiles(p, &["--downloads".into()]) });
    }
    let Some((method, params)) = action_call(msg) else { return json!({ "ok": false, "error": "unknown action" }) };
    let Some((port, token)) = running(&p.data) else { return json!({ "ok": false, "error": "hyperdownload is not running" }) };
    match call(port, &token, method, params) {
        Ok(_) => json!({ "ok": true }),
        Err(e) => json!({ "ok": false, "error": e }),
    }
}

/// Answers the browser's messages until it closes the pipe.
pub fn run() {
    let p = places();
    let (mut input, mut out) = (std::io::stdin().lock(), std::io::stdout().lock());
    while let Some(msg) = read_message(&mut input) {
        if matches!(msg["type"].as_str(), Some("ping" | "add")) {
            // Each native message has its own pipe. Keep only contact time and version.
            let version = msg["extensionVersion"].as_str().filter(|v| v.len() <= 32
                && v.bytes().all(|c| c.is_ascii_digit() || c == b'.')).unwrap_or_default();
            let _ = std::fs::create_dir_all(&p.data);
            let _ = std::fs::write(p.data.join("extension.version"), version);
        }
        let reply = match msg.get("type").and_then(Value::as_str) {
            Some("ping") => json!({ "ok": true, "version": env!("CARGO_PKG_VERSION") }),
            Some("add") => add(&p, &msg),
            Some("status") => status(&p),
            Some("control") => control(&p, &msg),
            _ => json!({ "ok": false, "error": "unknown message" }),
        };
        write_message(&mut out, &reply);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_browsers_start_the_host_in_their_own_ways() {
        let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<String>>();
        assert!(is_native_host(&a(&["--native-host"])));
        assert!(is_native_host(&a(&["chrome-extension://pbnficneolckhnkmpagjimjbhjahcepa/", "--parent-window=0"])));
        // Firefox: the manifest's path, then the extension's id (an address or a braced id)
        assert!(is_native_host(&a(&["C:/Program Files/HD/native-host-firefox.json", "hyperdownload@gelenmedya"])));
        assert!(is_native_host(&a(&["C:/x/native-host-firefox.json", "{8f8d3c2a-0000-4000-8000-000000000000}"])));
        assert!(!is_native_host(&a(&[])));
        assert!(!is_native_host(&a(&["serve"])));
        assert!(!is_native_host(&a(&["continue", "x.hdpart.json"])));
        assert!(!is_native_host(&a(&["x.hdpart.json"])), "a json file alone is not a browser asking");
        assert!(!is_native_host(&a(&["magnet:?xt=urn:btih:abc"])));
    }

    #[test]
    fn web_and_magnet_links_may_be_added() {
        assert!(is_addable("https://example.com/a.zip") && is_addable("http://example.com/a") && is_addable("magnet:?xt=urn:btih:abc") && is_addable("MAGNET:?xt=urn:btih:abc"));
        assert!(is_addable("HTTPS://example.com/a.zip"));
        assert!(!is_addable("file:///C:/a.zip") && !is_addable("javascript:alert(1)") && !is_addable("blob:https://x/1") && !is_addable("magnet") && !is_addable(""));
    }

    #[test]
    fn messages_are_framed_by_their_length() {
        let mut buf = Vec::new();
        write_message(&mut buf, &json!({ "type": "ping" }));
        assert_eq!(u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]) as usize, buf.len() - 4);
        let back = read_message(&mut std::io::Cursor::new(buf)).unwrap();
        assert_eq!(back["type"], "ping");
        // too long a frame is refused
        let mut big = (2u32 << 20).to_le_bytes().to_vec();
        big.extend(vec![b' '; 10]);
        assert!(read_message(&mut std::io::Cursor::new(big)).is_none());
    }

    #[test]
    fn the_popup_reaches_its_own_buttons_and_nothing_else() {
        let of = |v: Value| action_call(&v).map(|(m, p)| (m, Value::Array(p)));
        assert_eq!(of(json!({"action":"pauseAll"})), Some(("aria2.pauseAll", json!([]))));
        assert_eq!(of(json!({"action":"setTurtle","enabled":true,"downloadLimit":1})), Some(("hd.setTurtle", json!([{"enabled":true}]))));
        assert_eq!(of(json!({"action":"setTurtle"})), None);
        let http = crate::hub::gid_text(7);
        assert_eq!(of(json!({"action":"pause","gid":http})), Some(("aria2.pause", json!([http]))));
        assert_eq!(of(json!({"action":"dismiss","gid":http})), Some(("aria2.removeDownloadResult", json!([http]))));
        let torrent = crate::hub::gid_text(crate::hub::TORRENT | 3);
        assert_eq!(of(json!({"action":"dismiss","gid":torrent})), Some(("aria2.remove", json!([torrent]))));
        for refused in [json!({"action":"pause"}), json!({"action":"pause","gid":"no gid"}), json!({"action":"hd.removeWithFiles","gid":http}), json!({})] {
            assert_eq!(of(refused.clone()), None, "{refused}");
        }
    }

    #[test]
    fn a_link_from_a_page_reaches_rustyfiles_as_one_argument_or_not_at_all() {
        let magnet = "magnet:?xt=urn:btih:abc&dn=x y";
        assert_eq!(open_args(magnet, Some("https://site.example/list")), Some(vec![format!("--hd-open={magnet}"), "--hd-ref=https://site.example/list".into()]));
        assert_eq!(open_args(magnet, Some("file:///C:/x")).unwrap().len(), 1, "only a web page is named");
        assert_eq!(open_args("magnet:?a\n--quit", None), None);
        assert_eq!(open_args(&"m".repeat(9000), None), None);
        assert_eq!(open_args("", None), None);
    }

    #[test]
    fn looking_at_the_popup_does_not_start_the_program() {
        let dir = tempfile::tempdir().unwrap();
        let p = Places { data: dir.path().join("data"), downloads: dir.path().join("downloads"), rustyfiles: None, ask_first: true, opens_links: true };
        assert_eq!(status(&p)["running"], false);
        assert_eq!(control(&p, &json!({"action":"pauseAll"}))["ok"], false);
        assert!(!p.data.exists());
    }
}
