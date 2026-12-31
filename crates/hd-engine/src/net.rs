//! The requests: a first look at the file (its size, whether the server answers byte ranges, its name) and the fetch of one range.

use std::io::Read;
use std::time::Duration;

use ureq::ResponseExt as _;

use crate::Request;

// Bound read-ahead on each socket. Only the bytes actually returned are charged.
pub(crate) fn read_size(room: usize, global: &crate::Limit, job: &crate::Limit) -> usize {
    [global.rate(), job.rate()].into_iter().filter(|&r| r != 0)
        .fold(room, |n, rate| n.min((rate as usize / 20).max(1)))
}

/// Proxy setting for HTTP/HTTPS downloads (does not affect torrents or loopback RPC).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum HttpProxy {
    /// Use environment variables or Windows system proxy settings (`ureq` default).
    #[default]
    System,
    /// Bypass all proxies explicitly (`.proxy(None)`).
    Direct,
    /// Use a configured HTTP, HTTPS, SOCKS4, SOCKS5, or SOCKS5h proxy URL.
    Manual(String),
    /// Unrecognized non-empty value in configuration; fails closed without falling back.
    Invalid(String),
}

/// Trim whitespace and prepend `http://` when no scheme is provided (`host:port` -> `http://host:port`).
pub fn normalize_http_proxy_url(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if trimmed.contains("://") {
        trimmed.to_string()
    } else {
        format!("http://{trimmed}")
    }
}

/// Mask any `user[:pass]@` credentials inside a proxy URL for logs, errors, and UI display.
pub fn redact_proxy_url(raw: &str) -> String {
    let Some(scheme_end) = raw.find("://") else {
        return raw.to_string();
    };
    let rest_start = scheme_end + 3;
    let rest = &raw[rest_start..];
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    if let Some(at) = authority.rfind('@') {
        format!("{}***@{}", &raw[..rest_start], &rest[at + 1..])
    } else {
        raw.to_string()
    }
}

/// Validate and parse a manual proxy URL into a `ureq::Proxy` without leaking credentials in errors.
pub fn parse_http_proxy(raw: &str) -> Result<ureq::Proxy, String> {
    let normalized = normalize_http_proxy_url(raw);
    if normalized.is_empty() {
        return Err("Manual HTTP proxy URL is empty.".into());
    }
    let candidate = normalized
        .strip_prefix("socks5h://")
        .map(|rest| format!("socks5://{rest}"))
        .unwrap_or_else(|| normalized.clone());
    let scheme_ok = ["http://", "https://", "socks4://", "socks5://", "socks5h://"]
        .iter()
        .any(|p| normalized.len() > p.len() && normalized[..p.len()].eq_ignore_ascii_case(p));
    if !scheme_ok {
        return Err(format!("Unsupported HTTP proxy scheme in {}.", redact_proxy_url(&normalized)));
    }
    ureq::Proxy::new(&candidate)
        .map_err(|e| format!("Invalid HTTP proxy URL ({}): {e}", redact_proxy_url(&normalized)))
}

pub(crate) fn agent(proxy: &HttpProxy) -> Result<ureq::Agent, String> {
    let mut cfg = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_connect(Some(Duration::from_secs(15)))
        .timeout_recv_response(Some(Duration::from_secs(30)))
        // a stalled connection is given up and its piece asked for again
        // (timeout_per_read restarts on each socket read; timeout_recv_body would kill any stream after 30s total)
        .timeout_per_read(Some(Duration::from_secs(30)))
        .max_redirects(10)
        .tls_config(ureq::tls::TlsConfig::builder().root_certs(ureq::tls::RootCerts::PlatformVerifier).build());
    cfg = match proxy {
        HttpProxy::System => cfg,
        HttpProxy::Direct => cfg.proxy(None),
        HttpProxy::Manual(raw) => cfg.proxy(Some(parse_http_proxy(raw)?)),
        HttpProxy::Invalid(raw) => {
            return Err(format!(
                "HTTP proxy mode is unrecognized ('{raw}'; expected system, direct, or manual). Download blocked (fail-closed)."
            ));
        }
    };
    Ok(cfg.build().into())
}

/// What the first answer told.
// (no Debug: the body has none)
pub(crate) struct Probe {
    /// The address after the redirects.
    pub url: String,
    pub total: Option<u64>,
    pub ranges: bool,
    pub name: Option<String>,
    pub validator: Option<String>,
    /// The body of that first answer when the server does not do ranges: it is the download itself (no second request).
    /// (Undone already when the server compressed it for the way: what is read here is the file.)
    pub body: Option<Body>,
}

pub(crate) type Body = Box<dyn Read + Send>;

/// An answer that is not a success.
#[derive(Debug)]
pub(crate) enum Fail {
    /// The server said no (4xx): asking again will not help.
    Refused(u16),
    /// The server answered, with something that is of no use: asking again rarely helps.
    Useless(String),
    /// Anything that may pass (a 5xx, a lost connection, a timeout).
    Again(String),
    /// The file came compressed in a way we cannot undo (its name): saving it would leave a broken file.
    Packed(String),
}

