//! `hyperdownload --register` / `--unregister`: what the program registers by hand (rustyfiles does it when it installs the add-on;
//! this is for a copy that was unpacked by hand). For the current Windows account only (HKEY_CURRENT_USER, no administrator):
//!
//!   - the browser host: its manifest beside the exe, and the browsers' keys that point at it (Chrome, Edge, Brave and Chromium
//!     with `allowed_origins`; Firefox with `allowed_extensions`);
//!   - "Open with" for `.torrent` files (the app's `SupportedTypes` and a ProgID of its own in `OpenWithProgids`);
//!   - the `magnet:` link, only when nothing handles it yet.
//!
//! It never becomes the default program for anything: the person chooses that in Windows (Open with, or Settings > Default apps,
//! where hyperdownload is listed once registered). `--unregister` removes what `--register` wrote and nothing else.

use std::path::{Path, PathBuf};

use serde_json::json;

pub const HOST_NAME: &str = "com.gelenmedya.hyperdownload";
const HOST_DESCRIPTION: &str = "hyperdownload, the download manager of rustyfiles";
/// The extension's ids: while it is loaded unpacked, and as the Chrome Web Store's item (made 2026-12-05; the store signs it
/// with its own key, which gives it another id).
pub const EXTENSION_IDS: &[&str] = &["pbnficneolckhnkmpagjimjbhjahcepa", "leelanjmdoobhhnljlciednenkgkbjjd"];
/// The ProgID of `.torrent` files opened with hyperdownload, and of magnet links.
pub const TORRENT_PROGID: &str = "HyperDownload.Torrent";
pub const MAGNET_PROGID: &str = "HyperDownload.Magnet";
/// The browser keys, under the layout's `software` key.
const BROWSER_KEYS: &[&str] = &[r"Google\Chrome\NativeMessagingHosts", r"Microsoft\Edge\NativeMessagingHosts", r"BraveSoftware\Brave-Browser\NativeMessagingHosts", r"Chromium\NativeMessagingHosts"];
/// Firefox keeps its hosts under Mozilla's key, and allows extensions by their id instead of their origin.
const FIREFOX_KEY: &str = r"Mozilla\NativeMessagingHosts";
const MANIFEST_FILE: &str = "native-host.json";
const FIREFOX_MANIFEST_FILE: &str = "native-host-firefox.json";
/// What tools/pack_extension.py puts in the Firefox package's manifest: the one place that knows the extension's id there.
const FIREFOX_SETTINGS: &str = include_str!("../../../tools/firefox.json");

/// Where under HKEY_CURRENT_USER everything is written: the real places, or a scratch place for the tests.
pub struct Layout {
    /// `Software\Classes`
    pub classes: String,
    /// `Software`
    pub software: String,
}

impl Layout {
    pub fn real() -> Layout {
        Layout { classes: r"Software\Classes".into(), software: "Software".into() }
    }
}

/// What `--register` did.
pub struct Report {
    pub manifest: PathBuf,
    /// False when another program already handles `magnet:` and was left alone.
    pub magnet: bool,
}

/// The browser host's manifest for Chrome, Edge, Brave and Chromium.
pub fn chromium_manifest(exe: &Path) -> serde_json::Value {
    let origins: Vec<String> = EXTENSION_IDS.iter().map(|id| format!("chrome-extension://{id}/")).collect();
    json!({ "name": HOST_NAME, "description": HOST_DESCRIPTION, "path": exe, "type": "stdio", "allowed_origins": origins })
}

/// The id of the Firefox extension.
pub fn firefox_id() -> String {
    serde_json::from_str::<serde_json::Value>(FIREFOX_SETTINGS).ok().and_then(|v| v.get("id")?.as_str().map(str::to_string)).unwrap_or_default()
}

/// The browser host's manifest for Firefox.
pub fn firefox_manifest(exe: &Path) -> serde_json::Value {
    json!({ "name": HOST_NAME, "description": HOST_DESCRIPTION, "path": exe, "type": "stdio", "allowed_extensions": [firefox_id()] })
}

