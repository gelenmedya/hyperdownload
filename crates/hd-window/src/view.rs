use gpui::*;
use rf_ui::{FluentBuilder as _, Icon, IconName as I, h_flex, v_flex, tooltip};
use rf_ui::input::Input;
use rf_ui::scrollbar::{self, Scrollbar, ScrollbarMode};
use rf_ui::title_bar::{Labels, Surface, TitleBar};
use rf_ui::tokens::{self, BORDER, caption, icon, radius, space, typography as ty};

use crate::bars;
use crate::downloads::{Downloads, Remove};
use crate::launch::Page;
use crate::look::Palette;
use crate::model::{Filter, KINDS, STATES, Sort, bytes};

pub fn glyph(filter: Filter) -> I {
    match filter {
        Filter::All => I::Layers, Filter::Downloading => I::Download, Filter::Queued => I::Clock,
        Filter::Seeding => I::Upload, Filter::Paused => I::Pause, Filter::Finished => I::CircleCheck,
        Filter::Failed => I::CircleAlert, Filter::Music => I::FileMusic, Filter::Videos => I::FileVideoCamera,
        Filter::Archives => I::FileArchive, Filter::Programs => I::AppWindow, Filter::Documents => I::FileText,
        Filter::Other => I::File,
    }
}

pub fn button(id: impl Into<ElementId>, label: impl Into<SharedString>, p: Palette) -> Stateful<Div> {
    let label = label.into();
    h_flex().id(id).role(Role::Button).aria_label(label.clone()).focusable().tab_stop(true)
        .flex_shrink_0().justify_center().gap(space::XS).rounded(radius::SMALL)
        .border(px(2.)).border_color(transparent_black()).cursor_pointer()
        .hover(|s| s.bg(p.hover)).active(|s| s.bg(p.pressed))
        .focus_visible(|s| s.border_color(p.accent))
        .tooltip(move |_, cx| tooltip::text(label.clone(), cx))
}

fn action(icon: I, label: &'static str, p: Palette) -> Stateful<Div> {
    button(label, label, p).size(rems(1.875)).child(Icon::new(icon).size(tokens::icon::MD).text_color(p.secondary))
}

impl Downloads {
    fn title(&self, width: f32, window: &Window, cx: &Context<Self>) -> TitleBar {
        let p = self.look.palette;
        let scale = self.look.rem / 16.;
        let content = if self.page == Page::Settings {
            h_flex().w_full().gap(space::MD)
                .child(action(I::ArrowLeft, "Back to downloads · Esc", p).occlude().track_focus(&self.focus)
                    .on_click(cx.listener(|v, _, window, cx| v.navigate(Page::Downloads, window, cx))))
                .child(ty::LABEL.apply(div()).truncate().child("hyperdownload"))
        } else {
            self.downloads_title(width, window, cx)
        };
        TitleBar {
            height: caption::HEIGHT.max(px(46. * scale)),
            surface: Surface::Window { background: transparent_black(), text: p.text, hover: p.hover, pressed: p.pressed },
            labels: Labels { minimize: "Minimize", maximize: "Maximize", restore: "Restore", close: "Close" },
            content: content.into_any_element(),
        }
    }

