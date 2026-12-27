//! `hyperdownload <file.torrent | magnet:...>`: what Windows runs for "Open with" on a .torrent file and for a magnet link. The
//! window handles these when installed. Older installations still hand them to rustyfiles.

use std::path::{Path, PathBuf};

use base64::Engine as _;
use serde_json::{Value, json};

use crate::host;

/// A .torrent file larger than this is not a torrent file.
const MAX_TORRENT_BYTES: u64 = 64 << 20;

/// What a command-line argument asks hyperdownload to open.
#[derive(Debug, PartialEq, Eq, Clone)]
pub enum Target {
    Torrent(PathBuf),
    Magnet(String),
}

/// A bare `.torrent` path or a `magnet:` link; anything else (a sub-command, an option) is not a target.
pub fn classify(arg: &str) -> Option<Target> {
    let a = arg.trim().trim_matches('"').trim();
    if a.is_empty() {
        return None;
    }
    if a.get(..7).is_some_and(|p| p.eq_ignore_ascii_case("magnet:")) && a.len() > 7 {
        return Some(Target::Magnet(a.to_string()));
    }
    if a.starts_with('-') {
        return None;
    }
    let is_torrent = Path::new(a).extension().is_some_and(|e| e.eq_ignore_ascii_case("torrent"));
    is_torrent.then(|| Target::Torrent(PathBuf::from(a)))
}

/// Every argument that is a target, in order.
pub fn targets(args: &[String]) -> Vec<Target> {
    args.iter().filter_map(|a| classify(a)).collect()
}

/// The JSON-RPC call that adds one target: its name and its parameters.
pub fn request(target: &Target) -> Result<(&'static str, Vec<Value>), String> {
    // The running engine knows the latest folder and sorting preference.
    let options = json!({});
    match target {
        Target::Magnet(uri) => Ok(("aria2.addUri", vec![json!([uri]), options])),
        Target::Torrent(path) => {
            let len = std::fs::metadata(path).map_err(|e| format!("{}: {e}", path.display()))?.len();
            if len == 0 || len > MAX_TORRENT_BYTES {
                return Err(format!("{}: not a torrent file", path.display()));
            }
            let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
            let b64 = base64::engine::general_purpose::STANDARD.encode(bytes);
            Ok(("aria2.addTorrent", vec![json!(b64), json!([]), options]))
        }
    }
}

#[cfg(windows)]
fn window_open() -> bool {
    use std::ffi::c_void;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn OpenMutexW(access: u32, inherit: i32, name: *const u16) -> *mut c_void;
        fn CloseHandle(handle: *mut c_void) -> i32;
    }
    let name: Vec<_> = "Local\\hyperdownload.window\0".encode_utf16().collect();
    unsafe {
        let handle = OpenMutexW(0x00100000, 0, name.as_ptr());
        if handle.is_null() { return false; }
        CloseHandle(handle);
        true
    }
}

#[cfg(not(windows))]
fn window_open() -> bool { false }

fn open_sheet(data: &Path, list: &[Target]) -> std::io::Result<bool> {
    let exe = std::env::current_exe()?.with_file_name("hyperdownload-window.exe");
    if !exe.is_file() { return Ok(false); }
    if !crate::options::Options::read(data).open_links() && !window_open() { return Ok(false); }
    let mut command = std::process::Command::new(exe);
    command.arg("--add");
    for target in list {
        match target {
            Target::Torrent(path) => command.arg(std::path::absolute(path)?),
            Target::Magnet(uri) => command.arg(uri),
        };
    }
    command.spawn()?;
    Ok(true)
}

