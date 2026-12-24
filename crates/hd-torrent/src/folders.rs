// Both the Add sheet and unattended downloads use the same folder names.
pub fn by_kind(name: &str) -> Option<&'static str> {
    let name = name.split(['?', '#']).next()?;
    Some(match name.rsplit_once('.')?.1.to_ascii_lowercase().as_str() {
        "mp4" | "mkv" | "webm" | "avi" | "mov" | "wmv" | "m4v" | "ts" | "flv" | "mpg" => "Videos",
        "mp3" | "flac" | "opus" | "ogg" | "m4a" | "wav" | "aac" | "wma" => "Music",
        "zip" | "7z" | "rar" | "tar" | "gz" | "xz" | "bz2" | "iso" | "zst" => "Archives",
        "exe" | "msi" | "msix" | "apk" | "dmg" | "deb" | "rpm" | "appx" => "Programs",
        "pdf" | "txt" | "md" | "epub" | "doc" | "docx" | "xlsx" | "pptx" | "odt" | "csv" => "Documents",
        _ => return None,
    })
}
