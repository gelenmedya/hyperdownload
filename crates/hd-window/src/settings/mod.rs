use gpui::*;
use rf_ui::{FluentBuilder as _, h_flex, toggle, v_flex};
use rf_ui::scrollbar::{Scrollbar, ScrollbarMode};
use rf_ui::tokens::{BORDER, radius, space, typography as ty};
use serde_json::json;

use crate::downloads::Downloads;
use crate::launch::Page;

pub struct Settings {
    scroll: ScrollHandle,
    controls: [FocusHandle; 7],
}

impl Settings {
    pub fn new(window: &mut Window, cx: &mut Context<Downloads>) -> Self {
        let controls = std::array::from_fn(|index| {
            let focus = cx.focus_handle().tab_stop(true);
            cx.on_focus(&focus, window, move |v, _, cx| {
                // Each section heading takes a slot in the scroll area.
                v.settings.scroll.scroll_to_item(index + if index < 3 { 1 } else { 2 });
                cx.notify();
            }).detach();
            focus
        });
        Self { scroll: ScrollHandle::new(), controls }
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

    fn setting(&self, index: usize, key: &'static str, label: &'static str, hint: &'static str, on: bool, cx: &Context<Self>) -> Div {
        let p = self.look.palette;
        let colors = toggle::Colors {
            idle: p.text, disabled: p.secondary, accent: p.accent, selection: p.selection,
            selection_border: p.accent.opacity(0.5), hover: p.hover, pressed: p.pressed,
        };
        let control = colors.button(key, label, on, !self.busy, None, cx.listener(move |v, _, _, cx| {
            v.run_change(move |client| {
                let options = json!({ (key): (!on).to_string() });
                client.rpc("aria2.changeGlobalOption", vec![options]).map(|_| ())
            }, cx);
        })).track_focus(&self.settings.controls[index]).flex_shrink_0().w(rems(4.)).h(rems(2.))
            .border(px(2.)).focus_visible(|s| s.border_color(p.accent))
            .when(!self.busy, |d| d.cursor_pointer())
            .child(if on { "On" } else { "Off" });
        h_flex().w_full().max_w(rems(42.)).flex_none().gap(space::MD).p(space::MD)
            .rounded(radius::MEDIUM).border(BORDER).border_color(p.border).bg(p.card)
            .child(v_flex().flex_1().min_w_0().gap(space::XXS)
                .child(ty::LABEL.apply(div()).child(label))
                .child(ty::CAPTION.apply(div()).text_color(p.secondary).child(hint)))
            .child(control)
    }

    pub fn settings(&self, cx: &Context<Self>) -> Div {
        let p = self.look.palette;
        let page = v_flex().flex_1().min_h_0().relative().bg(p.content)
            .child(h_flex().flex_none().px(space::LG).h(rems(3.25)).gap(space::MD)
                .border_b(BORDER).border_color(p.divider)
                .child(ty::TITLE.apply(div()).child("Settings"))
                .when(self.busy, |d| d.child(ty::CAPTION.apply(div()).text_color(p.secondary).child("Updating…"))))
            .children(self.error_banner(cx));
        if self.loading || self.offline.is_some() { return page.child(self.empty(cx)); }
        let rows = v_flex().id("settings").flex_1().min_h_0().overflow_y_scroll()
            .track_scroll(&self.settings.scroll).items_center().p(space::LG).gap(space::SM)
            .child(ty::LABEL.apply(div()).flex_none().w_full().max_w(rems(42.)).child("General"))
            .child(self.setting(0, "hd-open-windows-links", "Open the window for links from Windows",
                "Show the Add sheet when you open a magnet link or a .torrent file.", self.state.open_links, cx))
            .child(self.setting(1, "hd-offer-clipboard", "Offer links from the clipboard",
                "Show a download suggestion when you return to the window.", self.state.offer_clipboard, cx))
            .child(crate::view::button("speed-settings", "Edit speed and queue", p)
                .track_focus(&self.settings.controls[2]).w_full().max_w(rems(42.)).gap(space::MD).p(space::MD)
                .rounded(radius::MEDIUM).border_color(p.border).bg(p.card)
                .child(v_flex().flex_1().min_w_0().gap(space::XXS)
                    .child(ty::LABEL.apply(div()).child("Speed and queue"))
                    .child(ty::CAPTION.apply(div()).text_color(p.secondary).child(format!("{} · {}", self.speed_summary(),
                        if self.state.concurrent == 0 { "Unlimited downloads".to_string() }
                        else { format!("{} at once", self.state.concurrent) }))))
                .child("Edit")
                .on_click(cx.listener(|v, _, window, cx| v.edit_limits(None, window, cx))))
            .when(cfg!(windows), |rows| rows
                .child(ty::LABEL.apply(div()).flex_none().w_full().max_w(rems(42.)).mt(space::MD).child("Notifications"))
                .child(self.setting(3, "hd-notify-started", "Notify when a download starts",
                    "Skip links you add directly in this window.", self.state.notify_started, cx))
                .child(self.setting(4, "hd-notify-finished", "Notify when a download finishes",
                    "Include failed downloads with an option to retry.", self.state.notify_finished, cx))
                .child(self.setting(5, "hd-notify-torrents-only", "Only for torrents",
                    "Keep notifications for web downloads off.", self.state.torrents_only, cx))
                .child(self.setting(6, "hd-show-tray", "Show hyperdownload in the notification area",
                    "Check progress and control downloads while the window is closed.", self.state.show_tray, cx)));
        page.child(v_flex().flex_1().min_h_0().relative().child(rows)
            .child(Scrollbar::vertical("settings-scroll", &self.settings.scroll, ScrollbarMode::Hover)))
    }
}
