use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::*;
use rf_ui::input::{Input, InputEvent, InputState, NextField, PreviousField, Textarea};
use rf_ui::scrollbar::{Scrollbar, ScrollbarMode};
use rf_ui::title_bar::{Labels, Surface, TitleBar};
use rf_ui::tokens::{BORDER, caption, icon, motion, radius, space, typography as ty};
use rf_ui::{FluentBuilder as _, Icon, IconName as I, h_flex, v_flex};
use serde_json::json;

use crate::add::view::control;
use crate::client::{Client, Places};
use crate::look::Look;
use crate::model::{DownloadPrompt, bytes};
use crate::view::button;

#[derive(Clone, Copy, PartialEq)]
enum Start { Now, Queue, Paused }

impl Start {
    fn label(self) -> &'static str {
        match self { Self::Now => "Start now", Self::Queue => "Add to queue", Self::Paused => "Add paused" }
    }
}

fn default_name(prompt: &DownloadPrompt) -> String {
    if let Some(name) = prompt.name.as_deref().filter(|n| !n.trim().is_empty()) {
        return name.to_owned();
    }
    let no_frag = prompt.url.split('#').next().unwrap_or(&prompt.url);
    let no_query = no_frag.split('?').next().unwrap_or(no_frag);
    let path = no_query.split_once("://").map_or(no_query, |(_, rest)| rest.split_once('/').map_or("", |(_, p)| p));
    path.rsplit('/').find(|s| !s.is_empty()).unwrap_or("download").to_owned()
}

/// The floating dialog window shown when the browser extension catches a download and
/// `hd-confirm-downloads` is on. Runs in its own window (no main window behind it) and can be
/// dragged by its title bar.
pub struct ConfirmWindow {
    places: Places,
    look: Look,
    prompt_id: Option<u64>,
    prompt: Option<DownloadPrompt>,
    client: Option<Client>,
    connecting: bool,
    attempts: u32,
    retry_due: Instant,
    load_error: Option<String>,
    name: Entity<InputState>,
    url: Entity<InputState>,
    folder: Entity<InputState>,
    logo: Arc<Image>,
    start: Start,
    by_kind: bool,
    free: Option<u64>,
    disk_due: Instant,
    checking_disk: bool,
    changed: Instant,
    busy: bool,
    committed: bool,
    message: Option<String>,
    scope: FocusHandle,
    submit_focus: FocusHandle,
    scroll: ScrollHandle,
    opened: Instant,
}

