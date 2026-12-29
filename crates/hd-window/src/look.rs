use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use gpui::{App, Hsla, WindowAppearance, WindowBackgroundAppearance, rgba};
use rf_ui::{Theme, look::Material};
use serde_json::Value;
use crate::i18n::Language;

static MOTION: AtomicBool = AtomicBool::new(true);

#[derive(Clone, Copy, PartialEq)]
pub struct Palette {
    pub language: Language,
    pub window: Hsla,
    pub sidebar: Hsla,
    pub content: Hsla,
    pub card: Hsla,
    pub text: Hsla,
    pub secondary: Hsla,
    pub tertiary: Hsla,
    pub border: Hsla,
    pub divider: Hsla,
    pub accent: Hsla,
    pub accent_text: Hsla,
    pub hover: Hsla,
    pub pressed: Hsla,
    pub selection: Hsla,
    pub danger: Hsla,
}

impl Palette {
    pub fn tr(self, source: &'static str) -> &'static str { self.language.tr(source) }
    pub fn tr_format(self, source: &'static str, args: &[&str]) -> String { self.language.format(source, args) }
}

#[derive(Clone, PartialEq)]
pub struct Look {
    pub palette: Palette,
    pub rem: f32,
    pub animations: bool,
    dark: bool,
    /// The theme was named (by the file or `--theme`), not left to Windows.
    named: bool,
    font: String,
    material: Material,
    /// HyperGlass' frost, tint, refraction and saturation, with `glass`.
    glass: [f32; 4],
}

/// rustyfiles' `RUSTYFILES_LOOK`, else `look.json` two folders above the program (`<add-ons folder>\<id>\<version>\`), else the
/// installed rustyfiles' add-ons folder: a window started from elsewhere (its own shortcut to a copy, a build folder) found no file
/// and drew the system's theme with none of rustyfiles' colours, font or material. Asked again at every look poll, so a file that
/// appears later is found.
pub fn path(dir: &Path) -> PathBuf {
    if let Some(p) = std::env::var_os("RUSTYFILES_LOOK").filter(|p| !p.is_empty()) {
        return PathBuf::from(p);
    }
    let beside = dir.ancestors().nth(2).unwrap_or(dir).join("look.json");
    let installed = std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join("rustyfiles-addons").join("look.json"));
    pick(beside, installed, Path::is_file)
}

fn pick(beside: PathBuf, installed: Option<PathBuf>, exists: impl Fn(&Path) -> bool) -> PathBuf {
    match installed {
        Some(installed) if !exists(&beside) && exists(&installed) => installed,
        _ => beside,
    }
}

fn color(value: &Value) -> Option<Hsla> {
    let s = value.as_str()?.strip_prefix('#')?;
    let n = u32::from_str_radix(s, 16).ok()?;
    match s.len() {
        6 => Some(gpui::rgb(n).into()),
        8 => Some(rgba(n).into()),
        _ => None,
    }
}

impl Look {
    pub fn read(path: &Path, fallback: &str, language: Language, system_dark: bool, last: Option<&Self>) -> Self {
        match std::fs::read(path) {
            Ok(data) => Self::resolve(Some(&data), fallback, language, system_dark, last),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Self::resolve(None, fallback, language, system_dark, None),
            Err(_) => Self::resolve(None, fallback, language, system_dark, last),
        }
    }

