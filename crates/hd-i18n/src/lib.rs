//! Automatic UI localization. No saved preference or command-line language override.
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Language { English, Russian }

impl Language {
    pub fn tag(self) -> &'static str {
        match self { Self::English => "en", Self::Russian => "ru" }
    }
}

pub fn from_preferences<'a>(tags: impl IntoIterator<Item = &'a str>) -> Language {
    for tag in tags {
        match tag.split(['-', '_', '.', '@']).next().unwrap_or_default().to_ascii_lowercase().as_str() {
            "ru" => return Language::Russian,
            "en" => return Language::English,
            _ => {}
        }
    }
    Language::English
}

pub fn language() -> Language {
    static LANGUAGE: OnceLock<Language> = OnceLock::new();
    *LANGUAGE.get_or_init(system_language)
}

#[cfg(windows)]
fn system_language() -> Language {
    // These are Windows display-language preferences, not regional date/number settings.
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetUserPreferredUILanguages(flags: u32, count: *mut u32, buffer: *mut u16, size: *mut u32) -> i32;
        fn GetUserDefaultUILanguage() -> u16;
    }
    let (mut count, mut size) = (0, 0);
    unsafe {
        if GetUserPreferredUILanguages(8, &mut count, std::ptr::null_mut(), &mut size) != 0 && size > 0 {
            let mut buffer = vec![0u16; size as usize];
            if GetUserPreferredUILanguages(8, &mut count, buffer.as_mut_ptr(), &mut size) != 0 {
                let tags: Vec<_> = buffer.split(|c| *c == 0).filter(|s| !s.is_empty())
                    .map(String::from_utf16_lossy).collect();
                return from_preferences(tags.iter().map(String::as_str));
            }
        }
        if GetUserDefaultUILanguage() & 0x3ff == 0x19 { Language::Russian } else { Language::English }
    }
}

#[cfg(not(windows))]
fn system_language() -> Language {
    for name in ["LC_ALL", "LC_MESSAGES", "LANGUAGE", "LANG"] {
        if let Ok(value) = std::env::var(name) && !value.is_empty() {
            return from_preferences(value.split(':'));
        }
    }
    Language::English
}

pub fn tr(message: &str) -> &str { translate(language(), message) }

pub fn translate(language: Language, message: &str) -> &str {
    if language == Language::Russian { russian(message).unwrap_or(message) } else { message }
}

/// Distinguish labels with different meanings, such as the noun and verb "Download".
pub fn context<'a>(context: &str, message: &'a str) -> &'a str {
    if language() == Language::Russian {
        russian(&format!("{context}\u{4}{message}")).unwrap_or(message)
    } else { message }
}

pub fn catalog(language: Language) -> &'static str {
    if language == Language::Russian { include_str!("../locales/ru.json") } else { "{}" }
}

pub fn decimal(value: String) -> String {
    if language() == Language::Russian { value.replace('.', ",") } else { value }
}

include!(concat!(env!("OUT_DIR"), "/messages.rs"));

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn follows_supported_system_display_languages_in_order() {
        for tags in [["ru-RU", "en-US"], ["ru_BY.UTF-8", "en"], ["RU", "en"]] {
            assert_eq!(from_preferences(tags), Language::Russian);
        }
        assert_eq!(from_preferences(["en-US", "ru-RU"]), Language::English);
        assert_eq!(from_preferences(["de-DE", "ru-RU"]), Language::Russian);
        assert_eq!(from_preferences(["de-DE"]), Language::English);
        assert_eq!(from_preferences(["C"]), Language::English);
        assert_eq!(from_preferences([]), Language::English);
    }

    #[test]
    fn english_and_unknown_messages_are_preserved() {
        assert_eq!(translate(Language::English, "Settings"), "Settings");
        assert_eq!(translate(Language::Russian, "Settings"), "Настройки");
        assert_eq!(translate(Language::Russian, "new message"), "new message");
        assert_eq!(tr_format!("English-only {value}", value = 5), "English-only 5");
    }
}
