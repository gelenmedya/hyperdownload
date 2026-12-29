//! Pure detail-pane UI labels. File names and engine diagnostics remain data.
use crate::i18n::Language;
use crate::model::bytes;
use crate::tree::{Check, File};

pub(super) enum DetailMessage {
    Text(&'static str),
    Raw(String),
}

impl From<String> for DetailMessage {
    fn from(value: String) -> Self { Self::Raw(value) }
}

impl DetailMessage {
    pub(super) fn label(&self, language: Language) -> String {
        match self {
            Self::Text(key) => language.tr(key).to_owned(),
            Self::Raw(message) => message.clone(),
        }
    }
}

pub(super) fn status(language: Language, check: Check) -> &'static str {
    language.tr(match check { Check::All => "Included", Check::Some => "Partly included", Check::None => "Skipped" })
}

pub(super) fn selection_summary(language: Language, selected: usize, total: usize, size: u64) -> String {
    if selected == 0 {
        language.tr("Choose at least one file").into()
    } else {
        language.format("{} of {} files · {}", &[&selected.to_string(), &total.to_string(), &bytes(size)])
    }
}

pub(super) fn playback(file: &File, main: Option<usize>) -> Option<(&'static str, usize, Option<usize>)> {
    match file.kind.as_str() {
        "video" | "audio" => Some(("Play", file.index, None)),
        "subtitle" => Some(("Use as subtitles", main?, Some(file.index))),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn selection_status_and_summary_follow_active_locale() {
        assert_eq!(status(Language::Korean, Check::All), "포함됨");
        assert_eq!(status(Language::Korean, Check::Some), "일부 포함됨");
        assert_eq!(status(Language::Korean, Check::None), "건너뜀");
        assert_eq!(status(Language::English, Check::Some), "Partly included");
        assert_eq!(selection_summary(Language::Korean, 2, 3, 1024), "파일 2개 / 3개 · 1.0 KB");
        assert_eq!(selection_summary(Language::English, 2, 3, 1024), "2 of 3 files · 1.0 KB");
        assert_eq!(selection_summary(Language::Korean, 0, 3, 0), "파일을 하나 이상 선택하세요");
    }

    #[test]
    fn message_is_resolved_at_render_and_raw_error_is_untouched() {
        let msg = DetailMessage::Text("Selection updated");
        assert_eq!(msg.label(Language::English), "Selection updated");
        assert_eq!(msg.label(Language::Korean), "선택 사항을 업데이트했습니다");
        let raw = DetailMessage::from("Selection updated".to_owned());
        assert_eq!(raw.label(Language::Korean), "Selection updated");
    }

    #[test]
    fn play_and_subtitle_actions_use_rpc_indices_after_path_sorting() {
        let t = crate::tree::Tree::parse(&json!({"suggested":["1"],"files":[
            {"index":"1","path":"z.mkv","kind":"video","length":"50"},
            {"index":"2","path":"a.srt","kind":"subtitle","length":"1"},
            {"index":"3","path":"b.mp3","kind":"audio","length":"4"}
        ]})).unwrap();
        assert_eq!(playback(t.file(0).unwrap(), Some(1)), Some(("Use as subtitles", 1, Some(2))));
        assert_eq!(playback(t.file(0).unwrap(), None), None);
        assert_eq!(playback(t.file(1).unwrap(), Some(1)), Some(("Play", 3, None)));
        assert_eq!(playback(t.file(2).unwrap(), Some(1)), Some(("Play", 1, None)));
        assert_eq!(Language::Korean.tr(playback(t.file(0).unwrap(),Some(1)).unwrap().0), "자막으로 사용");
    }
}
