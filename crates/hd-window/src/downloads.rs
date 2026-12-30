use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui::*;
use rf_ui::dialog::{Colors, Dialog, Form};
use rf_ui::input::{InputEvent, InputState};
use rf_ui::scrollbar::ScrollbarMode;
use rf_ui::{FluentBuilder as _, Icon, IconName as I, h_flex, v_flex};

use crate::client::{Client, Places};
use crate::launch::Page;
use crate::look::Look;
use crate::model::{Filter, Row, Snapshot, Sort, STATES};

type Jobs = Vec<(&'static str, String)>;

pub struct Downloads {
    pub page: Page,
    pub settings: crate::settings::Settings,
    pub placement: std::sync::mpsc::Sender<crate::Placement>,
    pub wide_detail: bool,
    pub pane: Option<crate::detail::Pane>,
    pub history: crate::detail::History,
    pub places: Places,
    pub client: Option<Client>,
    pub sheet: Option<Entity<crate::add::Sheet>>,
    pub incoming: Vec<String>,
    pub offer_clipboard: bool,
    pub banner: Option<String>,
    pub seen: HashSet<String>,
    pub dragging: bool,
    pub look: Look,
    glass: crate::glass::Glass,
    glass_watch: Option<Task<()>>,
    pub logo: Arc<Image>,
    pub search: Entity<InputState>,
    pub focus: FocusHandle,
    pub state: Snapshot,
    pub offline: Option<String>,
    pub error: Option<String>,
    pub busy: bool,
    revision: u64,
    pub dialog: Option<AnyView>,
    pub filter: Filter,
    sorts: HashMap<Filter, Sort>,
    pub visible: Vec<usize>,
    pub list: ListState,
    pub selected: HashSet<String>,
    pub cursor: Option<String>,
    anchor: Option<String>,
    pub sort_open: bool,
    pub more: Option<(String, Point<Pixels>)>,
    pub sort_focus: FocusHandle,
    pub sidebar_scroll: ScrollHandle,
    pub loading: bool,
}

impl Downloads {
    pub fn new(places: Places, look: Look, dir: PathBuf, fallback: String, wide_detail: bool,
        placement: std::sync::mpsc::Sender<crate::Placement>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle().tab_stop(true);
        focus.focus(window, cx);
        let search = cx.new(|cx| {
            let mut field = InputState::new(window, cx).placeholder("Search downloads");
            field.set_context_menu_enabled(false);
            field
        });
        cx.subscribe_in(&search, window, |this, _, event: &InputEvent, window, cx| match event {
            InputEvent::Change => this.rebuild(true, cx),
            InputEvent::PressEnter { .. } => {
                this.focus.focus(window, cx);
                this.select(0, false, false, cx);
            }
            _ => cx.notify(),
        }).detach();
        cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(2)).await;
                let Ok((old, dark)) = this.update_in(cx, |v, _, cx| (v.look.clone(), rf_ui::theme::dark(cx.window_appearance()))) else { break };
                let (file, theme) = (crate::look::path(&dir), fallback.clone());
                let next = cx.background_spawn(async move { Look::read(&file, &theme, dark, Some(&old)) }).await;
                if this.update_in(cx, |v, window, cx| {
                    if v.look != next {
                        next.install(cx);
                        v.look = next;
                        v.follow_glass(window, cx);
                        v.list.remeasure();
                        window.refresh();
                        cx.notify();
                    }
                }).is_err() { break; }
            }
        }).detach();

        Self::intake(places.data.clone(), window, cx);
        let mut view = Self {
            page: Page::Downloads, settings: crate::settings::Settings::new(window, cx),
            placement, wide_detail, pane: None, history: Default::default(),
            sheet: None, incoming: vec![], offer_clipboard: false, banner: None, seen: HashSet::new(), dragging: false,
            places, client: None, look, glass: crate::glass::Glass::new(window), glass_watch: None, focus, search,
            logo: Arc::new(Image::from_bytes(ImageFormat::PNG, include_bytes!("../../../assets/hyperdownload-256.png").to_vec())),
            state: Snapshot::default(), offline: None, error: None, busy: false, revision: 0, dialog: None,
            filter: Filter::All, sorts: HashMap::new(), visible: vec![],
            list: ListState::new(0, ListAlignment::Top, px(160.)),
            selected: HashSet::new(), cursor: None, anchor: None, sort_open: false, more: None, loading: true,
            sort_focus: cx.focus_handle().tab_stop(true), sidebar_scroll: ScrollHandle::new(),
        };
        view.connect(cx);
        view.follow_glass(window, cx);
        cx.spawn_in(window, async move |this, cx| {
            let mut delay = 500;
            loop {
                cx.background_executor().timer(Duration::from_millis(delay)).await;
                let Ok((client, revision)) = this.update_in(cx, |v, window, _| {
                    delay = if window.is_visible() { 500 } else { 3000 };
                    (v.client.clone().filter(|_| !v.busy), v.revision)
                }) else { break };
                let Some(client) = client else { continue };
                let state = cx.background_spawn(async move { client.snapshot() }).await;
                if this.update_in(cx, |v, _, cx| {
                    // A poll started before Pause may finish after its reply.
                    if v.revision != revision { return; }
                    match state {
                        Ok(state) => v.replace(state, cx),
                        Err(error) => v.disconnected(error, cx),
                    }
                }).is_err() { break; }
            }
        }).detach();
        view
    }

    /// HyperGlass goes on and off with the look's material, and the window's background follows what the glass is doing.
    fn follow_glass(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use crate::glass::{Glass, Poll};
        match self.look.glass() {
            Some(values) => {
                Glass::set_look(values);
                if self.glass.attached() {
                    self.glass.set_dark(self.look.dark());
                } else if !self.glass.failed() && self.glass.start(self.look.dark()) {
                    self.glass_watch = Some(cx.spawn_in(window, async move |this, cx| {
                        loop {
                            let Ok(next) = this.update_in(cx, |v, window, _| {
                                let poll = v.glass.poll();
                                if matches!(poll, Poll::Shown { first: true } | Poll::Failed) {
                                    window.set_background_appearance(v.look.background(v.glass.shown()));
                                    window.refresh();
                                }
                                match poll {
                                    Poll::Starting => Some(50),
                                    // (the engine can still give up later, a lost graphics device say)
                                    Poll::Shown { .. } => Some(500),
                                    Poll::Off | Poll::Failed => None,
                                }
                            }) else { break };
                            let Some(ms) = next else { break };
                            cx.background_executor().timer(Duration::from_millis(ms)).await;
                        }
                    }));
                }
            }
            None => {
                self.glass_watch = None;
                self.glass.stop();
            }
        }
        window.set_background_appearance(self.look.background(self.glass.shown()));
    }

    pub fn connect(&mut self, cx: &mut Context<Self>) {
        self.loading = true;
        self.offline = None;
        self.error = None;
        let places = self.places.clone();
        cx.spawn(async move |this, cx| {
            let connected = cx.background_spawn(async move { places.connect() }).await;
            let _ = this.update(cx, |v, cx| {
                v.loading = false;
                match connected {
                    Ok((client, state)) => {
                        v.client = Some(client);
                        v.replace(state, cx);
                    }
                    Err(error) => v.disconnected(error, cx),
                }
                cx.notify();
            });
        }).detach();
        cx.notify();
    }

    fn disconnected(&mut self, message: String, cx: &mut Context<Self>) {
        self.pane = None;
        self.history = Default::default();
        self.client = None;
        self.offline = Some(message);
        self.more = None;
        self.sort_open = false;
        self.selected.clear();
        self.cursor = None;
        self.dialog = None;
        self.state = Snapshot::default();
        self.rebuild(true, cx);
    }

    fn replace(&mut self, state: Snapshot, cx: &mut Context<Self>) {
        self.history.record(&state.rows, std::time::Instant::now());
        if state != self.state {
            let moved = self.state.rows.iter().zip(&state.rows).any(|(a, b)| a.gid == b.gid && a.position != b.position);
            let layout_changed = moved || self.state.rows.len() != state.rows.len() ||
                self.state.rows.iter().zip(&state.rows).any(|(a, b)| a.gid != b.gid || a.state != b.state || a.choice != b.choice);
            self.state = state;
            if let Some((gid, _)) = &self.more && !self.state.rows.iter().any(|r| &r.gid == gid && crate::limits::can_limit(r)) {
                self.more = None;
            }
            if layout_changed || self.sort() != Sort::Default || !self.search.read(cx).value().is_empty()
                || self.filter != Filter::All {
                self.rebuild(false, cx);
                if moved && let Some(i) = self.position(&self.cursor) { self.list.scroll_to_reveal_item(i); }
            } else {
                cx.notify();
            }
        }
        if self.page == Page::Downloads { self.refresh_detail(cx); }
    }

    pub fn sort(&self) -> Sort {
        self.sorts.get(&self.filter).copied().unwrap_or_default()
    }

    pub fn set_sort(&mut self, sort: Sort, cx: &mut Context<Self>) {
        self.sorts.insert(self.filter, sort);
        self.sort_open = false;
        self.rebuild(true, cx);
    }

    pub fn set_filter(&mut self, filter: Filter, cx: &mut Context<Self>) {
        self.filter = filter;
        self.sort_open = false;
        self.rebuild(true, cx);
    }

    fn rebuild(&mut self, reset: bool, cx: &mut Context<Self>) {
        let query = self.search.read(cx).value();
        let indices = self.state.visible(self.filter, query.as_str(), self.sort());
        if reset || indices.len() != self.visible.len() {
            let top = self.list.logical_scroll_top();
            self.list.reset(indices.len());
            if !reset && top.item_ix < indices.len() { self.list.scroll_to(top); }
        } else {
            self.list.remeasure();
        }
        self.visible = indices;
        let ids: HashSet<_> = self.visible.iter().map(|i| &self.state.rows[*i].gid).collect();
        self.selected.retain(|gid| ids.contains(gid));
        self.cursor = self.cursor.take().filter(|gid| ids.contains(gid));
        if self.cursor.is_none() { self.pane = None; }
        self.anchor = self.anchor.take().filter(|gid| ids.contains(gid));
        cx.notify();
    }

    pub fn select(&mut self, ix: usize, extend: bool, toggle: bool, cx: &mut Context<Self>) {
        let Some(&index) = self.visible.get(ix) else { return };
        let gid = self.state.rows[index].gid.clone();
        if !toggle { self.selected.clear(); }
        if extend {
            let start = self.position(&self.anchor).unwrap_or(ix);
            for &i in &self.visible[start.min(ix)..=start.max(ix)] {
                self.selected.insert(self.state.rows[i].gid.clone());
            }
        } else {
            self.anchor = Some(gid.clone());
            if !toggle || !self.selected.remove(&gid) { self.selected.insert(gid.clone()); }
        }
        self.cursor = Some(gid);
        if self.pane.is_some() {
            if self.selected.len() == 1 && !extend && !toggle { self.show_detail(cx); }
            else { self.pane = None; }
        }
        self.list.scroll_to_reveal_item(ix);
        cx.notify();
    }

    fn position(&self, gid: &Option<String>) -> Option<usize> {
        let gid = gid.as_ref()?;
        self.visible.iter().position(|i| &self.state.rows[*i].gid == gid)
    }

    fn change(&mut self, jobs: Jobs, cx: &mut Context<Self>) {
        if jobs.is_empty() { return; }
        self.run_change(move |client| client.change(jobs), cx);
    }

    pub fn run_change(&mut self, change: impl FnOnce(&Client) -> std::result::Result<(), String> + Send + 'static, cx: &mut Context<Self>) {
        if self.busy { return; }
        let Some(client) = self.client.clone() else { return };
        self.busy = true;
        self.revision += 1;
        self.error = None;
        cx.spawn(async move |this, cx| {
            let (result, state) = cx.background_spawn(async move {
                (change(&client), client.snapshot())
            }).await;
            let _ = this.update(cx, |v, cx| {
                v.busy = false;
                v.error = result.err();
                match state {
                    Ok(state) => v.replace(state, cx),
                    Err(e) => v.disconnected(e, cx),
                }
                cx.notify();
            });
        }).detach();
        cx.notify();
    }

    pub fn toggle(&mut self, gid: Option<&str>, cx: &mut Context<Self>) {
        let jobs = self.state.rows.iter().filter(|r| gid.map_or_else(|| self.selected.contains(&r.gid), |id| id == r.gid))
            .filter_map(|r| Some((r.toggle()?.1, r.gid.clone()))).collect();
        self.change(jobs, cx);
    }

    pub fn retry_failed(&mut self, cx: &mut Context<Self>) {
        let jobs = self.visible.iter().map(|i| &self.state.rows[*i])
            .filter(|r| r.state == Filter::Failed)
            .filter_map(|r| Some((r.toggle()?.1, r.gid.clone()))).collect();
        self.change(jobs, cx);
    }

    pub fn confirm(&mut self, scope: Remove, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy || self.dialog.is_some() { return; }
        let rows: Vec<&Row> = self.visible.iter().map(|i| &self.state.rows[*i]).filter(|r| match &scope {
            Remove::One(id) => &r.gid == id,
            Remove::Selection => self.selected.contains(&r.gid),
            Remove::Finished => r.state == Filter::Finished,
        }).collect();
        if rows.is_empty() { return; }
        let subject = if rows.len() == 1 { rows[0].name.clone() } else { format!("{} downloads", rows.len()) };
        let mut explanation = "Completed files stay on disk.".to_string();
        if rows.iter().any(|r| r.state == Filter::Seeding) { explanation.push_str(" Sharing will stop."); }
        if rows.iter().any(|r| !r.torrent && !matches!(r.state, Filter::Finished | Filter::Failed)) {
            explanation.push_str(" Unfinished HTTP files will be discarded.");
        }
        let form = Confirmation {
            focus: cx.focus_handle().tab_stop(true), owner: cx.weak_entity(), subject, explanation,
            jobs: rows.iter().map(|r| (r.remove(), r.gid.clone())).collect(),
            files: rows.iter().filter(|r| r.torrent || r.state == Filter::Finished && !r.deleted)
                .map(|r| (r.gid.clone(), r.file.clone().filter(|_| !r.torrent))).collect(),
            delete: Rc::new(Cell::new(false)),
        };
        let owner = cx.weak_entity();
        self.dialog = Some(Dialog::open(form, "Remove from list?", "Cancel", "Remove", ScrollbarMode::Hover,
            window, cx, move |cx| {
                let _ = owner.update(cx, |v, cx| { v.dialog = None; cx.notify(); });
            }));
        cx.notify();
    }

    pub fn key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.dialog.is_some() || self.sheet.is_some() { return; }
        let k = &event.keystroke;
        let m = k.modifiers;
        if m.alt && !m.control && matches!(k.key.as_str(), "up" | "down") && self.page == Page::Downloads {
            if let Some(id) = self.more.as_ref().map(|(gid, _)| gid.clone()).or_else(|| self.cursor.clone()) {
                self.reposition(id, if k.key == "up" { -1 } else { 1 }, "POS_CUR", cx);
                cx.stop_propagation();
            }
            return;
        }
        if m.alt || m.platform { return; }
        if m.control && k.key == "l" && !event.is_held {
            self.slow_mode(cx);
        } else if self.more.is_some() {
            match k.key.as_str() {
                "escape" => { self.more = None; self.focus.focus(window, cx); }
                "up" => window.focus_prev(cx),
                "down" => window.focus_next(cx),
                _ => return,
            }
        } else if m.control && matches!(k.key.as_str(), "," | "comma") && !event.is_held {
            self.navigate(Page::Settings, window, cx);
        } else if m.control && matches!(k.key.as_str(), "n" | "v") && !event.is_held {
            let text = crate::add::clipboard(cx);
            if k.key == "n" || text.is_some() { self.add(text.unwrap_or_default(), window, cx); }
        } else if self.page == Page::Settings {
            match k.key.as_str() {
                "escape" => self.navigate(Page::Downloads, window, cx),
                "home" | "end" | "pageup" | "pagedown" if !self.loading && self.offline.is_none() =>
                    self.settings.move_section(&k.key, window, cx),
                _ => return,
            }
        } else if self.sort_open && matches!(k.key.as_str(), "up" | "down") {
            if k.key == "up" { window.focus_prev(cx); } else { window.focus_next(cx); }
        } else if m.control && k.key == "f" {
            self.sort_open = false;
            self.search.update(cx, |s, cx| { s.focus(window, cx); s.select_all(window, cx); });
        } else if k.key == "escape" {
            if self.sort_open { self.sort_open = false; }
            else if self.pane.is_some() { self.close_detail(window, cx); }
            else if !self.search.read(cx).value().is_empty() {
                self.search.update(cx, |s, cx| s.set_value("", window, cx));
            } else { self.selected.clear(); self.cursor = None; self.anchor = None; }
            self.focus.focus(window, cx);
        } else if k.key == "f9" && !event.is_held {
            self.sort_open = false;
            if self.pane.is_some() { self.close_detail(window, cx); }
            else if !self.visible.is_empty() {
                self.select(self.position(&self.cursor).unwrap_or(0), false, false, cx);
                self.show_detail(cx);
                self.focus_detail(window, cx);
            }
        } else if m.control && matches!(k.key.as_str(), "1" | "2" | "3" | "4" | "5" | "6" | "7") {
            self.set_filter(STATES[k.key.as_bytes()[0] as usize - b'1' as usize], cx);
            self.focus.focus(window, cx);
        } else if self.detail_key(event, window, cx) {
            cx.notify();
        } else if self.focus.is_focused(window) {
            let last = self.visible.len().saturating_sub(1);
            let current = self.position(&self.cursor);
            let page = (f32::from(window.viewport_size().height) / (self.look.rem * 5.) - 1.).max(1.) as usize;
            match k.key.as_str() {
                "a" if m.control => {
                    self.pane = None;
                    self.selected = self.visible.iter().map(|i| self.state.rows[*i].gid.clone()).collect();
                }
                "space" if !event.is_held => self.toggle(None, cx),
                "delete" if !event.is_held => self.confirm(Remove::Selection, window, cx),
                "enter" if !event.is_held => {
                    if let Some(ix) = current { self.activate_row(ix, window, cx); }
                }
                "home" => self.select(0, m.shift, false, cx),
                "end" => self.select(last, m.shift, false, cx),
                "up" | "pageup" => self.select(current.unwrap_or(0).saturating_sub(if k.key == "up" { 1 } else { page }), m.shift, false, cx),
                "down" | "pagedown" => self.select(current.map_or(0, |i| i + if k.key == "down" { 1 } else { page }).min(last), m.shift, false, cx),
                _ => return,
            }
        } else { return; }
        cx.stop_propagation();
        cx.notify();
    }

    pub fn activate_row(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(&i) = self.visible.get(ix) else { return };
        let row = &self.state.rows[i];
        if row.choice {
            self.show_sheet(row.name.clone(), Some(row.gid.clone()), window, cx);
        } else if let Some(file) = row.main_file {
            self.watch(row.gid.clone(), file, cx);
        } else if row.group() == Filter::Finished && !row.deleted {
            self.open(ix, false, cx);
        } else {
            self.show_detail(cx);
            self.focus_detail(window, cx);
        }
    }

    pub fn watch(&mut self, gid: String, file: usize, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone() else { return };
        cx.spawn(async move |this, cx| {
            let result = cx.background_spawn(async move { client.watch(&gid, file, None) }).await;
            if let Err(message) = result {
                let _ = this.update(cx, |v, cx| {
                    v.error = Some(message);
                    cx.notify();
                });
            }
        }).detach();
    }

    pub fn open(&self, ix: usize, reveal: bool, cx: &mut Context<Self>) {
        let Some(&i) = self.visible.get(ix) else { return };
        self.open_row(&self.state.rows[i], reveal, cx);
    }

    pub fn open_row(&self, row: &Row, reveal: bool, cx: &mut Context<Self>) {
        if row.group() == Filter::Finished && !row.deleted {
            if let Some(file) = &row.file {
                if reveal {
                    cx.reveal_path(file);
                } else if row.kind == Filter::Videos && self.state.options["hd-directlook"] == "true"
                    && let Some(rf) = &self.places.rustyfiles {
                    let exe = rf.with_file_name("directlook.exe");
                    let path = file.clone();
                    cx.spawn(async move |this, cx| {
                        let fallback = path.clone();
                        let result = cx.background_spawn(async move {
                            std::process::Command::new(exe).arg("--look").arg(path).spawn()
                        }).await;
                        if result.is_err() {
                            let _ = this.update(cx, |_, cx| cx.open_with_system(&fallback));
                        }
                    }).detach();
                } else { cx.open_with_system(file); }
            } else if !row.folder.is_empty() {
                cx.open_with_system(std::path::Path::new(&row.folder));
            }
        }
    }
}

