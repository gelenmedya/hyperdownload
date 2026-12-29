//! The tray owns its message loop. Menu commands go back to the engine's executor.
use std::cell::Cell;
use std::sync::{Arc, Mutex, OnceLock};
use std::sync::atomic::{AtomicIsize, Ordering};

use serde_json::{Value, json};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NIM_SETVERSION,
    NIN_SELECT, NOTIFYICON_VERSION_4, NOTIFYICONDATAW, Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{w, PCWSTR};
use crate::ui_language::Language;

fn wide(language: Language, label: &'static str) -> Vec<u16> {
    language.tr(label).encode_utf16().chain(std::iter::once(0)).collect()
}

use crate::{hub::Hub, rpc, win::toast};

const UPDATE: u32 = WM_APP + 1;
const CLICK: u32 = WM_APP + 2;
const KEY_SELECT: u32 = NIN_SELECT + 1;
static WINDOW: AtomicIsize = AtomicIsize::new(0);
static COMMAND: OnceLock<tokio::sync::mpsc::UnboundedSender<i32>> = OnceLock::new();
static CURRENT: Mutex<Option<Status>> = Mutex::new(None);

#[derive(Clone, Copy, PartialEq)]
struct Status {
    language: Language,
    percent: Option<u8>,
    paused: bool,
    slow: bool,
    busy: bool,
}

#[derive(Default)]
pub struct Progress {
    done: u128,
    total: u128,
    active: bool,
    paused: bool,
}

impl Progress {
    pub fn add(&mut self, paused: bool, done: u64, total: u64) {
        self.done += done.min(total) as u128;
        self.total += total as u128;
        self.active |= !paused;
        self.paused |= paused;
    }

    fn status(&self, slow: bool, language: Language) -> Status {
        Status {
            language,
            percent: (self.total != 0).then(|| (100 * self.done / self.total) as u8),
            paused: self.paused && !self.active, slow, busy: self.active,
        }
    }

    pub fn publish(mut self, hub: &Arc<Hub>, options: &Value, language: Language) {
        let status = if options["hd-show-tray"] == "true" {
            self.active |= hub.has_waiting();
            COMMAND.get_or_init(|| start(hub.clone()));
            Some(self.status(options["hd-slow-mode"] == "true", language))
        } else { None };
        let mut current = CURRENT.lock().unwrap();
        if *current == status { return; }
        *current = status;
        drop(current);
        let hwnd = WINDOW.load(Ordering::Acquire);
        if hwnd != 0 {
            unsafe { let _ = PostMessageW(Some(HWND(hwnd as *mut _)), UPDATE, WPARAM(0), LPARAM(0)); }
        }
    }
}

fn start(hub: Arc<Hub>) -> tokio::sync::mpsc::UnboundedSender<i32> {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    tokio::spawn(async move {
        while let Some(id) = rx.recv().await {
            match id {
                1 | 2 => {
                    let language = crate::ui_language::current();
                    let args: &[&str] = if id == 2 { &["--add"] } else { &[] };
                    let _ = tokio::task::spawn_blocking(move || {
                        if let Err(e) = toast::window(args) {
                            crate::console::fail(false, &language.format("Could not open hyperdownload. {}", &[&e.to_string()]));
                        }
                    });
                }
                3 | 4 => rpc::pause_all(&hub, id == 3).await,
                5 => {
                    let on = hub.options.export(json!({}))["hd-slow-mode"] == "true";
                    if let Err((_, e)) = rpc::dispatch(&hub, "aria2.changeGlobalOption", &[json!({"hd-slow-mode": !on})]).await {
                        eprintln!("Cannot change slow mode: {e}");
                    }
                }
                6 => {
                    let busy = hub.has_waiting() || hub.http_jobs().iter().any(|j|
                        matches!(j.download.phase(), hd_engine::Phase::Running | hd_engine::Phase::Starting))
                        || hub.torrent.session.with_torrents(|it| it.map(|(_, h)| h).any(|h| {
                            let s = h.stats();
                            !h.is_paused() && !s.finished && s.error.is_none()
                        }));
                    if !busy || tokio::task::spawn_blocking(confirm_quit).await.unwrap_or(false) {
                        crate::shutdown(&hub).await;
                    }
                }
                _ => {}
            }
        }
    });
    let _ = std::thread::Builder::new().name("tray".into()).spawn(message_loop);
    tx
}

