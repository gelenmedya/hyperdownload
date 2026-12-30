pub mod batch;
mod intake;
mod transfer;
pub(crate) mod view;
pub(crate) mod ytdlp;

pub use intake::{Inbox, clipboard, deliver};
#[cfg(windows)]
pub use intake::read_drop;

use std::path::PathBuf;
use std::time::{Duration, Instant};

use gpui::*;
use rf_ui::input::{InputEvent, InputState};
use serde_json::json;

use crate::client::Client;
use crate::downloads::Downloads;
use crate::model::Filter;
use crate::tree::Tree;
use batch::{Kind, Line};

#[derive(Clone, Copy, PartialEq)]
enum Start { Now, Queue, Paused }

impl Start {
    fn label(self) -> &'static str {
        match self { Self::Now => "Start now", Self::Queue => "Add to queue", Self::Paused => "Add paused" }
    }
}

struct Entry {
    external: bool,
    id: usize,
    line: Line,
    gid: Option<String>,
    tree: Option<Tree>,
    ytdlp: Option<ytdlp::YtdlpState>,
    error: Option<String>,
    length: Option<u64>,
    folder: Option<PathBuf>,
    available: Option<u64>,
    start: Option<Start>,
    expanded: bool,
    running: bool,
    next: Option<Instant>,
    scroll: UniformListScrollHandle,
    rows: Vec<usize>,
    cursor: usize,
    group: FocusHandle,
    focus: FocusHandle,
}

impl Entry {
    fn new(id: usize, line: Line, cx: &App) -> Self {
        let next = line.valid().then(|| Instant::now() + Duration::from_millis(350));
        Self { id, line, next, external: false, gid: None, tree: None, ytdlp: None, error: None, length: None, running: false,
            folder: None, available: None, start: None, expanded: false,
            scroll: UniformListScrollHandle::new(), rows: vec![], cursor: 0, group: cx.focus_handle(),
            focus: cx.focus_handle().tab_stop(true) }
    }

    fn ready(&self) -> bool {
        self.error.is_none() && match self.line.kind {
            Kind::Invalid => false,
            Kind::Http | Kind::Video | Kind::Duplicate => true,
            _ => self.tree.as_ref().map_or(self.gid.is_some(), |t| t.selected > 0),
        }
    }

    fn size(&self) -> u64 {
        self.tree.as_ref().map(|t| t.bytes).or(self.length).unwrap_or_default()
    }
}

pub struct Sheet {
    owner: WeakEntity<Downloads>,
    client: Option<Client>,
    links: Entity<InputState>,
    folder: Entity<InputState>,
    existing: Option<String>,
    entries: Vec<Entry>,
    seq: usize,
    start: Start,
    limited: bool,
    by_kind: bool,
    ask_files: bool,
    video_sites: bool,
    default_sub_lang: String,
    default_cookies: String,
    free: Option<u64>,
    disk_due: Instant,
    checking_disk: bool,
    changed: Instant,
    busy: bool,
    message: Option<String>,
    scope: FocusHandle,
    first: FocusHandle,
    browse_focus: FocusHandle,
    submit_focus: FocusHandle,
    scroll: ScrollHandle,
    opened: Instant,
}

fn release(client: &Client, gid: String, existing: bool, cx: &App) {
    let client = client.clone();
    cx.background_executor().spawn(async move {
        if existing { let _ = transfer::claim(&client, &gid, true); }
        else { let _ = client.rpc("hd.discardPreview", vec![json!(gid)]); }
    }).detach();
}