/// Opens every target. Do not silently start a transfer if the sheet fails to open.
pub fn run(args: &[String], has_console: bool) -> i32 {
    let list = targets(args);
    let p = host::places();
    if p.opens_links && !list.is_empty() {
        // (with its whole path: a running rustyfiles has another current folder)
        let opened = list.iter().all(|t| match t {
            Target::Magnet(uri) => host::open_in_rustyfiles(&p, uri, None),
            Target::Torrent(path) => std::path::absolute(path).is_ok_and(|path| host::open_in_rustyfiles(&p, &path.display().to_string(), None)),
        });
        if opened { return 0; }
    }
    match open_sheet(&p.data, &list) {
        Ok(true) => return 0,
        Ok(false) => {}
        Err(e) => {
            crate::console::fail(has_console, &format!("Could not open the Add sheet. {e}"));
            return 1;
        }
    }
    let (port, token) = match host::connect(&p) {
        Ok(r) => r,
        Err(e) => {
            crate::console::fail(has_console, &format!("hyperdownload did not start: {e}"));
            return 1;
        }
    };
    let mut code = 0;
    for t in &list {
        let added = request(t).and_then(|(method, params)| host::call(port, &token, method, params));
        match added {
            Ok(gid) => {
                if let Some(g) = gid.as_str() {
                    host::show_in_rustyfiles(&p, g);
                    if has_console {
                        println!("added {g}");
                    }
                }
            }
            Err(e) => {
                crate::console::fail(has_console, &format!("Not added: {e}"));
                code = 1;
            }
        }
    }
    code
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_torrent_path_or_a_magnet_link_is_a_target() {
        assert_eq!(classify(r"C:\Users\me\Downloads\Ubuntu 24.04.torrent"), Some(Target::Torrent(PathBuf::from(r"C:\Users\me\Downloads\Ubuntu 24.04.torrent"))));
        assert_eq!(classify("a.TORRENT"), Some(Target::Torrent(PathBuf::from("a.TORRENT"))));
        assert_eq!(classify("\"C:\\x y\\a.torrent\""), Some(Target::Torrent(PathBuf::from("C:\\x y\\a.torrent"))));
        assert_eq!(classify("magnet:?xt=urn:btih:abc&dn=x"), Some(Target::Magnet("magnet:?xt=urn:btih:abc&dn=x".into())));
        assert_eq!(classify("MAGNET:?xt=urn:btih:abc"), Some(Target::Magnet("MAGNET:?xt=urn:btih:abc".into())));
    }

    #[test]
    fn commands_options_and_other_files_are_not_targets() {
        for a in ["serve", "get", "continue", "--register", "--native-host", "--unregister", "-x.torrent", "", "  ", "magnet:", "movie.mkv", "torrent", "a.torrent.txt", "chrome-extension://abc/"] {
            assert_eq!(classify(a), None, "{a:?}");
        }
        // (non-ASCII text shorter than the prefix must not break the check)
        assert_eq!(classify("ğğğ"), None);
    }

    #[test]
    fn targets_keep_their_order_and_skip_the_rest() {
        let args: Vec<String> = ["a.torrent", "--x", "magnet:?xt=urn:btih:1", "b.TORRENT"].iter().map(|s| s.to_string()).collect();
        let t = targets(&args);
        assert_eq!(t.len(), 3);
        assert_eq!(t[0], Target::Torrent("a.torrent".into()));
        assert!(matches!(&t[1], Target::Magnet(m) if m.ends_with("btih:1")));
    }

    #[test]
    fn a_magnet_is_added_as_a_uri_and_a_torrent_file_as_base64() {
        let (m, params) = request(&Target::Magnet("magnet:?xt=urn:btih:abc".into())).unwrap();
        assert_eq!(m, "aria2.addUri");
        assert_eq!(params[0], json!(["magnet:?xt=urn:btih:abc"]));
        assert!(params[1].get("dir").is_none());

        let file = std::env::temp_dir().join(format!("hd-launch-test-{}.torrent", std::process::id()));
        std::fs::write(&file, b"d4:infod4:name1:xee").unwrap();
        let (m, params) = request(&Target::Torrent(file.clone())).unwrap();
        std::fs::remove_file(&file).unwrap();
        assert_eq!(m, "aria2.addTorrent");
        let back = base64::engine::general_purpose::STANDARD.decode(params[0].as_str().unwrap()).unwrap();
        assert_eq!(back, b"d4:infod4:name1:xee");
        assert_eq!(params[1], json!([]));
        // a file that is not there is reported rather than sent
        assert!(request(&Target::Torrent(file)).is_err());
    }
}
