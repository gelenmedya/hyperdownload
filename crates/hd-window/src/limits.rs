use gpui::*;
use rf_ui::{FluentBuilder as _, Icon, IconName as I, h_flex, v_flex};
use rf_ui::dialog::{Colors, Dialog, Form};
use rf_ui::input::{Input, InputState};
use rf_ui::scrollbar::ScrollbarMode;
use rf_ui::tokens::{self, icon, radius, space, typography as ty};
use serde_json::json;

use crate::downloads::Downloads;
use crate::i18n::{is_pt, t};
use crate::look::Palette;
use crate::model::{Filter, Row, bytes};
use crate::view::button;

const COUNT: &str = "max-concurrent-downloads";
pub const RATES: [(&str, &str, u64); 4] = [
    ("max-overall-download-limit", "Download", 0),
    ("max-overall-upload-limit", "Upload", 0),
    ("hd-alt-download-limit", "Slow download", 1 << 20),
    ("hd-alt-upload-limit", "Slow upload", 256 << 10),
];

fn display(n: u64) -> String {
    if n == 0 { t("Unlimited").into() } else { format!("{}/s", bytes(n)) }
}

fn edit_value(n: u64) -> String {
    if n == 0 { "0".into() }
    else if n % (1 << 20) == 0 { format!("{}M", n >> 20) }
    else if n % 1024 == 0 { format!("{}K", n >> 10) }
    else { n.to_string() }
}

struct Field {
    key: &'static str,
    label: &'static str,
    input: Entity<InputState>,
}

struct Editor {
    fields: Vec<Field>,
    owner: WeakEntity<Downloads>,
    gid: Option<String>,
    name: Option<String>,
    palette: Palette,
}

impl Focusable for Editor {
    fn focus_handle(&self, cx: &App) -> FocusHandle { self.fields[0].input.focus_handle(cx) }
}

impl Form for Editor {
    fn field_row(&self, window: &Window, cx: &App) -> Option<usize> {
        self.fields.iter().position(|f| f.input.focus_handle(cx).is_focused(window)).map(|i| i + 1)
    }

    fn body(&self, window: &Window, cx: &mut Context<Dialog<Self>>) -> (Div, Colors) {
        let p = self.palette;
        let intro = v_flex().flex_none().gap(space::XS)
            .children(self.name.clone().map(|name| ty::LABEL.apply(div()).truncate().child(name)))
            .child(ty::CAPTION.apply(div()).text_color(p.secondary)
                .child(t("Enter bytes/s, K for KB/s or M for MB/s. Use 0 for unlimited.")))
            .child(ty::CAPTION.apply(div()).text_color(p.secondary).child(if self.gid.is_some() {
                t("The overall speed limit still applies.")
            } else { t("Example rates include 256K and 1M. Choose 1–10 downloads at once or 0 for unlimited.") }));
        let mut body = v_flex().gap(space::SM).child(intro);
        for f in &self.fields {
            let focused = f.input.focus_handle(cx).is_focused(window);
            body = body.child(h_flex().flex_none().gap(space::SM)
                .child(div().flex_1().min_w_0().child(f.label))
                .child(div().w(rems(7.)).child(Input::new(&f.input, |_, _, _, _| {}).appearance(false)
                    .rounded(radius::SMALL).bg(p.content).h(rems(2.)).border(px(2.))
                    .border_color(if focused { p.accent } else { p.border }))));
        }
        (body, Colors {
            card: p.card, text: p.text, border: p.border, danger: p.danger,
            normal: [p.card, p.card.blend(p.hover), p.card.blend(p.pressed)],
            accent: [p.accent, p.accent.opacity(0.9), p.accent.opacity(0.8)], accent_text: p.accent_text,
        })
    }