/// The command Windows runs to open a file or a link: the exe with the target as its one argument.
pub fn open_command(exe: &Path) -> String {
    format!("\"{}\" \"%1\"", exe.display())
}

pub fn register() -> Result<Report, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let dir = exe.parent().ok_or("no folder")?.to_path_buf();
    register_in(&Layout::real(), &exe, &dir, magnet_handled())
}

pub fn unregister() {
    #[cfg(windows)]
    crate::win::toast::unregister();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            unregister_in(&Layout::real(), &exe, dir);
        }
    }
}

pub fn startup(on: bool) -> Result<(), String> {
    #[cfg(windows)]
    {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        set_startup(&Layout::real(), &exe, on)
    }
    #[cfg(not(windows))]
    { let _ = on; Err(hd_i18n::tr("Start with Windows is only available on Windows.").into()) }
}

#[cfg(windows)]
fn run_key(layout: &Layout) -> String {
    format!(r"{}\Microsoft\Windows\CurrentVersion\Run", layout.software)
}

#[cfg(windows)]
fn startup_command(exe: &Path) -> String {
    format!("\"{}\" --startup", exe.display())
}

#[cfg(windows)]
pub fn starts_at_sign_in() -> bool {
    let Ok(exe) = std::env::current_exe() else { return false };
    windows_registry::CURRENT_USER.open(run_key(&Layout::real())).and_then(|k| k.get_string("hyperdownload"))
        .is_ok_and(|s| s.eq_ignore_ascii_case(&startup_command(&exe)))
}

#[cfg(windows)]
fn set_startup(layout: &Layout, exe: &Path, on: bool) -> Result<(), String> {
    use windows_registry::CURRENT_USER;
    let path = run_key(layout);
    let command = startup_command(exe);
    if on {
        CURRENT_USER.create(path).and_then(|k| k.set_string("hyperdownload", &command))
            .map_err(|e| hd_i18n::tr_format!("Could not enable Start with Windows. {e}", e = e))?;
    } else if CURRENT_USER.open(&path).and_then(|k| k.get_string("hyperdownload"))
        .is_ok_and(|s| s.eq_ignore_ascii_case(&command)) {
        CURRENT_USER.options().read().write().open(&path).and_then(|k| k.remove_value("hyperdownload"))
            .map_err(|e| hd_i18n::tr_format!("Could not disable Start with Windows. {e}", e = e))?;
    }
    Ok(())
}

/// Whether some program handles `magnet:` links already (for this account, or for the machine).
#[cfg(windows)]
pub fn magnet_handled() -> bool {
    use windows_registry::{CURRENT_USER, LOCAL_MACHINE};
    let command = r"Software\Classes\magnet\shell\open\command";
    CURRENT_USER.open(command).is_ok()
        || LOCAL_MACHINE.open(command).is_ok()
        || CURRENT_USER.open(r"Software\Microsoft\Windows\Shell\Associations\UrlAssociations\magnet\UserChoice").is_ok()
}

#[cfg(not(windows))]
pub fn magnet_handled() -> bool {
    true
}