impl ConfirmWindow {
    pub fn new(places: Places, look: Look, prompt_id: Option<u64>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let name = cx.new(|cx| {
            let mut input = InputState::new(window, cx).placeholder("Filename");
            input.set_context_menu_enabled(false);
            input
        });
        let url = cx.new(|cx| {
            let mut input = InputState::new(window, cx).rows(2).placeholder("URL");
            input.set_context_menu_enabled(false);
            input
        });
        let folder = cx.new(|cx| {
            let mut input = InputState::new(window, cx).placeholder("Download folder");
            input.set_context_menu_enabled(false);
            input
        });
        cx.subscribe_in(&name, window, |s, _, event: &InputEvent, window, cx| {
            if matches!(event, InputEvent::Focus | InputEvent::Blur) { cx.notify(); }
            if matches!(event, InputEvent::PressEnter { .. }) { s.submit(window, cx); }
        }).detach();
        cx.subscribe_in(&url, window, |_, _, event: &InputEvent, _, cx| {
            if matches!(event, InputEvent::Focus | InputEvent::Blur) { cx.notify(); }
        }).detach();
        cx.subscribe_in(&folder, window, |s, _, event: &InputEvent, window, cx| {
            if matches!(event, InputEvent::Change) { s.rescan(cx); }
            if matches!(event, InputEvent::Focus | InputEvent::Blur) { cx.notify(); }
            if matches!(event, InputEvent::PressEnter { .. }) { s.submit(window, cx); }
        }).detach();
        let mut view = Self {
            places, look, prompt_id, prompt: None, client: None,
            connecting: false, attempts: 0, retry_due: Instant::now(), load_error: None,
            name, url, folder,
            logo: Arc::new(Image::from_bytes(ImageFormat::PNG, include_bytes!("../../../assets/hyperdownload-256.png").to_vec())),
            start: Start::Now, by_kind: false, free: None, disk_due: Instant::now(),
            checking_disk: false, changed: Instant::now(), busy: false, committed: false, message: None,
            scope: cx.focus_handle(), submit_focus: cx.focus_handle().tab_stop(true),
            scroll: ScrollHandle::new(), opened: Instant::now(),
        };
        cx.on_release(|s, cx| s.dismiss(cx)).detach();
        cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(180)).await;
                if this.update_in(cx, |s, window, cx| s.tick(window, cx)).is_err() { break; }
            }
        }).detach();
        view.connect(window, cx);
        view
    }

    fn connect(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.connecting || self.prompt.is_some() { return; }
        self.connecting = true;
        self.load_error = None;
        let places = self.places.clone();
        cx.spawn_in(window, async move |this, cx| {
            let result = cx.background_spawn(async move { places.connect() }).await;
            let _ = this.update_in(cx, |s, window, cx| {
                s.connecting = false;
                match result {
                    Ok((client, state)) => {
                        s.client = Some(client);
                        let found = match s.prompt_id {
                            Some(id) => state.prompts.iter().find(|p| p.id == id).cloned(),
                            None => state.prompts.first().cloned(),
                        };
                        if let Some(prompt) = found {
                            let dir = state.options["dir"].as_str().map(str::to_owned)
                                .unwrap_or_else(|| s.places.downloads.to_string_lossy().into_owned());
                            s.by_kind = state.options["hd-sort-by-kind"] == "true";
                            if state.concurrent > 0 { s.start = Start::Queue; }
                            let name_text = default_name(&prompt);
                            let url_text = prompt.url.clone();
                            s.name.update(cx, |i, cx| i.set_value(name_text, window, cx));
                            s.url.update(cx, |i, cx| i.set_value(url_text, window, cx));
                            s.folder.update(cx, |i, cx| i.set_value(dir, window, cx));
                            s.name.update(cx, |i, cx| i.select_all(window, cx));
                            s.prompt = Some(prompt);
                            s.rescan(cx);
                            s.name.focus_handle(cx).focus(window, cx);
                        } else {
                            s.attempts += 1;
                            if s.attempts > 35 {
                                window.remove_window();
                            } else {
                                s.retry_due = Instant::now() + Duration::from_millis(180);
                            }
                        }
                    }
                    Err(error) => { s.load_error = Some(error); }
                }
                cx.notify();
            });
        }).detach();
    }

    fn dismiss(&mut self, cx: &App) {
        if self.committed { return; }
        self.committed = true;
        if let Some(client) = self.client.clone()
            && let Some(id) = self.prompt.as_ref().map(|p| p.id) {
            cx.background_executor().spawn(async move {
                let _ = client.rpc("hd.dismissPrompt", vec![json!(id)]);
            }).detach();
        }
    }

    fn rescan(&mut self, cx: &mut Context<Self>) {
        self.free = None;
        self.changed = Instant::now();
        self.disk_due = self.changed + Duration::from_millis(300);
        cx.notify();
    }

    fn tick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.prompt.is_none() {
            if !self.connecting && self.load_error.is_none() && Instant::now() >= self.retry_due {
                self.connect(window, cx);
            }
            return;
        }
        if self.busy || self.checking_disk || Instant::now() < self.disk_due { return; }
        let Some(client) = self.client.clone() else { return };
        let dir = self.folder.read(cx).value().to_string();
        let changed = self.changed;
        self.checking_disk = true;
        cx.spawn(async move |this, cx| {
            let free = cx.background_spawn(async move {
                client.rpc("hd.disk", vec![json!(dir)]).ok()?["free"].as_u64()
            }).await;
            let _ = this.update(cx, |s, cx| {
                s.checking_disk = false;
                if s.changed == changed {
                    s.free = free;
                    s.disk_due = Instant::now() + Duration::from_secs(10);
                    cx.notify();
                }
            });
        }).detach();
    }

    fn browse(&self, window: &mut Window, cx: &mut Context<Self>) {
        let result = cx.prompt_for_paths(PathPromptOptions {
            files: false, directories: true, multiple: false, prompt: Some("Select folder".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = result.await else { return };
            let _ = this.update_in(cx, |s, window, cx| {
                if let Some(p) = paths.first() {
                    s.folder.update(cx, |field, cx| field.set_value(p.to_string_lossy().into_owned(), window, cx));
                    s.rescan(cx);
                }
            });
        }).detach();
    }

    fn tab(&self, back: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy { return; }
        if back && (self.scope.is_focused(window) || self.name.focus_handle(cx).is_focused(window)) {
            self.submit_focus.focus(window, cx);
        } else if !back && (self.submit_focus.is_focused(window) || self.scope.is_focused(window)) {
            self.name.focus_handle(cx).focus(window, cx);
        } else if back {
            window.focus_prev(cx);
        } else {
            window.focus_next(cx);
        }
        cx.notify();
    }

    fn key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        cx.stop_propagation();
        if self.busy { return; }
        let k = &event.keystroke;
        if k.key == "escape" { self.close(window, cx); return; }
        if k.modifiers.control && k.key == "enter" { self.submit(window, cx); return; }
    }

    fn can_submit(&self, cx: &App) -> bool {
        !self.busy && self.prompt.is_some() && self.client.is_some()
            && !self.name.read(cx).value().trim().is_empty()
            && !self.url.read(cx).value().trim().is_empty()
            && PathBuf::from(self.folder.read(cx).value().as_str()).is_absolute()
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy { return; }
        self.dismiss(cx);
        window.remove_window();
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy || self.client.is_none() || self.prompt.is_none() { return; }
        let name = self.name.read(cx).value().trim().to_owned();
        if name.is_empty() {
            self.message = Some("Enter a file name.".into());
            cx.notify();
            return;
        }
        if name.contains(['/', '\\', '\0']) {
            self.message = Some("The file name cannot contain / or \\.".into());
            cx.notify();
            return;
        }
        let url = self.url.read(cx).value().trim().to_owned();
        let lower = url.to_ascii_lowercase();
        if !(lower.starts_with("http://") || lower.starts_with("https://") || lower.starts_with("magnet:")) {
            self.message = Some("Enter an http, https or magnet link.".into());
            cx.notify();
            return;
        }
        let folder = self.folder.read(cx).value().trim().to_owned();
        if !PathBuf::from(&folder).is_absolute() {
            self.message = Some("Enter a full folder path.".into());
            cx.notify();
            return;
        }
        let Some(client) = self.client.clone() else { return };
        let Some(prompt) = self.prompt.clone() else { return };
        let mut headers = Vec::new();
        if let Some(c) = prompt.cookie.as_deref().filter(|c| !c.is_empty()) {
            headers.push(json!(format!("Cookie: {c}")));
        }
        if let Some(ua) = prompt.user_agent.as_deref().filter(|u| !u.is_empty()) {
            headers.push(json!(format!("User-Agent: {ua}")));
        }
        let mut options = json!({
            "dir": folder,
            "out": name,
            "pause": self.start == Start::Paused,
            "hd-queue": self.start == Start::Queue,
            "hd-sort-by-kind": self.by_kind,
            "hd-from-sheet": true,
        });
        if !headers.is_empty() { options["header"] = json!(headers); }
        if let Some(r) = prompt.referer.as_deref().filter(|r| !r.is_empty()) {
            options["referer"] = json!(r);
        }
        if let Some(f) = prompt.final_url.as_deref().filter(|f| !f.is_empty() && *f != url) {
            options["hd-fallback-uri"] = json!(f);
        }
        let id = prompt.id;
        self.busy = true;
        self.message = None;
        self.scope.focus(window, cx);
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let result = cx.background_spawn(async move {
                let added = client.rpc("aria2.addUri", vec![json!([url]), options]);
                if added.is_ok() { let _ = client.rpc("hd.dismissPrompt", vec![json!(id)]); }
                added
            }).await;
            let _ = this.update_in(cx, |s, window, cx| {
                s.busy = false;
                match result {
                    Ok(_) => {
                        s.committed = true;
                        window.remove_window();
                    }
                    Err(error) => {
                        s.message = Some(error);
                        s.name.focus_handle(cx).focus(window, cx);
                        cx.notify();
                    }
                }
            });
        }).detach();
    }
}