    fn downloads_title(&self, width: f32, window: &Window, cx: &Context<Self>) -> Div {
        let p = self.look.palette;
        let scale = self.look.rem / 16.;
        let focused = self.search.focus_handle(cx).is_focused(window);
        let compact_name = (self.pane.is_some() && f32::from(window.viewport_size().height) < self.look.rem * 16. && !focused)
            .then(|| self.state.rows.iter().find(|r| Some(&r.gid) == self.cursor.as_ref())).flatten();
        let field = Input::new(&self.search, |_, _, _, _| {}).appearance(false)
            .prefix(Icon::new(I::Search).size(icon::MD).text_color(p.secondary))
            .clear_button("Clear search").rounded(radius::SMALL).bg(p.card)
            .h(rems(2.)).py(px(2.)).border(px(2.)).border_color(if focused { p.accent } else { p.border });
        let field = if width >= 850. * scale && !focused && self.search.read(cx).value().is_empty() {
            field.suffix(ty::CAPTION.apply(div()).whitespace_nowrap().text_color(p.secondary).child("Ctrl+F"))
        } else { field };
        h_flex().w_full().min_w_0().gap(space::MD).pr(space::MD)
            .child(img(self.logo.clone()).size(rems(1.5)).flex_shrink_0())
            .when(width > 510. * scale && compact_name.is_none(), |d| d.child(ty::LABEL.apply(div()).child("hyperdownload")))
            .children(compact_name.map(|r| ty::LABEL.apply(div()).flex_1().min_w_0().truncate().child(r.name.clone())))
            .when(compact_name.is_none(), |d| d.child(h_flex().flex_1().min_w_0().justify_center()
                .child(div().id("search-box").occlude().w_full().max_w(rems(23.)).min_w_0()
                    .on_action(|_: &rf_ui::input::NextField, window, cx| window.focus_next(cx))
                    .on_action(|_: &rf_ui::input::PreviousField, window, cx| window.focus_prev(cx))
                    .tooltip(|_, cx| tooltip::label("Search by name, host or folder  ·  Ctrl+F", cx))
                    .child(field))))
            .when(width >= 675. * scale, |d| d.child(self.rates()))
            .when(self.client.is_some(), |d| d.child(self.slow_button("slow-title", false, cx)))
            .child(action(I::Settings, "Settings · Ctrl+,", p).occlude()
                .on_click(cx.listener(|v, _, window, cx| v.navigate(Page::Settings, window, cx))))
    }

    fn rates(&self) -> Div {
        let p = self.look.palette;
        let rate = |icon, n, ink: Hsla| h_flex().gap(space::XS).flex_shrink_0().text_color(ink)
            .child(Icon::new(icon).size(tokens::icon::SM).text_color(ink))
            .child(div().min_w(rems(4.5)).child(format!("{}/s", bytes(n))));
        ty::CAPTION.apply(h_flex()).gap(space::SM).whitespace_nowrap()
            .child(rate(I::ArrowDown, self.state.down, if self.state.down > 0 { bars::ember() } else { p.secondary }))
            .child(rate(I::ArrowUp, self.state.up, p.secondary))
    }

    fn kind_label(&self, f: Filter) -> String {
        if KINDS.contains(&f) {
            let rules = crate::model::folders::SortRules::from_json(self.state.options.get("hd-sort-rules"));
            rules.name_of(f.label()).map(str::to_owned).unwrap_or_else(|| f.label().to_owned())
        } else {
            f.label().to_owned()
        }
    }