#[cfg(windows)]
pub fn register_in(layout: &Layout, exe: &Path, dir: &Path, magnet_taken: bool) -> Result<Report, String> {
    use windows_registry::{CURRENT_USER, Type};
    fn err<E: std::fmt::Display>(e: E) -> String {
        e.to_string()
    }
    let set = |path: String, name: &str, value: &str| -> Result<(), String> { CURRENT_USER.create(path).map_err(err)?.set_string(name, value).map_err(err) };
    let exe_text = exe.to_string_lossy().into_owned();
    let exe_name = exe.file_name().ok_or("no file name")?.to_string_lossy().into_owned();
    let command = open_command(exe);
    let icon = format!("\"{exe_text}\",0");
    let (classes, software) = (&layout.classes, &layout.software);

    // the browser host
    let manifest = dir.join(MANIFEST_FILE);
    std::fs::write(&manifest, serde_json::to_vec_pretty(&chromium_manifest(exe)).unwrap_or_default()).map_err(|e| format!("{}: {e}", manifest.display()))?;
    let manifest_text = manifest.to_string_lossy().into_owned();
    for key in BROWSER_KEYS {
        set(format!(r"{software}\{key}\{HOST_NAME}"), "", &manifest_text)?;
    }
    let firefox = dir.join(FIREFOX_MANIFEST_FILE);
    std::fs::write(&firefox, serde_json::to_vec_pretty(&firefox_manifest(exe)).unwrap_or_default()).map_err(|e| format!("{}: {e}", firefox.display()))?;
    set(format!(r"{software}\{FIREFOX_KEY}\{HOST_NAME}"), "", &firefox.to_string_lossy())?;

    // "Open with" for .torrent: the app (so that it is listed for the type), and a ProgID of its own
    let app = format!(r"{classes}\Applications\{exe_name}");
    set(app.clone(), "FriendlyAppName", "hyperdownload")?;
    set(format!(r"{app}\shell\open\command"), "", &command)?;
    set(format!(r"{app}\SupportedTypes"), ".torrent", "")?;
    let torrent = format!(r"{classes}\{TORRENT_PROGID}");
    set(torrent.clone(), "", hd_i18n::tr("BitTorrent file"))?;
    set(format!(r"{torrent}\DefaultIcon"), "", &icon)?;
    set(format!(r"{torrent}\shell\open\command"), "", &command)?;
    // (only added to the list: the type's own default, `.torrent`'s unnamed value, is not touched)
    CURRENT_USER.create(format!(r"{classes}\.torrent\OpenWithProgids")).map_err(err)?.set_bytes(TORRENT_PROGID, Type::Other(0), &[]).map_err(err)?;

    // magnet: a ProgID that Settings > Default apps can offer, and the protocol itself only when nobody has it
    let magnet = format!(r"{classes}\{MAGNET_PROGID}");
    set(magnet.clone(), "", hd_i18n::tr("Magnet link"))?;
    set(magnet.clone(), "URL Protocol", "")?;
    set(format!(r"{magnet}\DefaultIcon"), "", &icon)?;
    set(format!(r"{magnet}\shell\open\command"), "", &command)?;
    let caps = format!(r"{software}\HyperDownload\Capabilities");
    set(caps.clone(), "ApplicationName", "hyperdownload")?;
    set(caps.clone(), "ApplicationDescription", hd_i18n::tr("The download manager of rustyfiles"))?;
    set(format!(r"{caps}\FileAssociations"), ".torrent", TORRENT_PROGID)?;
    set(format!(r"{caps}\UrlAssociations"), "magnet", MAGNET_PROGID)?;
    let apps = CURRENT_USER.create(format!(r"{software}\RegisteredApplications")).map_err(err)?;
    // Windows looks up value names without regard to case and can keep the old spelling on overwrite.
    let _ = apps.remove_value("HyperDownload");
    apps.set_string("hyperdownload", &caps).map_err(err)?;
    if !magnet_taken {
        let key = format!(r"{classes}\magnet");
        set(key.clone(), "", "URL:Magnet Link")?;
        set(key.clone(), "URL Protocol", "")?;
        set(format!(r"{key}\DefaultIcon"), "", &icon)?;
        set(format!(r"{key}\shell\open\command"), "", &command)?;
    }
    Ok(Report { manifest, magnet: !magnet_taken })
}

#[cfg(not(windows))]
pub fn register_in(_layout: &Layout, _exe: &Path, _dir: &Path, _magnet_taken: bool) -> Result<Report, String> {
    Err("only on Windows".into())
}

