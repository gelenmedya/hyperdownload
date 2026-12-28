use gpui::*;
use rf_ui::{FluentBuilder as _, Icon, IconName as I, h_flex, v_flex, tooltip};
use rf_ui::scrollbar::{Scrollbar, ScrollbarMode};
use rf_ui::tokens::{BORDER, icon, radius, space, typography as ty};

use super::{Pane, view::meter};
use crate::add::view::middle;
use crate::downloads::Downloads;
use crate::model::{Filter, bytes};
use crate::tree::{Check, File, Pick};
use crate::view::{button, glyph};

fn playback(file: &File, main: Option<usize>) -> Option<(&'static str, usize, Option<usize>)> {
    match file.kind.as_str() {
        "video" | "audio" => Some((hd_i18n::tr("Play"), file.index, None)),
        "subtitle" => Some((hd_i18n::tr("Use as subtitles"), main?, Some(file.index))),
        _ => None,
    }
}

impl Downloads {
    pub(super) fn play_file(&mut self, i: usize, cx: &mut Context<Self>) {
        let (Some(pane), Some(client)) = (&mut self.pane, self.client.clone()) else { return };
        if pane.launching { return; }
        let Some(file) = pane.tree.as_ref().and_then(|t| t.file(i)) else { return };
        let Some(row) = self.state.rows.iter().find(|r| r.gid == pane.gid) else { return };
        let Some((_, index, subtitle)) = playback(file, row.main_file) else { return };
        let gid = pane.gid.clone();
        let focus = pane.focus.clone();
        pane.launching = true;
        pane.message = Some(hd_i18n::tr("Opening player…").into());
        cx.spawn(async move |this, cx| {
            let result = cx.background_spawn(async move { client.watch(&gid, index, subtitle) }).await;
            let _ = this.update(cx, |v, cx| {
                if let Some(pane) = &mut v.pane && pane.focus == focus {
                    pane.launching = false;
                    if pane.tab == super::Tab::Files { pane.message = result.err(); }
                    cx.notify();
                }
            });
        }).detach();
        cx.notify();
    }

