//! Which proxy a request goes through: the one Windows (or the environment) is set to, one the user typed, or none.
//!
//! Only the HTTP and HTTPS downloads: torrents have connections of their own and do not use it.

use std::sync::Mutex;

use ureq::{Proxy, ProxyProtocol};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ProxyMode {
    #[default]
    System,
    Manual,
    Direct,
}

impl ProxyMode {
    pub fn name(self) -> &'static str {
        match self {
            ProxyMode::System => "system",
            ProxyMode::Manual => "manual",
            ProxyMode::Direct => "direct",
        }
    }

    pub fn from_name(name: &str) -> Option<ProxyMode> {
        [ProxyMode::System, ProxyMode::Manual, ProxyMode::Direct].into_iter().find(|m| m.name() == name)
    }
}

// (no Debug: it holds the password)
#[derive(Clone, Default, PartialEq, Eq)]
pub struct ProxyConfig {
    pub mode: ProxyMode,
    /// `http://`, `https://`, `socks4://`, `socks4a://`, `socks5://` or `socks5h://`; a bare `host:port` is an HTTP proxy. Without a
    /// name and password in it ([`split_credentials`]).
    pub url: String,
    pub username: Option<String>,
    pub password: Option<String>,
    /// The hosts a manual proxy is not used for, as Windows writes them: `localhost;192.168.*;<local>`.
    pub bypass: String,
}

static CURRENT: Mutex<Option<ProxyConfig>> = Mutex::new(None);

/// What every request from now on goes by, those of the running downloads too.
pub fn set_proxy(cfg: ProxyConfig) {
    *CURRENT.lock().unwrap() = Some(cfg);
}

pub fn proxy() -> ProxyConfig {
    CURRENT.lock().unwrap().clone().unwrap_or_default()
}

/// The address without `name:password@`, and those two apart: the address is shown and saved as it is, the password is not.
pub fn split_credentials(address: &str) -> (String, Option<String>, Option<String>) {
    let address = address.trim();
    let start = address.find("://").map_or(0, |i| i + 3);
    let end = address[start..].find(['/', '?', '#']).map_or(address.len(), |i| start + i);
    let Some(at) = address[start..end].rfind('@').map(|i| start + i) else { return (address.to_string(), None, None) };
    let (name, password) = address[start..at].split_once(':').unwrap_or((&address[start..at], ""));
    let decoded = |s: &str| (!s.is_empty()).then(|| String::from_utf8_lossy(&crate::names::percent_decode(s)).into_owned());
    (format!("{}{}", &address[..start], &address[at + 1..]), decoded(name), decoded(password))
}

/// The proxy at `address`. A SOCKS5 proxy is asked to look the host up itself, as browsers do: the names the user visits would
/// otherwise still go to the DNS server of the network they are on.
fn proxy_at(address: &str, username: Option<&str>, password: Option<&str>) -> Result<Proxy, String> {
    let bad = |e: ureq::Error| format!("the proxy address is not valid: {e}");
    let address = address.trim();
    if address.is_empty() {
        return Err("the proxy address is empty".into());
    }
    let full = if address.contains("://") { address.to_string() } else { format!("http://{address}") };
    let parsed = Proxy::new(&full).map_err(bad)?;
    // (a port that is none was left out without a word, and the scheme's own was used)
    let place = full.split("://").nth(1).unwrap_or_default().split('/').next().unwrap_or_default();
    let place = place.rsplit('@').next().unwrap_or_default();
    if let Some((host, port)) = place.rsplit_once(':')
        && (!host.contains(':') || host.ends_with(']'))
        && !port.parse::<u16>().is_ok_and(|p| p > 0)
    {
        return Err("the proxy's port is not a number from 1 to 65535".into());
    }
    let protocol = if parsed.protocol() == ProxyProtocol::Socks5 { ProxyProtocol::Socks5h } else { parsed.protocol() };
    let mut p = Proxy::builder(protocol).host(parsed.host()).port(parsed.port());
    if let Some(name) = username.or(parsed.username()) {
        p = p.username(name);
    }
    if let Some(word) = password.or(parsed.password()) {
        p = p.password(word);
    }
    p.build().map_err(bad)
}

/// Whether a manual proxy can be used as it is written.
pub fn check(cfg: &ProxyConfig) -> Result<(), String> {
    match cfg.mode {
        ProxyMode::Manual => proxy_at(&cfg.url, cfg.username.as_deref(), cfg.password.as_deref()).map(drop),
        _ => Ok(()),
    }
}

