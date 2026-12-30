use std::collections::HashSet;
use std::path::Path;

use url::Url;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind { Http, Video, Magnet, TorrentUrl, File, Invalid, Duplicate }

#[derive(Clone)]
pub struct Line {
    pub number: usize,
    pub source: String,
    pub kind: Kind,
}

impl Line {
    pub fn valid(&self) -> bool { !matches!(self.kind, Kind::Invalid | Kind::Duplicate) }

    pub fn label(&self) -> String {
        match self.kind {
            Kind::Magnet => Url::parse(&self.source).ok().and_then(|u| u.query_pairs()
                .find(|(k, _)| k == "dn").map(|(_, v)| v.into_owned())).unwrap_or_else(|| "Magnet link".into()),
            Kind::Http | Kind::Video | Kind::TorrentUrl => Url::parse(&self.source).map(|u|
                format!("{}{}", u.host_str().unwrap_or_default(), u.path())).unwrap_or_default(),
            _ => self.source.clone(),
        }
    }
}

pub fn is_youtube_url(url: &Url) -> bool {
    let Some(host) = url.host_str().map(|h| h.to_ascii_lowercase()) else { return false };
    let path = url.path();
    if host == "youtu.be" {
        return path.len() >= 2 && path.starts_with('/');
    }
    if matches!(
        host.as_str(),
        "youtube.com"
            | "www.youtube.com"
            | "m.youtube.com"
            | "music.youtube.com"
            | "youtube-nocookie.com"
            | "www.youtube-nocookie.com"
    ) {
        return path == "/watch"
            || path == "/playlist"
            || path.starts_with("/shorts/")
            || path.starts_with("/live/")
            || path.starts_with("/embed/")
            || path.starts_with("/playlist/");
    }
    false
}

fn classify(text: &str) -> (Kind, String) {
    let invalid = || (Kind::Invalid, text.to_owned());
    let path = Path::new(text);
    if path.is_absolute() && path.extension().is_some_and(|e| e.eq_ignore_ascii_case("torrent")) {
        return (Kind::File, text.into());
    }
    let Ok(url) = Url::parse(text) else { return invalid() };
    match url.scheme() {
        "file" if url.host_str().is_none() => {
            let Ok(path) = url.to_file_path() else { return invalid() };
            if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("torrent")) {
                return (Kind::File, path.to_string_lossy().into_owned());
            }
            invalid()
        }
        "magnet" if url.query_pairs().any(|(k, v)| {
            let value = v.to_ascii_lowercase();
            k == "xt" && ["urn:btih:", "urn:btmh:"].iter().any(|p| value.strip_prefix(*p).is_some_and(|h| !h.is_empty()))
        }) => (Kind::Magnet, url.to_string()),
        "http" | "https" if text.contains("://") && url.host().is_some() && !text.contains(char::is_whitespace) => {
            let kind = if url.path().to_ascii_lowercase().ends_with(".torrent") {
                Kind::TorrentUrl
            } else if is_youtube_url(&url) {
                Kind::Video
            } else {
                Kind::Http
            };
            (kind, url.to_string())
        }
        _ => invalid(),
    }
}

pub fn parse(text: &str) -> Vec<Line> {
    let mut seen = HashSet::new();
    text.lines().enumerate().filter_map(|(i, raw)| {
        let text = raw.trim().trim_matches('"').trim();
        if text.is_empty() || text.starts_with('#') { return None; }
        let (mut kind, source) = classify(text);
        if kind != Kind::Invalid && !seen.insert(source.clone()) { kind = Kind::Duplicate; }
        Some(Line { number: i + 1, kind, source })
    }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pasted_lines_preserve_numbers_and_ignore_uri_list_comments() {
        let lines = parse("# links\r\n MAGNET:?xt=urn:btih:abc&dn=Film \r\nhttps://example.com/a\r\n\nhttp://example.com/x.TORRENT?key=1\njunk\nhttps://EXAMPLE.com/a");
        assert_eq!(lines.iter().map(|l| l.kind).collect::<Vec<_>>(),
            [Kind::Magnet, Kind::Http, Kind::TorrentUrl, Kind::Invalid, Kind::Duplicate]);
        assert_eq!(lines[0].label(), "Film");
        assert_eq!(lines[3].number, 6);
        assert_eq!(lines.iter().filter(|l| l.valid()).count(), 3);
    }

    #[test]
    fn rejects_incomplete_or_unrelated_links_and_keeps_spaces_in_file_names() {
        assert!(parse("http://\nmagnet:?dn=only\nftp://host/a\nbad.torrent\nhttps://a/b c").iter().all(|l| !l.valid()));
        let path = std::env::temp_dir().join("movie 1.torrent");
        let text = format!("\"{}\"\n{}", path.display(), Url::from_file_path(&path).unwrap());
        assert_eq!(parse(&text).iter().map(|l| l.kind).collect::<Vec<_>>(), [Kind::File, Kind::Duplicate]);
    }

    #[test]
    fn detects_youtube_urls_as_video_and_keeps_regular_links_http() {
        let yt = [
            "https://www.youtube.com/watch?v=dQw4w9WgXcQ",
            "https://youtu.be/dQw4w9WgXcQ?t=10",
            "https://m.youtube.com/shorts/abcdef123",
            "https://music.youtube.com/watch?v=xyz",
            "https://www.youtube.com/playlist?list=PL12345",
            "https://www.youtube.com/live/liveid123",
            "https://www.youtube-nocookie.com/embed/dQw4w9WgXcQ",
        ];
        for url in yt {
            let parsed = parse(url);
            assert_eq!(parsed.len(), 1, "{url}");
            assert_eq!(parsed[0].kind, Kind::Video, "{url}");
            assert!(parsed[0].valid(), "{url}");
        }
        for url in ["https://example.com/watch?v=1", "https://youtube.com/", "https://youtu.be/"] {
            let parsed = parse(url);
            assert_eq!(parsed[0].kind, Kind::Http, "{url}");
        }
    }
}
