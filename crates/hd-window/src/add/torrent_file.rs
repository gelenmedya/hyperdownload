use std::io::Read;
use std::path::Path;
use crate::ui_error::UiError;

/// Read no more than one byte above the preview limit, keeping OS errors as diagnostics.
pub fn read(path: &Path, limit: u64) -> Result<Vec<u8>, UiError> {
    let mut data = vec![];
    std::fs::File::open(path).and_then(|file| file.take(limit + 1).read_to_end(&mut data))
        .map_err(|e| UiError::WithDiagnostic("Cannot open the torrent. {}", e.to_string()))?;
    Ok(data)
}

pub fn validate(data: &[u8], limit: u64) -> Result<(), UiError> {
    if data.is_empty() || data.len() as u64 > limit {
        return Err(UiError::Text("Expected a torrent up to 64 MiB."));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::Language;

    #[test]
    fn real_missing_file_keeps_diagnostic_and_uses_current_locale() {
        let dir = std::env::temp_dir().join(format!("hd-preview-missing-{}", std::process::id()));
        // This test doesn't read or create user files.
        let path = dir.join("missing.torrent");
        assert!(!path.exists());
        let expected = std::fs::File::open(&path).unwrap_err().to_string();
        let error = read(&path, 64).unwrap_err();
        assert_eq!(error.display(Language::Korean), format!("토렌트 파일을 열 수 없습니다. {expected}"));
        assert_eq!(error.display(Language::English), format!("Cannot open the torrent. {expected}"));
    }

    #[test]
    fn preview_size_validation_is_language_neutral_until_display() {
        assert!(validate(&[1, 2], 2).is_ok());
        for data in [&[][..], &[1, 2, 3][..]] {
            let error = validate(data, 2).unwrap_err();
            assert_eq!(error.display(Language::English), "Expected a torrent up to 64 MiB.");
            assert_eq!(error.display(Language::Korean), "64 MiB 이하의 토렌트 파일이 필요합니다.");
        }
    }
}
