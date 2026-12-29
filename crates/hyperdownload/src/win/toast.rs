//! Unpackaged apps need both an AppUserModelID and a local COM server for toast actions.
use std::path::Path;
use std::process::Command;
use std::sync::mpsc::Receiver;

use serde_json::json;
use windows::Data::Xml::Dom::XmlDocument;
use windows::UI::Notifications::{NotificationSetting, ToastNotification, ToastNotificationManager};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{HSTRING, w};

use super::activator;
use crate::{host, notify::{self, Toast}};

const APP_ID: &str = "hyperdownload";
const APP_KEY: &str = r"Software\Classes\AppUserModelId\hyperdownload";
const ICON: &[u8] = include_bytes!("../../../../assets/hyperdownload-256.png");

fn class_key() -> String {
    format!(r"Software\Classes\CLSID\{}", activator::clsid_text())
}

fn register(data: &Path) -> anyhow::Result<()> {
    use windows_registry::CURRENT_USER;

    let exe = std::env::current_exe()?;
    let server = CURRENT_USER.create(format!(r"{}\LocalServer32", class_key()))?;
    server.set_string("", format!("\"{}\" {}", exe.display(), activator::ARG))?;
    let app = CURRENT_USER.create(APP_KEY)?;
    app.set_string("DisplayName", APP_ID)?;
    app.set_string("CustomActivator", activator::clsid_text())?;
    let icon = data.join("notification-icon.png");
    if std::fs::read(&icon).is_ok_and(|bytes| bytes == ICON) || std::fs::write(&icon, ICON).is_ok() {
        app.set_string("IconUri", icon.to_string_lossy())?;
    }
    Ok(())
}

pub fn unregister() {
    crate::register::remove_tree(APP_KEY);
    crate::register::remove_tree(&class_key());
    let _ = std::fs::remove_file(host::places().data.join("notification-icon.png"));
}

// Neither the shell nor the notification service should hold up an engine worker.
pub fn run(data: &Path, rx: Receiver<Toast>) {
    let mut ready = false;
    if unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_err() { return; }
    for toast in rx {
        if !ready {
            if let Err(e) = register(data) {
                eprintln!("Notification registration failed: {e}");
                continue;
            }
            ready = true;
        }
        if let Err(e) = show(toast) { eprintln!("Notification failed: {e}"); }
    }
    unsafe { CoUninitialize(); }
}

fn show(message: Toast) -> windows::core::Result<()> {
    let app = HSTRING::from(APP_ID);
    let notifier = ToastNotificationManager::CreateToastNotifierWithId(&app)?;
    if let Ok(setting) = notifier.Setting() && setting != NotificationSetting::Enabled { return Ok(()); }
    let doc = XmlDocument::new()?;
    doc.LoadXml(&HSTRING::from(message.body))?;
    let toast = ToastNotification::CreateToastNotification(&doc)?;
    let group = HSTRING::from(message.group);
    toast.SetGroup(&group)?;
    toast.SetTag(&HSTRING::from(message.tag))?;
    toast.SetSuppressPopup(message.quiet)?;
    if message.replace_group && let Ok(history) = ToastNotificationManager::History() {
        let _ = history.RemoveGroupWithId(&group, &app);
    }
    notifier.Show(&toast)
}

pub fn window(args: &[&str]) -> std::io::Result<()> {
    let exe = std::env::current_exe()?.with_file_name("hyperdownload-window.exe");
    Command::new(exe).arg("--lang").arg(crate::ui_language::current().code()).args(args).spawn().map(|_| ())
}

pub fn activate(action: &str) {
    if perform(action).is_none() {
        // A cleared or moved download should still leave the user somewhere useful.
        if let Err(e) = window(&[]) { crate::console::fail(false, &crate::ui_language::current().format("Could not open hyperdownload. {}", &[&e.to_string()])); }
    }
}

fn perform(action: &str) -> Option<()> {
    let (verb, rest) = action.split_once(':')?;
    let (gid, identity) = rest.split_once(':')?;
    if !matches!(verb, "choose" | "watch" | "retry" | "open" | "show")
        || gid.len() != 16 || !gid.bytes().all(|b| b.is_ascii_hexdigit()) { return None; }
    let (port, token) = host::connect(&host::places()).ok()?;
    let row = host::call(port, &token, "aria2.tellStatus", vec![json!(gid)]).ok()?;
    if row["gid"] != gid || notify::identity(&row) != identity { return None; }
    match verb {
        "choose" if row["hdChoice"] == true => window(&["--choose", gid]).ok(),
        "watch" => window(&["--watch", gid, notify::video(&row)?]).ok(),
        "retry" if row["status"] == "error" => {
            host::call(port, &token, "aria2.unpause", vec![json!(gid)]).ok()?;
            Some(())
        }
        "show" | "open" if row["status"] == "complete" || row["hdSeeding"] == true => {
            let path = std::path::absolute(notify::target(&row)?).ok()?;
            if !path.exists() { return None; }
            // A torrent's files carry no download mark (no Zone.Identifier), so Windows would run a program from one without its
            // usual warning: a click on Open for a torrent's program or script shows it in its folder instead.
            let runs = path.extension().and_then(|e| e.to_str()).is_some_and(|e| {
                matches!(e.to_ascii_lowercase().as_str(), "exe" | "msi" | "bat" | "cmd" | "com" | "scr" | "ps1" | "vbs" | "js" | "jse" | "wsf" | "lnk" | "hta" | "cpl" | "msc" | "pif" | "reg")
            });
            if verb == "show" || (runs && row["hdKind"] != "http") {
                Command::new("explorer.exe").arg("/select,").arg(path).spawn().ok()?;
                return Some(());
            }
            if row["hdKind"] == "http" && hd_torrent::folders::by_kind(&path.to_string_lossy()) == Some("Videos")
                && let Some(rf) = host::places().rustyfiles
                && host::call(port, &token, "aria2.getGlobalOption", vec![]).ok()?["hd-directlook"] == "true"
                && Command::new(rf.with_file_name("directlook.exe")).arg("--look").arg(&path).spawn().is_ok() {
                return Some(());
            }
            let file = HSTRING::from(path.as_os_str());
            let result = unsafe { ShellExecuteW(None, w!("open"), &file, None, None, SW_SHOWNORMAL) };
            (result.0 as isize > 32).then_some(())
        }
        _ => None,
    }
}