pub enum Remove { One(String), Selection, Finished }

/// Puts a file into the Recycle Bin. On a drive without one Windows asks before it deletes for good.
#[cfg(windows)]
fn recycle(file: &Path) -> std::result::Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::UI::Shell::{FO_DELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, FOF_WANTNUKEWARNING, SHFILEOPSTRUCTW, SHFileOperationW};
    use windows::core::PCWSTR;
    if file.symlink_metadata().is_err() { return Ok(()); }
    // (a list of names, closed by an empty one; the shell takes a folder that was typed with `/` only the way Windows writes it)
    let from: Vec<u16> = file.as_os_str().encode_wide().map(|c| if c == u16::from(b'/') { u16::from(b'\\') } else { c }).chain([0, 0]).collect();
    let mut op = SHFILEOPSTRUCTW {
        wFunc: FO_DELETE, pFrom: PCWSTR(from.as_ptr()),
        fFlags: (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_NOERRORUI | FOF_SILENT | FOF_WANTNUKEWARNING).0 as u16,
        ..Default::default()
    };
    let code = unsafe { SHFileOperationW(&mut op) };
    if code == 0 && !op.fAnyOperationsAborted.as_bool() { Ok(()) } else { Err(format!("Could not delete {}.", file.display())) }
}

#[cfg(not(windows))]
fn recycle(file: &Path) -> std::result::Result<(), String> {
    std::fs::remove_file(file).map_err(|e| format!("Could not delete {}. {e}", file.display()))
}

