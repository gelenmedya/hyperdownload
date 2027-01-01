use gpui::*;
use rf_ui::{FluentBuilder as _, Icon, IconName as I, h_flex, v_flex, tooltip};
use rf_ui::input::{Input, Textarea, NextField, PreviousField};
use rf_ui::scrollbar::{Scrollbar, ScrollbarMode};
use rf_ui::tokens::{self, BORDER, dialog, icon, motion, radius, space, typography as ty};

use super::{Entry, Kind, Sheet, Start, release};
use crate::i18n::{is_pt, t};
use crate::look::Palette;
use crate::model::{Filter, bytes};
use crate::tree::{Check, Pick};
use crate::view::{button, glyph};

pub(crate) fn middle(name: &str, limit: usize) -> String {
    if name.chars().count() <= limit { return name.to_owned(); }
    let head: String = name.chars().take(limit / 2).collect();
    let tail: String = name.chars().rev().take(limit / 2).collect();
    format!("{head}…{}", tail.chars().rev().collect::<String>())
}

fn control(id: impl Into<ElementId>, label: &'static str, p: Palette, selected: bool) -> Stateful<Div> {
    button(id, label, p).px(space::SM).h(rems(2.))
        .when(selected, |d| d.bg(p.selection).child(Icon::new(I::Check).size(icon::SM).text_color(p.accent)))
        .child(label)
}

impl Sheet {
    fn tab(&self, back: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy { return; }
        if back && (self.first.is_focused(window) || self.scope.is_focused(window)) {
            self.submit_focus.focus(window, cx);
        } else if !back && (self.submit_focus.is_focused(window) || self.scope.is_focused(window)) {
            self.first.focus(window, cx);
        } else if back {
            window.focus_prev(cx);
        } else {
            window.focus_next(cx);
        }
        if self.links.focus_handle(cx).is_focused(window) || self.browse_focus.is_focused(window) {
            self.scroll.scroll_to_item(0);
        } else if let Some(i) = self.entries.iter().position(|e| e.group.contains_focused(window, cx)) {
            self.scroll.scroll_to_item(i + 1);
        } else if !self.first.is_focused(window) && !self.submit_focus.is_focused(window) {
            self.scroll.scroll_to_bottom();
        }
        cx.notify();
    }

