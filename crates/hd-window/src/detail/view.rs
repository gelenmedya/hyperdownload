use std::time::Instant;

use gpui::*;
use rf_ui::{FluentBuilder as _, Icon, IconName as I, h_flex, v_flex, tooltip};
use rf_ui::scrollbar::{Scrollbar, ScrollbarMode};
use rf_ui::tokens::{BORDER, icon, motion, space, typography as ty};

use super::{Pane, Tab, model};
use crate::bars;
use crate::downloads::Downloads;
use crate::look::Palette;
use crate::model::{Filter, Row, bytes};
use crate::view::button;

pub(super) fn meter(fraction: f32, p: Palette) -> Div {
    div().h(px(4.)).rounded_full().bg(p.divider)
        .child(div().h_full().rounded_full().w(relative(fraction.clamp(0., 1.))).bg(bars::ember()))
}

fn skyline(values: [u64; 60], p: Palette) -> Div {
    let max = (values.iter().copied().max().unwrap_or(0) as f32 * 1.35).max(1_048_576.);
    let mut row = h_flex().h(rems(3.)).items_end().gap(px(2.)).border_b(BORDER).border_color(p.divider);
    for (i, &n) in values.iter().enumerate() {
        let alpha = if i == 59 { 0.95 } else { 0.22 + 0.38 * i as f32 / 60. };
        row = row.child(div().flex_1().when(n > 0, |d| d.h(relative((n as f32 / max).max(0.03)))
            .rounded_t(px(1.5)).bg(bars::ember().opacity(alpha))));
    }
    row
}

fn field(label: &'static str, value: String, p: Palette) -> Div {
    v_flex().min_w_0().flex_1()
        .child(ty::CAPTION.apply(div()).text_color(p.secondary).child(label))
        .child(ty::LABEL.apply(div()).id(label).truncate().child(value.clone())
            .tooltip(move |_, cx| tooltip::text(value.clone(), cx)))
}

fn note(label: &'static str, p: Palette) -> Div {
    ty::BODY.apply(div()).p(space::LG).text_center().text_color(p.secondary).child(label)
}