/// The proxy for one address (asked again for each redirect: the next host may be one that is reached without it).
pub(crate) fn for_address(cfg: &ProxyConfig, url: &str) -> Result<Option<Proxy>, String> {
    let (scheme, host, _) = crate::job::url_scope(url).ok_or("not an http or https address")?;
    match cfg.mode {
        ProxyMode::Direct => Ok(None),
        ProxyMode::Manual if bypassed(&host, &cfg.bypass) => Ok(None),
        ProxyMode::Manual => proxy_at(&cfg.url, cfg.username.as_deref(), cfg.password.as_deref()).map(Some),
        // (Windows never sends this computer's own addresses to a proxy)
        ProxyMode::System if is_this_computer(&host) => Ok(None),
        ProxyMode::System => match windows_proxy() {
            Some((_, bypass)) if bypassed(&host, &bypass) => Ok(None),
            Some((server, _)) => server_for(&server, &scheme).map(|s| proxy_at(&s, None, None)).transpose(),
            // (`HTTPS_PROXY` and the like; `NO_PROXY` is in it, and the client goes by it)
            None => Ok(Proxy::try_from_env()),
        },
    }
}

/// How a proxy is named to the user: never with its password.
pub(crate) fn label(p: Option<&Proxy>) -> String {
    let Some(p) = p else { return "direct".into() };
    let scheme = match p.protocol() {
        ProxyProtocol::Http => "http",
        ProxyProtocol::Https => "https",
        ProxyProtocol::Socks4 => "socks4",
        ProxyProtocol::Socks4A => "socks4a",
        _ => "socks5",
    };
    format!("{scheme}://{}:{}", p.host(), p.port())
}