    pub fn resolve(data: Option<&[u8]>, fallback: &str, language: Language, system_dark: bool, last: Option<&Self>) -> Self {
        let parsed = data.and_then(|s| serde_json::from_slice::<Value>(s).ok())
            .filter(|v| v["version"] == 1 && v["theme"].is_string() && v["colors"].is_object());
        if parsed.is_none() && let Some(last) = last {
            return last.clone();
        }
        let v = parsed.unwrap_or_default();
        let theme = v["theme"].as_str().unwrap_or(fallback);
        let black = theme == "black";
        let dark = match theme { "dark" | "black" => true, "light" => false, _ => system_dark };
        let material = match v["material"].as_str() {
            _ if black => Material::Solid,
            Some("mica") => Material::Mica,
            Some("mica_alt") => Material::MicaAlt,
            Some("acrylic") => Material::Acrylic,
            Some("glass") => Material::Glass,
            _ => Material::Solid,
        };
        let c = &v["colors"];
        let get = |key: &str, d, l| color(&c[key]).unwrap_or_else(|| rgba(if dark { d } else { l }).into());
        let mut palette = Palette {
            language: Language::choose(v["language"].as_str(), language),
            window: get("window", 0x202020ff, 0xf3f3f3ff),
            sidebar: get("sidebar", 0, 0),
            content: get("content", 0x14141473, 0xffffff80),
            card: get("card", 0x2c2c2cff, 0xffffffff),
            text: get("text", 0xfffffff0, 0x000000e6),
            secondary: get("text_secondary", 0xffffffb3, 0x0000009e),
            tertiary: get("text_tertiary", 0xffffff75, 0x00000073),
            border: get("border", 0xffffff14, 0x00000012),
            divider: get("divider", 0xffffff12, 0x00000012),
            accent: color(&c["accent"]).or_else(|| color(&v["accent"]))
                .unwrap_or_else(|| gpui::rgb(if dark { 0x60cdff } else { 0x005fb8 }).into()),
            accent_text: get("accent_text", 0x000000e6, 0xffffffff),
            hover: get("hover", 0xffffff0f, 0x0000000a),
            pressed: get("pressed", 0xffffff1a, 0x00000012),
            selection: get("selection", 0xffffff16, 0x0000000f),
            danger: get("danger", 0xff99a4ff, 0xc42b1cff),
        };
        if black {
            palette.window = gpui::black();
            palette.content = gpui::black();
            palette.sidebar = gpui::black();
        }
        let g = &v["glass"];
        let value = |key: &str, d: f32| g[key].as_f64().map_or(d, |n| (n as f32).clamp(0., 100.));
        // (rustyfiles' shipped look where the file has no values)
        let glass = [value("frost", 52.), value("tint", 50.), value("refraction", 67.), value("saturation", 62.)];
        Self {
            palette, dark, material, glass,
            named: matches!(theme, "light" | "dark" | "black"),
            font: v["font"].as_str().unwrap_or_default().to_string(),
            rem: 16. * v["text_percent"].as_u64().unwrap_or(100).clamp(75, 200) as f32 / 100.,
            animations: v["animations"].as_bool().unwrap_or(v["animations"] != "off"),
        }
    }

    pub fn dark(&self) -> bool { self.dark }

    /// The light or dark the window's frame and material are given; `None` follows Windows.
    pub fn appearance(&self) -> Option<WindowAppearance> {
        self.named.then_some(if self.dark { WindowAppearance::Dark } else { WindowAppearance::Light })
    }

    pub fn glass(&self) -> Option<[f32; 4]> {
        (self.material == Material::Glass).then_some(self.glass)
    }

    /// With `glass` the window is transparent once the glass is drawn, and Acrylic until then or when it cannot start, as
    /// rustyfiles falls back.
    pub fn background(&self, glass_shown: bool) -> WindowBackgroundAppearance {
        let material = match self.material {
            Material::Glass if glass_shown => return WindowBackgroundAppearance::Transparent,
            Material::Glass => Material::Acrylic,
            other => other,
        };
        material.resolve(false, false, true, false).background(false)
    }