impl Downloads {
    fn overview(&self, row: &Row, animate: bool, cx: &Context<Self>) -> Div {
        let p = self.look.palette;
        let mut facts = vec![
            ("Download", model::speed(Some(row.speed))),
            ("Time left", row.eta.map_or_else(|| "—".into(), |t| match t {
                0..=59 => format!("{t} s"),
                60..=3599 => format!("{} min", t / 60),
                _ => format!("{} h {} min", t / 3600, t / 60 % 60),
            })),
        ];
        if row.torrent && !row.source.is_empty() {
            facts.extend([
                ("Peers / seen", format!("{} / {}", row.links, row.seen)),
                ("Upload", model::speed(Some(row.up))),
                ("Uploaded", bytes(row.uploaded)),
                ("Ratio", if row.done > 0 { format!("{:.2}", row.uploaded as f64 / row.done as f64) } else { "—".into() }),
            ]);
        } else if !row.torrent {
            facts.push(("Connections", row.links.to_string()));
            facts.push(("Received", bytes(if row.group() == Filter::Finished { row.total } else { row.done })));
        }
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs();
        if let Some(added) = row.added { facts.push(("Added", model::age(now.saturating_sub(added)))); }
        if let Some(end) = row.finished { facts.push(("Finished", model::age(now.saturating_sub(end)))); }
        let mut grid = v_flex().gap(space::SM);
        for pair in facts.chunks(2) {
            grid = grid.child(h_flex().gap(space::SM).children(pair.iter().map(|(k, v)| field(*k, v.clone(), p))));
        }
        let mut actions = ty::CAPTION.apply(h_flex()).flex_wrap().gap(space::XS);
        if row.state == Filter::Failed && let Some((word, _)) = row.toggle() {
            let gid = row.gid.clone();
            actions = actions.child(button("retry", format!("{word} · Space"), p).h(rems(2.)).px(space::SM)
                .text_color(p.accent).child(Icon::new(I::RotateCw).size(icon::SM)).child(word)
                .on_click(cx.listener(move |v, _, _, cx| v.toggle(Some(&gid), cx))));
        }
        if crate::limits::can_limit(row) {
            actions = actions.child(self.limit_button(row, cx));
        }
        if row.group() == Filter::Finished && !row.deleted && (row.file.is_some() || !row.folder.is_empty()) {
            let gid = row.gid.clone();
            actions = actions.child(button("open", "Open · Enter", p).h(rems(2.)).px(space::SM)
                .child(Icon::new(I::ExternalLink).size(icon::SM)).child("Open")
                .on_click(cx.listener(move |v, _, _, cx| {
                    if let Some(row) = v.state.rows.iter().find(|r| r.gid == gid) { v.open_row(row, false, cx); }
                })));
        }
        if model::can_redownload(row) {
            let link = model::link(row);
            actions = actions.child(button("redownload", "Download again", p)
                .h(rems(2.)).px(space::SM).child(Icon::new(I::RotateCw).size(icon::SM)).child("Download again")
                .on_click(cx.listener(move |v, _, window, cx| v.add(link.clone(), window, cx))));
        }
        if !row.source.is_empty() {
            let link = model::link(row);
            actions = actions.child(button("copy", if row.torrent { "Copy magnet link" } else { "Copy link" }, p)
                .h(rems(2.)).px(space::SM).child(Icon::new(I::Copy).size(icon::SM)).child("Copy link")
                .on_click(cx.listener(move |v, _, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(link.clone()));
                    if let Some(pane) = &mut v.pane { pane.message = Some("Link copied".into()); }
                    cx.notify();
                })));
        }
        if row.choice {
            let name = row.name.clone();
            let gid = row.gid.clone();
            actions = actions.child(button("choose", "Choose files", p).h(rems(2.)).px(space::SM)
                .child("Choose files").on_click(cx.listener(move |v, _, window, cx| {
                    v.show_sheet(name.clone(), Some(gid.clone()), window, cx);
                })));
        }
        let mut body = v_flex().flex_none().gap(space::MD)
            .child(ty::CAPTION.apply(div()).text_color(if row.state == Filter::Failed { p.danger } else { p.secondary })
                .child(row.caption()))
            .children(bars::sized(row, p.divider, animate, px(self.look.rem * 0.75)))
            .child(v_flex().gap(space::XS)
                .child(ty::CAPTION.apply(h_flex()).justify_between().text_color(p.secondary)
                    .child("Last minute").child(div().when(row.speed > 0, |d| d.text_color(bars::ember()))
                        .child(model::speed(Some(row.speed)))))
                .child(skyline(self.history.minute(&row.gid, Instant::now()), p)))
            .child(grid);
        if !row.source.is_empty() {
            let (key, value) = if row.torrent { ("Info hash", row.source.clone()) }
                else { ("Source", model::source(&row.source)) };
            body = body.child(h_flex().border_t(BORDER).border_color(p.divider).pt(space::SM).child(field(key, value, p)));
        }
        if let Some(hash) = &row.sha256 {
            body = body.child(h_flex().child(field("Verified SHA-256", hash.clone(), p)));
        }
        body.child(actions)
    }

    fn activity(&self, pane: &Pane, row: &Row, animate: bool, cx: &Context<Self>) -> Div {
        let p = self.look.palette;
        let mut body = v_flex().flex_none();
        match pane.tab {
            Tab::Overview => return self.overview(row, animate, cx),
            Tab::Files => unreachable!(),
            Tab::Peers if pane.peers.sample.is_none() => return note("Loading peers…", p),
            Tab::Peers if pane.peers.rows.is_empty() => return note(if row.state == Filter::Paused {
                "Resume to connect to peers."
            } else { "No peers connected." }, p),
            Tab::Peers => {
                for (i, peer) in pane.peers.rows.iter().enumerate() {
                    let mut flags = peer.transport.clone().unwrap_or_default();
                    if peer.progress == Some(1.) { flags.push_str(" · Seed"); }
                    if peer.interested { flags.push_str(" · Interested"); }
                    let progress = peer.progress.map_or_else(|| "—".into(), |f| format!("{:.1}%", f * 100.));
                    let address = peer.address.clone();
                    let client = peer.client.clone().unwrap_or_else(|| "Unknown client".into());
                    let tip = format!("{address}\n{client}\n{flags}");
                    body = body.child(ty::CAPTION.apply(v_flex()).id(("peer", i)).py(space::SM).flex_none()
                        .border_b(BORDER).border_color(p.divider)
                        .tooltip(move |_, cx| tooltip::text(tip.clone(), cx))
                        .child(h_flex().gap(space::SM).child(ty::LABEL.apply(div()).truncate().flex_1().child(address))
                            .child(progress))
                        .child(h_flex().gap(space::XS).text_color(p.secondary)
                            .child(div().flex_1().truncate().child(client)).child(flags))
                        .child(peer.rates.clone()));
                }
            }
            Tab::Trackers => {
                let Some(urls) = &pane.trackers else { return note("Loading trackers…", p) };
                if urls.is_empty() { return note("No trackers listed for this torrent.", p); }
                body = body.child(ty::CAPTION.apply(div()).text_color(p.secondary).child("Configured trackers"));
                for (i, url) in urls.iter().enumerate() {
                    let scheme = url.split_once("://").map_or("", |(s, _)| s);
                    let label = format!("{scheme}://{}", model::source(url));
                    body = body.child(div().id(("tracker", i)).py(space::SM).truncate().border_b(BORDER).border_color(p.divider)
                        .child(label.clone()).tooltip(move |_, cx| tooltip::text(label.clone(), cx)));
                }
            }
            Tab::Connections if pane.connections.lines.is_empty() => return note("No byte ranges reported.", p),
            Tab::Connections => {
                for (range, state, f) in &pane.connections.lines {
                    body = body.child(v_flex().flex_none().py(space::SM).gap(space::XS)
                        .child(div().child(range.clone())).child(meter(*f, p))
                        .child(ty::CAPTION.apply(div()).text_color(p.secondary).child(state.clone())));
                }
            }
        }
        body
    }

    pub fn detail(&self, full: bool, width: f32, window: &mut Window, cx: &Context<Self>) -> Option<AnyElement> {
        let pane = self.pane.as_ref()?;
        let row = self.state.rows.iter().find(|r| r.gid == pane.gid)?;
        let p = self.look.palette;
        let animate = self.look.animations && !cx.reduce_motion();
        let intro = rf_ui::motion::fade(0., 1., pane.opened.elapsed(), motion::STANDARD, animate);
        if intro < 1. { window.request_animation_frame(); }
        let mut tabs = ty::CAPTION.apply(h_flex()).flex_none().px(space::XS).pb(space::XS).gap(space::XXS)
            .border_b(BORDER).border_color(p.divider);
        for &tab in Tab::for_row(row) {
            let active = pane.tab == tab;
            tabs = tabs.child(button(tab.label(), tab.label(), p).aria_selected(active)
                .h(rems(1.75)).px(space::XS).when(active, |d| d.bg(p.selection).text_color(p.accent))
                .child(tab.label()).on_click(cx.listener(move |v, _, _, cx| v.tab(tab, cx))));
        }
        let tight = f32::from(window.viewport_size().height) < self.look.rem * 16.;
        let can_resize = f32::from(window.viewport_size().width) >= self.look.rem * 47.;
        let close = || button("close-pane", "Close details · Esc or F9", p).size(rems(1.875))
            .child(Icon::new(I::X).size(icon::MD))
            .on_click(cx.listener(|v, _, window, cx| v.close_detail(window, cx)));
        if tight { tabs = tabs.child(div().flex_1()).child(close()); }
        let name = row.name.clone();
        let mut panel = v_flex().id("detail").h_full().min_w_0().overflow_hidden().bg(p.card)
            .border_l(BORDER).border_color(p.divider)
            .when_else(full, |d| d.flex_1().track_focus(&self.focus).border(px(2.))
                .border_color(transparent_black()).focus_visible(|s| s.border_color(p.accent)),
                |d| d.flex_none().w(rems(width)))
            .when(!tight, |d| d.child(h_flex().flex_none().pl(space::MD).pr(space::XS).gap(space::XS).h(rems(2.375))
                .child(ty::LABEL.apply(div()).id("detail-name").flex_1().min_w_0().truncate().child(name.clone())
                    .tooltip(move |_, cx| tooltip::text(name.clone(), cx)))
                .when(can_resize, |d| d.child(button("resize", if self.wide_detail { "Narrow pane" } else { "Widen pane" }, p)
                    .size(rems(1.875)).child(Icon::new(I::Columns2).size(icon::MD).text_color(p.secondary))
                    .on_click(cx.listener(|v, _, window, cx| {
                        v.wide_detail = !v.wide_detail;
                        v.remember_placement(window);
                        cx.notify();
                    }))))
                .child(close())))
            .child(tabs);
        if let Some(error) = &pane.error {
            panel = panel.child(v_flex().id("detail-error").flex_1().min_h_0().overflow_y_scroll().p(space::MD)
                .track_focus(&pane.focus).border(px(2.)).border_color(transparent_black())
                .focus_visible(|s| s.border_color(p.accent))
                .child(div().text_color(p.danger).child(error.clone()))
                .child(button("retry-pane", "Retry", p).h(rems(2.)).child("Retry")
                    .on_click(cx.listener(|v, _, _, cx| {
                        if let Some(pane) = &mut v.pane { pane.error = None; }
                        v.fetch_tab(cx);
                        cx.notify();
                    }))));
        } else if pane.tab == Tab::Files {
            panel = panel.child(self.files(pane, window, cx));
        } else {
            let mut area = v_flex().id("activity").flex_1().min_h_0().overflow_y_scroll().track_scroll(&pane.scroll)
                .track_focus(&pane.focus).border(px(2.)).border_color(transparent_black())
                .focus_visible(|s| s.border_color(p.accent)).p(space::MD)
                .child(self.activity(pane, row, animate, cx));
            if pane.tab == Tab::Overview && !row.folder.is_empty() {
                let folder = row.folder.clone();
                let target = row.file.clone().filter(|_| !row.deleted && row.group() == Filter::Finished);
                area = area.child(button("folder", format!("Show in folder · {folder}"), p)
                    .mt(space::XS).h(rems(2.)).px(space::SM).justify_start()
                    .child(Icon::new(I::FolderOpen).size(icon::MD).text_color(p.secondary))
                    .child(ty::CAPTION.apply(div()).truncate().child(folder.clone()))
                    .on_click(move |_, _, cx| {
                        if let Some(path) = &target { cx.reveal_path(path); }
                        else { cx.open_with_system(std::path::Path::new(&folder)); }
                    }));
            }
            panel = panel.child(v_flex().relative().min_h_0().flex_1().child(area)
                .child(Scrollbar::vertical("detail-scroll", &pane.scroll, ScrollbarMode::Hover)));
        }
        if let Some(msg) = &pane.message && !(tight && pane.tab == Tab::Files) {
            panel = panel.child(ty::CAPTION.apply(div()).flex_none().px(space::MD).py(space::XS)
                .text_color(p.secondary).child(msg.clone()));
        }
        Some(panel.relative().left(px((1. - intro) * self.look.rem)).opacity(intro).into_any_element())
    }
}