/// Removes what [`register_in`] wrote. A key that was there before and is not ours (`.torrent` itself, `magnet` of another
/// program) stays.
#[cfg(windows)]
pub fn unregister_in(layout: &Layout, exe: &Path, dir: &Path) {
    use windows_registry::CURRENT_USER;
    let _ = set_startup(layout, exe, false);
    let (classes, software) = (&layout.classes, &layout.software);
    let exe_name = exe.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    for key in BROWSER_KEYS.iter().chain(&[FIREFOX_KEY]) {
        if let Some(k) = open_rw(&format!(r"{software}\{key}")) {
            let _ = k.remove_tree(HOST_NAME);
        }
    }
    let _ = std::fs::remove_file(dir.join(MANIFEST_FILE));
    let _ = std::fs::remove_file(dir.join(FIREFOX_MANIFEST_FILE));

    if let Some(k) = open_rw(&format!(r"{classes}\.torrent\OpenWithProgids")) {
        let _ = k.remove_value(TORRENT_PROGID);
    }
    // the keys that only registering made are removed once they are empty
    remove_if_empty(&format!(r"{classes}\.torrent\OpenWithProgids"));
    remove_if_empty(&format!(r"{classes}\.torrent"));
    for key in [format!(r"{classes}\Applications\{exe_name}"), format!(r"{classes}\{TORRENT_PROGID}"), format!(r"{classes}\{MAGNET_PROGID}"), format!(r"{software}\HyperDownload")] {
        remove_tree(&key);
    }
    if let Some(k) = open_rw(&format!(r"{software}\RegisteredApplications")) {
        let _ = k.remove_value("hyperdownload");
        let _ = k.remove_value("HyperDownload");
    }
    // `magnet` only when its command is ours
    let command = CURRENT_USER.open(format!(r"{classes}\magnet\shell\open\command")).and_then(|k| k.get_string("")).unwrap_or_default();
    if !exe_name.is_empty() && command.to_lowercase().contains(&exe.to_string_lossy().to_lowercase()) {
        remove_tree(&format!(r"{classes}\magnet"));
    }
}

#[cfg(not(windows))]
pub fn unregister_in(_layout: &Layout, _exe: &Path, _dir: &Path) {}

/// A key opened for removing things from it (`Key::open` only reads).
#[cfg(windows)]
fn open_rw(path: &str) -> Option<windows_registry::Key> {
    windows_registry::CURRENT_USER.options().read().write().open(path).ok()
}

#[cfg(windows)]
pub(crate) fn remove_tree(path: &str) {
    if let Some((parent, name)) = path.rsplit_once('\\') {
        if let Some(k) = open_rw(parent) {
            let _ = k.remove_tree(name);
        }
    }
}

