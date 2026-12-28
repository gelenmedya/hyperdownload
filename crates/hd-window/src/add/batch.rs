use std::collections::HashSet;
use std::path::Path;

use url::Url;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind { Http, Magnet, TorrentUrl, File, Invalid, Duplicate }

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
                .find(|(k, _)| k == "dn").map(|(_, v)| v.into_owned())).unwrap_or_else(|| hd_i18n::tr("Magnet link").into()),
            Kind::Http | Kind::TorrentUrl => Url::parse(&self.source).map(|u|
                format!("{}{}", u.host_str().unwrap_or_default(), u.path())).unwrap_or_default(),
            _ => self.source.clone(),
        }
    }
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
            let kind = if url.path().to_ascii_lowercase().ends_with(".torrent") { Kind::TorrentUrl } else { Kind::Http };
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
}