impl Render for ConfirmWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.look.palette;
        let rem = px(self.look.rem);
        if window.rem_size() != rem { window.set_rem_size(rem); }
        let width = f32::from(window.viewport_size().width);
        let scale = self.look.rem / 16.;
        let compact = width < self.look.rem * 26.;
        let pad = if compact { space::SM } else { space::LG };
        let animate = self.look.animations && !cx.reduce_motion();

        let bar = TitleBar {
            height: caption::HEIGHT.max(px(46. * scale)),
            surface: Surface::Window { background: transparent_black(), text: p.text, hover: p.hover, pressed: p.pressed },
            labels: Labels { minimize: "Minimize", maximize: "Maximize", restore: "Restore", close: "Close" },
            content: h_flex().w_full().min_w_0().gap(space::MD)
                .child(img(self.logo.clone()).size(rems(1.5)).flex_shrink_0())
                .child(ty::LABEL.apply(div()).truncate().child("Add download"))
                .into_any_element(),
        };

        let page: AnyElement = if let Some(error) = &self.load_error {
            v_flex().flex_1().min_h_0().items_center().justify_center().gap(space::SM).px(pad).text_center()
                .child(Icon::new(I::WifiOff).size(px(28.)).text_color(p.danger))
                .child(ty::LABEL.apply(div()).child("Engine unavailable"))
                .child(ty::BODY.apply(div()).max_w(rems(24.)).text_color(p.secondary).child(error.clone()))
                .child(control("retry-connect", "Retry", p, false).on_click(cx.listener(|s, _, window, cx| {
                    s.load_error = None;
                    s.attempts = 0;
                    s.retry_due = Instant::now();
                    s.connect(window, cx);
                    cx.notify();
                })))
                .into_any_element()
        } else if self.prompt.is_none() {
            let symbol = if animate { Icon::pulsing(I::LoaderCircle, px(28.), p.secondary).into_any_element() }
                else { Icon::new(I::LoaderCircle).size(px(28.)).text_color(p.secondary).into_any_element() };
            v_flex().flex_1().min_h_0().items_center().justify_center().gap(space::SM)
                .child(symbol)
                .child(ty::CAPTION.apply(div()).text_color(p.secondary).child("Loading download…"))
                .into_any_element()
        } else {
            let enabled = self.can_submit(cx);
            let name_focused = self.name.focus_handle(cx).is_focused(window);
            let url_focused = self.url.focus_handle(cx).is_focused(window);
            let folder_focused = self.folder.focus_handle(cx).is_focused(window);
            let url_border = if url_focused { p.accent } else { p.border };
            let mut fields = v_flex().gap(space::SM);
            // Labels sit to the left of their inputs.
            fields = fields.child(h_flex().flex_none().items_center().gap(space::SM)
                .child(div().w(rems(5.)).flex_shrink_0().child(ty::LABEL.apply(div()).child("Filename")))
                .child(div().min_w_0().flex_1().child(Input::new(&self.name, |_, _, _, _| {}).appearance(false)
                    .rounded(radius::SMALL).bg(p.content).h(rems(2.)).border(px(2.))
                    .border_color(if name_focused { p.accent } else { p.border }))));
            fields = fields.child(h_flex().flex_none().items_start().gap(space::SM)
                .child(div().w(rems(5.)).flex_shrink_0().pt(px(4.)).child(ty::LABEL.apply(div()).child("URL")))
                .child(div().min_w_0().flex_1().rounded(radius::SMALL).border(BORDER).border_color(url_border)
                    .child(Textarea::dialog(&self.url, |_, _, _, _| {}, p.content, Some(url_border)))));
            let file_size = self.prompt.as_ref().and_then(|p| p.size).unwrap_or(0);
            let short = self.free.is_some_and(|free| file_size > free);
            let free = match self.free {
                Some(n) if short => format!("Not enough space · {} free", bytes(n)),
                Some(n) => format!("{} free", bytes(n)),
                None if self.checking_disk => "Checking space…".into(),
                None => "Free space unavailable".into(),
            };
            let directory = self.folder.read(cx).value();
            let absolute = std::path::Path::new(directory.as_str()).is_absolute();
            fields = fields.child(v_flex().flex_none().gap(space::XXS)
                .child(h_flex().flex_none().items_center().gap(space::SM)
                    .child(div().w(rems(5.)).flex_shrink_0().child(ty::LABEL.apply(div()).child("Save to")))
                    .child(div().min_w_0().flex_1().child(Input::new(&self.folder, |_, _, _, _| {}).appearance(false)
                        .rounded(radius::SMALL).bg(p.content).h(rems(2.)).border(px(2.))
                        .border_color(if folder_focused { p.accent } else { p.border })))
                    .child(button("folder", "Choose folder", p).size(rems(2.)).flex_shrink_0()
                        .child(Icon::new(I::FolderOpen).size(icon::MD))
                        .on_click(cx.listener(|s, _, window, cx| s.browse(window, cx)))))
                .when(!absolute, |d| d.child(ty::CAPTION.apply(div()).text_color(p.danger).child("Enter a full folder path."))));
            fields = fields.child(h_flex().flex_none().items_center().gap(space::SM)
                .child(button("kind", "Use subfolders by file type", p).h(rems(2.)).aria_selected(self.by_kind)
                    .child(Icon::new(if self.by_kind { I::SquareCheck } else { I::Square }).size(icon::MD))
                    .child("Group by file type")
                    .on_click(cx.listener(|s, _, _, cx| { s.by_kind ^= true; cx.notify(); })))
                .child(div().flex_1())
                .child(ty::CAPTION.apply(div()).text_color(if short { p.danger } else { p.secondary }).child(free)));
            let intro = rf_ui::motion::fade(0., 1., self.opened.elapsed(), motion::STANDARD, animate);
            if intro < 1. { window.request_animation_frame(); }
            let mut start_row = h_flex().flex_shrink_0().gap(space::XS);
            for start in [Start::Now, Start::Queue, Start::Paused] {
                let word = start.label();
                start_row = start_row.child(control(word, word, p, self.start == start).aria_selected(self.start == start)
                    .on_click(cx.listener(move |s, _, _, cx| { s.start = start; cx.notify(); })));
            }
            v_flex().flex_1().min_h_0().gap(space::SM).opacity(intro)
                .child(v_flex().relative().min_h_0().flex_none()
                    .child(fields.id("fields").min_h_0().px(pad).pt(space::SM).overflow_y_scroll().restrict_scroll_to_axis().track_scroll(&self.scroll))
                    .child(Scrollbar::vertical("confirm-scroll", &self.scroll, ScrollbarMode::Hover)))
                .children(self.message.clone().map(|msg| ty::CAPTION.apply(div()).px(pad).text_color(p.danger).child(msg)))
                .child(h_flex().flex_none().items_center().gap(space::XS).px(pad).pb(space::SM)
                    .child(start_row)
                    .child(div().flex_1())
                    .child(control("cancel", "Cancel", p, false).on_click(cx.listener(|s, _, window, cx| s.close(window, cx))))
                    .child(button("submit", "Download · Ctrl+Enter", p).track_focus(&self.submit_focus).h(rems(2.)).px(space::SM)
                        .bg(p.accent).text_color(p.accent_text).focus_visible(|s| s.border_color(p.text))
                        .hover(|s| s.bg(p.accent.opacity(0.9))).active(|s| s.bg(p.accent.opacity(0.8)))
                        .when(!enabled, |d| d.opacity(0.5).cursor_default())
                        .child(if self.busy { "Adding…" } else { "Download" })
                        .on_click(cx.listener(|s, _, window, cx| s.submit(window, cx)))))
                .into_any_element()
        };

        ty::BODY.apply(v_flex()).relative().size_full().bg(p.window).text_color(p.text)
            .font_family(cx.global::<rf_ui::Theme>().font_family.clone())
            .track_focus(&self.scope).tab_group().key_context("RfDialog")
            .on_action(cx.listener(|s, _: &NextField, window, cx| s.tab(false, window, cx)))
            .on_action(cx.listener(|s, _: &PreviousField, window, cx| s.tab(true, window, cx)))
            .on_key_down(cx.listener(Self::key))
            .child(bar)
            .child(page)
            .when(self.busy, |d| d.child(div().absolute().inset_0().occlude()))
    }
}
