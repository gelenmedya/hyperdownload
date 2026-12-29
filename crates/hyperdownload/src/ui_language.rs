//! User-visible tray and notification language follows the same host look as the player.
#[path = "../../hd-window/src/i18n.rs"]
mod catalog;
pub use catalog::Language;

#[cfg(windows)]
pub fn current() -> Language {
    use std::path::PathBuf;
    let fallback = std::env::var("HD_UI_LANGUAGE").ok().map_or(Language::English, |s| Language::from_code(&s));
    let explicit = std::env::var_os("RUSTYFILES_LOOK").filter(|s| !s.is_empty()).map(PathBuf::from);
    let beside = std::env::current_exe().ok().and_then(|exe| exe.ancestors().nth(3).map(|p| p.join("look.json")));
    let installed = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).map(|p| p.join("rustyfiles-addons/look.json"));
    let path = explicit.or_else(|| beside.filter(|p| p.is_file())).or(installed);
    let data = path.and_then(|p| std::fs::read(p).ok());
    from_look(data.as_deref(), fallback)
}

fn from_look(data: Option<&[u8]>, fallback: Language) -> Language {
    let value = data.and_then(|data| serde_json::from_slice::<serde_json::Value>(data).ok())
        .filter(|v| v["version"] == 1 && v["theme"].is_string() && v["colors"].is_object());
    Language::choose(value.as_ref().and_then(|v| v["language"].as_str()), fallback)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn valid_host_overrides_fallback_but_invalid_schema_does_not() {
        assert_eq!(from_look(Some(br#"{"version":1,"theme":"dark","colors":{},"language":"ko-KR"}"#), Language::English), Language::Korean);
        assert_eq!(from_look(Some(br#"{"version":99,"language":"ko"}"#), Language::English), Language::English);
        assert_eq!(from_look(Some(br#"{"version":1,"theme":"dark","colors":{},"language":"system"}"#), Language::Korean), Language::Korean);
        assert_eq!(from_look(None, Language::Korean), Language::Korean);
    }
}