    fn sidebar(&self, compact: bool, cx: &Context<Self>) -> Div {
        let p = self.look.palette;
        let mut filters = v_flex().id("filters").flex_1().min_h_0().overflow_y_scroll()
            .track_scroll(&self.sidebar_scroll).gap(space::XXS).p(space::SM);
        for (ix, f) in STATES.into_iter().chain(KINDS).enumerate() {
            let count = self.state.rows.iter().filter(|r| r.matches(f)).count();
            let selected = self.filter == f;
            if f == Filter::Videos {
                filters = filters.child(div().h(BORDER).flex_shrink_0().mx(space::XS).my(space::SM).bg(p.divider))
                    .when(!compact, |d| d.child(ty::CAPTION.apply(div()).px(space::SM).pb(space::XS)
                        .text_color(p.secondary).child("File types")));
            }
            if count == 0 && !selected && ix > 0 && ix < STATES.len() { continue; }
            let name = self.kind_label(f);
            let mut label = format!("{name} · {count}");
            if ix < STATES.len() { label.push_str(&format!("   Ctrl+{}", ix + 1)); }
            filters = filters.child(button(("filter", ix), label, p).aria_selected(selected)
                .w_full().h(rems(2.125)).relative()
                .when(selected, |d| d.bg(p.selection).child(div().absolute().left_0().w(px(2.)).h(rems(1.)).rounded_full().bg(p.accent)))
                .when(!compact, |d| d.px(space::SM).gap(space::SM).justify_start())
                .child(Icon::new(glyph(f)).size(icon::MD).text_color(if selected { p.accent } else { p.secondary }))
                .when(!compact, |d| d.child(div().flex_1().min_w_0().truncate().child(name.clone()))
                    .child(ty::CAPTION.apply(div()).text_color(p.secondary).child(count.to_string())))
                .on_click(cx.listener(move |v, _, window, cx| {
                    v.set_filter(f, cx);
                    v.focus.focus(window, cx);
                })));
        }
        v_flex().h_full().flex_shrink_0().bg(p.sidebar).border_r(BORDER).border_color(p.divider)
            .w(if compact { rems(3.5) } else { rems(12.5) })
            .child(button("add", "Add downloads · Ctrl+N", p).mx(space::SM).mt(space::MD).mb(space::XS)
                .h(rems(2.125)).bg(p.accent).text_color(p.accent_text)
                .hover(|s| s.bg(p.accent.opacity(0.9))).active(|s| s.bg(p.accent.opacity(0.8)))
                .focus_visible(|s| s.border_color(p.text)).child(Icon::new(I::Plus).size(icon::MD))
                .when(!compact, |d| d.px(space::SM).child("Add").child(div().flex_1())
                    .child(ty::CAPTION.apply(div()).child("Ctrl+N")))
                .on_click(cx.listener(|v, _, window, cx| v.add(crate::add::clipboard(cx).unwrap_or_default(), window, cx))))
            .child(v_flex().relative().min_h_0().flex_1().child(filters)
                .child(Scrollbar::vertical("filter-scroll", &self.sidebar_scroll, ScrollbarMode::Hover)))
            .when(!compact, |d| d.children(self.state.disk.as_ref().map(|label|
                ty::CAPTION.apply(h_flex()).gap(space::SM).p(space::MD).text_color(p.secondary)
                    .border_t(BORDER).border_color(p.divider).child(Icon::new(I::HardDrive).size(icon::MD))
                    .child(div().truncate().child(label.clone())))))
    }

    fn toolbar(&self, cx: &Context<Self>) -> Stateful<Div> {
        let p = self.look.palette;
        let label = if self.selected.len() > 1 { format!("{} selected", self.selected.len()) }
            else if self.filter == Filter::All { format!("Downloads · {}", self.visible.len()) }
            else { format!("{} · {}", self.kind_label(self.filter), self.visible.len()) };
        h_flex().id("toolbar").flex_shrink_0().px(space::LG).h(rems(3.25)).gap(space::SM)
            .border_b(BORDER).border_color(p.divider)
            .child(ty::LABEL.apply(div()).min_w_0().flex_1().truncate().child(label))
            .when(self.busy, |d| d.child(ty::CAPTION.apply(div()).text_color(p.secondary).child("Updating…")))
            .when(!self.visible.is_empty(), |d| d.child(button("sort", "Sort downloads", p)
                .px(space::SM).h(rems(2.)).text_color(p.secondary)
                .child(Icon::new(I::ArrowDownWideNarrow).size(icon::SM))
                .child(self.sort().label()).child(Icon::new(I::ChevronDown).size(icon::XS))
                .on_click(cx.listener(|v, _, window, cx| {
                    v.sort_open = true;
                    v.sort_focus.focus(window, cx);
                    cx.notify();
                }))))
    }

