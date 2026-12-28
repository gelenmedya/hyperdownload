use gpui::*;
use rf_ui::dialog::{Colors, Dialog, Form};
use rf_ui::input::{Input, InputState};
use rf_ui::scrollbar::ScrollbarMode;
use rf_ui::tokens::{radius, space, typography as ty};
use rf_ui::v_flex;

use crate::downloads::Downloads;
use crate::look::Palette;

struct Editor {
    key: &'static str,
    hint: &'static str,
    input: Entity<InputState>,
    owner: WeakEntity<Downloads>,
    palette: Palette,
}

fn validate(key: &str, value: &str) -> std::result::Result<(), &'static str> {
    match key {
        "listen-port" if !value.parse::<u16>().is_ok_and(|n| n > 0) =>
            Err("Use a port from 1 to 65535."),
        "split" if !value.parse::<u8>().is_ok_and(|n| n <= 16) =>
            Err("Use 1–16 connections or 0 for automatic."),
        "seed-time" if value.is_empty() => Ok(()),
        "seed-ratio" | "seed-time" if !value.parse::<f64>().is_ok_and(|n| n.is_finite() && n >= 0.) =>
            Err("Enter a number of 0 or more."),
        "hd-subtitle-language" if !(2..=3).contains(&value.len()) || !value.bytes().all(|b| b.is_ascii_alphabetic()) =>
            Err("Use a two or three letter language code, such as tr or en."),
        "hd-http-proxy-mode" if !matches!(value.to_ascii_lowercase().as_str(), "system" | "direct" | "manual") =>
            Err("Enter system, direct, or manual."),
        "hd-http-proxy-url" if !value.is_empty() && !valid_proxy_url(value) =>
            Err("Use http://, https://, socks4://, socks5://, or socks5h:// with a host:port."),
        _ => Ok(()),
    }
}

fn valid_proxy_url(raw: &str) -> bool {
    let normalized = if raw.contains("://") { raw.to_owned() } else { format!("http://{raw}") };
    let ok_scheme = ["http://", "https://", "socks4://", "socks5://", "socks5h://"]
        .iter()
        .any(|p| normalized.len() > p.len() && normalized[..p.len()].eq_ignore_ascii_case(p));
    if !ok_scheme { return false; }
    let candidate = normalized.strip_prefix("socks5h://")
        .map(|rest| format!("socks5://{rest}"))
        .unwrap_or(normalized);
    ureq::Proxy::new(&candidate).is_ok()
}

impl Focusable for Editor {
    fn focus_handle(&self, cx: &App) -> FocusHandle { self.input.focus_handle(cx) }
}

impl Form for Editor {
    fn field_row(&self, window: &Window, cx: &App) -> Option<usize> {
        self.focus_handle(cx).is_focused(window).then_some(1)
    }

    fn body(&self, window: &Window, cx: &mut Context<Dialog<Self>>) -> (Div, Colors) {
        let p = self.palette;
        let focused = self.focus_handle(cx).is_focused(window);
        let body = v_flex().gap(space::SM)
            .child(ty::CAPTION.apply(div()).flex_none().text_color(p.secondary).child(self.hint))
            .child(div().flex_none().child(Input::new(&self.input, |_, _, _, _| {}).appearance(false)
                .rounded(radius::SMALL).bg(p.content).h(rems(2.)).border(px(2.))
                .border_color(if focused { p.accent } else { p.border })));
        (body, Colors {
            card: p.card, text: p.text, border: p.border, danger: p.danger,
            normal: [p.card, p.card.blend(p.hover), p.card.blend(p.pressed)],
            accent: [p.accent, p.accent.opacity(0.9), p.accent.opacity(0.8)], accent_text: p.accent_text,
        })
    }

    fn submit(&self, cx: &mut App) -> std::result::Result<(), &'static str> {
        let value = self.input.read(cx).value().trim().to_owned();
        validate(self.key, &value)?;
        self.owner.update(cx, |v, cx| v.save_setting(self.key, value, cx)).map_err(|_| "The window closed.")
    }
}

impl Downloads {
    pub(super) fn edit_setting(&mut self, key: &'static str, label: &'static str, hint: &'static str,
        window: &mut Window, cx: &mut Context<Self>) {
        let value = self.state.options[key].as_str().unwrap_or_default().to_owned();
        let input = cx.new(|cx| {
            let mut input = InputState::new(window, cx).placeholder(if key == "seed-time" { "Unlimited" } else { label });
            input.set_context_menu_enabled(false);
            input.set_value(value, window, cx);
            input.select_all(window, cx);
            input
        });
        let owner = cx.weak_entity();
        let form = Editor { key, hint, input, owner: owner.clone(), palette: self.look.palette };
        self.dialog = Some(Dialog::open(form, label, "Cancel", "Save", ScrollbarMode::Hover, window, cx, move |cx| {
            let _ = owner.update(cx, |v, cx| { v.dialog = None; cx.notify(); });
        }));
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::validate;

    #[test]
    fn fields_distinguish_unlimited_from_zero_and_reject_invalid_values() {
        for (key, valid, invalid) in [
            ("seed-time", "", "-1"), ("seed-time", "0", "inf"), ("seed-ratio", "1.25", "NaN"),
            ("listen-port", "65535", "0"), ("split", "0", "17"), ("hd-subtitle-language", "tr", "123"),
            ("hd-http-proxy-mode", "system", "auto"), ("hd-http-proxy-mode", "direct", "pac"),
            ("hd-http-proxy-mode", "manual", ""), ("hd-http-proxy-url", "", "ftp://127.0.0.1:21"),
            ("hd-http-proxy-url", "127.0.0.1:8080", "http://"),
            ("hd-http-proxy-url", "socks5h://user:pass@127.0.0.1:1080", "ws://127.0.0.1:80"),
        ] {
            assert!(validate(key, valid).is_ok());
            assert!(validate(key, invalid).is_err());
        }
    }
}
