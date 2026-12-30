//! The look the user gives this window itself: theme, accent colour and background. It is kept in `window-look.json` in the data
//! folder, where rustyfiles' downloads window reads and writes the same choice. Without a choice the window looks as rustyfiles
//! does (`look.json`), as before.

use std::path::Path;

use gpui::*;
use rf_ui::{FluentBuilder as _, Icon, IconName as I, h_flex};
use rf_ui::tokens::{icon, space};
use serde_json::{Value, json};

use crate::downloads::Downloads;
use crate::view::button;

pub const NAME: &str = "window-look.json";
const SAME: &str = "rustyfiles";
const THEMES: [(&str, &str); 5] = [(SAME, "Same as rustyfiles"), ("system", "Windows setting"), ("light", "Light"), ("dark", "Dark"), ("black", "Black")];
const GROUNDS: [(&str, &str); 4] = [(SAME, "Same as rustyfiles"), ("mica", "Mica"), ("acrylic", "Acrylic"), ("solid", "Solid color")];
const ACCENTS: [(&str, &str); 8] = [("#0078D4", "Blue"), ("#00B7C3", "Turquoise"), ("#107C10", "Green"), ("#8764B8", "Purple"),
    ("#E3008C", "Pink"), ("#E81123", "Red"), ("#F7630C", "Orange"), ("#FFB900", "Yellow")];

/// Puts a file in place whole: another program may read it at any moment, and a virus scanner may hold the old one for a moment.
fn put(path: &Path, value: &Value) -> std::io::Result<()> {
    if let Some(dir) = path.parent() { std::fs::create_dir_all(dir)?; }
    let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
    std::fs::write(&tmp, serde_json::to_vec_pretty(value)?)?;
    let mut tries = 0;
    let result = loop {
        match std::fs::rename(&tmp, path) {
            Err(e) if tries < 4 && matches!(e.raw_os_error(), Some(5 | 32)) => {
                tries += 1;
                std::thread::sleep(std::time::Duration::from_millis(30 * tries));
            }
            other => break other,
        }
    };
    if result.is_err() { let _ = std::fs::remove_file(&tmp); }
    result
}

/// The colour in the shade a light or a dark window has it: towards white on dark, towards black on light, as Windows does.
fn shade(color: &str, dark: bool) -> Option<String> {
    let n = u32::from_str_radix(color.strip_prefix('#').filter(|s| s.len() == 6)?, 16).ok()?;
    let (to, part) = if dark { (255., 0.36) } else { (0., 0.15) };
    let mix = |shift: u32| { let c = (n >> shift & 255) as f32; (c + (to - c) * part).round() as u32 };
    Some(format!("#{:02X}{:02X}{:02X}", mix(16), mix(8), mix(0)))
}

/// The colour a shade was made from.
fn base(color: &str, dark: bool) -> Option<String> {
    let n = u32::from_str_radix(color.strip_prefix('#').filter(|s| s.len() == 6)?, 16).ok()?;
    let (to, part) = if dark { (255., 0.36) } else { (0., 0.15) };
    let back = |shift: u32| { let c = (n >> shift & 255) as f32; ((c - to * part) / (1. - part)).round().clamp(0., 255.) as u32 };
    Some(format!("#{:02X}{:02X}{:02X}", back(16), back(8), back(0)))
}

/// `look.json` with the choice laid over it. The file as it is when nothing was chosen.
pub fn over(look: Option<Vec<u8>>, own: &Value, fallback: &str, system_dark: bool) -> Option<Vec<u8>> {
    let pick = |key: &str, known: &[(&str, &str)]| own[key].as_str().filter(|t| *t != SAME && known.iter().any(|k| k.0 == *t));
    let theme = pick("theme", &THEMES);
    let ground = pick("background", &GROUNDS);
    let accent = own["accent"].as_str().filter(|a| shade(a, true).is_some());
    if theme.is_none() && ground.is_none() && accent.is_none() { return look; }
    let mut v = look.as_deref().and_then(|b| serde_json::from_slice::<Value>(b).ok())
        .filter(|v| v["version"] == 1 && v["theme"].is_string() && v["colors"].is_object());
    // (a file that is being written: the window keeps the look it has)
    if v.is_none() && look.is_some() { return look; }
    let mut v = v.take().unwrap_or_else(|| json!({ "version": 1, "theme": fallback, "colors": {} }));
    if let Some(theme) = theme {
        // the colours in the file belong to rustyfiles' theme; its accent comes along, in the shade the chosen one needs
        let is_dark = |theme: &str| match theme { "dark" | "black" => true, "light" => false, _ => system_dark };
        let (was, dark) = (is_dark(v["theme"].as_str().unwrap_or_default()), is_dark(theme));
        let accent = v["colors"]["accent"].as_str().or(v["accent"].as_str()).and_then(|a| if was == dark { Some(a.to_owned()) }
            else { shade(&base(a, was)?, dark) });
        v["theme"] = json!(theme);
        v["colors"] = json!({});
        v["accent"] = json!(accent);
    }
    let dark = match v["theme"].as_str() { Some("dark" | "black") => true, Some("light") => false, _ => system_dark };
    if let Some(ground) = ground { v["material"] = json!(ground); }
    if theme.is_some() || ground.is_some() {
        // the window's own ground: opaque without a material, a thin wash over one
        let solid = !matches!(v["material"].as_str(), Some("mica" | "mica_alt" | "acrylic" | "glass"));
        v["colors"]["window"] = json!(match (dark, solid) {
            (true, true) => "#202020", (true, false) => "#20202066", (false, true) => "#F3F3F3", (false, false) => "#F3F3F34D",
        });
    }
    if let Some(shade) = accent.and_then(|a| shade(a, dark)) {
        v["accent"] = json!(shade);
        v["colors"]["accent"] = json!(shade);
    }
    serde_json::to_vec(&v).ok()
}