    fn file_row(&self, row: usize, window: &Window, cx: &Context<Self>) -> Div {
        let Some(pane) = &self.pane else { return div() };
        let Some(tree) = &pane.tree else { return div() };
        let Some(&i) = pane.visible.get(row) else { return div() };
        let n = &tree.nodes[i];
        let file = tree.file(i);
        let main = self.state.rows.iter().find(|r| r.gid == pane.gid).and_then(|r| r.main_file);
        let p = self.look.palette;
        let state = n.check();
        let status = match state { Check::All => hd_i18n::tr("Included"), Check::Some => hd_i18n::tr("Partly included"), Check::None => hd_i18n::tr("Skipped") };
        let full = file.map_or_else(|| n.label.clone(), |f| f.path.clone());
        let fraction = file.map_or(0., |f| f.done as f32 / n.bytes.max(1) as f32).min(1.);
        let detail = if n.folder { format!("{status} · {}", bytes(n.bytes)) }
            else { format!("{status} · {:.0}% · {}", fraction * 100., bytes(n.bytes)) };
        let kind = if n.folder {
            if n.expanded { I::ChevronDown } else { I::ChevronRight }
        } else {
            match file.map(|f| f.kind.as_str()) {
                Some("video") => I::FileVideoCamera, Some("audio") => I::FileMusic,
                Some("subtitle") => I::FileText, _ => glyph(Filter::kind(&n.label)),
            }
        };
        let mark = h_flex().size(rems(0.95)).flex_none().justify_center().rounded(px(3.)).border(BORDER)
            .border_color(if state == Check::None { p.secondary } else { p.accent })
            .when(state != Check::None, |d| d.bg(p.accent)
                .child(Icon::new(if state == Check::All { I::Check } else { I::Minus }).size(icon::XS).text_color(p.accent_text)));
        let width = (f32::from(window.viewport_size().width) / self.look.rem)
            .min(if self.wide_detail { 28. } else { 22. });
        let label = middle(&n.label, ((width - 10. - 0.55 * n.depth.min(4) as f32) * 1.8).max(6.) as usize);
        let line = h_flex().gap(space::XS).pl(rems(0.55 * n.depth.min(4) as f32))
            .child(h_flex().id("branch").size(rems(1.25)).flex_none().justify_center()
                .child(Icon::new(kind).size(icon::MD).text_color(p.secondary))
                .when(n.folder, |d| d.on_click(cx.listener(move |v, _, window, cx| {
                    cx.stop_propagation();
                    if let Some(pane) = &mut v.pane && let Some(t) = &mut pane.tree {
                        t.nodes[i].expanded ^= true;
                        pane.visible = t.visible();
                        pane.cursor = row;
                        pane.focus.focus(window, cx);
                        cx.notify();
                    }
                }))))
            .child(mark).child(div().min_w_0().flex_1().truncate().child(label))
            .child(ty::CAPTION.apply(div()).flex_none().text_color(p.secondary).child(bytes(n.bytes)));
        let mut bottom = ty::CAPTION.apply(h_flex()).h(rems(1.625)).pl(space::MD).gap(space::SM).text_color(p.secondary);
        if let Some(f) = file {
            bottom = bottom.child(div().flex_1().child(meter(fraction, p)))
                .child(format!("{:.0}%", fraction * 100.));
            if let Some((label, ..)) = playback(f, main) {
                bottom = bottom.child(button("play", format!("{label} · Enter"), p).tab_stop(false)
                    .h(rems(1.625)).px(space::XS).text_color(p.accent).child(label)
                    .on_click(cx.listener(move |v, _, _, cx| {
                        cx.stop_propagation();
                        v.play_file(i, cx);
                    })));
            }
        } else {
            bottom = bottom.child(status);
        }
        let tip = format!("{full}\n{detail}");
        let item = v_flex().id(("detail-file", i)).role(Role::ListItem).aria_label(tip.clone())
            .aria_selected(state == Check::All).cursor_pointer().rounded(radius::SMALL)
            .border(px(2.)).border_color(transparent_black()).justify_center().px(space::XS).size_full()
            .when(pane.cursor == row && pane.focus.is_focused(window), |d| d.bg(p.selection).border_color(p.accent))
            .hover(|s| s.bg(p.hover)).tooltip(move |_, cx| tooltip::text(tip.clone(), cx))
            .child(line).child(bottom)
            .on_click(cx.listener(move |v, _, window, cx| {
                if let Some(pane) = &mut v.pane && !pane.saving && let Some(tree) = &mut pane.tree {
                    pane.cursor = row;
                    pane.focus.focus(window, cx);
                    pane.message = None;
                    tree.toggle(i);
                    cx.notify();
                }
            }));
        div().h(rems(3.625)).px(space::XS).child(item)
    }

