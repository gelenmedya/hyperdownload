mod editor;

use std::process::Command;
use gpui::*;
use rf_ui::{FluentBuilder as _, Icon, IconName as I, h_flex, toggle, tooltip, v_flex};
use rf_ui::scrollbar::{Scrollbar, ScrollbarMode};
use rf_ui::tokens::{BORDER, icon, radius, space, typography as ty};
use serde_json::json;

use crate::downloads::Downloads;
use crate::launch::Page;
use crate::view::button;

#[derive(Clone, Copy)]
enum SettingAction {
    Heading(I), Switch(&'static str, bool), Edit(&'static str), Folder, Limits, Player, Interface,
    Register, Browser, Repository, Licence, TorrentLicence,
}

use SettingAction::*;

type Row = (SettingAction, &'static str, &'static str);

const ROWS: &[Row] = &[
    (Heading(I::FolderOpen), "General", ""),
    (Folder, "Download folder", ""),
    (Switch("hd-sort-by-kind", false), "Sort into folders by kind", "Group videos, music, archives, programs and documents. Other files stay in the download folder."),
    (Switch("hd-open-windows-links", true), "Open the window for links from Windows", "Show the Add sheet for magnet links and .torrent files."),
    (Switch("hd-offer-clipboard", false), "Offer links from the clipboard", "Show a suggestion when you return to the window."),
    #[cfg(windows)]
    (Switch("hd-start-with-windows", false), "Start with Windows", "Start the engine in the background when you sign in."),
    (Heading(I::Gauge), "Connections", ""),
    (Edit("split"), "Connections per file", "Use 1–16 connections per web download or 0 for automatic."),
    (Limits, "Speed and queue", "Set downloads at once, download and upload limits, and slow mode speeds."),
    (Switch("hd-slow-mode", false), "Slow mode", "Use the slower pair of limits. Press Ctrl+L to switch."),
    (Heading(I::Magnet), "Torrents", ""),
    (Switch("hd-ask-files", true), "Ask which files to download", "Show the file list before downloading. When off, use the suggested files."),
    (Edit("seed-ratio"), "Seeding ratio", "Stop sharing at this upload-to-download ratio. Use 0 for no ratio limit."),
    (Edit("seed-time"), "Seeding time", "Minutes after completion. Leave blank for no time limit or enter 0 to stop immediately."),
    (Edit("listen-port"), "Listen port", "Use a port from 1 to 65535. Changes take effect when the engine restarts."),
    (Switch("enable-dht", true), "DHT", "Find peers without a tracker. Starts only when a torrent is active. Changes take effect when the engine restarts."),
    (Switch("bt-enable-lpd", true), "Local peer discovery", "Find peers on your local network. Changes take effect when the engine restarts."),
    (Switch("hd-bt-listen", true), "Incoming connections", "Accept incoming peer connections on the listen port. Changes take effect when the engine restarts."),
    (Switch("hd-enable-upnp", true), "UPnP port forwarding", "Ask your router to forward the listen port. Changes take effect when the engine restarts."),
    (Interface, "Network interface", "Bind all torrent traffic to one adapter. Fails closed if the selected adapter is missing or down."),
    #[cfg(windows)]
    (Register, "Open .torrent files and magnet links", "Register hyperdownload with Windows. Existing default apps stay in place."),
    (Heading(I::FileVideoCamera), "Watching", ""),
    (Player, "Torrent player", "Choose a player for Watch."),
    (Switch("hd-passthrough", false), "Audio passthrough for mpv", "Send supported audio directly to your receiver."),
    (Edit("hd-subtitle-language"), "Subtitle language", "Enter a language code such as tr or en. The built-in player tries the interface language next."),
    (Switch("hd-remember-position", true), "Remember where I stopped", "Resume videos in the built-in player."),
    #[cfg(windows)]
    (Switch("hd-directlook", false), "Open web videos in DirectLook", "Use DirectLook for completed web downloads. When off, use the Windows default app."),
    (Heading(I::Download), "Video sites", ""),
    (Switch("hd-video-sites", false), "Use yt-dlp", "Allow video site downloads through rustyfiles when its video integration is available."),
    (Heading(I::AppWindow), "Browser", ""),
    (Browser, "Browser extension", ""),
    #[cfg(windows)]
    (Heading(I::CircleCheck), "Notifications", ""),
    #[cfg(windows)]
    (Switch("hd-notify-started", true), "Notify when a download starts", "Skip links added directly in this window."),
    #[cfg(windows)]
    (Switch("hd-notify-finished", true), "Notify when a download finishes", "Include failed downloads with an option to retry."),
    #[cfg(windows)]
    (Switch("hd-notify-torrents-only", false), "Only for torrents", "Keep notifications for web downloads off."),
    #[cfg(windows)]
    (Switch("hd-show-tray", false), "Show hyperdownload in the notification area", "Check progress and control downloads with the window closed."),
    (Heading(I::Layers), "About", ""),
    (Repository, "hyperdownload", ""),
    (Licence, "hyperdownload licence", "MIT"),
    (TorrentLicence, "librqbit 9.1.0", "Torrent engine · Apache 2.0"),
];

