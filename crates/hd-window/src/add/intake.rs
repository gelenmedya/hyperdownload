use std::path::{Path, PathBuf};
use std::fs;
use std::time::Duration;

use gpui::*;

use super::{Sheet, batch};
use crate::client;
use crate::downloads::Downloads;
use crate::launch::Page;

// Keep accepting the arrays written by earlier window builds.
#[derive(serde::Deserialize, serde::Serialize)]
#[serde(untagged)]
pub enum Inbox {
    Add(Vec<String>),
    Show(Page),
    Choose { gid: String },
}

// Publish one complete batch before the second instance raises the first window.
// Separate files keep simultaneous Open with requests from overwriting each other.
pub fn deliver(data: &Path, request: Inbox) -> std::io::Result<()> {
    let dir = data.join("add-inbox");
    fs::create_dir_all(&dir)?;
    let nonce = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos();
    let path = dir.join(format!("{nonce}-{}.tmp", std::process::id()));
    fs::write(&path, serde_json::to_vec(&request)?)?;
    fs::rename(&path, path.with_extension("json"))
}

fn receive(dir: &Path) -> (Vec<String>, Option<Page>, Vec<String>) {
    let mut files: Vec<_> = fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "json")).collect();
    files.sort();
    let mut items = Vec::new();
    let mut page = None;
    let mut choices = Vec::new();
    for path in files {
        if let Some(request) = client::read::<Inbox>(&path) && fs::remove_file(path).is_ok() {
            match request {
                Inbox::Add(batch) => items.extend(batch),
                Inbox::Show(target) => page = Some(target),
                Inbox::Choose { gid } => choices.push(gid),
            }
        }
    }
    (items, page, choices)
}

fn paths(paths: &ExternalPaths) -> String {
    paths.0.iter().map(|p| p.to_string_lossy()).collect::<Vec<_>>().join("\n")
}

pub fn clipboard(cx: &App) -> Option<String> {
    let item = cx.read_from_clipboard()?;
    let text = item.entries().iter().find_map(|entry| match entry {
        ClipboardEntry::ExternalPaths(files) => Some(paths(files)),
        _ => None,
    }).or_else(|| item.text())?;
    batch::parse(&text).iter().any(|l| l.valid()).then_some(text)
}

impl Downloads {
    pub fn intake(data: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        cx.observe_window_activation(window, |v, window, cx| {
            if window.is_window_active() { v.offer(cx); }
        }).detach();
        cx.spawn_in(window, async move |this, cx| {
            let dir = data.join("add-inbox");
            let mut pending = None;
            let mut choices = std::collections::VecDeque::new();
            let mut external = std::collections::HashSet::new();
            loop {
                let folder = dir.clone();
                let (items, page, requested) = cx.background_spawn(async move { receive(&folder) }).await;
                choices.extend(requested);
                pending = page.or(pending);
                if this.update_in(cx, |v, window, cx| {
                    let offer = v.state.offer_clipboard;
                    if offer != v.offer_clipboard {
                        v.offer_clipboard = offer;
                        if !offer { v.banner = None; }
                        else if window.is_window_active() { v.offer(cx); }
                        cx.notify();
                    }
                    for text in &items {
                        external.extend(batch::parse(text).into_iter().map(|line| line.source));
                    }
                    v.incoming.extend(items);
                    if !v.incoming.is_empty() && v.dialog.is_none()
                        && v.sheet.as_ref().is_none_or(|s| s.read(cx).editable())
                    {
                        let text = std::mem::take(&mut v.incoming).join("\n");
                        // An empty --add asks the window to read the clipboard, including copied files.
                        if text.is_empty() {
                            v.add(clipboard(cx).unwrap_or_default(), window, cx);
                        } else {
                            v.add(text, window, cx);
                            if let Some(sheet) = &v.sheet {
                                sheet.update(cx, |s, _| {
                                    for entry in &mut s.entries {
                                        if external.contains(&entry.line.source) {
                                            entry.external = true;
                                        }
                                    }
                                });
                            }
                        }
                        external.clear();
                    }
                    if v.dialog.is_none() && v.sheet.is_none() && let Some(page) = pending.take() {
                        v.navigate(page, window, cx);
                    }
                    if v.dialog.is_none() && v.sheet.is_none() && !v.loading && v.offline.is_none()
                        && let Some(gid) = choices.pop_front() {
                        let name = v.state.rows.iter().find(|r| r.gid == gid).map(|r| r.name.clone())
                            .unwrap_or_else(|| "Torrent".to_owned());
                        v.show_sheet(name, Some(gid), window, cx);
                    }
                }).is_err() { break; }
                cx.background_executor().timer(Duration::from_millis(500)).await;
            }
        }).detach();
    }

    fn offer(&mut self, cx: &mut Context<Self>) {
        if !self.offer_clipboard || self.sheet.is_some() { return; }
        let text = clipboard(cx);
        if self.banner == text { return; }
        self.banner = text.filter(|text| self.seen.insert(text.clone()));
        cx.notify();
    }

    pub fn add(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.dialog.is_some() || self.sheet.as_ref().is_some_and(|s| !s.read(cx).editable()) {
            if !text.is_empty() { self.incoming.push(text); }
            return;
        }
        self.banner = None;
        self.sort_open = false;
        if let Some(sheet) = &self.sheet {
            sheet.update(cx, |s, cx| s.append(text, window, cx));
        } else {
            self.show_sheet(text, None, window, cx);
        }
        cx.notify();
    }