    fn submit(&self, cx: &mut App) -> std::result::Result<(), &'static str> {
        let mut options = json!({});
        for f in &self.fields {
            let value = f.input.read(cx).value().trim().to_ascii_uppercase();
            if f.key == COUNT {
                if !value.parse::<u32>().is_ok_and(|n| n <= 10) {
                    return Err(t("Use a whole number from 0 to 10 for downloads at once."));
                }
            } else {
                let (digits, unit) = if let Some(n) = value.strip_suffix('K') { (n, 1024) }
                    else if let Some(n) = value.strip_suffix('M') { (n, 1 << 20) }
                    else { (value.as_str(), 1) };
                if !digits.parse::<u32>().is_ok_and(|n| n <= 1_000_000_000 / unit) {
                    return Err(t("Enter a rate up to 1,000,000,000 bytes/s, such as 512K or 2M."));
                }
            }
            options[f.key] = json!(value);
        }
        let gid = self.gid.clone();
        self.owner.update(cx, |v, cx| {
            v.run_change(move |client| {
                match gid {
                    Some(id) => client.rpc("aria2.changeOption", vec![json!(id), options]),
                    None => client.rpc("aria2.changeGlobalOption", vec![options]),
                }.map(|_| ())
            }, cx);
        }).map_err(|_| t("The window closed."))
    }
}

#[derive(Clone)]
pub struct Drag {
    pub gid: String,
    pub name: String,
    pub palette: Palette,
}

impl Render for Drag {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        tokens::raised(h_flex()).px(space::MD).py(space::SM).max_w(rems(16.))
            .bg(self.palette.card).border_color(self.palette.accent).text_color(self.palette.text)
            .child(div().truncate().child(self.name.clone()))
    }
}

impl Downloads {
    pub fn edit_limits(&mut self, gid: Option<&str>, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy || self.dialog.is_some() || self.client.is_none() { return; }
        let mut fields = vec![];
        let mut add = |key: &'static str, label: &'static str, value: u64| {
            let input = cx.new(|cx| {
                let mut field = InputState::new(window, cx).placeholder(label);
                field.set_context_menu_enabled(false);
                field.set_value(edit_value(value), window, cx);
                field
            });
            fields.push(Field { key, label, input });
        };
        let (title, name) = if let Some(gid) = gid {
            let Some(row) = self.state.rows.iter().find(|r| r.gid == gid) else { return };
            add("max-download-limit", t("Download"), row.limit);
            (t("Download limit"), Some(row.name.clone()))
        } else {
            for ((key, label, _), rate) in RATES.into_iter().zip(self.state.rates) { add(key, t(label), rate); }
            add(COUNT, t("Downloads at once"), self.state.concurrent);
            (t("Speed and queue"), None)
        };
        if self.more.take().is_some() { self.focus.focus(window, cx); }
        fields[0].input.update(cx, |s, cx| s.select_all(window, cx));
        let owner = cx.weak_entity();
        let form = Editor { fields, owner: owner.clone(), gid: gid.map(str::to_owned), name, palette: self.look.palette };
        self.dialog = Some(Dialog::open(form, title, t("Cancel"), t("Save"), ScrollbarMode::Hover, window, cx, move |cx| {
            let _ = owner.update(cx, |v, cx| { v.dialog = None; cx.notify(); });
        }));
        cx.notify();
    }

    pub fn slow_mode(&mut self, cx: &mut Context<Self>) {
        let on = !self.state.slow;
        self.run_change(move |client| client.rpc("aria2.changeGlobalOption",
            vec![json!({"hd-slow-mode":on})]).map(|_| ()), cx);
    }

    pub fn speed_summary(&self) -> String {
        let i = if self.state.slow { 2 } else { 0 };
        let [down, up] = [i, i + 1].map(|j| self.state.rates[j]);
        if down == 0 && up == 0 { t("Limit off").into() }
        else { format!("↓ {}   ↑ {}", display(down), display(up)) }
    }