impl std::fmt::Display for Fail {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Fail::Refused(code) => write!(f, "the server refused the download (HTTP {code})"),
            Fail::Useless(e) | Fail::Again(e) => f.write_str(e),
            Fail::Packed(how) => write!(f, "the server sent the file compressed in a way hyperdownload cannot open ({how})"),
        }
    }
}

fn get(agent: &ureq::Agent, url: &str, req: &Request, range: Option<(u64, Option<u64>)>, validator: Option<&str>) -> Result<ureq::http::Response<ureq::Body>, Fail> {
    // The file as it is, not compressed for the way: without this line a server may choose any compression (RFC 9110 §12.5.3), and
    // the compressed bytes were saved under the file's name.
    let mut r = agent.get(url).header("Accept-Encoding", "identity");
    if let Some((from, to)) = range {
        let to = to.map(|t| t.to_string()).unwrap_or_default();
        r = r.header("Range", format!("bytes={from}-{to}"));
    }
    if let Some(v) = validator {
        // the range only if the file is still the one that was started; else the whole file (200), which the caller sees
        r = r.header("If-Range", v);
    }
    if let Some(v) = &req.referer {
        r = r.header("Referer", v);
    }
    if let Some(v) = &req.cookie {
        r = r.header("Cookie", v);
    }
    if let Some(v) = &req.user_agent {
        r = r.header("User-Agent", v);
    }
    r.call().map_err(|e| match e {
        ureq::Error::TooManyRedirects => Fail::Useless("too many redirects".into()),
        e => Fail::Again(e.to_string()),
    })
}

/// A header's value. Bytes beyond ASCII are read as UTF-8 when they are that, else as Latin-1: servers do send a name like
/// `filename="büyük.zip"` raw, which `to_str` refuses.
fn header(resp: &ureq::http::Response<ureq::Body>, name: &str) -> Option<String> {
    let bytes = resp.headers().get(name)?.as_bytes();
    Some(match std::str::from_utf8(bytes) {
        Ok(s) => s.to_string(),
        Err(_) => bytes.iter().map(|&b| char::from(b)).collect(),
    })
}

/// The file's name: what the server calls it, else what the address says.
fn name_of(resp: &ureq::http::Response<ureq::Body>, url: &str) -> Option<String> {
    header(resp, "content-disposition").and_then(|d| crate::names::from_disposition(&d)).or_else(|| crate::names::from_url(url))
}

/// The compression the server put on the answer, `None` for the file as it is. Some send it although `identity` was asked for (a file
/// that is stored compressed).
fn packed(resp: &ureq::http::Response<ureq::Body>, name: Option<&str>) -> Option<String> {
    let how = header(resp, "content-encoding")?.trim().to_ascii_lowercase();
    if how.is_empty() || how == "identity" {
        return None;
    }
    // a server that calls `backup.tar.gz` "gzip-encoded" means the file itself, as browsers take it too
    let gz = matches!(how.as_str(), "gzip" | "x-gzip");
    let own = name.is_some_and(|n| [".gz", ".tgz", ".svgz"].iter().any(|end| n.to_ascii_lowercase().ends_with(end)));
    (!(gz && own)).then_some(how)
}

/// `body` with the compression `how` undone. A cut or damaged one is a read error, never a short file.
fn unpacked(body: Body, how: &str) -> Result<Body, Fail> {
    match how {
        "gzip" | "x-gzip" => Ok(Box::new(flate2::read::MultiGzDecoder::new(body))),
        "deflate" => Ok(Box::new(flate2::read::ZlibDecoder::new(body))),
        _ => Err(Fail::Packed(how.to_string())),
    }
}

/// `bytes 0-0/12345` → 12345 (`*` for an unknown size → None).
pub(crate) fn total_of_content_range(v: &str) -> Option<u64> {
    v.rsplit('/').next()?.trim().parse().ok()
}