pub fn read(data: &Path) -> Value { crate::client::read(&data.join(NAME)).unwrap_or_default() }

fn dot(color: u32) -> Div { div().size(rems(0.625)).flex_none().rounded_full().bg(rgb(color)) }

impl Downloads {
    fn save_own_look(&mut self, key: &'static str, value: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        let mut own = if self.own_look.is_object() { self.own_look.clone() } else { json!({ "version": 1 }) };
        own[key] = json!(value);
        self.own_look = own.clone();
        let path = self.places.data.join(NAME);
        cx.spawn_in(window, async move |this, cx| {
            let result = cx.background_spawn(async move { put(&path, &own) }).await;
            let _ = this.update_in(cx, |v, window, cx| match result {
                Ok(()) => v.look_again(window, cx),
                Err(e) => { v.error = Some(format!("Could not save the appearance. {e}")); cx.notify(); }
            });
        }).detach();
        cx.notify();
    }

    pub fn look_choices(&self, key: &'static str, focus: &FocusHandle, cx: &Context<Self>) -> Div {
        let p = self.look.palette;
        let now = self.own_look[key].as_str().unwrap_or(SAME);
        let accents = [(SAME, "Same as rustyfiles")].into_iter().chain(ACCENTS).collect::<Vec<_>>();
        let known: &[(&'static str, &'static str)] = match key { "theme" => &THEMES, "background" => &GROUNDS, _ => &accents };
        let now = known.iter().find(|k| k.0 == now).map_or(SAME, |k| k.0);
        let mut row = h_flex().flex_wrap().gap(space::XS);
        for (i, &(value, name)) in known.iter().enumerate() {
            let selected = value == now;
            let color = shade(value, self.look.dark()).and_then(|s| u32::from_str_radix(&s[1..], 16).ok());
            row = row.child(button((key, i), name, p).when(i == 0, |d| d.track_focus(focus))
                .aria_selected(selected).px(space::SM).h(rems(2.))
                .when(selected, |d| d.bg(p.selection).text_color(p.accent).child(Icon::new(I::Check).size(icon::SM)))
                .children(color.map(dot)).child(name)
                .on_click(cx.listener(move |v, _, window, cx| if !selected { v.save_own_look(key, value, window, cx); })));
        }
        row
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // (gpui has a `test` of its own)
    use core::prelude::v1::test;
    use crate::look::Look;

    fn file() -> Option<Vec<u8>> {
        Some(br##"{"version":1,"theme":"dark","accent":"#FA9B63","material":"acrylic","text_percent":125,
            "colors":{"window":"#20202066","accent":"#FA9B63","text":"#FFFFFFF0"}}"##.to_vec())
    }

    #[test]
    fn without_a_choice_the_look_is_rustyfiles_own() {
        for own in [json!(null), json!({"theme":"rustyfiles"}), json!({"theme":"sepia","accent":"red","background":7})] {
            assert_eq!(over(file(), &own, "dark", true), file());
            assert_eq!(over(None, &own, "dark", true), None);
        }
    }

    #[test]
    fn a_chosen_theme_brings_its_own_colours_and_keeps_the_rest() {
        let own = json!({"theme":"light","accent":"#0078D4","background":"solid"});
        let look = Look::resolve(over(file(), &own, "dark", true).as_deref(), "dark", true, None);
        assert!(!look.dark());
        assert_eq!(look.rem, 20.);
        assert_eq!(look.background(false), WindowBackgroundAppearance::Opaque);
        assert_eq!(look.palette.window, Hsla::from(rgb(0xF3F3F3)));
        assert_eq!(look.palette.accent, Hsla::from(rgb(0x0066B4)));
        assert!(look.palette.text.l < 0.1);
        assert_eq!(base(&shade("#107C10", true).unwrap(), true).unwrap(), "#107C10");
        // Windows' own light or dark
        let look = Look::resolve(over(file(), &json!({"theme":"system"}), "dark", false).as_deref(), "dark", false, None);
        assert!(!look.dark());
        assert_eq!(look.appearance(), None);
        let look = Look::resolve(over(file(), &json!({"theme":"black"}), "dark", false).as_deref(), "dark", false, None);
        assert_eq!(look.palette.window, black());
    }

    #[test]
    fn a_background_can_change_alone_and_no_file_is_needed() {
        let look = Look::resolve(over(None, &json!({"background":"mica"}), "dark", false).as_deref(), "dark", false, None);
        assert!(look.dark());
        assert!(look.palette.window.a < 0.5);
        // half a file: the last look stays, whatever was chosen
        assert_eq!(over(Some(b"{".to_vec()), &json!({"theme":"light"}), "dark", true), Some(b"{".to_vec()));
    }
}
