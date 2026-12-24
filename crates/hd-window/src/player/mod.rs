use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, Instant};

use serde_json::json;
use tao::dpi::LogicalSize;
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder};
use tao::platform::windows::WindowBuilderExtWindows;
use tao::window::{Fullscreen, ResizeDirection, WindowBuilder};
use wry::{WebContext, WebViewBuilder};

use crate::client::Places;

enum Message {
    Ready(Result<Option<Launch>, String>),
    Command(String),
    Subtitle(usize),
}

struct Launch {
    url: String,
    title: String,
    gid: String,
    inbox: PathBuf,
}

fn argument(name: &str) -> Option<String> {
    let mut args = std::env::args_os();
    args.find(|s| s == name)?;
    args.next()?.into_string().ok()
}

fn resolve(places: &Places) -> Result<Option<Launch>, String> {
    let mut args = std::env::args_os().skip_while(|s| s != "--watch").skip(1);
    let gid = args.next().and_then(|s| s.into_string().ok()).ok_or("Missing download ID.")?;
    let file = args.next().and_then(|s| s.into_string().ok())
        .and_then(|s| s.parse::<usize>().ok()).filter(|n| *n > 0).ok_or("Missing file number.")?;
    let sub = argument("--subtitle").and_then(|s| s.parse::<usize>().ok()).filter(|n| *n > 0);
    let client = places.endpoint()?;
    let start = Instant::now();
    let row = loop {
        let row = client.rpc("aria2.tellStatus", vec![json!(gid)])?;
        if row["status"] != "waiting" { break row; }
        if start.elapsed() > Duration::from_secs(30) { return Err("The file list is still pending. Try Watch again.".into()); }
        std::thread::sleep(Duration::from_millis(250));
    };
    let hash = row["infoHash"].as_str().filter(|s| s.len() == 40 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or("The torrent is unavailable.")?;
    let gid = row["gid"].as_str().ok_or("Missing torrent ID.")?.to_owned();
    let number = file.to_string();
    let name = row["files"].as_array().and_then(|a| a.iter().find(|f| f["index"] == number))
        .and_then(|f| f["path"].as_str()).and_then(|s| s.rsplit(['/', '\\']).next()).ok_or("This file is unavailable.")?;
    let title = format!("{name} · hyperdownload");
    let key = format!("player.{hash}.{file}");
    let inbox = places.data.join(format!("{key}.subtitle"));
    if crate::already_open(&key, &title) {
        if let Some(index) = sub { std::fs::write(inbox, index.to_string()).map_err(|e| e.to_string())?; }
        return Ok(None);
    }
    let _ = std::fs::remove_file(&inbox);
    Ok(Some(Launch { url: client.player_url(&gid, file, sub), title, gid, inbox }))
}

fn error(message: &str) {
    use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR};
    use windows::core::{PCWSTR, w};
    let text: Vec<_> = format!("Could not open the player. {message}\0").encode_utf16().collect();
    unsafe { let _ = MessageBoxW(None, PCWSTR(text.as_ptr()), w!("hyperdownload"), MB_ICONERROR); }
}

fn awake(playing: bool) {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn SetThreadExecutionState(flags: u32) -> u32;
    }
    // The display and system requests belong to this thread and end with it.
    unsafe { SetThreadExecutionState(if playing { 0x80000003 } else { 0x80000000 }); }
}

fn direction(s: &str) -> Option<ResizeDirection> {
    use ResizeDirection::*;
    Some(match s {
        "n" => North, "s" => South, "e" => East, "w" => West,
        "ne" => NorthEast, "nw" => NorthWest, "se" => SouthEast, "sw" => SouthWest,
        _ => return None,
    })
}