    fn sorts(&self, window: &Window, cx: &Context<Self>) -> Stateful<Div> {
        let p = self.look.palette;
        let mut menu = tokens::raised(v_flex()).id("sort-menu").absolute().right(space::LG).top(rems(2.75))
            .occlude().w(rems(11.)).p(space::XS).bg(p.card).border_color(p.border)
            .max_h((window.viewport_size().height - px(9. * self.look.rem)).max(px(100.))).overflow_y_scroll()
            .on_mouse_down_out(cx.listener(|v, _, _, cx| { v.sort_open = false; cx.notify(); }));
        for order in [Sort::Default, Sort::Name, Sort::Size, Sort::Progress, Sort::Speed] {
            menu = menu.child(button(order.label(), order.label(), p).justify_start().px(space::SM).h(rems(2.))
                .child(div().flex_1().child(order.label()))
                .when(self.sort() == order, |d| d.track_focus(&self.sort_focus)
                    .child(Icon::new(I::Check).size(icon::MD).text_color(p.accent)))
                .on_click(cx.listener(move |v, _, window, cx| {
                    v.set_sort(order, cx);
                    v.focus.focus(window, cx);
                })));
        }
        menu
    }

    fn heading(&self, group: Filter, cx: &Context<Self>) -> Div {
        let p = self.look.palette;
        let mut count = 0;
        let mut total = 0u64;
        let mut clearable = false;
        let mut retryable = false;
        for row in self.visible.iter().map(|i| &self.state.rows[*i]).filter(|r| r.group() == group) {
            count += 1;
            total = total.saturating_add(row.total);
            clearable |= row.state == Filter::Finished;
            retryable |= row.state == Filter::Failed && row.toggle().is_some();
        }
        let mut text = format!("{} · {count}", group.label());
        if group == Filter::Finished && total > 0 { text.push_str(&format!(" · {}", bytes(total))); }
        ty::CAPTION.apply(h_flex()).h(rems(2.5)).px(space::SM).gap(space::SM).text_color(p.secondary)
            .child(div().truncate().child(text)).child(div().h(BORDER).flex_1().bg(p.divider))
            .when(clearable, |d| d.child(button("clear", "Remove finished entries and keep files", p)
                .h(rems(1.75)).px(space::XS).child("Clear list")
                .on_click(cx.listener(|v, _, window, cx| v.confirm(Remove::Finished, window, cx)))))
            .when(retryable, |d| d.child(button("retry-all", "Retry failed downloads", p)
                .h(rems(1.75)).px(space::XS).child("Retry all")
                .on_click(cx.listener(|v, _, _, cx| v.retry_failed(cx)))))
    }

    fn section_heading(&self, finished: bool, cx: &Context<Self>) -> Div {
        let p = self.look.palette;
        let mut count = 0;
        let mut total = 0u64;
        let mut clearable = false;
        let mut retryable = false;
        for row in self.visible.iter().map(|i| &self.state.rows[*i])
            .filter(|r| (r.group() == Filter::Finished) == finished) {
            count += 1;
            total = total.saturating_add(row.total);
            clearable |= row.state == Filter::Finished;
            retryable |= row.state == Filter::Failed && row.toggle().is_some();
        }
        let label = if finished { "Finished" } else { "Downloading" };
        let mut text = format!("{label} · {count}");
        if finished && total > 0 { text.push_str(&format!(" · {}", bytes(total))); }
        ty::CAPTION.apply(h_flex()).h(rems(2.5)).px(space::SM).gap(space::SM).text_color(p.secondary)
            .child(div().truncate().child(text)).child(div().h(BORDER).flex_1().bg(p.divider))
            .when(clearable, |d| d.child(button("clear", "Remove finished entries and keep files", p)
                .h(rems(1.75)).px(space::XS).child("Clear list")
                .on_click(cx.listener(|v, _, window, cx| v.confirm(Remove::Finished, window, cx)))))
            .when(retryable, |d| d.child(button("retry-all", "Retry failed downloads", p)
                .h(rems(1.75)).px(space::XS).child("Retry all")
                .on_click(cx.listener(|v, _, _, cx| v.retry_failed(cx)))))
    }

