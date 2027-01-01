#![cfg_attr(windows, windows_subsystem = "windows")]

mod add;
mod bars;
mod client;
mod confirm;
mod detail;
mod downloads;
mod glass;
mod launch;
mod limits;
mod look;
mod model;
#[cfg(windows)]
mod player;
mod settings;
mod tree;
mod view;

use std::path::PathBuf;
use std::time::Duration;

use gpui::*;
use serde::{Deserialize, Serialize};
use launch::{Page, Request};

#[cfg(windows)]
fn already_open(key: &str, caption: &str) -> bool {
    use std::ffi::c_void;
    type Handle = *mut c_void;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateMutexW(attributes: Handle, owner: i32, name: *const u16) -> Handle;
        fn GetLastError() -> u32;
    }
    #[link(name = "user32")]
    unsafe extern "system" {
        fn FindWindowW(class: *const u16, title: *const u16) -> Handle;
        fn IsIconic(window: Handle) -> i32;
        fn ShowWindowAsync(window: Handle, command: i32) -> i32;
        fn SetForegroundWindow(window: Handle) -> i32;
    }
    let name: Vec<_> = format!("Local\\hyperdownload.{key}\0").encode_utf16().collect();
    let title: Vec<_> = format!("{caption}\0").encode_utf16().collect();
    // The process owns this handle for its entire lifetime. A second launch
    // can precede the first window's creation while the renderer starts.
    unsafe {
        let mutex = CreateMutexW(std::ptr::null_mut(), 0, name.as_ptr());
        if mutex.is_null() || GetLastError() != 183 { return false; }
        for _ in 0..100 {
            let window = FindWindowW(std::ptr::null(), title.as_ptr());
            if !window.is_null() {
                if IsIconic(window) != 0 { ShowWindowAsync(window, 9); }
                SetForegroundWindow(window);
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    true
}

#[derive(Deserialize, Serialize)]
struct Placement {
    rect: [f32; 4],
    maximized: bool,
    #[serde(default)]
    wide_detail: bool,
}

impl Placement {
    fn bounds(&self, cx: &App) -> Option<WindowBounds> {
        let [x, y, w, h] = self.rect;
        if w < 560. || h < 400. { return None; }
        let mut rect = Bounds::new(point(px(x), px(y)), size(px(w), px(h)));
        let area = cx.displays().into_iter().map(|d| d.visible_bounds()).find(|b| b.contains(&rect.center()))?;
        rect.size.width = rect.size.width.min(area.size.width);
        rect.size.height = rect.size.height.min(area.size.height);
        rect.origin.x = rect.origin.x.clamp(area.left(), area.right() - rect.size.width);
        rect.origin.y = rect.origin.y.clamp(area.top(), area.bottom() - rect.size.height);
        Some(if self.maximized { WindowBounds::Maximized(rect) } else { WindowBounds::Windowed(rect) })
    }

    fn watch(path: PathBuf, window: &mut Window, cx: &Context<downloads::Downloads>) -> std::sync::mpsc::Sender<Self> {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            while let Ok(mut last) = rx.recv() {
                while let Ok(next) = rx.recv_timeout(Duration::from_millis(200)) { last = next; }
                if let Ok(data) = serde_json::to_vec(&last) {
                    let _ = std::fs::write(&path, data);
                }
            }
        });
        cx.observe_window_bounds(window, move |v, window, _| {
            if window.is_visible() { v.remember_placement(window); }
        }).detach();
        tx
    }
}

impl downloads::Downloads {
    pub fn remember_placement(&self, window: &Window) {
        let bounds = window.window_bounds();
        let b = bounds.get_bounds();
        let rect = [b.origin.x.into(), b.origin.y.into(), b.size.width.into(), b.size.height.into()];
        let _ = self.placement.send(Placement {
            rect, maximized: matches!(bounds, WindowBounds::Maximized(_)), wide_detail: self.wide_detail,
        });
    }
}

fn launch_error(message: &str) {
    #[cfg(windows)]
    {
        use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR};
        use windows::core::{PCWSTR, w};
        let text: Vec<_> = format!("{message}\0").encode_utf16().collect();
        unsafe { let _ = MessageBoxW(None, PCWSTR(text.as_ptr()), w!("hyperdownload"), MB_ICONERROR); }
    }
    #[cfg(not(windows))]
    eprintln!("{message}");
}

