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