    fn row(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let p = self.look.palette;
        let r = &self.state.rows[self.visible[ix]];
        let finished = r.group() == Filter::Finished;
        let first = ix == 0 || (self.state.rows[self.visible[ix - 1]].group() == Filter::Finished) != finished;
        let sections = self.filter == Filter::All || KINDS.contains(&self.filter);
        let header = if sections && finished && first {
            Some(self.section_heading(true, cx))
        } else if matches!(self.filter, Filter::Finished | Filter::Failed) && ix == 0 {
            Some(self.heading(r.group(), cx))
        } else {
            None
        };
        let selected = self.selected.contains(&r.gid);
        let cursor = self.cursor.as_ref() == Some(&r.gid) && self.focus.is_focused(window);
        let caption = r.caption();
        let tint = if r.state == Filter::Failed { p.danger } else { p.secondary };
        let tip = format!("{}\n{caption}", if r.raw.is_empty() { &r.name } else { &r.raw });
        let tip = if r.position.is_some() { format!("{tip}\nDrag to reorder · Alt+↑ / Alt+↓") } else { tip };
        let kind = if r.raw.to_lowercase().ends_with(".iso") { I::Disc3 }
            else if r.torrent && r.kind == Filter::Other { I::Magnet } else { glyph(r.kind) };
        let mut actions = h_flex().gap(space::XXS).flex_shrink_0();
        if r.choice {
            actions = actions.child(action(I::FolderTree, "Choose files · Enter", p)
                .on_click(cx.listener(move |v, _, window, cx| {
                    cx.stop_propagation();
                    v.activate_row(ix, window, cx);
                })));
        }
        if let Some(file) = r.main_file && !r.choice {
            let gid = r.gid.clone();
            let narrow = f32::from(window.viewport_size().width) < self.look.rem * 28.;
            actions = actions.child(button("watch", "Watch · Enter", p).h(rems(1.875)).px(space::SM)
                .text_color(p.accent).child(Icon::new(if narrow { I::FileVideoCamera } else { I::Play }).size(icon::SM))
                .when(!narrow, |d| d.child("Watch"))
                .on_click(cx.listener(move |v, _, _, cx| {
                    cx.stop_propagation();
                    v.watch(gid.clone(), file, cx);
                })));
        }
        if let Some((word, _)) = r.toggle() {
            let glyph = match r.state {
                Filter::Paused | Filter::Queued => I::Play,
                Filter::Failed => I::RotateCw,
                Filter::Seeding => I::Square,
                _ => I::Pause,
            };
            let gid = r.gid.clone();
            actions = actions.child(button(word, format!("{word} · Space"), p).size(rems(1.875))
                .child(Icon::new(glyph).size(icon::MD).text_color(p.secondary))
                .on_click(cx.listener(move |v, _, _, cx| { cx.stop_propagation(); v.toggle(Some(&gid), cx); })));
        }
        if r.group() == Filter::Finished && !r.deleted && (r.file.is_some() || !r.folder.is_empty()) {
            if r.file.is_some() {
                actions = actions.child(action(I::ExternalLink, "Open · Enter", p)
                    .on_click(cx.listener(move |v, _, _, cx| { cx.stop_propagation(); v.open(ix, false, cx); })));
            }
            actions = actions.child(action(I::FolderOpen, "Show in folder", p)
                .on_click(cx.listener(move |v, _, _, cx| { cx.stop_propagation(); v.open(ix, true, cx); })));
        }
        if crate::limits::can_limit(r) {
            let gid = r.gid.clone();
            actions = actions.child(action(I::Ellipsis, "More actions and speed limit", p)
                .on_click(cx.listener(move |v, e: &ClickEvent, window, cx| {
                    cx.stop_propagation();
                    v.sort_open = false;
                    v.more = Some((gid.clone(), e.position()));
                    v.sort_focus.focus(window, cx);
                    cx.notify();
                })));
        }
        let gid = r.gid.clone();
        actions = actions.child(action(I::X, "Remove from list · Delete", p).on_click(cx.listener(move |v, _, window, cx| {
            cx.stop_propagation();
            v.confirm(Remove::One(gid.clone()), window, cx);
        })));
        let dim = matches!(r.state, Filter::Paused | Filter::Queued) && !r.choice;
        let name = ty::LABEL.apply(div()).min_w_0().flex_1().truncate().text_color(if dim { p.secondary } else { p.text })
            .child(r.name.clone());
        let line = h_flex().gap(space::SM).child(Icon::new(kind).size(icon::XL).text_color(p.secondary))
            .child(name).child(actions);
        let body = v_flex().id(r.gid.clone()).role(Role::ListItem).aria_selected(selected)
            .aria_label(format!("{}, {caption}", r.name)).relative().py(space::XS).px(space::SM)
            .rounded(radius::MEDIUM).border(px(2.)).border_color(if cursor { p.accent } else { transparent_black() })
            .when(selected, |d| d.bg(p.selection).child(div().absolute().left_0().top(space::SM).bottom(space::SM)
                .w(px(2.)).bg(p.accent).rounded_full()))
            .hover(|s| s.bg(if selected { p.selection.blend(p.hover) } else { p.hover }))
            .when_some(r.position, |d, pos| {
                use crate::limits::Drag;
                let item = Drag { gid: r.gid.clone(), name: r.name.clone(), palette: p };
                d.on_drag(item, |item, _, _, cx| cx.new(|_| item.clone()))
                    .drag_over::<Drag>(move |s, _, _, _| s.border_color(p.accent).bg(p.selection))
                    .on_drop(cx.listener(move |v, item: &Drag, _, cx| {
                        cx.stop_propagation();
                        v.reposition(item.gid.clone(), pos as i64, "POS_SET", cx);
                    }))
            })
            .tooltip(move |_, cx| tooltip::text(tip.clone(), cx))
            .on_click(cx.listener(move |v, event: &ClickEvent, window, cx| {
                v.focus.focus(window, cx);
                v.select(ix, event.modifiers().shift, event.modifiers().control, cx);
                if !event.modifiers().shift && !event.modifiers().control { v.show_detail(cx); }
                if event.click_count() == 2 { v.activate_row(ix, window, cx); }
            }))
            .child(line)
            .child(v_flex().pl(icon::XL + space::SM.to_pixels(window.rem_size())).gap(space::SM).pb(space::XS)
                .child(ty::CAPTION.apply(div()).text_color(tint).truncate().child(caption))
                .children(bars::progress(r, p.divider, self.look.animations && !cx.reduce_motion())));
        v_flex().w_full().px(space::SM).pb(space::XXS)
            .when_some(header, |d, h| d.child(h)).child(body).into_any_element()
    }