impl Sheet {
    fn new(owner: WeakEntity<Downloads>, text: String, existing: Option<String>, dir: String, limited: bool,
        window: &mut Window, cx: &mut Context<Self>) -> Self {
        let links = cx.new(|cx| {
            let mut input = InputState::new(window, cx).rows(3).placeholder("Paste links, one per line");
            input.set_context_menu_enabled(false);
            input.set_value(text, window, cx);
            input
        });
        let folder = cx.new(|cx| {
            let mut input = InputState::new(window, cx).placeholder("Download folder");
            input.set_context_menu_enabled(false);
            input.set_value(dir, window, cx);
            input
        });
        cx.subscribe_in(&links, window, |s, _, event: &InputEvent, window, cx| {
            if matches!(event, InputEvent::Change) { s.parse(cx); s.init_ytdlp(window, cx); }
            if matches!(event, InputEvent::Focus | InputEvent::Blur) { cx.notify(); }
            if matches!(event, InputEvent::PressEnter { secondary: true, .. }) { s.submit(window, cx); }
        }).detach();
        cx.subscribe_in(&folder, window, |s, _, event: &InputEvent, window, cx| {
            if matches!(event, InputEvent::Change) { s.rescan(cx); }
            if matches!(event, InputEvent::Focus | InputEvent::Blur) { cx.notify(); }
            if matches!(event, InputEvent::PressEnter { .. }) { s.submit(window, cx); }
        }).detach();
        let first = cx.focus_handle().tab_stop(true);
        if existing.is_some() { first.focus(window, cx); }
        else { links.focus_handle(cx).focus(window, cx); }
        let mut sheet = Self {
            owner, client: None, links, folder, existing, entries: vec![], seq: 0,
            limited, start: if limited { Start::Queue } else { Start::Now }, by_kind: false,
            ask_files: true, video_sites: true, default_sub_lang: "en".into(), default_cookies: String::new(),
            free: None, disk_due: Instant::now(),
            checking_disk: false, changed: Instant::now(), busy: false, message: None,
            scope: cx.focus_handle(), first, browse_focus: cx.focus_handle().tab_stop(true), submit_focus: cx.focus_handle().tab_stop(true),
            scroll: ScrollHandle::new(), opened: Instant::now(),
        };
        sheet.parse(cx);
        sheet.init_ytdlp(window, cx);
        cx.on_release(|s, cx| s.clear(cx)).detach();
        cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(180)).await;
                if this.update_in(cx, |s, window, cx| s.tick(window, cx)).is_err() { break; }
            }
        }).detach();
        sheet
    }

    fn editable(&self) -> bool { !self.busy && self.existing.is_none() }

    fn clear(&mut self, cx: &App) {
        for e in self.entries.drain(..) {
            if let (Some(c), Some(gid)) = (&self.client, e.gid) { release(c, gid, self.existing.is_some(), cx); }
        }
    }

    fn append(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        if text.is_empty() || !self.editable() { return; }
        self.links.update(cx, |field, cx| {
            let current = field.value();
            field.set_value(format!("{}\n{text}", current.trim_end()).trim_start().to_owned(), window, cx);
        });
        self.parse(cx);
        self.init_ytdlp(window, cx);
    }

    pub(super) fn init_ytdlp(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.video_sites || self.existing.is_some() {
            return;
        }
        let sub_lang = self.default_sub_lang.clone();
        let cookies = self.default_cookies.clone();
        for e in &mut self.entries {
            if e.line.kind == Kind::Video && e.ytdlp.is_none() {
                let is_pl = e.line.source.to_ascii_lowercase().contains("/playlist");
                e.ytdlp = Some(ytdlp::YtdlpState::new(sub_lang.clone(), cookies.clone(), is_pl, window, cx));
            }
        }
    }

    fn parse(&mut self, cx: &mut Context<Self>) {
        let text = self.links.read(cx).value();
        let lines = if self.existing.is_some() {
            vec![Line { number: 1, source: text.to_string(), kind: Kind::File }]
        } else { batch::parse(&text) };
        let mut old: std::collections::HashMap<_, _> = self.entries.drain(..)
            .filter(|e| e.line.valid()).map(|e| (e.line.source.clone(), e)).collect();
        for line in lines {
            let entry = if line.valid() && let Some(mut entry) = old.remove(&line.source) {
                entry.line = line;
                entry
            } else {
                self.seq += 1;
                Entry::new(self.seq, line, cx)
            };
            self.entries.push(entry);
        }
        for entry in old.into_values() {
            if let (Some(c), Some(gid)) = (&self.client, entry.gid) { release(c, gid, false, cx); }
        }
        self.message = None;
        cx.notify();
    }

    fn rescan(&mut self, cx: &mut Context<Self>) {
        self.free = None;
        self.changed = Instant::now();
        self.disk_due = self.changed + Duration::from_millis(300);
        cx.notify();
    }

    fn tick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy { return; }
        let Some(owner) = self.owner.upgrade() else { return };
        let Some(client) = owner.read(cx).client.clone() else { return };
        if self.client.as_ref().is_some_and(|c| !c.same_engine(&client)) {
            self.clear(cx);
            self.parse(cx);
        }
        if self.client.is_none() {
            // Windows can deliver a link before the engine has returned its first snapshot.
            if self.existing.is_none() {
                let (ask_files, by_kind, video_sites, sub_lang, cookies, concurrent, opt_dir, downloads_dir) = {
                    let v = owner.read(cx);
                    let options = &v.state.options;
                    (
                        options["hd-ask-files"] != "false",
                        options["hd-sort-by-kind"] == "true",
                        options["hd-video-sites"] != "false",
                        options["hd-subtitle-language"].as_str().unwrap_or("en").to_owned(),
                        options["hd-ytdlp-cookies"].as_str().unwrap_or_default().to_owned(),
                        v.state.concurrent,
                        options["dir"].as_str().map(str::to_owned),
                        v.places.downloads.to_string_lossy().into_owned(),
                    )
                };
                self.ask_files = ask_files;
                self.by_kind = by_kind;
                self.video_sites = video_sites;
                self.default_sub_lang = sub_lang;
                self.default_cookies = cookies;
                self.init_ytdlp(window, cx);
                if !self.limited && concurrent > 0 { self.limited = true; self.start = Start::Queue; }
                if let Some(dir) = opt_dir
                    && self.folder.read(cx).value().as_str() == downloads_dir.as_str() {
                    self.folder.update(cx, |field, cx| field.set_value(dir, window, cx));
                    self.rescan(cx);
                }
            }
            cx.notify();
        }
        self.client = Some(client.clone());
        if !self.checking_disk && Instant::now() >= self.disk_due {
            let dir = self.folder.read(cx).value().to_string();
            let overrides: std::collections::HashSet<_> = self.entries.iter().filter_map(|e| e.folder.clone()).collect();
            let changed = self.changed;
            let c = client.clone();
            self.checking_disk = true;
            cx.spawn(async move |this, cx| {
                let (free, other) = cx.background_spawn(async move {
                    let space = |path: &std::path::Path| c.rpc("hd.disk", vec![json!(path)]).ok()?["free"].as_u64();
                    let other = overrides.into_iter().filter_map(|p| Some((p.clone(), space(&p)?)))
                        .collect::<std::collections::HashMap<_, _>>();
                    (space(std::path::Path::new(&dir)), other)
                }).await;
                let _ = this.update(cx, |s, cx| {
                    s.checking_disk = false;
                    if s.changed == changed {
                        s.free = free;
                        for entry in &mut s.entries {
                            entry.available = entry.folder.as_ref().and_then(|p| other.get(p).copied());
                        }
                        s.disk_due = Instant::now() + Duration::from_secs(10);
                        cx.notify();
                    }
                });
            }).detach();
        }
        let mut active = self.entries.iter().filter(|e| e.running).count();
        for e in &mut self.entries {
            if active >= 4 { break; }
            if e.running || e.next.is_none_or(|due| due > Instant::now()) { continue; }
            e.running = true;
            active += 1;
            let client = client.clone();
            let (id, line, gid) = (e.id, e.line.clone(), e.gid.clone().or(self.existing.clone()));
            let existing = self.existing.is_some();
            let renew = e.tree.is_some();
            let is_video = e.ytdlp.is_some() && self.video_sites;
            let cookies = e.ytdlp.as_ref().map(|y| y.cookies.clone()).unwrap_or_default();
            if is_video && let Some(y) = &mut e.ytdlp {
                y.probing = true;
                y.probe_error = None;
            }
            cx.spawn_in(window, async move |this, cx| {
                let c = client.clone();
                let result = cx.background_spawn(async move {
                    if is_video {
                        return Ok(Update::YtdlpInfo(
                            c.rpc_timeout("hd.ytdlpInfo", vec![json!(line.source), json!(cookies)], Duration::from_secs(30))
                        ));
                    }
                    if line.kind == Kind::Http || line.kind == Kind::Video {
                        return Ok(Update::Size(transfer::length(&line.source)));
                    }
                    let Some(gid) = gid else { return transfer::begin(&c, &line).map(Update::Preview) };
                    if renew {
                        if existing { transfer::claim(&c, &gid, false)?; }
                        else { c.rpc("hd.previewStatus", vec![json!(gid), json!(true)])?; }
                        return Ok(Update::Renew);
                    }
                    Ok(match transfer::lookup(&c, &gid, existing)? {
                        Some((tree, dir, paused)) => Update::Files(gid, tree, dir, paused),
                        None => Update::Waiting,
                    })
                }).await;
                let orphan = match &result {
                    Ok(Update::Preview(gid)) => Some(gid.clone()),
                    Ok(Update::Files(gid, ..)) if existing => Some(gid.clone()),
                    _ => None,
                };
                let kept = this.update_in(cx, |s, window, cx| {
                    let Some(e) = s.entries.iter_mut().find(|e| e.id == id) else { return false };
                    e.running = false;
                    if s.busy { return false; }
                    e.next = None;
                    let renew_at = Some(Instant::now() + Duration::from_secs(45));
                    match result {
                        Ok(Update::Size(length)) => e.length = length,
                        Ok(Update::YtdlpInfo(info_result)) => {
                            if let Some(yt) = &mut e.ytdlp {
                                yt.probing = false;
                                match info_result {
                                    Ok(v) => {
                                        let info = ytdlp::YtdlpInfo::parse(&v);
                                        if info.is_playlist && e.line.source.to_ascii_lowercase().contains("/playlist") {
                                            yt.playlist = true;
                                        }
                                        yt.info = Some(info);
                                    }
                                    Err(err) => yt.probe_error = Some(err),
                                }
                            }
                        }
                        Ok(Update::Preview(gid)) => { e.gid = Some(gid); e.next = Some(Instant::now()); }
                        Ok(Update::Waiting) => { e.next = Some(Instant::now() + Duration::from_millis(500)); return true; }
                        Ok(Update::Renew) => { e.next = renew_at; return true; }
                        Ok(Update::Files(gid, tree, dir, paused)) => {
                            e.gid = Some(gid);
                            e.rows = tree.visible();
                            e.tree = Some(tree);
                            e.next = renew_at;
                            if existing {
                                if paused { s.start = Start::Paused; }
                                if let Some(dir) = dir {
                                    s.folder.update(cx, |field, cx| field.set_value(dir, window, cx));
                                    s.rescan(cx);
                                }
                            }
                        }
                        Err(error) => e.error = Some(error),
                    }
                    cx.notify();
                    true
                }).unwrap_or(false);
                if !kept && let Some(gid) = orphan {
                    cx.background_spawn(async move {
                        if existing { let _ = transfer::claim(&client, &gid, true); }
                        else { let _ = client.rpc("hd.discardPreview", vec![json!(gid)]); }
                    }).detach();
                }
            }).detach();
        }
    }

    fn browse(&self, files: bool, item: Option<usize>, window: &mut Window, cx: &mut Context<Self>) {
        let result = cx.prompt_for_paths(PathPromptOptions {
            files, directories: !files, multiple: files,
            prompt: Some(if files { "Open torrent files" } else { "Select folder" }.into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = result.await else { return };
            let _ = this.update_in(cx, |s, window, cx| {
                if files {
                    s.append(paths.iter().map(|p| p.to_string_lossy()).collect::<Vec<_>>().join("\n"), window, cx);
                } else if let Some(p) = paths.first() {
                    if let Some(id) = item {
                        if let Some(entry) = s.entries.iter_mut().find(|e| e.id == id) {
                            entry.folder = Some(p.clone());
                            entry.available = None;
                        }
                    } else {
                        s.folder.update(cx, |field, cx| field.set_value(p.to_string_lossy().into_owned(), window, cx));
                    }
                    s.rescan(cx);
                }
            });
        }).detach();
    }

    fn can_submit(&self, cx: &App) -> bool {
        !self.busy && self.client.is_some() && self.entries.iter().any(|e| e.line.valid())
            && self.entries.iter().all(Entry::ready)
            && PathBuf::from(self.folder.read(cx).value().as_str()).is_absolute()
            && self.owner.upgrade().is_some_and(|v| v.read(cx).client.as_ref()
                .zip(self.client.as_ref()).is_some_and(|(a, b)| a.same_engine(b)))
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy { return; }
        let _ = self.owner.update(cx, |v, cx| {
            v.sheet = None;
            v.focus.focus(window, cx);
            cx.notify();
        });
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.submit_with_player(false, window, cx);
    }

    fn watch_target(&self) -> Option<(String, usize)> {
        let [e] = self.entries.as_slice() else { return None };
        if self.existing.is_some() || e.line.kind != Kind::Magnet || e.start.unwrap_or(self.start) == Start::Paused {
            return None;
        }
        Some((e.gid.clone()?, e.tree.as_ref()?.only_video()?))
    }

    fn submit_with_player(&mut self, watch: bool, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_submit(cx) { return; }
        let target = if watch { self.watch_target() } else { None };
        let Some(client) = self.client.clone() else { return };
        let mut jobs = Vec::new();
        for e in self.entries.iter().filter(|e| e.line.valid()) {
            let mut dir = e.folder.clone().unwrap_or_else(|| PathBuf::from(self.folder.read(cx).value().as_str()));
            if self.by_kind && e.folder.is_none() && (e.tree.is_some() || e.line.kind == Kind::Http) {
                let kind = e.tree.as_ref().and_then(Tree::main_path).map(Filter::kind)
                    .unwrap_or_else(|| Filter::kind(&e.line.label()));
                if kind != Filter::Other { dir.push(kind.label()); }
            }
            let start = e.start.unwrap_or(self.start);
            let ytdlp_opts = if self.video_sites { e.ytdlp.as_ref().map(|y| y.to_rpc_options(cx)) } else { None };
            let options = json!({"dir": dir, "pause": start == Start::Paused, "hd-queue": start == Start::Queue,
                "hd-ask-files": self.ask_files,
                "hd-sort-by-kind": self.by_kind && e.folder.is_none() && e.tree.is_none() && e.line.kind != Kind::Http && ytdlp_opts.is_none(),
                "hd-force-start": watch, "hd-from-sheet": !e.external});
            jobs.push((e.id, transfer::Job { line: e.line.clone(), gid: e.gid.clone(),
                files: e.tree.as_ref().map(Tree::indices), existing: self.existing.is_some(), options, ytdlp: ytdlp_opts }));
        }
        self.busy = true;
        self.scope.focus(window, cx);
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let results = cx.background_spawn(async move {
                jobs.into_iter().map(|(id, job)| (id, job.send(&client))).collect::<Vec<_>>()
            }).await;
            let _ = this.update_in(cx, |s, window, cx| {
                s.busy = false;
                s.entries.retain(|e| e.line.valid());
                for (id, result) in results {
                    match result {
                        Ok(()) => s.entries.retain(|e| e.id != id),
                        Err(error) => {
                            if let Some(e) = s.entries.iter_mut().find(|e| e.id == id) { e.error = Some(error); }
                        }
                    }
                }
                if s.entries.is_empty() {
                    if let Some((gid, file)) = target {
                        let _ = s.owner.update(cx, |v, cx| v.watch(gid, file, cx));
                    }
                    s.close(window, cx);
                }
                else {
                    let text = s.entries.iter().map(|e| e.line.source.as_str()).collect::<Vec<_>>().join("\n");
                    s.links.update(cx, |field, cx| field.set_value(text, window, cx));
                    s.parse(cx);
                    s.init_ytdlp(window, cx);
                    s.message = Some("Review the remaining downloads and retry.".into());
                    s.first.focus(window, cx);
                    cx.notify();
                }
            });
        }).detach();
    }
}

enum Update {
    Size(Option<u64>),
    YtdlpInfo(Result<serde_json::Value, String>),
    Preview(String),
    Waiting,
    Files(String, Tree, Option<String>, bool),
    Renew,
}