struct Confirmation {
    focus: FocusHandle,
    owner: WeakEntity<Downloads>,
    subject: String,
    explanation: String,
    jobs: Jobs,
    /// Those whose files can go too: a torrent (the engine deletes its files), or a finished web download's file.
    files: HashMap<String, Option<PathBuf>>,
    delete: Rc<Cell<bool>>,
}

impl Focusable for Confirmation {
    fn focus_handle(&self, _: &App) -> FocusHandle { self.focus.clone() }
}

impl Form for Confirmation {
    fn body(&self, _: &Window, cx: &mut Context<Dialog<Self>>) -> (Div, Colors) {
        let p = self.owner.upgrade().expect("the dialog belongs to the window").read(cx).look.palette;
        let body = v_flex().gap(rf_ui::tokens::space::SM)
            .child(div().id("subject").track_focus(&self.focus).child(self.subject.clone()))
            .child(div().text_color(p.secondary).child(if self.delete.get() {
                "Web downloads go to the Recycle Bin. The files of torrents are deleted for good.".to_owned()
            } else { self.explanation.clone() }))
            .when(!self.files.is_empty(), |d| {
                let delete = self.delete.clone();
                d.child(h_flex().child(crate::view::button("delete-files", "Also delete the files", p).h(gpui::rems(2.)).px(rf_ui::tokens::space::XS)
                    .when(delete.get(), |d| d.text_color(p.danger))
                    .child(Icon::new(if delete.get() { I::SquareCheck } else { I::Square }).size(rf_ui::tokens::icon::MD))
                    .child("Also delete the files")
                    .on_click(move |_, window, _| { delete.set(!delete.get()); window.refresh(); })))
            });
        (body, Colors {
            card: p.card, text: p.text, border: p.border, danger: p.danger,
            normal: [p.card, p.card.blend(p.hover), p.card.blend(p.pressed)],
            accent: [p.accent, p.accent.opacity(0.9), p.accent.opacity(0.8)], accent_text: p.accent_text,
        })
    }

    fn field_row(&self, window: &Window, _: &App) -> Option<usize> {
        self.focus.is_focused(window).then_some(0)
    }

    fn submit(&self, cx: &mut App) -> std::result::Result<(), &'static str> {
        let jobs = self.jobs.clone();
        let files = if self.delete.get() { self.files.clone() } else { HashMap::new() };
        self.owner.update(cx, |v, cx| v.run_change(move |client| {
            for (method, gid) in jobs {
                let method = match files.get(&gid) {
                    Some(None) => "hd.removeWithFiles",
                    // (a file that cannot go keeps its row)
                    Some(Some(file)) => { recycle(file)?; method }
                    None => method,
                };
                client.change(vec![(method, gid)])?;
            }
            Ok(())
        }, cx)).map_err(|_| "The window closed.")
    }
}