    pub fn empty(&self, cx: &Context<Self>) -> Stateful<Div> {
        let p = self.look.palette;
        let (symbol, heading, hint) = if self.loading {
            (I::LoaderCircle, "hyperdownload’s engine is starting…", String::new())
        } else if let Some(message) = &self.offline {
            (I::WifiOff, "Engine unavailable", message.clone())
        } else if self.state.rows.is_empty() {
            (I::Inbox, "Nothing is downloading", "Paste a link with Ctrl+V or drop a .torrent file here.".into())
        } else {
            (I::SearchX, "No matching downloads", "Try another search or show all downloads.".into())
        };
        let retry = self.offline.is_some();
        let add = self.state.rows.is_empty() && !retry;
        let label = if retry { "Retry" } else if add { "Add" } else { "Show all" };
        let symbol = if self.loading && self.look.animations && !cx.reduce_motion() {
            Icon::pulsing(symbol, px(36.), p.secondary).into_any_element()
        } else {
            Icon::new(symbol).size(px(36.)).text_color(if retry { p.danger } else { p.secondary }).into_any_element()
        };
        v_flex().id("empty").flex_1().min_h_0().overflow_y_scroll().items_center().gap(space::SM).px(space::LG).text_center()
            .child(div().flex_1()).child(symbol)
            .child(ty::LABEL.apply(div()).child(heading))
            .when(!hint.is_empty(), |d| d.child(ty::BODY.apply(div()).max_w(rems(23.)).text_color(p.secondary).child(hint)))
            .when(!self.loading, |d| d.child(h_flex().id("empty-action")
                .role(Role::Button).aria_label(label).focusable().tab_stop(true).cursor_pointer().flex_shrink_0()
                .rounded(radius::SMALL).border(px(2.)).border_color(transparent_black())
                .focus_visible(|s| s.border_color(p.text))
                .h(rems(2.)).px(space::LG).mt(space::SM).bg(p.accent).text_color(p.accent_text)
                .hover(|s| s.bg(p.accent.opacity(0.9))).active(|s| s.bg(p.accent.opacity(0.8)))
                .child(label).on_click(cx.listener(move |v, _, window, cx| {
                    v.focus.focus(window, cx);
                    if retry { v.connect(cx); }
                    else if add { v.add(crate::add::clipboard(cx).unwrap_or_default(), window, cx); }
                    else {
                        v.search.update(cx, |s, cx| s.set_value("", window, cx));
                        v.set_filter(Filter::All, cx);
                    }
                }))))
            .child(div().flex_1())
    }