fn confirm_quit() -> bool {
    unsafe {
        let text = wide(crate::ui_language::current(), "Downloads are still running. Pause them and quit hyperdownload?");
        MessageBoxW(None, PCWSTR(text.as_ptr()),
            w!("hyperdownload"), MB_YESNO | MB_DEFBUTTON2 | MB_ICONQUESTION | MB_SETFOREGROUND) == IDYES
    }
}

fn message_loop() {
    unsafe {
        let instance = GetModuleHandleW(None).unwrap_or_default();
        let class = w!("hyperdownload.Tray");
        RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(wndproc), hInstance: instance.into(),
            lpszClassName: class, ..Default::default() });
        let Ok(hwnd) = CreateWindowExW(WS_EX_TOOLWINDOW, class, w!(""), WS_POPUP, 0, 0, 0, 0,
            None, None, Some(instance.into()), None) else { return };
        WINDOW.store(hwnd.0 as isize, Ordering::Release);
        refresh(hwnd);
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

fn base(hwnd: HWND) -> NOTIFYICONDATAW {
    NOTIFYICONDATAW { cbSize: size_of::<NOTIFYICONDATAW>() as u32, hWnd: hwnd, uID: 1, ..Default::default() }
}

pub fn remove() {
    let hwnd = WINDOW.load(Ordering::Acquire);
    if hwnd != 0 {
        unsafe { let _ = Shell_NotifyIconW(NIM_DELETE, &base(HWND(hwnd as *mut _))); }
    }
}

// Draw at twice the usual tray size so Windows can scale the ring up to 200%.
// CreateIcon takes a bottom-up bitmap with premultiplied alpha.
fn icon(s: Status) -> Option<HICON> {
    let mut pixels = [0u32; 32 * 32];
    for (i, pixel) in pixels.iter_mut().enumerate() {
        let x = (i % 32) as f32 - 15.5;
        let y = 15.5 - (i / 32) as f32;
        let r = x.hypot(y);
        let turn = (x.atan2(-y) / std::f32::consts::TAU).rem_euclid(1.);
        let bright = turn <= s.percent.unwrap_or(100) as f32 / 100.;
        let mark = if s.paused {
            y.abs() < 6. && (2.0..6.).contains(&x.abs())
        } else {
            (x.abs() < 2. && (-7.0..5.).contains(&y)) || (x.abs() <= 7. && (y + x.abs() - 5.).abs() <= 2.)
        };
        *pixel = if r > 15.5 { 0 }
            else if r >= 11.5 { if bright { 0xffff6a1a } else { 0xff68686e } }
            else if mark { 0xffffefe0 } else { 0xff202024 };
    }
    let mask = [0u8; 32 * 4];
    unsafe { CreateIcon(None, 32, 32, 1, 32, mask.as_ptr(), pixels.as_ptr().cast()).ok() }
}

thread_local! {
    static VISIBLE: Cell<bool> = const { Cell::new(false) };
    static LAST_OPEN: Cell<Option<std::time::Instant>> = const { Cell::new(None) };
}