    pub fn slow_button(&self, id: &'static str, text: bool, cx: &Context<Self>) -> Stateful<Div> {
        let p = self.look.palette;
        let on = self.state.slow;
        let label = if is_pt() {
            format!("{} modo lento · Ctrl+L\n↓ {}   ↑ {}", if on { "Desativar" } else { "Ativar" },
                display(self.state.rates[2]), display(self.state.rates[3]))
        } else {
            format!("Turn {} slow mode · Ctrl+L\n↓ {}   ↑ {}", if on { "off" } else { "on" },
                display(self.state.rates[2]), display(self.state.rates[3]))
        };
        button(id, label, p).occlude().aria_selected(on).px(space::XS)
            .h(if text { rems(1.625) } else { rems(1.875) })
            .when(on, |d| d.bg(p.selection).text_color(p.accent).border_color(p.accent.opacity(0.6)))
            .child("🐢").when(text, |d| d.child(t(if on { "Slow mode on" } else { "Slow mode" })))
            .on_click(cx.listener(|v, _, _, cx| v.slow_mode(cx)))
    }

    pub fn reposition(&mut self, gid: String, position: i64, how: &'static str, cx: &mut Context<Self>) {
        if !self.state.rows.iter().any(|r| r.gid == gid && r.position.is_some()) { return; }
        self.run_change(move |client| client.rpc("aria2.changePosition",
            vec![json!(gid), json!(position), json!(how)]).map(|_| ()), cx);
    }

    pub fn limit_button(&self, row: &Row, cx: &Context<Self>) -> Stateful<Div> {
        let gid = row.gid.clone();
        let label = if is_pt() { format!("Limite · {}", display(row.limit)) } else { format!("Limit · {}", display(row.limit)) };
        button("limit", label.clone(), self.look.palette).h(rems(2.)).px(space::SM)
            .child(Icon::new(I::Gauge).size(icon::SM)).child(label)
            .on_click(cx.listener(move |v, _, window, cx| v.edit_limits(Some(&gid), window, cx)))
    }

    pub fn more_menu(&self, window: &Window, cx: &Context<Self>) -> Option<AnyElement> {
        let (gid, at) = self.more.as_ref()?;
        let row = self.state.rows.iter().find(|r| r.gid == *gid)?;
        let p = self.look.palette;
        let mut menu = tokens::raised(v_flex()).id("download-actions").occlude().p(space::XS).w(rems(15.))
            .max_w(window.viewport_size().width - px(16.))
            .bg(p.card).border_color(p.border).max_h(window.viewport_size().height - px(24.)).overflow_y_scroll()
            .on_mouse_down_out(cx.listener(|v, _, _, cx| { v.more = None; cx.notify(); }))
            .child(self.limit_button(row, cx).justify_start().track_focus(&self.sort_focus));
        if let Some(pos) = row.position {
            let count = self.state.rows.iter().filter(|r| r.position.is_some()).count() as u64;
            for (name_en, symbol, delta) in [("Move up · Alt+↑", I::ArrowUp, -1), ("Move down · Alt+↓", I::ArrowDown, 1)] {
                if (delta < 0 && pos == 0) || (delta > 0 && pos + 1 == count) { continue; }
                let id = gid.clone();
                let name = t(name_en);
                menu = menu.child(button(name_en, name, p).justify_start().px(space::SM).h(rems(2.))
                    .child(Icon::new(symbol).size(icon::SM)).child(name)
                    .on_click(cx.listener(move |v, _, window, cx| {
                        v.more = None;
                        v.focus.focus(window, cx);
                        v.reposition(id.clone(), delta, "POS_CUR", cx);
                    })));
            }
            for (name_en, symbol, method) in [("Start now", I::Play, "aria2.forceStart"), ("Pause", I::Pause, "aria2.pause")] {
                let id = gid.clone();
                let name = t(name_en);
                menu = menu.child(button(name_en, name, p).justify_start().px(space::SM).h(rems(2.))
                    .child(Icon::new(symbol).size(icon::SM)).child(name)
                    .on_click(cx.listener(move |v, _, window, cx| {
                        v.more = None;
                        v.focus.focus(window, cx);
                        let id = id.clone();
                        v.run_change(move |client| client.change(vec![(method, id)]), cx);
                    })));
            }
        }
        Some(anchored().position(*at).snap_to_window_with_margin(px(8.)).child(menu).into_any_element())
    }
}

pub fn can_limit(row: &Row) -> bool {
    !row.choice && !matches!(row.group(), Filter::Failed | Filter::Finished)
        && (!row.torrent || !row.source.is_empty())
}
