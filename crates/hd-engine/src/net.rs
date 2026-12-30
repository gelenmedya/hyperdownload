//! The requests: a first look at the file (its size, whether the server answers byte ranges, its name) and the fetch of one range.

use std::io::Read;
use std::time::Duration;

use ureq::ResponseExt as _;

use crate::proxy::{self, ProxyConfig};
use crate::Request;

const MAX_REDIRECTS: usize = 10;

// Bound read-ahead on each socket. Only the bytes actually returned are charged.
pub(crate) fn read_size(room: usize, global: &crate::Limit, job: &crate::Limit) -> usize {
    [global.rate(), job.rate()].into_iter().filter(|&r| r != 0)
        .fold(room, |n, rate| n.min((rate as usize / 20).max(1)))
}

pub(crate) fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_connect(Some(Duration::from_secs(15)))
        .timeout_recv_response(Some(Duration::from_secs(30)))
        // a stalled connection is given up and its piece asked for again
        // (timeout_per_read restarts on each socket read; timeout_recv_body would kill any stream after 30s total)
        .timeout_per_read(Some(Duration::from_secs(30)))
        // (followed in `get`: each address on the way may need another proxy, or none)
        .max_redirects(0)
        .tls_config(ureq::tls::TlsConfig::builder().root_certs(ureq::tls::RootCerts::PlatformVerifier).build())
        .build()
        .into()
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
    get_through(&proxy::proxy(), agent, url, req, range, validator)
}

fn get_through(cfg: &ProxyConfig, agent: &ureq::Agent, url: &str, req: &Request, range: Option<(u64, Option<u64>)>, validator: Option<&str>) -> Result<ureq::http::Response<ureq::Body>, Fail> {
    let first = url;
    let mut url = url.to_string();
    for hop in 0..=MAX_REDIRECTS {
        // the cookie is the first address's site's: it follows a redirect there, as in a browser, and to nowhere else
        let cookie = hop == 0 || crate::job::cookie_allowed(first, &url);
        let resp = get_once(cfg, agent, &url, req, cookie, range, validator)?;
        if !matches!(resp.status().as_u16(), 301 | 302 | 303 | 307 | 308) {
            return Ok(resp);
        }
        let to = header(&resp, "location").ok_or_else(|| Fail::Again("a redirect without an address".into()))?;
        url = redirected(&url, &to).ok_or_else(|| Fail::Useless("a redirect to an address that is not http or https".into()))?;
    }
    Err(Fail::Useless("too many redirects".into()))
}

/// Where a `Location` leads from `base` (RFC 3986 §5.2): it may be a whole address or only a part of one.
fn redirected(base: &str, to: &str) -> Option<String> {
    let to = to.trim().split('#').next()?;
    // (a `:` before any `/` or `?` ends a scheme)
    if to.find(':').is_some_and(|i| !to[..i].contains(['/', '?'])) {
        return crate::job::url_scope(to).map(|_| to.to_string());
    }
    let base = base.split('#').next()?;
    let (scheme, rest) = base.split_once("://")?;
    if to.starts_with("//") {
        return Some(format!("{scheme}:{to}"));
    }
    if to.is_empty() {
        return Some(base.to_string());
    }
    let before_query = rest.split('?').next()?;
    if to.starts_with('?') {
        return Some(format!("{scheme}://{before_query}{to}"));
    }
    let (host, path) = before_query.split_once('/').unwrap_or((before_query, ""));
    let (to_path, query) = to.find('?').map_or((to, ""), |i| to.split_at(i));
    let whole = match to_path.strip_prefix('/') {
        Some(p) => p.to_string(),
        None => format!("{}{to_path}", path.rfind('/').map_or("", |i| &path[..=i])),
    };
    let mut parts: Vec<&str> = Vec::new();
    let mut names = whole.split('/').peekable();
    while let Some(name) = names.next() {
        let last = names.peek().is_none();
        match name {
            "." | ".." => {
                if name == ".." {
                    parts.pop();
                }
                if last {
                    parts.push("");
                }
            }
            _ => parts.push(name),
        }
    }
    Some(format!("{scheme}://{host}/{}{query}", parts.join("/")))
}

/// One request through `cfg`, to see whether it works: the status it was answered with, the milliseconds it took, and the proxy it
/// went through.
pub fn test_proxy(cfg: &ProxyConfig, url: &str) -> Result<(u16, u64, String), String> {
    let through = proxy::label(proxy::for_address(cfg, url)?.as_ref());
    let started = std::time::Instant::now();
    let resp = get_through(cfg, &agent(), url, &Request::default(), Some((0, Some(0))), None).map_err(|e| e.to_string())?;
    Ok((resp.status().as_u16(), started.elapsed().as_millis() as u64, through))
}