    fn downloads_page(&self, width: f32, window: &mut Window, cx: &Context<Self>) -> Div {
        let p = self.look.palette;
        let detail_width = if self.wide_detail { 28. } else { 22. };
        let full = self.pane.is_some() && width < self.look.rem * (detail_width + 25.);
        let short = self.pane.is_some() && f32::from(window.viewport_size().height) < self.look.rem * 18.;
        let compact = width < self.look.rem * (45. + if self.pane.is_some() { detail_width } else { 0. });
        let small = width < self.look.rem * 42.1875;
        let height = self.list.viewport_bounds().size.height;
        let indicator = scrollbar::vertical_indicator(height, height + self.list.max_offset_for_scrollbar().y,
            -self.list.scroll_px_offset_for_scrollbar().y, tokens::scroll::MIN_LENGTH, p.secondary);
        let sections = self.filter == Filter::All || KINDS.contains(&self.filter);
        let panel = v_flex().relative().h_full().min_w_0().flex_1().bg(p.content)
            .child(self.toolbar(cx))
            .children(self.error_banner(cx))
            .when(sections, |d| d.child(self.section_heading(false, cx)))
            .child(v_flex().id("downloads").track_focus(&self.focus).role(Role::List).aria_label("Downloads")
                .relative().flex_1().min_h_0().overflow_hidden().border(px(2.)).border_color(transparent_black())
                .when(self.cursor.is_none(), |d| d.focus_visible(|s| s.border_color(p.accent)))
                .when_else(self.visible.is_empty(), |d| d.child(self.empty(cx)), |d| {
                    d.child(list(self.list.clone(), cx.processor(Self::row)).size_full()).children(indicator)
                }))
            .when(self.sort_open, |d| d.child(self.sorts(window, cx)));
        let count = |f| self.state.rows.iter().filter(|r| r.matches(f)).count();
        let status = format!("{} downloading · {} queued", count(Filter::Downloading), count(Filter::Queued));
        let footer = ty::CAPTION.apply(h_flex()).h(rems(1.875)).flex_shrink_0().px(space::MD).gap(space::SM)
            .text_color(p.secondary).border_t(BORDER).border_color(p.divider)
            .when(!small, |d| d.child(div().flex_1().truncate().child(status)))
            .when(small && width >= self.look.rem * 22., |d| d.child(self.rates()).child(div().flex_1()))
            .child(self.slow_button("slow-footer", !small, cx))
            .child(button("speed-settings", format!("Speed and queue · {}", self.speed_summary()), p)
                .h(rems(1.625)).px(space::XS).child(Icon::new(I::Gauge).size(icon::SM))
                .when(!small || width < self.look.rem * 22., |d| d.child(self.speed_summary()))
                .on_click(cx.listener(|v, _, window, cx| v.edit_limits(None, window, cx))))
            .when(compact, |d| d.children(self.state.disk.clone().map(|s| div().min_w_0().truncate().child(s))));
        v_flex().flex_1().min_h_0()
            .children(self.banner.as_ref().filter(|_| !short).map(|text| {
                let name = crate::add::batch::parse(text).iter().find(|l| l.valid()).map(|l| l.label()).unwrap_or_default();
                h_flex().flex_none().gap(space::SM).px(space::MD).py(space::XS).bg(p.card)
                    .child(div().flex_1().truncate().child(format!("A link is on the clipboard: {name}")))
                    .child(button("clipboard", "Download", p).px(space::SM).h(rems(2.)).text_color(p.accent).child("Download")
                        .on_click(cx.listener(|v, _, window, cx| {
                            if let Some(text) = v.banner.take() { v.add(text, window, cx); }
                        })))
                    .child(action(I::X, "Dismiss link", p).on_click(cx.listener(|v, _, _, cx| { v.banner = None; cx.notify(); })))
            }))
            .child(h_flex().flex_1().min_h_0().items_stretch()
                .when(!full, |d| d.child(self.sidebar(compact, cx)).child(panel))
                .children(self.detail(full, detail_width, window, cx)))
            .when(!short && !self.loading && self.offline.is_none(), |d| d.child(footer))
    }