pub fn run(places: Places) {
    let events = EventLoopBuilder::<Message>::with_user_event().build();
    let proxy = events.create_proxy();
    let ipc = events.create_proxy();
    let mut context = WebContext::new(Some(places.data.join("player-webview")));
    std::thread::spawn(move || {
        let result = resolve(&places);
        let inbox = result.as_ref().ok().and_then(|r| r.as_ref()).map(|r| r.inbox.clone());
        let _ = proxy.send_event(Message::Ready(result));
        // A second Files › Use as subtitles should reach the movie already on screen.
        if let Some(path) = inbox {
            loop {
                std::thread::sleep(Duration::from_millis(750));
                if let Ok(s) = std::fs::read_to_string(&path) && let Ok(number) = s.parse::<usize>() {
                    let _ = std::fs::remove_file(&path);
                    if proxy.send_event(Message::Subtitle(number)).is_err() { break; }
                }
            }
        }
    });
    let window = match WindowBuilder::new().with_decorations(false).with_undecorated_shadow(true)
        .with_title("hyperdownload · Player").with_visible(false)
        .with_inner_size(LogicalSize::new(1120., 700.)).with_min_inner_size(LogicalSize::new(520., 360.))
        .build(&events) {
        Ok(w) => w,
        Err(e) => return error(&e.to_string()),
    };
    let mut web: Option<wry::WebView> = None;
    let mut gid = String::new();
    let mut closing = None;
    events.run(move |event, _, flow| {
        *flow = ControlFlow::Wait;
        match event {
            Event::UserEvent(Message::Ready(Ok(Some(launch)))) => {
                window.set_title(&launch.title);
                gid = launch.gid;
                let mut url = launch.url;
                if let Some(theme) = argument("--theme").filter(|t| matches!(t.as_str(), "light" | "dark" | "black")) {
                    url.push_str(&format!("&theme={theme}"));
                }
                let channel = ipc.clone();
                let builder = WebViewBuilder::new_with_web_context(&mut context)
                    .with_url(url.clone())
                    .with_navigation_handler(move |next| next == url)
                    .with_ipc_handler(move |req| {
                        let _ = channel.send_event(Message::Command(req.body().clone()));
                    })
                    .with_background_color((20, 20, 20, 255))
                    .with_autoplay(true)
                    .with_devtools(cfg!(debug_assertions));
                match builder.build(&window) {
                    Ok(view) => {
                        web = Some(view);
                        window.set_visible(true);
                        window.set_focus();
                    }
                    Err(e) => {
                        error(&format!("Check that the WebView2 Runtime is installed. {e}"));
                        *flow = ControlFlow::Exit;
                    }
                }
            }
            Event::UserEvent(Message::Ready(other)) => {
                if let Err(e) = other { error(&e); }
                *flow = ControlFlow::Exit;
            }
            Event::UserEvent(Message::Subtitle(n)) => {
                if let Some(view) = &web {
                    let _ = view.evaluate_script(&format!("window.useSubtitle?.({n})"));
                }
            }
            Event::UserEvent(Message::Command(cmd)) => match cmd.as_str() {
                "min" => window.set_minimized(true),
                "max" => window.set_maximized(!window.is_maximized()),
                "drag" => { let _ = window.drag_window(); }
                "full" => window.set_fullscreen(Some(Fullscreen::Borderless(None))),
                "restore" => window.set_fullscreen(None),
                "playing" => awake(true),
                "paused" => awake(false),
                "close" => *flow = ControlFlow::Exit,
                "store" => {
                    let _ = Command::new("explorer.exe").arg("ms-windows-store://pdp/?ProductId=9NMZLZ57R3T7").spawn();
                }
                "list" => {
                    if let Ok(exe) = std::env::current_exe() { let _ = Command::new(exe).spawn(); }
                }
                _ => {
                    if let Some(d) = cmd.strip_prefix("resize:").and_then(direction) {
                        let _ = window.drag_resize_window(d);
                    } else if let Some(n) = cmd.strip_prefix("watch:").and_then(|s| s.parse::<usize>().ok())
                        && let Ok(exe) = std::env::current_exe()
                    {
                        let _ = Command::new(exe).arg("--watch").arg(&gid).arg(n.to_string()).spawn();
                    }
                }
            },
            Event::WindowEvent { event: WindowEvent::Resized(_), .. } => {
                if let Some(view) = &web {
                    let _ = view.evaluate_script(&format!("document.documentElement.toggleAttribute('data-maximized', {})",
                        window.is_maximized() || window.fullscreen().is_some()));
                }
            }
            Event::WindowEvent { event: WindowEvent::CloseRequested, .. } => {
                if let Some(view) = &web {
                    let _ = view.evaluate_script("window.finish?.()");
                    closing = Some(Instant::now() + Duration::from_millis(1200));
                } else {
                    *flow = ControlFlow::Exit;
                }
            }
            _ => {}
        }
        if let Some(deadline) = closing && !matches!(*flow, ControlFlow::Exit) {
            *flow = if Instant::now() >= deadline { ControlFlow::Exit } else { ControlFlow::WaitUntil(deadline) };
        }
    });
}