pub struct Settings {
    scroll: ScrollHandle,
    sections: ScrollHandle,
    controls: Vec<FocusHandle>,
    registered: bool,
}

impl Settings {
    pub fn new(window: &mut Window, cx: &mut Context<Downloads>) -> Self {
        let mut section = 0;
        let controls = (0..ROWS.len()).map(|index| {
            let focus = cx.focus_handle().tab_stop(true);
            let heading = matches!(ROWS[index].0, Heading(_));
            let link = section;
            if heading { section += 1; }
            cx.on_focus(&focus, window, move |v, _, cx| {
                if heading { v.settings.sections.scroll_to_item(link); }
                else { v.settings.scroll.scroll_to_item(index); }
                cx.notify();
            }).detach();
            focus
        }).collect();
        Self { scroll: ScrollHandle::new(), sections: ScrollHandle::new(), controls, registered: false }
    }

    fn jump(&self, index: usize, window: &mut Window, cx: &mut Context<Downloads>) {
        self.controls[index + 1].focus(window, cx);
        self.scroll.scroll_to_top_of_item(index);
        cx.notify();
    }

    pub fn move_section(&self, key: &str, window: &mut Window, cx: &mut Context<Downloads>) {
        let current = self.controls.iter().position(|f| f.is_focused(window)).unwrap_or_else(|| self.scroll.top_item());
        let headings = ROWS.iter().enumerate().filter_map(|(i, row)| matches!(row.0, Heading(_)).then_some(i));
        let next = match key {
            "home" => Some(0),
            "end" => headings.last(),
            "pageup" => headings.filter(|&i| i <= current).rev().nth(1).or(Some(0)),
            _ => headings.into_iter().find(|&i| i > current),
        };
        if let Some(index) = next { self.jump(index, window, cx); }
    }
}

impl Downloads {
    pub fn navigate(&mut self, page: Page, window: &mut Window, cx: &mut Context<Self>) {
        if self.sheet.is_some() || self.dialog.is_some() || self.page == page { return; }
        self.sort_open = false;
        self.more = None;
        self.page = page;
        self.focus.focus(window, cx);
        cx.notify();
    }

    pub(crate) fn save_setting(&mut self, key: &'static str, value: String, cx: &mut Context<Self>) {
        self.run_change(move |client| client.rpc("aria2.changeGlobalOption",
            vec![json!({ (key): value })]).map(|_| ()), cx);
    }