    pub fn error_banner(&self, cx: &Context<Self>) -> Option<Div> {
        let p = self.look.palette;
        self.error.as_ref().map(|message| h_flex().px(space::LG).gap(space::SM)
            .child(ty::CAPTION.apply(div()).flex_1().text_color(p.danger).child(message.clone()))
            .child(action(I::X, "Dismiss error", p).on_click(cx.listener(|v, _, _, cx| { v.error = None; cx.notify(); }))))
    }
}

impl Render for Downloads {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.look.palette;
        let rem = px(self.look.rem);
        if window.rem_size() != rem { window.set_rem_size(rem); }
        let width = f32::from(window.viewport_size().width);
        ty::BODY.apply(v_flex()).relative().size_full().bg(p.window).text_color(p.text)
            .font_family(cx.global::<rf_ui::Theme>().font_family.clone())
            .on_key_down(cx.listener(Self::key))
            .capture_action(cx.listener(|v, edit: &rf_ui::input::Edit, window, cx| {
                if *edit == rf_ui::input::Edit::Paste && v.dialog.is_none()
                    && let Some(text) = crate::add::clipboard(cx)
                    && (v.sheet.is_none() || crate::add::batch::parse(&text).iter().any(|l| l.kind == crate::add::batch::Kind::File)) {
                    cx.stop_propagation();
                    v.add(text, window, cx);
                }
            }))
            .on_drag_move(cx.listener(|v, _: &DragMoveEvent<ExternalPaths>, _, cx| {
                #[cfg(windows)]
                gpui_platform_windows::dnd_hint::set(gpui_platform_windows::dnd_hint::COPY);
                if !v.dragging { v.dragging = true; cx.notify(); }
            }))
            .on_file_drop_exit(cx.listener(|v, _, _, cx| { v.dragging = false; cx.notify(); }))
            .on_drop(cx.listener(Self::dropped))
            .child(self.title(width, window, cx))
            .child(match self.page {
                Page::Downloads => self.downloads_page(width, window, cx),
                Page::Settings => self.settings(width, cx),
            })
            .children(self.more_menu(window, cx))
            .children(self.dialog.clone())
            .children(self.sheet.clone())
            .when(self.dragging, |d| d.child(v_flex().id("drop-target").absolute().inset_0().occlude().items_center().justify_center()
                .on_drop(cx.listener(Self::dropped))
                .on_file_drop_exit(cx.listener(|v, _, _, cx| { v.dragging = false; cx.notify(); }))
                .bg(p.content.opacity(0.94)).border(px(2.)).border_color(p.accent).gap(space::SM)
                .child(Icon::new(I::Download).size(icon::XL).text_color(p.accent))
                .child(ty::TITLE.apply(div()).child("Drop to download"))))
    }
}