fn is_this_computer(host: &str) -> bool {
    host == "localhost"
        || host.ends_with(".localhost")
        || host.trim_matches(['[', ']']).parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

/// Whether `host` is in a list as Windows keeps it (`ProxyOverride`): `;` between the entries, `*` for anything, `<local>` for the
/// names without a dot. A `,` is taken for a `;`: other programs use it, and the settings ask for it.
fn bypassed(host: &str, list: &str) -> bool {
    let host = host.trim_matches(['[', ']']).trim_end_matches('.').to_ascii_lowercase();
    list.split([';', ',']).map(|e| e.trim().to_ascii_lowercase()).filter(|e| !e.is_empty()).any(|e| match e.as_str() {
        "<local>" => !host.contains(['.', ':']),
        _ => matches(e.as_bytes(), host.as_bytes()),
    })
}

fn matches(pattern: &[u8], text: &[u8]) -> bool {
    // (the last `*` and where its text began: when the rest does not fit, the `*` takes one more)
    let (mut p, mut t, mut star) = (0, 0, None);
    while t < text.len() {
        if pattern.get(p) == Some(&b'*') {
            star = Some((p, t));
            p += 1;
        } else if pattern.get(p) == Some(&text[t]) {
            p += 1;
            t += 1;
        } else if let Some((at, from)) = star {
            p = at + 1;
            t = from + 1;
            star = Some((at, t));
        } else {
            return false;
        }
    }
    pattern[p..].iter().all(|&c| c == b'*')
}

/// The proxy for `scheme` in Windows' `ProxyServer`: one for everything (`host:port`), or one for each kind
/// (`http=host:port;https=host:port;socks=host:port`), where a kind that is not named goes to the SOCKS one, or without any.
fn server_for(servers: &str, scheme: &str) -> Option<String> {
    let entries = || servers.split([';', ' ']).map(str::trim).filter(|e| !e.is_empty());
    let of = |kind: &str| entries().filter_map(|e| e.split_once('=')).find(|(k, v)| k.trim().eq_ignore_ascii_case(kind) && !v.trim().is_empty()).map(|(_, v)| v.trim());
    let with = |scheme: &str, v: &str| if v.contains("://") { v.to_string() } else { format!("{scheme}://{v}") };
    of(scheme)
        .map(|v| with("http", v))
        .or_else(|| of("socks").map(|v| with("socks5", v)))
        .or_else(|| entries().find(|e| !e.contains('=')).map(|v| with("http", v)))
}

/// Windows' own proxy and the hosts that go without it, when one is switched on. (A setup script is not read.)
#[cfg(windows)]
fn windows_proxy() -> Option<(String, String)> {
    let on = registry("ProxyEnable", 0x10 /* RRF_RT_REG_DWORD */)?;
    if on.iter().all(|&w| w == 0) {
        return None;
    }
    let text = |name| {
        let wide = registry(name, 0x2 /* RRF_RT_REG_SZ */)?;
        Some(String::from_utf16_lossy(wide.split(|&c| c == 0).next()?))
    };
    Some((text("ProxyServer").filter(|s| !s.trim().is_empty())?, text("ProxyOverride").unwrap_or_default()))
}

#[cfg(not(windows))]
fn windows_proxy() -> Option<(String, String)> {
    None
}

/// A value of the user's Internet Settings, in 16-bit units.
#[cfg(windows)]
fn registry(name: &str, kind: u32) -> Option<Vec<u16>> {
    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn RegGetValueW(key: isize, subkey: *const u16, name: *const u16, flags: u32, kind: *mut u32, data: *mut u16, bytes: *mut u32) -> i32;
    }
    const HKEY_CURRENT_USER: isize = 0x8000_0001_u32 as i32 as isize;
    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let (key, name) = (wide(r"Software\Microsoft\Windows\CurrentVersion\Internet Settings"), wide(name));
    let mut bytes = 0u32;
    // SAFETY: both names end with a zero; the first call asks for the size only, the second gets a buffer of that size.
    unsafe {
        if RegGetValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr(), kind, std::ptr::null_mut(), std::ptr::null_mut(), &mut bytes) != 0 {
            return None;
        }
        let mut data = vec![0u16; (bytes as usize).div_ceil(2)];
        let got = RegGetValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr(), kind, std::ptr::null_mut(), data.as_mut_ptr(), &mut bytes);
        (got == 0).then_some(data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manual(url: &str, bypass: &str) -> ProxyConfig {
        ProxyConfig { mode: ProxyMode::Manual, url: url.into(), bypass: bypass.into(), ..Default::default() }
    }

    #[test]
    fn windows_proxy_settings_are_read_as_windows_reads_them() {
        assert_eq!(server_for("127.0.0.1:7897", "https").as_deref(), Some("http://127.0.0.1:7897"));
        let each = "http=a:1;https=b:2;socks=c:3";
        assert_eq!(server_for(each, "http").as_deref(), Some("http://a:1"));
        assert_eq!(server_for(each, "https").as_deref(), Some("http://b:2"));
        assert_eq!(server_for("http=a:1;socks=c:3", "https").as_deref(), Some("socks5://c:3"));
        assert_eq!(server_for("http=a:1", "https"), None);
        assert_eq!(server_for("", "https"), None);
    }

    #[test]
    fn the_hosts_that_go_without_the_proxy() {
        let list = "localhost; 127.*;*.corp.example;10.*.1;<local>";
        for host in ["localhost", "127.0.0.1", "API.corp.example", "10.2.3.1", "nas"] {
            assert!(bypassed(host, list), "{host}");
        }
        for host in ["example.com", "corp.example", "10.2.3.4", "[2001:db8::1]"] {
            assert!(!bypassed(host, list), "{host}");
        }
        assert!(!bypassed("example.com", ""));
        for host in ["localhost", "nas.local", "127.0.0.1"] {
            assert!(bypassed(host, "localhost, *.local,127.0.0.1"), "{host}");
        }
        for url in ["http://a:99999", "a:0", "socks5://me:pw@a:x", "http://[::1]:70000"] {
            assert!(check(&manual(url, "")).is_err(), "{url}");
        }
        for url in ["a", "a:8080", "http://me:p:w@a:1/", "http://[::1]:8080", "http://[::1]"] {
            assert!(check(&manual(url, "")).is_ok(), "{url}");
        }
        let cfg = manual("127.0.0.1:1", "192.168.*");
        assert!(for_address(&cfg, "http://192.168.1.5/f").unwrap().is_none());
        assert!(for_address(&cfg, "https://example.com/f").unwrap().is_some());
        // the system's proxy never gets this computer's own addresses
        for url in ["http://localhost:8/f", "http://127.0.0.1/f", "http://[::1]:8/f"] {
            assert!(for_address(&ProxyConfig::default(), url).unwrap().is_none(), "{url}");
        }
    }

    #[test]
    fn a_password_in_the_address_is_taken_out_of_it() {
        let (url, name, word) = split_credentials("socks5://me%40home:p%3Aw@127.0.0.1:1080");
        assert_eq!((url.as_str(), name.as_deref(), word.as_deref()), ("socks5://127.0.0.1:1080", Some("me@home"), Some("p:w")));
        assert_eq!(split_credentials("127.0.0.1:80"), ("127.0.0.1:80".into(), None, None));
        let p = proxy_at(&url, name.as_deref(), word.as_deref()).unwrap();
        assert_eq!((p.username(), p.password()), (Some("me@home"), Some("p:w")));
        assert_eq!(label(Some(&p)), "socks5://127.0.0.1:1080");
    }

    #[test]
    fn a_socks5_proxy_looks_the_names_up_itself() {
        let p = proxy_at("socks5://127.0.0.1:1080", None, None).unwrap();
        assert_eq!(p.protocol(), ProxyProtocol::Socks5h);
        assert!(!p.resolve_target());
    }

    #[test]
    fn an_address_that_is_no_proxy_is_refused() {
        for bad in ["", "ftp://127.0.0.1:21", "http://"] {
            assert!(check(&manual(bad, "")).is_err(), "{bad}");
        }
        assert!(check(&manual("proxy.example:3128", "")).is_ok());
    }
}