    pub fn install(&self, cx: &mut App) {
        MOTION.store(self.animations, Ordering::Relaxed);
        // Mica's and Acrylic's tint and the caption take the window's light or dark, which is Windows' unless the program sets
        // it: rustyfiles light on a dark Windows (or the other way round) got a material of the wrong tone under its palette.
        cx.set_window_appearance(self.appearance());
        let p = self.palette;
        if self.font.trim().eq_ignore_ascii_case(INAL_SANS) { register_inal_sans(cx); }
        let font_family = if self.font.is_empty() { rf_ui::theme::system_font(cx) } else { self.font.clone().into() };
        cx.set_global(Theme {
            dark: self.dark, card: p.card, text: p.text, text_secondary: p.secondary,
            border: p.border, accent: p.accent, material: self.material, font_family,
            animations: || MOTION.load(Ordering::Relaxed),
        });
    }
}

/// rustyfiles' own interface font is built into rustyfiles, not installed in Windows, so a window that only named it got
/// Windows' fallback font. The same files are in this program and are loaded the first time the look asks for them.
const INAL_SANS: &str = "Inal Sans";

fn register_inal_sans(cx: &mut App) {
    static DONE: AtomicBool = AtomicBool::new(false);
    if DONE.swap(true, Ordering::Relaxed) { return; }
    static FONTS: [&[u8]; 4] = [
        include_bytes!("../../../assets/fonts/InalSans-Regular.ttf"),
        include_bytes!("../../../assets/fonts/InalSans-Medium.ttf"),
        include_bytes!("../../../assets/fonts/InalSans-SemiBold.ttf"),
        include_bytes!("../../../assets/fonts/InalSans-Bold.ttf"),
    ];
    if cx.text_system().add_fonts(FONTS.iter().map(|f| std::borrow::Cow::Borrowed(*f)).collect()).is_err() {
        DONE.store(false, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn documented_look_preserves_alpha_and_uses_hyperglass_for_glass() {
        let data = br##"{
            "version":1, "theme":"dark", "theme_setting":"system", "language":"en",
            "font":"Segoe UI Variable Text", "accent":"#29F7FF", "text_percent":100,
            "material":"glass", "glass":{"frost":50,"tint":50,"refraction":50,"saturation":50,"surface":50},
            "colors":{"window":"#20202066","sidebar":"#00000000","content":"#14141473","card":"#2C2C2C",
                "text":"#FFFFFFF0","text_secondary":"#FFFFFFB3","text_tertiary":"#FFFFFF75","border":"#FFFFFF14",
                "divider":"#FFFFFF12","accent":"#29F7FF","accent_text":"#000000E6","hover":"#FFFFFF0F",
                "pressed":"#FFFFFF1A","selection":"#FFFFFF16","danger":"#FF99A4"}
        }"##;
        let look = Look::resolve(Some(data), "light", Language::English, false, None);
        assert!(look.dark);
        assert_eq!(look.appearance(), Some(WindowAppearance::Dark));
        assert_eq!(look.font, "Segoe UI Variable Text");
        assert_eq!(look.material, Material::Glass);
        assert_eq!(look.glass(), Some([50.; 4]));
        assert_eq!(look.background(false), WindowBackgroundAppearance::Blurred);
        assert_eq!(look.background(true), WindowBackgroundAppearance::Transparent);
        assert_eq!(look.palette.window, Hsla::from(rgba(0x20202066)));
        assert_eq!(look.palette.sidebar.a, 0.);
        assert_eq!(look.palette.accent, Hsla::from(gpui::rgb(0x29f7ff)));
    }

    #[test]
    fn the_add_ons_folder_is_used_when_nothing_is_beside_the_program() {
        let beside = PathBuf::from(r"C:\build\look.json");
        let installed = PathBuf::from(r"C:\Users\a\AppData\Local\rustyfiles-addons\look.json");
        assert_eq!(pick(beside.clone(), Some(installed.clone()), |p| p == installed), installed);
        assert_eq!(pick(beside.clone(), Some(installed.clone()), |_| true), beside);
        assert_eq!(pick(beside.clone(), Some(installed), |_| false), beside);
        assert_eq!(pick(beside.clone(), None, |_| false), beside);
    }

    #[test]
    fn missing_file_uses_the_launch_or_system_theme() {
        assert!(Look::resolve(None, "system", Language::English, true, None).dark);
        assert_eq!(Look::resolve(None, "system", Language::English, true, None).appearance(), None);
        let look = Look::resolve(None, "light", Language::English, true, None);
        assert_eq!(look.appearance(), Some(WindowAppearance::Light));
        assert!(!look.dark);
        assert_eq!(look.rem, 16.);
        assert_eq!(look.glass(), None);
        assert_eq!(look.background(true), WindowBackgroundAppearance::Opaque);
    }

    #[test]
    fn incomplete_update_keeps_the_last_good_look() {
        let last = Look::resolve(Some(br#"{"version":1,"theme":"dark","colors":{},"text_percent":125}"#), "", Language::English, false, None);
        assert_eq!(last.rem, 20.);
        assert!(Look::resolve(Some(b"{"), "light", Language::English, false, Some(&last)) == last);
    }

    #[test]
    fn language_follows_valid_look_and_cli_fallback() {
        let json = br#"{"version":1,"theme":"dark","colors":{},"language":"ko-KR"}"#;
        let look = Look::resolve(Some(json), "system", Language::English, false, None);
        assert_eq!(look.palette.language, Language::Korean);
        assert_eq!(look.palette.tr("Settings"), "설정");
        assert_eq!(Look::resolve(None, "system", Language::Korean, false, None).palette.language, Language::Korean);
    }

}