/// Opens the standalone, draggable confirmation dialog window (no main window behind it).
fn run_confirm(dir: PathBuf, places: client::Places, fallback: String, prompt_id: Option<u64>) {
    let initial = std::fs::read(look::path(&dir)).ok();
    gpui_platform::application().with_assets(rf_ui::IconAssets).run(move |cx| {
        rf_ui::init(cx, rf_ui::Interface::Workspace);
        let dark = rf_ui::theme::dark(cx.window_appearance());
        let look = look::Look::resolve(initial.as_deref(), &fallback, dark, None);
        look.install(cx);
        let bounds = WindowBounds::Windowed(Bounds::centered(None, size(px(600.), px(320.)), cx));
        let options = WindowOptions {
            window_bounds: Some(bounds),
            window_min_size: Some(size(px(560.), px(300.))),
            window_background: look.background(false),
            is_resizable: false,
            is_minimizable: false,
            ..rf_ui::title_bar::window_options()
        };
        cx.on_window_closed(|cx, _| cx.quit()).detach();
        let opened = rf_ui::root::open(options, cx, move |window, cx| {
            window.set_window_title("hyperdownload · Add download");
            let places = places.clone();
            let look = look.clone();
            cx.new(|cx| confirm::ConfirmWindow::new(places, look, prompt_id, window, cx))
        });
        if opened.is_err() { cx.quit(); }
    });
}

fn main() {
    let Some(dir) = std::env::current_exe().ok().and_then(|p| p.parent().map(PathBuf::from)) else { return };
    let places = client::Places::read(&dir);
    let args = std::env::args_os().skip(1).map(|s| s.to_string_lossy().into_owned());
    let (request, fallback) = match launch::parse(args) {
        Ok(args) => args,
        Err(e) => return launch_error(&format!("Could not open the player. {e}")),
    };
    let page = match request {
        #[cfg(windows)]
        Request::Watch(watch) => return player::run(places, watch, fallback),
        #[cfg(not(windows))]
        Request::Watch(_) => return launch_error("Playback requires Windows."),
        Request::Confirm(id) => {
            run_confirm(dir, places, fallback, id);
            return;
        }
        Request::Show(page) => Some(page),
        Request::Choose(gid) => {
            if let Err(error) = add::deliver(&places.data, add::Inbox::Choose { gid }) {
                return launch_error(&format!("Could not open the file list. {error}"));
            }
            None
        }
        Request::Add(mut items) => {
            if items.is_empty() { items.push(String::new()); }
            if let Err(error) = add::deliver(&places.data, add::Inbox::Add(items)) {
                return launch_error(&format!("Could not open the Add sheet. {error}"));
            }
            None
        }
    };
    #[cfg(windows)]
    if already_open("window", "hyperdownload") {
        if let Some(page) = page && let Err(error) = add::deliver(&places.data, add::Inbox::Show(page)) {
            launch_error(&format!("Could not switch pages. {error}"));
        }
        return;
    }
    #[cfg(windows)]
    gpui_platform_windows::dnd_hint::set_virtual_reader(add::read_drop);
    let path = places.data.join("window.json");
    let saved = client::read::<Placement>(&path);
    let initial = std::fs::read(look::path(&dir)).ok();
    gpui_platform::application().with_assets(rf_ui::IconAssets).run(move |cx| {
        rf_ui::init(cx, rf_ui::Interface::Workspace);
        let dark = rf_ui::theme::dark(cx.window_appearance());
        let look = look::Look::resolve(initial.as_deref(), &fallback, dark, None);
        look.install(cx);
        let wide_detail = saved.as_ref().is_some_and(|s| s.wide_detail);
        let bounds = saved.and_then(|s| s.bounds(cx)).unwrap_or_else(|| {
            WindowBounds::Windowed(Bounds::centered(None, size(px(980.), px(640.)), cx))
        });
        let options = WindowOptions {
            window_bounds: Some(bounds),
            window_min_size: Some(size(px(560.), px(400.))),
            window_background: look.background(false),
            ..rf_ui::title_bar::window_options()
        };
        cx.on_window_closed(|cx, _| cx.quit()).detach();
        let opened = rf_ui::root::open(options, cx, move |window, cx| {
            window.set_window_title("hyperdownload");
            cx.new(|cx| {
                let placement = Placement::watch(path, window, cx);
                let mut view = downloads::Downloads::new(places, look, dir, fallback, wide_detail, placement, window, cx);
                if page == Some(Page::Settings) { view.navigate(Page::Settings, window, cx); }
                view
            })
        });
        if opened.is_err() { cx.quit(); }
    });
}
