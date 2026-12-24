use std::path::{Path, PathBuf};
use std::fs;
use std::time::Duration;

use gpui::*;

use super::{Sheet, batch};
use crate::client;
use crate::downloads::Downloads;

// Publish one complete batch before the second instance raises the first window.
// Separate files keep simultaneous Open with requests from overwriting each other.
pub fn deliver(data: &Path, items: &[String]) -> std::io::Result<()> {
    let dir = data.join("add-inbox");
    fs::create_dir_all(&dir)?;
    let nonce = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos();
    let path = dir.join(format!("{nonce}-{}.tmp", std::process::id()));
    fs::write(&path, serde_json::to_vec(items)?)?;
    fs::rename(&path, path.with_extension("json"))
}

fn receive(dir: &Path) -> Vec<String> {
    let mut files: Vec<_> = fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "json")).collect();
    files.sort();
    let mut items = Vec::new();
    for path in files {
        if let Some(batch) = client::read::<Vec<String>>(&path) && fs::remove_file(path).is_ok() {
            items.extend(batch);
        }
    }
    items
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
            loop {
                let folder = dir.clone();
                let items = cx.background_spawn(async move { receive(&folder) }).await;
                if this.update_in(cx, |v, window, cx| {
                    let offer = v.state.offer_clipboard;
                    if offer != v.offer_clipboard {
                        v.offer_clipboard = offer;
                        if !offer { v.banner = None; }
                        else if window.is_window_active() { v.offer(cx); }
                        cx.notify();
                    }
                    v.incoming.extend(items);
                    if !v.incoming.is_empty() && v.dialog.is_none()
                        && v.sheet.as_ref().is_none_or(|s| s.read(cx).editable())
                    {
                        let text = std::mem::take(&mut v.incoming).join("\n");
                        v.add(text, window, cx);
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
        self.banner = None;
        self.sort_open = false;
        let owner = cx.weak_entity();
        let folder = self.places.downloads.to_string_lossy().into_owned();
        self.sheet = Some(cx.new(|cx| Sheet::new(owner, text, choice, folder, window, cx)));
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
    use super::{deliver, fs, receive};

    #[test]
    fn separate_launches_reach_the_window_once() {
        let root = std::env::temp_dir().join(format!("hd-inbox-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let dir = root.join("add-inbox");
        deliver(&root, &["one file.torrent".into(), "two.torrent".into()]).unwrap();
        deliver(&root, &["magnet:?xt=urn:btih:abc".into()]).unwrap();
        let mut items = receive(&dir);
        items.sort();
        assert_eq!(items, ["magnet:?xt=urn:btih:abc", "one file.torrent", "two.torrent"]);
        assert!(receive(&dir).is_empty());
        fs::remove_dir(dir).unwrap();
        fs::remove_dir(root).unwrap();
    }
}