fn get_once(cfg: &ProxyConfig, agent: &ureq::Agent, url: &str, req: &Request, cookie: bool, range: Option<(u64, Option<u64>)>, validator: Option<&str>) -> Result<ureq::http::Response<ureq::Body>, Fail> {
    // The file as it is, not compressed for the way: without this line a server may choose any compression (RFC 9110 §12.5.3), and
    // the compressed bytes were saved under the file's name.
    // (connections are kept apart by their proxy, so one that is open is not used for another one)
    let mut r = agent.get(url).config().proxy(proxy::for_address(cfg, url).map_err(Fail::Again)?).build().header("Accept-Encoding", "identity");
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
    if let Some(v) = req.cookie.as_ref().filter(|_| cookie) {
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
    use super::*;
    use std::io::Write;
    use std::net::{TcpListener, TcpStream};
    use std::sync::{Arc, Mutex};
    use std::thread;

    #[test]
    fn the_size_from_a_content_range() {
        assert_eq!(super::total_of_content_range("bytes 0-0/12345"), Some(12345));
        assert_eq!(super::total_of_content_range("bytes 0-99/*"), None);
    }

    #[test]
    fn where_a_redirect_leads() {
        let base = "https://a.example/x/y/f.zip?k=1#part";
        for (to, there) in [
            ("http://b.example/g", "http://b.example/g"),
            ("HTTPS://b.example/g#top", "HTTPS://b.example/g"),
            ("//b.example/g", "https://b.example/g"),
            ("/g?u=http://c/", "https://a.example/g?u=http://c/"),
            ("g.zip", "https://a.example/x/y/g.zip"),
            ("../g.zip?q=/../", "https://a.example/x/g.zip?q=/../"),
            ("../../../g", "https://a.example/g"),
            ("./", "https://a.example/x/y/"),
            ("?k=2", "https://a.example/x/y/f.zip?k=2"),
        ] {
            assert_eq!(redirected(base, to).as_deref(), Some(there), "{to}");
        }
        assert_eq!(redirected("http://a.example", "g").as_deref(), Some("http://a.example/g"));
        for to in ["ftp://b.example/g", "file:///C:/g", "javascript:alert(1)"] {
            assert_eq!(redirected(base, to), None, "{to}");
        }
    }

    fn listen(answer: impl Fn(TcpStream) + Send + Sync + 'static) -> u16 {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let answer = Arc::new(answer);
        thread::spawn(move || {
            for c in l.incoming().flatten() {
                let answer = answer.clone();
                thread::spawn(move || answer(c));
            }
        });
        port
    }

    /// The head of a request, byte by byte: what follows it belongs to the next one.
    fn head(c: &mut TcpStream) -> String {
        let (mut got, mut b) = (Vec::new(), [0u8]);
        while !got.ends_with(b"\r\n\r\n") && c.read(&mut b).is_ok_and(|n| n == 1) {
            got.push(b[0]);
        }
        String::from_utf8(got).unwrap()
    }

    fn site(answer: String, asked: Arc<Mutex<Vec<String>>>) -> u16 {
        listen(move |mut c| {
            asked.lock().unwrap().push(head(&mut c));
            let _ = c.write_all(answer.as_bytes());
        })
    }

    fn pass_on(client: TcpStream, port: u16) {
        let server = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let (mut a, mut b) = (client.try_clone().unwrap(), server.try_clone().unwrap());
        thread::spawn(move || std::io::copy(&mut a, &mut b));
        let (mut server, mut client) = (server, client);
        let _ = std::io::copy(&mut server, &mut client);
        let _ = client.shutdown(std::net::Shutdown::Both);
    }

    fn manual(url: String, bypass: &str) -> ProxyConfig {
        ProxyConfig { mode: crate::ProxyMode::Manual, url, username: Some("me".into()), password: Some("p:w".into()), bypass: bypass.into() }
    }

    const OK: &str = "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok";

    #[test]
    fn each_address_of_a_redirect_goes_through_its_own_proxy_or_none() {
        let asked = Arc::new(Mutex::new(Vec::new()));
        let last = site(OK.into(), asked.clone());
        let first = site(format!("HTTP/1.1 302 Found\r\nLocation: http://localhost:{last}/end\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"), asked.clone());
        let through = Arc::new(Mutex::new(Vec::new()));
        let seen = through.clone();
        let proxy = listen(move |mut c| {
            let h = head(&mut c);
            seen.lock().unwrap().push(h.clone());
            // as many proxies do: a tunnel for https only
            if h.starts_with("CONNECT") {
                let _ = c.write_all(b"HTTP/1.1 405 Method Not Allowed\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                return;
            }
            let (host, path) = h.split_whitespace().nth(1).unwrap().strip_prefix("http://").unwrap().split_once('/').unwrap();
            let mut site = TcpStream::connect(host).unwrap();
            let own: String = h.lines().skip(1).filter(|l| !l.to_ascii_lowercase().starts_with("proxy-")).map(|l| format!("{l}\r\n")).collect();
            site.write_all(format!("GET /{path} HTTP/1.1\r\n{own}").as_bytes()).unwrap();
            let _ = std::io::copy(&mut site, &mut c);
        });
        let req = Request { cookie: Some("sid=1".into()), ..Default::default() };
        let url = format!("http://127.0.0.1:{first}/start");
        let resp = get_through(&manual(format!("127.0.0.1:{proxy}"), "localhost"), &agent(), &url, &req, None, None).unwrap();
        assert_eq!(resp.get_uri().to_string(), format!("http://localhost:{last}/end"));
        assert_eq!(resp.into_body().read_to_string().unwrap(), "ok");
        let through = through.lock().unwrap();
        assert_eq!(through.len(), 1, "the second host goes without the proxy");
        assert!(through[0].starts_with(&format!("GET http://127.0.0.1:{first}/start ")), "{}", through[0]);
        // me:p:w
        assert!(through[0].to_ascii_lowercase().contains("proxy-authorization: basic bwu6cdp3"), "{}", through[0]);
        let asked = asked.lock().unwrap();
        assert!(asked[0].contains("sid=1") && !asked[1].contains("sid=1"), "the cookie stays with the first address");
        assert!(asked.iter().all(|h| !h.to_ascii_lowercase().contains("proxy-authorization")), "no site gets the proxy's password");
    }

    /// What a proxy sees of an https address is the host and no more.
    #[test]
    fn an_https_address_goes_through_a_tunnel() {
        let (tx, rx) = std::sync::mpsc::channel();
        let proxy = listen(move |mut c| tx.send(head(&mut c)).unwrap());
        let req = Request { cookie: Some("sid=1".into()), ..Default::default() };
        let cfg = manual(format!("127.0.0.1:{proxy}"), "");
        assert!(get_through(&cfg, &agent(), "https://files.example/secret?key=1", &req, None, None).is_err());
        let asked = rx.recv().unwrap();
        assert!(asked.starts_with("CONNECT files.example:443 "), "{asked}");
        assert!(!asked.contains("secret") && !asked.contains("sid="), "{asked}");
    }

    #[test]
    fn a_socks5_proxy_gets_the_name_and_not_the_address() {
        let there = site(OK.into(), Arc::default());
        let proxy = listen(move |mut c| {
            let mut n = [0u8; 2];
            c.read_exact(&mut n).unwrap();
            c.read_exact(&mut vec![0u8; n[1] as usize]).unwrap();
            c.write_all(&[5, 2]).unwrap();
            // the name and the password (RFC 1929)
            let mut login = [0u8; 8];
            c.read_exact(&mut login).unwrap();
            assert_eq!(&login, b"\x01\x02me\x03p:w");
            c.write_all(&[1, 0]).unwrap();
            let mut to = [0u8; 5];
            c.read_exact(&mut to).unwrap();
            assert_eq!(to[3], 3, "a name");
            let mut name = vec![0u8; to[4] as usize + 2];
            c.read_exact(&mut name).unwrap();
            assert!(name.starts_with(b"files.example"));
            c.write_all(&[5, 0, 0, 1, 127, 0, 0, 1, 0, 0]).unwrap();
            pass_on(c, there);
        });
        let got = test_proxy(&manual(format!("socks5://127.0.0.1:{proxy}"), ""), "http://files.example/f").unwrap();
        assert_eq!((got.0, got.2), (200, format!("socks5://127.0.0.1:{proxy}")));
    }

    #[test]
    fn a_circle_of_redirects_ends() {
        let there = site("HTTP/1.1 302 Found\r\nLocation: /again\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".into(), Arc::default());
        let direct = ProxyConfig { mode: crate::ProxyMode::Direct, ..Default::default() };
        let got = get_through(&direct, &agent(), &format!("http://127.0.0.1:{there}/"), &Request::default(), None, None);
        assert_eq!(got.err().unwrap().to_string(), "too many redirects");
    }
}