    fn key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        cx.stop_propagation();
        if self.busy { return; }
        let k = &event.keystroke;
        if k.key == "escape" { self.close(window, cx); return; }
        if k.modifiers.control && k.key == "enter" { self.submit(window, cx); return; }
        if k.modifiers.control && k.key == "v" && let Some(text) = super::clipboard(cx) {
            self.append(text, window, cx);
            return;
        }
        let Some(e) = self.entries.iter_mut().find(|e| e.focus.is_focused(window)) else { return };
        let Some(tree) = &mut e.tree else { return };
        let Some(&i) = e.rows.get(e.cursor) else { return };
        match k.key.as_str() {
            "up" => e.cursor = e.cursor.saturating_sub(1),
            "down" => e.cursor = (e.cursor + 1).min(e.rows.len() - 1),
            "home" => e.cursor = 0,
            "end" => e.cursor = e.rows.len() - 1,
            "space" if !event.is_held => tree.toggle(i),
            "left" | "right" if tree.nodes[i].folder => {
                tree.nodes[i].expanded = k.key == "right";
                e.rows = tree.visible();
            }
            _ => return,
        }
        e.scroll.scroll_to_item(e.cursor, ScrollStrategy::Nearest);
        cx.notify();
    }

    fn tree_row(&self, id: usize, row: usize, p: Palette, window: &Window, cx: &Context<Self>) -> Div {
        let Some(e) = self.entries.iter().find(|e| e.id == id) else { return div() };
        let Some(tree) = &e.tree else { return div() };
        let Some(&index) = e.rows.get(row) else { return div() };
        let n = &tree.nodes[index];
        let depth = n.depth.min(5);
        let state = n.check();
        let word = t(match state { Check::All => "Selected", Check::Some => "Partly selected", Check::None => "Not selected" });
        let name = n.label.clone();
        let count = (f32::from(window.viewport_size().width) / f32::from(window.rem_size())).min(35.);
        let label = middle(&name, ((count - 12. - depth as f32) * 1.7).max(6.) as usize);
        let kind = if n.folder { I::FolderOpen } else { glyph(Filter::kind(&name)) };
        let mark = h_flex().size(rems(0.95)).flex_none().justify_center().rounded(px(3.)).border(BORDER)
            .border_color(if state == Check::None { p.secondary } else { p.accent })
            .when(state != Check::None, |d| d.bg(p.accent)
                .child(Icon::new(if state == Check::All { I::Check } else { I::Minus }).size(icon::XS).text_color(p.accent_text)));
        let line = h_flex().id(("file", index)).role(Role::ListItem).aria_selected(state == Check::All)
            .aria_label(format!("{name}, {word}, {}", bytes(n.bytes)))
            .h(rems(1.875)).rounded(radius::SMALL).gap(space::XS).pr(space::MD)
            .pl(rems(depth as f32 * 0.75)).cursor_pointer().hover(|s| s.bg(p.hover))
            .when(e.cursor == row && e.focus.is_focused(window), |d| d.bg(p.selection))
            .child(h_flex().id("fold").size(rems(1.)).justify_center().when(n.folder, |d| d
                .child(Icon::new(if n.expanded { I::ChevronDown } else { I::ChevronRight }).size(icon::SM))
                .on_click(cx.listener(move |s, _, window, cx| {
                    cx.stop_propagation();
                    if let Some(e) = s.entries.iter_mut().find(|e| e.id == id) && let Some(t) = &mut e.tree {
                        t.nodes[index].expanded ^= true;
                        e.rows = t.visible();
                        e.cursor = row;
                        e.focus.focus(window, cx);
                        cx.notify();
                    }
                }))))
            .child(mark)
            .when(count >= 24., |d| d.child(Icon::new(kind).size(icon::MD).text_color(p.secondary)))
            .child(div().flex_1().min_w_0().truncate().child(label))
            .child(ty::CAPTION.apply(div()).text_color(p.secondary).child(bytes(n.bytes)))
            .tooltip(move |_, cx| tooltip::text(name.clone(), cx))
            .on_click(cx.listener(move |s, _, window, cx| {
                if let Some(e) = s.entries.iter_mut().find(|e| e.id == id) && let Some(t) = &mut e.tree {
                    e.cursor = row;
                    e.focus.focus(window, cx);
                    t.toggle(index);
                    cx.notify();
                }
            }));
        div().child(line)
    }

    fn item(&self, e: &Entry, p: Palette, animate: bool, cx: &Context<Self>) -> Stateful<Div> {
        let id = e.id;
        let mut block = v_flex().id(("source", id)).track_focus(&e.group).flex_none().gap(space::XS);
        let line = &e.line;
        let mut title = format!("{}  ·  {}", line.number, line.label());
        if let Some(length) = e.length { title.push_str(&format!("  ·  {}", bytes(length))); }
        let mut color = p.secondary;
        let symbol;
        match line.kind {
            Kind::Invalid => {
                title = if is_pt() {
                    format!("Linha {} · Link ou caminho de torrent inválido — {}", line.number, line.source)
                } else {
                    format!("Line {} · Invalid link or torrent path — {}", line.number, line.source)
                };
                color = p.danger;
                symbol = I::CircleAlert;
            }
            Kind::Duplicate => {
                title = if is_pt() {
                    format!("Linha {} · Duplicado ignorado — {}", line.number, line.source)
                } else {
                    format!("Line {} · Duplicate skipped — {}", line.number, line.source)
                };
                symbol = I::Minus;
            }
            Kind::Http => symbol = glyph(Filter::kind(&line.label())),
            _ => { symbol = I::Magnet; color = p.text; }
        }
        let custom = e.folder.is_some() || e.start.is_some();
        block = block.child(ty::CAPTION.apply(h_flex()).gap(space::XS).text_color(color)
            .child(Icon::new(symbol).size(icon::SM))
            .child(div().flex_1().min_w_0().truncate().child(title))
            .when(line.valid() && (self.entries.len() > 1 || custom), |d| d
                .child(button("options", t("Change folder or start for this item"), p).h(rems(1.75)).px(space::XS)
                    .child(t(if custom { "Custom" } else { "Options" }))
                    .child(Icon::new(if e.expanded { I::ChevronDown } else { I::ChevronRight }).size(icon::XS))
                    .on_click(cx.listener(move |s, _, _, cx| {
                        if let Some(e) = s.entries.iter_mut().find(|e| e.id == id) { e.expanded ^= true; cx.notify(); }
                    })))));
        if e.expanded {
            let mut options = h_flex().flex_wrap().gap(space::XS)
                .child(button("location", t("Choose a folder for this item"), p).size(rems(2.))
                    .child(Icon::new(I::FolderOpen).size(icon::MD))
                    .on_click(cx.listener(move |s, _, window, cx| s.browse(false, Some(id), window, cx))));
            for start in [Start::Now, Start::Queue, Start::Paused] {
                options = options.child(control(start.label(), start.label(), p, e.start.unwrap_or(self.start) == start)
                    .on_click(cx.listener(move |s, _, _, cx| {
                        if let Some(e) = s.entries.iter_mut().find(|e| e.id == id) { e.start = Some(start); cx.notify(); }
                    })));
            }
            block = block.child(options.when(custom, |d| d.child(control("reset", t("Reset"), p, false)
                .on_click(cx.listener(move |s, _, _, cx| {
                    if let Some(e) = s.entries.iter_mut().find(|e| e.id == id) {
                        e.folder = None;
                        e.start = None;
                        cx.notify();
                    }
                })))));
        }
        if let Some(dir) = &e.folder {
            let free = e.available.map(|n| if is_pt() { format!("{} livres", bytes(n)) } else { format!("{} free", bytes(n)) })
                .unwrap_or_else(|| t("Free space unknown").into());
            block = block.child(ty::CAPTION.apply(div()).truncate()
                .text_color(if e.available.is_some_and(|n| n < e.size()) { p.danger } else { p.secondary })
                .child(format!("{free} · {}", dir.display())));
        }
        if let Some(message) = &e.error {
            return block.child(h_flex().gap(space::SM)
                .child(div().flex_1().text_color(p.danger).child(message.clone()))
                .child(control("retry", t("Retry"), p, false).on_click(cx.listener(move |s, _, _, cx| {
                    let Some(e) = s.entries.iter_mut().find(|e| e.id == id) else { return };
                    if let (Some(c), Some(gid)) = (&s.client, e.gid.take()) { release(c, gid, s.existing.is_some(), cx); }
                    s.seq += 1;
                    *e = Entry { start: e.start, folder: e.folder.take(), available: e.available,
                        ..Entry::new(s.seq, e.line.clone(), cx) };
                    s.message = None;
                    cx.notify();
                }))));
        }
        if !line.valid() || line.kind == Kind::Http { return block; }
        let Some(tree) = &e.tree else {
            let stripe = div().absolute().top_0().h_full().w(relative(0.3)).rounded_full().bg(p.accent);
            let stripe = if animate {
                stripe.with_animation("searching", Animation::new(motion::TRANSFER_PULSE).repeat().with_easing(ease_in_out),
                    |el, t| el.left(relative(t * 1.3 - 0.3))).into_any_element()
            } else { stripe.left(relative(0.35)).into_any_element() };
            return block.child(ty::CAPTION.apply(div()).text_color(p.secondary)
                .child(t(if e.gid.is_some() && self.ask_files { "Getting the file list… Download now to choose files later." } else { "Getting the file list…" })))
                .child(div().relative().h(px(4.)).rounded_full().overflow_hidden().bg(p.divider).child(stripe));
        };
        if !self.ask_files {
            let suggested_msg = if is_pt() {
                format!("{} de {} arquivos sugeridos · {}", tree.selected, tree.len(), bytes(tree.bytes))
            } else {
                format!("{} of {} files suggested · {}", tree.selected, tree.len(), bytes(tree.bytes))
            };
            return block.child(h_flex().flex_wrap().gap(space::XS)
                .child(ty::CAPTION.apply(div()).text_color(p.secondary)
                    .child(suggested_msg))
                .child(control("pick", t("Choose files"), p, false).on_click(cx.listener(|s, _, _, cx| {
                    s.ask_files = true;
                    cx.notify();
                }))));
        }
        let mut picks = h_flex().flex_wrap().gap(space::XXS);
        for (word_en, pick) in [("Suggested", Pick::Suggested), ("Only videos", Pick::Videos), ("All", Pick::All), ("None", Pick::None)] {
            picks = picks.child(control(word_en, t(word_en), p, false).on_click(cx.listener(move |s, _, _, cx| {
                if let Some(e) = s.entries.iter_mut().find(|e| e.id == id) && let Some(t) = &mut e.tree {
                    t.pick(pick);
                    cx.notify();
                }
            })));
        }
        let list = uniform_list(("tree", id), e.rows.len(), cx.processor(move |s, range: std::ops::Range<usize>, window, cx| {
            range.map(|i| s.tree_row(id, i, p, window, cx)).collect::<Vec<_>>()
        })).track_scroll(&e.scroll).size_full();
        let files_count = if is_pt() {
            format!("{} de {} arquivos · {}", tree.selected, tree.len(), bytes(tree.bytes))
        } else {
            format!("{} of {} files · {}", tree.selected, tree.len(), bytes(tree.bytes))
        };
        block.child(picks)
            .child(v_flex().id("files").relative().role(Role::List).aria_label(t("Torrent files")).track_focus(&e.focus)
                .h(rems(e.rows.len().min(6) as f32 * 1.875 + 0.3)).bg(p.content)
                .border(px(2.)).rounded(radius::SMALL).border_color(p.border).focus_visible(|s| s.border_color(p.accent))
                .child(list).child(Scrollbar::list("scroll", &e.scroll, ScrollbarMode::Hover)))
            .child(ty::CAPTION.apply(div()).text_color(if tree.selected == 0 { p.danger } else { p.secondary })
                .child(files_count))
    }
}