fn refresh(hwnd: HWND) {
    let status = *CURRENT.lock().unwrap();
    let Some(s) = status else {
        if VISIBLE.replace(false) { remove(); }
        return;
    };
    let Some(icon) = icon(s) else { return };
    let mut data = base(hwnd);
    data.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP | NIF_SHOWTIP;
    data.uCallbackMessage = CLICK;
    data.hIcon = icon;
    let mut text = String::from("hyperdownload");
    if let Some(p) = s.percent { text.push_str(&format!(" · {p}%")); }
    if s.paused { text.push_str(s.language.tr(" · Paused")); }
    if s.slow { text.push_str(s.language.tr(" · Slow mode")); }
    for (unit, c) in data.szTip.iter_mut().zip(text.encode_utf16()) { *unit = c; }
    unsafe {
        if !VISIBLE.get() || !Shell_NotifyIconW(NIM_MODIFY, &data).as_bool() {
            VISIBLE.set(Shell_NotifyIconW(NIM_ADD, &data).as_bool());
            data.Anonymous.uVersion = NOTIFYICON_VERSION_4;
            let _ = Shell_NotifyIconW(NIM_SETVERSION, &data);
        }
        let _ = DestroyIcon(icon);
    }
}

fn send(id: i32) {
    if let Some(tx) = COMMAND.get() { let _ = tx.send(id); }
}

fn menu(hwnd: HWND) {
    let Some(s) = *CURRENT.lock().unwrap() else { return };
    unsafe {
        let Ok(menu) = CreatePopupMenu() else { return };
        let _ = AppendMenuW(menu, MF_STRING, 1, PCWSTR(wide(s.language, "Open hyperdownload").as_ptr()));
        let _ = AppendMenuW(menu, MF_STRING, 2, PCWSTR(wide(s.language, "Add from clipboard").as_ptr()));
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
        if s.paused {
            let _ = AppendMenuW(menu, MF_STRING, 4, PCWSTR(wide(s.language, "Resume all").as_ptr()));
        } else {
            let _ = AppendMenuW(menu, if s.busy { MF_STRING } else { MF_GRAYED }, 3, PCWSTR(wide(s.language, "Pause all").as_ptr()));
        }
        let _ = AppendMenuW(menu, if s.slow { MF_CHECKED } else { MF_STRING }, 5, PCWSTR(wide(s.language, "Slow mode").as_ptr()));
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
        let _ = AppendMenuW(menu, MF_STRING, 6, PCWSTR(wide(s.language, "Quit").as_ptr()));
        let mut point = POINT::default();
        let _ = GetCursorPos(&mut point);
        let _ = SetForegroundWindow(hwnd);
        let id = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_BOTTOMALIGN, point.x, point.y, Some(0), hwnd, None).0;
        let _ = DestroyMenu(menu);
        if id != 0 { send(id); }
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    static RESTART: OnceLock<u32> = OnceLock::new();
    let restart = *RESTART.get_or_init(|| unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) });
    match msg {
        UPDATE => refresh(hwnd),
        CLICK => match lp.0 as u32 & 0xffff {
            NIN_SELECT | KEY_SELECT | WM_LBUTTONUP => {
                // Explorer can send both the mouse release and a selection for one click.
                let now = std::time::Instant::now();
                if LAST_OPEN.replace(Some(now)).is_none_or(|t| now.duration_since(t).as_millis() > 500) {
                    send(1);
                }
            }
            WM_CONTEXTMENU => menu(hwnd),
            _ => {}
        },
        m if restart != 0 && m == restart => {
            VISIBLE.set(false);
            refresh(hwnd);
        }
        _ => return unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
    LRESULT(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn korean_menu_strings_are_nul_terminated_utf16() {
        let text = wide(Language::Korean, "Open hyperdownload");
        assert_eq!(text.last(), Some(&0));
        assert_eq!(String::from_utf16(&text[..text.len()-1]).unwrap(), "hyperdownload 열기");
    }

    #[test]
    fn progress_is_byte_weighted_and_only_all_paused_gets_a_badge() {
        let mut p = Progress::default();
        assert_eq!(p.status(false, Language::English).percent, None);
        p.add(true, 50, 100);
        assert!(p.status(false, Language::English).paused);
        p.add(false, 50, 300);
        let s = p.status(true, Language::English);
        assert_eq!(s.percent, Some(25));
        assert!(s.busy && s.slow && !s.paused);
    }
}