pub(crate) fn probe(agent: &ureq::Agent, req: &Request) -> Result<Probe, Fail> {
    let mut resp = get(agent, &req.url, req, Some((0, None)), None)?;
    // (an empty file has no first byte: many servers refuse the range for it, and it could not be downloaded)
    if resp.status().as_u16() == 416 {
        resp = get(agent, &req.url, req, None, None)?;
    }
    let status = resp.status().as_u16();
    if status == 429 {
        return Err(Fail::Again("HTTP 429".into()));
    }
    if (400..500).contains(&status) {
        return Err(Fail::Refused(status));
    }
    if !(200..300).contains(&status) {
        return Err(Fail::Again(format!("HTTP {status}")));
    }
    let url = resp.get_uri().to_string();
    let name = name_of(&resp, &url);
    // RFC 9110 §13.1.5: If-Range accepts only a strong quoted entity-tag ("...") or an HTTP-date.
    // Some servers (e.g. Dropbox) send an unquoted ETag; sending it in If-Range causes 403.
    let validator = header(&resp, "etag")
        .filter(|e| e.starts_with('"') && e.ends_with('"') && e.len() >= 2)
        .or_else(|| header(&resp, "last-modified"));
    if let Some(how) = packed(&resp, name.as_deref()) {
        // Sizes and ranges count the compressed bytes: such a file comes in one stream, with its length known only at its end.
        if status == 206 {
            let cr = header(&resp, "content-range").unwrap_or_default();
            let whole = cr.strip_prefix("bytes 0-").and_then(|v| v.split_once('/')).and_then(|(last, all)| Some((last.trim().parse::<u64>().ok()?, all.trim().parse::<u64>().ok()?)));
            if whole.is_none_or(|(last, all)| last.checked_add(1) != Some(all)) {
                return Err(Fail::Packed(how));
            }
        }
        let body = unpacked(Box::new(resp.into_body().into_reader()), &how)?;
        return Ok(Probe { url, total: None, ranges: false, name, validator, body: Some(body) });
    }
    if status == 206 {
        let cr = header(&resp, "content-range");
        let total = cr.as_deref().and_then(total_of_content_range);
        let starts_at_zero = cr.as_deref().is_some_and(|v| v.starts_with("bytes 0-"));
        // (only with the total known: an unknown total takes the path without ranges, where nothing checks the length, and a capped
        // range would be saved as the whole file)
        let body = if starts_at_zero && total.is_some() { Some(Box::new(resp.into_body().into_reader()) as Body) } else { None };
        return Ok(Probe { url, total, ranges: total.is_some(), name, validator, body });
    }
    let total = header(&resp, "content-length").and_then(|v| v.trim().parse().ok());
    Ok(Probe { url, total, ranges: false, name, validator, body: Some(Box::new(resp.into_body().into_reader())) })
}

/// The body for `[from, to)` of the file. `Err` when the server does not answer that range as asked (it changed, or no ranges now).
pub(crate) fn fetch(agent: &ureq::Agent, url: &str, req: &Request, from: u64, to: u64, validator: Option<&str>) -> Result<impl Read + use<>, Fail> {
    let resp = get(agent, url, req, Some((from, Some(to.saturating_sub(1)))), validator)?;
    let status = resp.status().as_u16();
    if status == 429 {
        return Err(Fail::Again("HTTP 429".into()));
    }
    if (400..500).contains(&status) && status != 416 {
        return Err(Fail::Refused(status));
    }
    if status >= 500 {
        return Err(Fail::Again(format!("HTTP {status}")));
    }
    if status != 206 {
        return Err(Fail::Useless(format!("the server did not answer the range (HTTP {status}): the file may have changed")));
    }
    let starts = header(&resp, "content-range").and_then(|v| v.strip_prefix("bytes ")?.split('-').next()?.trim().parse::<u64>().ok());
    if starts != Some(from) {
        return Err(Fail::Useless("the server answered another range".into()));
    }
    // (the first look found the file as it is: compressed bytes in the middle of it would break it)
    if let Some(how) = packed(&resp, name_of(&resp, url).as_deref()) {
        return Err(Fail::Again(format!("the server compressed a part of the file ({how})")));
    }
    Ok(resp.into_body().into_reader())
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_size_from_a_content_range() {
        assert_eq!(super::total_of_content_range("bytes 0-0/12345"), Some(12345));
        assert_eq!(super::total_of_content_range("bytes 0-99/*"), None);
    }

    #[test]
    fn normalize_redact_and_parse_proxy_urls() {
        assert_eq!(super::normalize_http_proxy_url("  "), "");
        assert_eq!(super::normalize_http_proxy_url("127.0.0.1:8080"), "http://127.0.0.1:8080");
        assert_eq!(super::normalize_http_proxy_url("socks5h://u:p@127.0.0.1:1080"), "socks5h://u:p@127.0.0.1:1080");
        assert_eq!(super::redact_proxy_url("http://alice:secret@127.0.0.1:8080/path"), "http://***@127.0.0.1:8080/path");
        assert_eq!(super::redact_proxy_url("socks5h://user@127.0.0.1:1080"), "socks5h://***@127.0.0.1:1080");
        assert_eq!(super::redact_proxy_url("http://127.0.0.1:8080"), "http://127.0.0.1:8080");
        assert!(super::parse_http_proxy("").is_err());
        assert!(super::parse_http_proxy("ftp://127.0.0.1:21").is_err());
        assert!(super::parse_http_proxy("http://127.0.0.1:8080").is_ok());
        assert!(super::parse_http_proxy("socks5h://alice:secret@127.0.0.1:1080").is_ok());
        assert!(super::parse_http_proxy("127.0.0.1:8080").is_ok());
        let err = super::parse_http_proxy("ftp://alice:secret@127.0.0.1:21").unwrap_err();
        assert!(!err.contains("secret"), "error leaked password: {err}");
    }
}