    pub(super) fn files(&self, pane: &Pane, window: &Window, cx: &Context<Self>) -> Div {
        let p = self.look.palette;
        let Some(tree) = &pane.tree else {
            return div().track_focus(&pane.focus).p(space::MD).text_color(p.secondary).child(hd_i18n::tr("Loading files…"));
        };
        let mut picks = ty::CAPTION.apply(h_flex()).px(space::XS).gap(space::XXS).flex_none().flex_wrap();
        for (label, pick) in [(hd_i18n::tr("Suggested"), Pick::Suggested), (hd_i18n::tr("Only videos"), Pick::Videos),
            (hd_i18n::tr("All"), Pick::All), (hd_i18n::tr("None"), Pick::None)] {
            picks = picks.child(button(label, label, p).px(space::XS).h(rems(1.75)).child(label)
                .on_click(cx.listener(move |v, _, _, cx| {
                    if let Some(pane) = &mut v.pane && !pane.saving && let Some(t) = &mut pane.tree {
                        t.pick(pick);
                        pane.message = None;
                        cx.notify();
                    }
                })));
        }
        let list = uniform_list("detail-tree", pane.visible.len(),
            cx.processor(|v, range: std::ops::Range<usize>, window, cx| {
                range.map(|i| v.file_row(i, window, cx)).collect::<Vec<_>>()
            })).track_scroll(&pane.file_scroll).size_full();
        let enabled = !pane.saving && tree.selected > 0 && tree.changed();
        let tight = f32::from(window.viewport_size().height) < self.look.rem * 16.;
        let summary = if tight && let Some(msg) = &pane.message { msg.clone() }
            else if tree.selected == 0 { hd_i18n::tr("Choose at least one file").into() }
            else { format!("{} of {} files · {}", tree.selected, tree.len(), bytes(tree.bytes)) };
        let tall = f32::from(window.viewport_size().height) > self.look.rem * 19.;
        v_flex().min_h_0().flex_1().child(picks)
            .child(v_flex().id("detail-files").role(Role::List).aria_label(hd_i18n::tr("Files · Space to include or skip · Enter to play"))
                .track_focus(&pane.focus).relative().flex_1().min_h_0().overflow_hidden()
                .child(list).child(Scrollbar::list("file-scroll", &pane.file_scroll, ScrollbarMode::Hover)))
            .child(ty::CAPTION.apply(h_flex()).flex_none().border_t(BORDER).border_color(p.divider)
                .gap(space::XS).px(space::SM).py(space::XXS)
                .child(v_flex().flex_1().min_w_0().text_color(if tree.selected == 0 { p.danger } else { p.secondary })
                    .child(div().id("file-summary").truncate().child(summary.clone())
                        .tooltip(move |_, cx| tooltip::text(summary.clone(), cx)))
                    .when(tall, |d| d.children(self.state.disk.clone().map(|disk| div().truncate().child(disk)))))
                .child(button("apply-files", hd_i18n::tr("Apply selection · Ctrl+Enter"), p).px(space::SM).h(rems(1.875))
                    .aria_disabled(!enabled)
                    .when_else(enabled, |d| d.bg(p.accent).text_color(p.accent_text)
                        .focus_visible(|s| s.border_color(p.text)).hover(|s| s.bg(p.accent.opacity(0.9))),
                        |d| d.text_color(p.secondary).cursor_default())
                    .child(if pane.saving { hd_i18n::tr("Saving…") } else { hd_i18n::tr("Apply") })
                    .on_click(cx.listener(|v, _, _, cx| v.apply_files(cx)))))
    }
}

#[cfg(test)]
mod tests {
    use super::playback;
    use serde_json::json;

    #[test]
    fn play_and_subtitle_actions_use_rpc_indices_after_path_sorting() {
        let t = crate::tree::Tree::parse(&json!({"suggested":["1"],"files":[
            {"index":"1","path":"z.mkv","kind":"video","length":"50"},
            {"index":"2","path":"a.srt","kind":"subtitle","length":"1"},
            {"index":"3","path":"b.mp3","kind":"audio","length":"4"}
        ]})).unwrap();
        assert_eq!(playback(t.file(0).unwrap(), Some(1)), Some((if hd_i18n::language() == hd_i18n::Language::Russian { "Использовать как субтитры" } else { "Use as subtitles" }, 1, Some(2))));
        assert_eq!(playback(t.file(0).unwrap(), None), None);
        assert_eq!(playback(t.file(1).unwrap(), Some(1)), Some((if hd_i18n::language() == hd_i18n::Language::Russian { "Воспроизвести" } else { "Play" }, 3, None)));
        assert_eq!(playback(t.file(2).unwrap(), Some(1)), Some((if hd_i18n::language() == hd_i18n::Language::Russian { "Воспроизвести" } else { "Play" }, 1, None)));
    }
}