impl Render for Sheet {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(owner) = self.owner.upgrade() else { return div().into_any_element() };
        let v = owner.read(cx);
        let p = v.look.palette;
        let animate = v.look.animations && !cx.reduce_motion();
        let offline = v.offline.is_some();
        let loading = v.loading;
        let existing = self.existing.is_some();
        let enabled = self.can_submit(cx);
        let title = t(if existing { "Choose files" } else { "Add downloads" });
        let size = window.viewport_size();
        let inset = px(12.) + window.client_inset().unwrap_or_default();
        let width = (size.width - inset * 2.).min(rems(35.).to_pixels(window.rem_size()));
        let height = size.height - inset * 2.;
        let compact = width < rems(26.).to_pixels(window.rem_size());
        let pad = if compact { space::SM } else { space::LG };
        let invalid = self.entries.iter().any(|e| e.line.kind == Kind::Invalid);
        let link_border = if self.links.focus_handle(cx).is_focused(window) { p.accent } else if invalid { p.danger } else { p.border };
        let links = v_flex().flex_none().gap(space::XS).when(!existing, |d| d
            .child(h_flex().flex_wrap().gap(space::XS).justify_between()
                .child(ty::LABEL.apply(div()).child(t("Links, one per line")))
                .child(control("browse", t("Open .torrent"), p, false).track_focus(&self.browse_focus)
                    .on_click(cx.listener(|s, _, window, cx| s.browse(true, None, window, cx)))))
            .child(div().rounded(radius::SMALL).border(BORDER).border_color(link_border)
                .child(Textarea::dialog(&self.links, |_, _, _, _| {}, p.content, Some(link_border)))));
        let mut fields = v_flex().gap(space::SM).child(links);
        for e in &self.entries { fields = fields.child(self.item(e, p, animate, cx)); }
        let total = self.entries.iter().fold(0u64, |n, e| n.saturating_add(e.size()));
        let shared = self.entries.iter().filter(|e| e.folder.is_none()).fold(0u64, |n, e| n.saturating_add(e.size()));
        let short = self.free.is_some_and(|free| shared > free);
        let free = match self.free {
            Some(n) if short => if is_pt() { format!("Espaço insuficiente · {} livres", bytes(n)) } else { format!("Not enough space · {} free", bytes(n)) },
            Some(n) => if is_pt() { format!("{} livres", bytes(n)) } else { format!("{} free", bytes(n)) },
            None if self.checking_disk => t("Checking space…").into(),
            None => t("Free space unavailable").into(),
        };
        let directory = self.folder.read(cx).value();
        let absolute = std::path::Path::new(directory.as_str()).is_absolute();
        fields = fields.child(v_flex().flex_none().gap(space::XS).border_t(BORDER).border_color(p.divider).pt(space::SM)
            .child(h_flex().flex_wrap().gap(space::XS).justify_between()
                .child(ty::LABEL.apply(div()).child(t("Save to")))
                .child(ty::CAPTION.apply(div()).text_color(if short { p.danger } else { p.secondary }).child(free)))
            .when_else(existing, |d| d.child(div().truncate().child(directory)), |d| d
                .child(h_flex().gap(space::XS)
                    .child(div().min_w_0().flex_1().child(Input::new(&self.folder, |_, _, _, _| {}).appearance(false)
                        .rounded(radius::SMALL).bg(p.content).h(rems(2.)).border(px(2.))
                        .border_color(if self.folder.focus_handle(cx).is_focused(window) { p.accent } else { p.border })))
                    .child(button("folder", t("Choose folder"), p).size(rems(2.)).child(Icon::new(I::FolderOpen).size(icon::MD))
                        .on_click(cx.listener(|s, _, window, cx| s.browse(false, None, window, cx)))))
                .when(!absolute, |d| d.child(ty::CAPTION.apply(div()).text_color(p.danger).child(t("Enter a full folder path."))))
                .child(h_flex().child(button("kind", t("Use subfolders by file type"), p).h(rems(2.)).aria_selected(self.by_kind)
                    .child(Icon::new(if self.by_kind { I::SquareCheck } else { I::Square }).size(icon::MD))
                    .child(t("Group by file type"))
                    .on_click(cx.listener(|s, _, _, cx| { s.by_kind ^= true; cx.notify(); }))))));
        let mut when = h_flex().flex_wrap().gap(space::XS);
        for start in [Start::Now, Start::Queue, Start::Paused] {
            let word = start.label();
            if existing && self.start != start { continue; }
            when = when.child(control(word, word, p, self.start == start).aria_selected(self.start == start)
                .on_click(cx.listener(move |s, _, _, cx| { s.start = start; cx.notify(); })));
        }
        fields = fields.child(when.flex_none()).when(self.start == Start::Queue, |d| d.child(
            ty::CAPTION.apply(div()).text_color(p.secondary).child(t(if self.limited {
                "Starts when a slot opens. Watching starts immediately."
            } else { "The queue is unlimited. Downloads can start immediately." }))));
        let intro = rf_ui::motion::fade(0., 1., self.opened.elapsed(), motion::STANDARD, animate);
        if intro < 1. { window.request_animation_frame(); }
        let count = self.entries.iter().filter(|e| e.line.valid()).count();
        let mut summary = if count == 1 { t("1 item").to_owned() }
            else if is_pt() { format!("{count} itens") }
            else { format!("{count} items") };
        if total > 0 { summary.push_str(&format!(" · {}", bytes(total))); }
        let card = tokens::raised(v_flex()).w(width).max_h(height).py(pad).gap(space::SM).bg(p.card).border_color(p.border)
            .child(h_flex().px(pad).flex_none().gap(space::SM)
                .child(ty::TITLE.apply(div()).flex_1().truncate().child(title))
                .child(button("close", t("Close · Esc"), p).track_focus(&self.first).size(rems(2.))
                    .child(Icon::new(I::X).size(icon::MD)).on_click(cx.listener(|s, _, window, cx| s.close(window, cx)))))
            .child(v_flex().relative().min_h_0()
                .child(fields.id("fields").min_h_0().px(pad).overflow_y_scroll().restrict_scroll_to_axis().track_scroll(&self.scroll))
                .child(Scrollbar::vertical("sheet-scroll", &self.scroll, ScrollbarMode::Hover)))
            .when(loading, |d| d.child(div().px(pad).text_color(p.secondary).child(t("Connecting to engine…"))))
            .when(offline, |d| d.child(h_flex().px(pad).gap(space::SM)
                .child(div().flex_1().text_color(p.danger).child(t("Engine offline")))
                .child(control("connect", t("Retry"), p, false).on_click(cx.listener(|s, _, _, cx| {
                    let _ = s.owner.update(cx, |v, cx| v.connect(cx));
                })))))
            .children(self.message.clone().map(|msg| ty::CAPTION.apply(div()).px(pad).text_color(p.danger).child(msg)))
            .when(enabled && self.watch_target().is_some(), |d| d.child(h_flex().px(pad).justify_end()
                .child(control("watch", t("Download and watch"), p, false)
                    .on_click(cx.listener(|s, _, window, cx| s.submit_with_player(true, window, cx))))))
            .child(h_flex().flex_none().gap(space::XS).px(pad).pt(space::XS).justify_end()
                .when(!compact && count > 0, |d| d.child(ty::CAPTION.apply(div()).flex_1().truncate().text_color(p.secondary).child(summary)))
                .child(control("cancel", t("Cancel"), p, false).on_click(cx.listener(|s, _, window, cx| s.close(window, cx))))
                .child(button("submit", t("Download · Ctrl+Enter"), p).track_focus(&self.submit_focus).h(rems(2.)).px(space::SM)
                    .bg(p.accent).text_color(p.accent_text).focus_visible(|s| s.border_color(p.text))
                    .hover(|s| s.bg(p.accent.opacity(0.9))).active(|s| s.bg(p.accent.opacity(0.8)))
                    .when(!enabled, |d| d.opacity(0.5).cursor_default())
                    .child(t(if self.busy { "Adding…" } else { "Download" }))
                    .on_click(cx.listener(|s, _, window, cx| s.submit(window, cx)))));
        v_flex().id("add-dialog").absolute().inset_0().occlude().items_center().justify_center()
            .role(Role::AlertDialog).aria_label(title).bg(dialog::VEIL).opacity(intro)
            .track_focus(&self.scope).tab_group().key_context("RfDialog")
            .on_action(cx.listener(|s, _: &NextField, window, cx| s.tab(false, window, cx)))
            .on_action(cx.listener(|s, _: &PreviousField, window, cx| s.tab(true, window, cx)))
            .on_key_down(cx.listener(Self::key))
            .on_any_mouse_down(|_, window, cx| { window.prevent_default(); cx.stop_propagation(); })
            .child(card)
            .when(self.busy, |d| d.child(div().absolute().inset_0().occlude()))
            .into_any_element()
    }
}