    pub(crate) fn restart_engine_for_bind(&mut self, cx: &mut Context<Self>) {
        if self.busy { return; }
        let Some(client) = self.client.clone() else { return; };
        let places = self.places.clone();
        self.revision += 1;
        let revision = self.revision;
        self.busy = true;
        self.error = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx.background_spawn(async move {
                client.restart(&places)
            }).await;
            let _ = this.update(cx, |v, cx| {
                if v.revision != revision { return; }
                v.busy = false;
                match result {
                    Ok((new_client, state)) => {
                        v.client = Some(new_client);
                        v.replace(state, cx);
                    }
                    Err(err) => v.error = Some(err),
                }
                cx.notify();
            });
        }).detach();
    }

    pub(crate) fn set_bind_interface(&mut self, value: String, cx: &mut Context<Self>) {
        if self.busy { return; }
        let Some(client) = self.client.clone() else { return; };
        let places = self.places.clone();
        self.revision += 1;
        let revision = self.revision;
        self.busy = true;
        self.error = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx.background_spawn(async move {
                client.rpc("aria2.changeGlobalOption", vec![json!({
                    "hd-torrent-bind-interface": value,
                    "hd-torrent-bind-ignore-prompt": "false"
                })])?;
                client.restart(&places)
            }).await;
            let _ = this.update(cx, |v, cx| {
                if v.revision != revision { return; }
                v.busy = false;
                match result {
                    Ok((new_client, state)) => {
                        v.client = Some(new_client);
                        v.replace(state, cx);
                    }
                    Err(err) => v.error = Some(err),
                }
                cx.notify();
            });
        }).detach();
    }

    fn choose_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let result = cx.prompt_for_paths(PathPromptOptions {
            files: false, directories: true, multiple: false, prompt: Some("Select download folder".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = result.await;
            let _ = this.update_in(cx, |v, _, cx| match result {
                Ok(Ok(Some(paths))) => {
                    if let Some(path) = paths.first() {
                        v.save_setting("dir", path.to_string_lossy().into_owned(), cx);
                    }
                }
                Ok(Ok(None)) => {}
                _ => { v.error = Some("Could not open the folder picker.".into()); cx.notify(); }
            });
        }).detach();
    }

    fn register_handlers(&mut self, cx: &mut Context<Self>) {
        let exe = self.places.engine.clone();
        self.busy = true;
        self.error = None;
        cx.spawn(async move |this, cx| {
            let status = cx.background_spawn(async move { Command::new(exe).arg("--register").status() }).await;
            let _ = this.update(cx, |v, cx| {
                v.busy = false;
                v.settings.registered = status.is_ok_and(|s| s.success());
                if !v.settings.registered { v.error = Some("Could not register hyperdownload with Windows.".into()); }
                cx.notify();
            });
        }).detach();
        cx.notify();
    }

    fn settings_action(&mut self, (action, label, hint): Row, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy || self.dialog.is_some() { return; }
        match action {
            Edit(key) => self.edit_setting(key, label, hint, window, cx),
            Limits => self.edit_limits(None, window, cx),
            Folder => self.choose_folder(window, cx),
            Register => self.register_handlers(cx),
            Browser => {
                let exe = self.places.rustyfiles.clone();
                self.run_change(move |_| {
                    let exe = exe.ok_or("Open Settings → Add-ons in rustyfiles to manage the extension.")?;
                    Command::new(exe).arg("--settings=addons").spawn().map(|_| ())
                        .map_err(|e| format!("Could not open rustyfiles. {e}"))
                }, cx);
            }
            Repository => cx.open_url("https://github.com/gelenmedya/hyperdownload"),
            Licence => cx.open_url("https://github.com/gelenmedya/hyperdownload/blob/HEAD/LICENSE"),
            TorrentLicence => cx.open_url("https://www.apache.org/licenses/LICENSE-2.0"),
            _ => {}
        }
    }

    fn player_choices(&self, index: usize, cx: &Context<Self>) -> Div {
        let p = self.look.palette;
        let current = self.state.options["hd-player"].as_str().unwrap_or("built-in");
        let mut players = vec![("built-in", "Built in")];
        players.extend(self.state.players.as_array().into_iter().flatten()
            .filter_map(|v| Some((v["id"].as_str()?, v["name"].as_str()?))));
        let mut choices = h_flex().flex_wrap().gap(space::XS);
        for (i, (id, name)) in players.iter().copied().enumerate() {
            let selected = id == current;
            let value = id.to_owned();
            choices = choices.child(button(("player", i), format!("Play in {name}"), p)
                .when(i == 0, |d| d.track_focus(&self.settings.controls[index]))
                .aria_selected(selected).px(space::SM).h(rems(2.))
                .when(selected, |d| d.bg(p.selection).text_color(p.accent)
                    .child(Icon::new(I::Check).size(icon::SM)))
                .child(name.to_owned()).on_click(cx.listener(move |v, _, _, cx| {
                    if !selected { v.save_setting("hd-player", value.clone(), cx); }
                })));
        }
        let note = if !players.iter().any(|(id, _)| *id == current) {
            "Preferred player unavailable. Watch will use the built-in player."
        } else if players.len() == 1 { "No external players found." } else { "" };
        v_flex().gap(space::XS).child(choices)
            .when(!note.is_empty(), |d| d.child(ty::CAPTION.apply(div()).text_color(p.secondary).child(note)))
    }

    fn interface_choices(&self, index: usize, cx: &Context<Self>) -> Div {
        let p = self.look.palette;
        let current = self.state.options["hd-torrent-bind-interface"].as_str().unwrap_or_default().trim().to_owned();
        let mut names: Vec<(&str, &str)> = vec![("", "Automatic")];
        for iface in &self.state.interfaces {
            names.push((iface.as_str(), iface.as_str()));
        }
        if !current.is_empty() && !self.state.interfaces.iter().any(|s| s == &current) {
            names.push((current.as_str(), current.as_str()));
        }
        let mut choices = h_flex().flex_wrap().gap(space::XS);
        for (i, (id, name)) in names.iter().copied().enumerate() {
            let selected = id == current;
            let value = id.to_owned();
            choices = choices.child(button(("iface", i), format!("Use {name} interface"), p)
                .when(i == 0, |d| d.track_focus(&self.settings.controls[index]))
                .aria_selected(selected).px(space::SM).h(rems(2.))
                .when(selected, |d| d.bg(p.selection).text_color(p.accent)
                    .child(Icon::new(I::Check).size(icon::SM)))
                .child(name.to_owned()).on_click(cx.listener(move |v, _, _, cx| {
                    if !selected { v.set_bind_interface(value.clone(), cx); }
                })));
        }
        let bind_state = self.state.torrent_bind["state"].as_str().unwrap_or_default();
        let blocked = self.state.bind_unavailable();
        let note = if current.is_empty() {
            if self.state.torrent_bind["restartNeeded"] == true {
                "Restart needed to switch back to automatic interface selection.".to_owned()
            } else {
                String::new()
            }
        } else if blocked && bind_state != "blocked" {
            format!("Blocked (fail-closed): network interface '{current}' is currently down.")
        } else {
            match bind_state {
                "bound" => "Bound: all torrent sockets and tracker requests use this interface.".to_owned(),
                "blocked" => {
                    let err = self.state.torrent_bind["error"].as_str().unwrap_or("Interface is unavailable.");
                    format!("Blocked (fail-closed): {err}")
                }
                _ => String::new(),
            }
        };
        v_flex().gap(space::XS).child(choices)
            .when(!note.is_empty(), |d| d.child(ty::CAPTION.apply(div()).text_color(p.secondary).child(note)))
            .when(blocked, |d| d.child(h_flex().child(
                button("iface-reset", "Switch back to Automatic", p)
                    .px(space::SM).h(rems(2.)).bg(p.content)
                    .child("Switch back to Automatic")
                    .on_click(cx.listener(|v, _, _, cx| {
                        v.set_bind_interface(String::new(), cx);
                    })),
            )))
    }

    fn setting(&self, index: usize, row: Row, compact: bool, cx: &Context<Self>) -> Div {
        let (action, label, hint) = row;
        let p = self.look.palette;
        let base = div().w_full().max_w(rems(42.)).flex_none();
        if let Heading(symbol) = action {
            return ty::LABEL.apply(base).flex().items_center().gap(space::SM)
                .when(index != 0, |d| d.mt(space::MD))
                .child(Icon::new(symbol).size(icon::MD).text_color(p.secondary)).child(label);
        }
        let state = &self.state;
        let options = &state.options;
        let focus = &self.settings.controls[index];
        let mut description = hint.to_owned();
        let mut value = String::new();
        let word = match action {
            Folder => { value = options["dir"].as_str().unwrap_or("Downloads").to_owned(); "Choose" }
            Edit(key) => {
                let text = options[key].as_str().unwrap_or_default();
                value = match (key, text) {
                    ("split", "0") => "Automatic".into(),
                    ("seed-time", "") => "Unlimited".into(),
                    ("seed-time", "0") => "Off".into(),
                    ("seed-time", _) => format!("{text} min"),
                    ("seed-ratio", "0" | "0.0") => "Unlimited".into(),
                    ("hd-subtitle-language", _) => text.to_ascii_uppercase(),
                    _ => text.to_owned(),
                };
                "Edit"
            }
            Limits => {
                let count = if state.concurrent == 0 { "Unlimited downloads".to_owned() }
                    else { format!("{} at once", state.concurrent) };
                value = format!("{} · {count}", self.speed_summary());
                "Edit"
            }
            Register => {
                if self.settings.registered { description = "Registered. Choose hyperdownload in Windows Default apps.".into(); }
                "Register"
            }
            Browser => { description = state.browser.clone(); "Add-ons" }
            Repository => {
                description = format!("Window {} · Engine {} · Updates through rustyfiles", env!("CARGO_PKG_VERSION"), state.version);
                "Repository"
            }
            Licence | TorrentLicence => "Licence",
            _ => "",
        };
        let mut text = v_flex().min_w_0().gap(space::XXS)
            .child(ty::LABEL.apply(div()).child(label))
            .when(!description.is_empty(), |d| d.child(ty::CAPTION.apply(div()).text_color(p.secondary).child(description)));
        if !value.is_empty() {
            text = text.child(ty::BODY.apply(div()).id(("value", index)).truncate().child(value.clone())
                .tooltip(move |_, cx| tooltip::text(value.clone(), cx)));
        }
        let card = base.flex().gap(space::MD).p(space::MD).rounded(radius::MEDIUM)
            .border(BORDER).border_color(p.border).bg(p.card);
        if matches!(action, Player) {
            return card.flex_col().child(text).child(self.player_choices(index, cx));
        }
        if matches!(action, Interface) {
            return card.flex_col().child(text).child(self.interface_choices(index, cx));
        }
        let control = if let Switch(key, default) = action {
            let on = options[key].as_str().map_or(default, |v| v == "true");
            let colors = toggle::Colors {
                idle: p.text, disabled: p.secondary, accent: p.accent, selection: p.selection,
                selection_border: p.accent.opacity(0.5), hover: p.hover, pressed: p.pressed,
            };
            colors.button(key, label, on, !self.busy, None, cx.listener(move |v, _, _, cx| {
                v.save_setting(key, (!on).to_string(), cx);
            })).w(rems(4.)).border(px(2.)).when(!on, |d| d.bg(p.content).border_color(p.border))
                .focus_visible(|s| s.border_color(p.accent))
                .when(!self.busy, |d| d.cursor_pointer()).child(if on { "On" } else { "Off" })
        } else {
            button(("setting", index), format!("{word} · {label}"), p).px(space::SM)
                .bg(p.content).aria_disabled(self.busy).child(word)
                .on_click(cx.listener(move |v, _, window, cx| v.settings_action(row, window, cx)))
        }.track_focus(focus).flex_shrink_0().h(rems(2.));
        if compact {
            card.flex_col().child(text).child(h_flex().child(control))
        } else {
            card.items_center().child(text.flex_1()).child(control)
        }
    }

    fn section_links(&self, cx: &Context<Self>) -> Div {
        let p = self.look.palette;
        let mut links = v_flex().id("sections").flex_1().min_h_0().overflow_y_scroll()
            .track_scroll(&self.settings.sections).p(space::SM).gap(space::XXS);
        for (index, &(action, label, _)) in ROWS.iter().enumerate() {
            let Heading(symbol) = action else { continue };
            links = links.child(button(("jump", index), format!("Go to {label}"), p)
                .track_focus(&self.settings.controls[index]).w_full().h(rems(2.125))
                .px(space::SM).gap(space::SM).justify_start()
                .child(Icon::new(symbol).size(icon::MD).text_color(p.secondary)).child(label)
                .on_click(cx.listener(move |v, _, window, cx| v.settings.jump(index, window, cx))));
        }
        v_flex().relative().w(rems(12.5)).flex_shrink_0().bg(p.sidebar)
            .border_r(BORDER).border_color(p.divider).child(links)
            .child(Scrollbar::vertical("sections-scroll", &self.settings.sections, ScrollbarMode::Hover))
    }

    pub fn settings(&self, width: f32, cx: &Context<Self>) -> Div {
        let p = self.look.palette;
        let compact = width < 28. * self.look.rem;
        let pad = if compact { space::SM } else { space::LG };
        let page = v_flex().flex_1().min_h_0().relative().bg(p.content)
            .child(h_flex().flex_none().px(pad).h(rems(3.25)).gap(space::MD)
                .border_b(BORDER).border_color(p.divider)
                .child(ty::TITLE.apply(div()).child("Settings"))
                .when(self.busy, |d| d.child(ty::CAPTION.apply(div()).text_color(p.secondary).child("Updating…"))))
            .children(self.error_banner(cx));
        if self.loading || self.offline.is_some() { return page.child(self.empty(cx)); }
        let rows = v_flex().id("settings").flex_1().min_h_0().overflow_y_scroll()
            .track_scroll(&self.settings.scroll).items_center().p(pad).gap(space::SM)
            .children(ROWS.iter().copied().enumerate().map(|(i, row)| self.setting(i, row, compact, cx)));
        page.child(h_flex().flex_1().min_h_0().items_stretch()
            .when(width >= 46. * self.look.rem, |d| d.child(self.section_links(cx)))
            .child(v_flex().flex_1().min_w_0().min_h_0().relative().child(rows)
                .child(Scrollbar::vertical("settings-scroll", &self.settings.scroll, ScrollbarMode::Hover))))
    }
}