    pub fn show_sheet(&mut self, text: String, choice: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        self.page = Page::Downloads;
        self.more = None;
        self.banner = None;
        self.sort_open = false;
        let owner = cx.weak_entity();
        let folder = self.state.options["dir"].as_str().map(str::to_owned)
            .unwrap_or_else(|| self.places.downloads.to_string_lossy().into_owned());
        let limited = self.state.concurrent > 0;
        self.sheet = Some(cx.new(|cx| {
            let mut sheet = Sheet::new(owner, text, choice, folder, limited, window, cx);
            sheet.client = self.client.clone();
            if sheet.existing.is_none() {
                sheet.by_kind = self.state.options["hd-sort-by-kind"] == "true";
                sheet.ask_files = self.state.options["hd-ask-files"] != "false";
                sheet.video_sites = self.state.options["hd-video-sites"] != "false";
                sheet.default_sub_lang = self.state.options["hd-subtitle-language"].as_str().unwrap_or("en").to_owned();
                sheet.default_cookies = self.state.options["hd-ytdlp-cookies"].as_str().unwrap_or_default().to_owned();
                sheet.init_ytdlp(window, cx);
            }
            sheet
        }));
        cx.notify();
    }

    pub fn dropped(&mut self, files: &ExternalPaths, window: &mut Window, cx: &mut Context<Self>) {
        self.dragging = false;
        self.add(paths(files), window, cx);
        cx.stop_propagation();
        cx.notify();
    }
}

// The fork asks its virtual-file reader for drags without CF_HDROP. Carry the
// text through ExternalPaths unchanged so it takes the same route as a paste.
#[cfg(windows)]
pub fn read_drop(raw: *mut std::ffi::c_void, fetch: bool) -> Option<Vec<PathBuf>> {
    use windows::core::{Interface, w};
    use windows::Win32::System::{
        Com::{IDataObject, FORMATETC, DVASPECT_CONTENT, TYMED_HGLOBAL},
        DataExchange::RegisterClipboardFormatW,
        Memory::{GlobalLock, GlobalSize, GlobalUnlock},
        Ole::{CF_UNICODETEXT, ReleaseStgMedium},
    };
    // The drop target lends the object on its own thread for this call only.
    unsafe {
        let data = IDataObject::from_raw_borrowed(&raw)?;
        for (format, wide) in [(RegisterClipboardFormatW(w!("text/uri-list")) as u16, false),
            (RegisterClipboardFormatW(w!("UniformResourceLocatorW")) as u16, true), (CF_UNICODETEXT.0, true)] {
            let request = FORMATETC { cfFormat: format, ptd: std::ptr::null_mut(), dwAspect: DVASPECT_CONTENT.0,
                lindex: -1, tymed: TYMED_HGLOBAL.0 as u32 };
            if format == 0 || data.QueryGetData(&request).is_err() { continue; }
            if !fetch { return Some(vec!["Link".into()]); }
            let Ok(mut medium) = data.GetData(&request) else { continue };
            if medium.tymed != TYMED_HGLOBAL.0 as u32 {
                ReleaseStgMedium(&mut medium);
                continue;
            }
            let memory = medium.u.hGlobal;
            let size = GlobalSize(memory);
            let ptr = GlobalLock(memory);
            let mut text = String::new();
            if !ptr.is_null() {
                if size <= 1 << 20 {
                    text = if wide {
                        let units = std::slice::from_raw_parts(ptr.cast::<u16>(), size / 2);
                        String::from_utf16_lossy(units.split(|v| *v == 0).next().unwrap_or_default())
                    } else {
                        let bytes = std::slice::from_raw_parts(ptr.cast::<u8>(), size);
                        String::from_utf8_lossy(bytes.split(|v| *v == 0).next().unwrap_or_default()).into_owned()
                    };
                }
                let _ = GlobalUnlock(memory);
            }
            ReleaseStgMedium(&mut medium);
            if !text.is_empty() { return Some(vec![text.into()]); }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::{Inbox, Page, deliver, fs, receive};

    #[test]
    fn separate_launches_reach_the_window_once() {
        let root = std::env::temp_dir().join(format!("hd-inbox-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let dir = root.join("add-inbox");
        deliver(&root, Inbox::Add(vec!["one file.torrent".into(), "two.torrent".into()])).unwrap();
        deliver(&root, Inbox::Show(Page::Settings)).unwrap();
        deliver(&root, Inbox::Add(vec!["magnet:?xt=urn:btih:abc".into()])).unwrap();
        deliver(&root, Inbox::Choose { gid: "6164000000000001".into() }).unwrap();
        let (mut items, page, choices) = receive(&dir);
        assert_eq!(choices, ["6164000000000001"]);
        assert_eq!(page, Some(Page::Settings));
        items.sort();
        assert_eq!(items, ["magnet:?xt=urn:btih:abc", "one file.torrent", "two.torrent"]);
        assert_eq!(receive(&dir), (vec![], None, vec![]));
        deliver(&root, Inbox::Show(Page::Downloads)).unwrap();
        assert_eq!(receive(&dir), (vec![], Some(Page::Downloads), vec![]));
        fs::remove_dir(dir).unwrap();
        fs::remove_dir(root).unwrap();
    }
}
