use crate::i18n::Language;

/// Store first-party error text as a catalog key until rendering. Backend and OS
/// diagnostics remain opaque values, not lookup keys.
#[derive(Clone, Debug)]
pub enum UiError {
    Text(&'static str),
    WithDiagnostic(&'static str, String),
    Raw(String),
}

impl From<String> for UiError {
    fn from(value: String) -> Self { Self::Raw(value) }
}

impl UiError {
    pub fn display(&self, language: Language) -> String {
        match self {
            Self::Text(key) => language.tr(key).to_owned(),
            Self::WithDiagnostic(template, detail) => language.format(template, &[detail]),
            Self::Raw(detail) => detail.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn native_settings_errors_follow_current_locale_without_reinterpreting_diagnostics() {
        let error = UiError::Text("Could not register hyperdownload with Windows.");
        assert_eq!(error.display(Language::English), "Could not register hyperdownload with Windows.");
        assert_eq!(error.display(Language::Korean), "Windows에 hyperdownload를 등록할 수 없습니다.");
        let detail = r"C:\rustyfiles{one}.exe: missing file";
        let error = UiError::WithDiagnostic("Could not open rustyfiles. {}", detail.into());
        assert_eq!(error.display(Language::Korean), format!("rustyfiles를 열 수 없습니다. {detail}"));
        let raw = UiError::from("Could not register hyperdownload with Windows.".to_owned());
        assert_eq!(raw.display(Language::Korean), "Could not register hyperdownload with Windows.");
    }

    #[test]
    fn add_error_uses_current_language_and_preserves_backend_detail() {
        let raw = r"C:\torrent{n}.torrent: access denied";
        let error = UiError::WithDiagnostic("Cannot open the torrent. {}", raw.into());
        assert_eq!(error.display(Language::English), format!("Cannot open the torrent. {raw}"));
        assert_eq!(error.display(Language::Korean), format!("토렌트 파일을 열 수 없습니다. {raw}"));
        assert_eq!(UiError::Text("Missing preview ID.").display(Language::Korean), "미리 보기 ID가 없습니다.");
        // The engine may send a message that happens to match a catalog key. Don't reinterpret it.
        let raw = UiError::from("Missing preview ID.".to_owned());
        assert_eq!(raw.display(Language::Korean), "Missing preview ID.");
    }

}