/// Removes a key that has no values and no subkeys.
#[cfg(windows)]
fn remove_if_empty(path: &str) {
    use windows_registry::CURRENT_USER;
    let Ok(k) = CURRENT_USER.open(path) else { return };
    let empty = k.keys().map(|mut i| i.next().is_none()).unwrap_or(false) && k.values().map(|mut i| i.next().is_none()).unwrap_or(false);
    drop(k);
    if empty {
        remove_tree(path);
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use windows_registry::CURRENT_USER;

    /// A scratch place under HKEY_CURRENT_USER and a scratch folder, removed at the end.
    struct Scratch {
        root: String,
        dir: PathBuf,
    }
    impl Scratch {
        fn new(name: &str) -> Scratch {
            let root = format!(r"Software\HyperDownloadTest-{}-{name}", std::process::id());
            let dir = std::env::temp_dir().join(format!("hd-register-test-{}-{name}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            Scratch { root, dir }
        }
        fn layout(&self) -> Layout {
            Layout { classes: format!(r"{}\Classes", self.root), software: format!(r"{}\Software", self.root) }
        }
    }
    impl Drop for Scratch {
        fn drop(&mut self) {
            if let Some((p, n)) = self.root.rsplit_once('\\') {
                if let Ok(k) = CURRENT_USER.open(p) {
                    let _ = k.remove_tree(n);
                }
            }
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn exists(path: &str) -> bool {
        CURRENT_USER.open(path).is_ok()
    }

    #[test]
    fn startup_quotes_the_program_and_uninstall_only_removes_its_own_entry() {
        let s = Scratch::new("startup");
        let layout = s.layout();
        let exe = s.dir.join("my apps").join("hyperdownload.exe");
        let path = format!(r"{}\Microsoft\Windows\CurrentVersion\Run", layout.software);
        let entry = || CURRENT_USER.open(&path).and_then(|k| k.get_string("hyperdownload")).ok();
        assert!(entry().is_none());
        set_startup(&layout, &exe, true).unwrap();
        assert_eq!(entry().unwrap(), format!("\"{}\" --startup", exe.display()));
        set_startup(&layout, &exe, false).unwrap();
        assert!(entry().is_none());
        set_startup(&layout, &exe, true).unwrap();
        unregister_in(&layout, &exe, &s.dir);
        assert!(entry().is_none());
        CURRENT_USER.create(&path).unwrap().set_string("hyperdownload", "another copy").unwrap();
        unregister_in(&layout, &exe, &s.dir);
        assert_eq!(entry().unwrap(), "another copy");
    }

    #[test]
    fn registering_adds_open_with_and_unregistering_removes_it_all() {
        let s = Scratch::new("a");
        let l = s.layout();
        let exe = s.dir.join("hyperdownload.exe");
        // a program of the user's that already has `.torrent` as its default stays the default
        CURRENT_USER.create(format!(r"{}\.torrent", l.classes)).unwrap().set_string("", "OtherClient.torrent").unwrap();

        let report = register_in(&l, &exe, &s.dir, false).unwrap();
        assert!(report.magnet && report.manifest.is_file());
        let c = &l.classes;
        let torrent = CURRENT_USER.open(format!(r"{c}\.torrent")).unwrap();
        assert_eq!(torrent.get_string("").unwrap(), "OtherClient.torrent", "the default handler is not touched");
        assert!(CURRENT_USER.open(format!(r"{c}\.torrent\OpenWithProgids")).unwrap().get_value(TORRENT_PROGID).is_ok());
        assert!(CURRENT_USER.open(format!(r"{c}\Applications\hyperdownload.exe\SupportedTypes")).unwrap().get_string(".torrent").is_ok());
        let app = CURRENT_USER.open(format!(r"{c}\Applications\hyperdownload.exe")).unwrap();
        assert_eq!(app.get_string("FriendlyAppName").unwrap(), "hyperdownload");
        let caps = format!(r"{}\HyperDownload\Capabilities", l.software);
        assert_eq!(CURRENT_USER.open(&caps).unwrap().get_string("ApplicationName").unwrap(), "hyperdownload");
        let apps = CURRENT_USER.open(format!(r"{}\RegisteredApplications", l.software)).unwrap();
        assert_eq!(apps.get_string("hyperdownload").unwrap(), caps);
        assert!(apps.values().unwrap().any(|(name, _)| name == "hyperdownload"));
        let cmd = CURRENT_USER.open(format!(r"{c}\{TORRENT_PROGID}\shell\open\command")).unwrap().get_string("").unwrap();
        assert!(cmd.ends_with("\"%1\"") && cmd.contains("hyperdownload.exe"), "{cmd}");
        assert!(exists(&format!(r"{c}\magnet\shell\open\command")));
        let origins = std::fs::read_to_string(&report.manifest).unwrap();
        assert!(origins.contains("chrome-extension://"));
        for key in BROWSER_KEYS.iter().chain(&[FIREFOX_KEY]) {
            assert!(exists(&format!(r"{}\{key}\{HOST_NAME}", l.software)), "{key}");
        }
        // Firefox is pointed at a manifest of its own, which names the extension and not an origin
        let ff = CURRENT_USER.open(format!(r"{}\{FIREFOX_KEY}\{HOST_NAME}", l.software)).unwrap().get_string("").unwrap();
        assert!(ff.ends_with(FIREFOX_MANIFEST_FILE), "{ff}");
        let ff_manifest: serde_json::Value = serde_json::from_slice(&std::fs::read(&ff).unwrap()).unwrap();
        assert_eq!(ff_manifest["allowed_extensions"][0], firefox_id().as_str());
        assert!(ff_manifest.get("allowed_origins").is_none());
        assert_eq!(ff_manifest["name"], HOST_NAME);

        unregister_in(&l, &exe, &s.dir);
        assert!(!report.manifest.exists() && !PathBuf::from(&ff).exists());
        assert!(!exists(&format!(r"{c}\magnet")));
        assert!(!exists(&format!(r"{c}\{TORRENT_PROGID}")));
        assert!(!exists(&format!(r"{c}\{MAGNET_PROGID}")));
        assert!(!exists(&format!(r"{c}\Applications\hyperdownload.exe")));
        assert!(!exists(&format!(r"{c}\.torrent\OpenWithProgids")));
        assert!(!exists(&format!(r"{}\HyperDownload", l.software)));
        assert!(apps.get_value("hyperdownload").is_err());
        // the user's own `.torrent` key, with its default, is still there
        assert_eq!(CURRENT_USER.open(format!(r"{c}\.torrent")).unwrap().get_string("").unwrap(), "OtherClient.torrent");
        for key in BROWSER_KEYS.iter().chain(&[FIREFOX_KEY]) {
            assert!(!exists(&format!(r"{}\{key}\{HOST_NAME}", l.software)), "{key}");
        }
    }

    #[test]
    fn registration_updates_the_old_spelling_and_unregistration_accepts_it() {
        let s = Scratch::new("upgrade");
        let l = s.layout();
        let exe = s.dir.join("hyperdownload.exe");
        let apps = CURRENT_USER.create(format!(r"{}\RegisteredApplications", l.software)).unwrap();
        let caps = format!(r"{}\HyperDownload\Capabilities", l.software);
        apps.set_string("HyperDownload", &caps).unwrap();
        apps.set_string("OtherClient", "other").unwrap();

        register_in(&l, &exe, &s.dir, true).unwrap();
        assert!(apps.values().unwrap().any(|(name, _)| name == "hyperdownload"));
        apps.remove_value("hyperdownload").unwrap();
        apps.set_string("HyperDownload", &caps).unwrap();
        unregister_in(&l, &exe, &s.dir);
        assert!(apps.get_value("HyperDownload").is_err());
        assert_eq!(apps.get_string("OtherClient").unwrap(), "other");
    }

    #[test]
    fn a_magnet_handler_that_is_there_is_left_alone() {
        let s = Scratch::new("b");
        let l = s.layout();
        let exe = s.dir.join("hyperdownload.exe");
        let other = format!(r"{}\magnet\shell\open\command", l.classes);
        CURRENT_USER.create(&other).unwrap().set_string("", "\"C:\\Other\\client.exe\" \"%1\"").unwrap();

        let report = register_in(&l, &exe, &s.dir, true).unwrap();
        assert!(!report.magnet);
        assert_eq!(CURRENT_USER.open(&other).unwrap().get_string("").unwrap(), "\"C:\\Other\\client.exe\" \"%1\"");
        // the app can still be picked in Settings > Default apps
        assert!(exists(&format!(r"{}\HyperDownload\Capabilities\UrlAssociations", l.software)));

        unregister_in(&l, &exe, &s.dir);
        assert_eq!(CURRENT_USER.open(&other).unwrap().get_string("").unwrap(), "\"C:\\Other\\client.exe\" \"%1\"", "the other program's key survives");
    }

    #[test]
    fn the_manifests_allow_the_right_extensions() {
        let exe = Path::new("C:/HD/hyperdownload.exe");
        let c = chromium_manifest(exe);
        assert_eq!(c["description"], "hyperdownload, the download manager of rustyfiles");
        assert!(c["allowed_origins"][0].as_str().unwrap().starts_with("chrome-extension://"));
        assert!(c.get("allowed_extensions").is_none());
        let f = firefox_manifest(exe);
        assert_eq!(f["description"], c["description"]);
        assert_eq!(f["allowed_extensions"][0], "hyperdownload@gelenmedya");
        assert!(f.get("allowed_origins").is_none());
        assert_eq!(f["type"], "stdio");
    }

    #[test]
    fn the_open_command_quotes_the_exe_and_the_target() {
        assert_eq!(open_command(Path::new(r"C:\Program Files\HD\hyperdownload.exe")), r#""C:\Program Files\HD\hyperdownload.exe" "%1""#);
    }
}
