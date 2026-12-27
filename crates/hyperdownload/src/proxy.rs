//! The proxy as it is kept in `options.json` and as it comes and goes over RPC. The password is encrypted for this Windows user
//! before it is written, and RPC says only whether there is one.

use hd_engine::{ProxyConfig, ProxyMode};
use serde_json::{Value, json};

const PROTECTED: &str = "dpapi:";

pub fn from_saved(saved: &Value) -> ProxyConfig {
    let text = |key: &str| saved[key].as_str().filter(|s| !s.is_empty()).map(str::to_string);
    ProxyConfig {
        mode: saved["mode"].as_str().and_then(ProxyMode::from_name).unwrap_or_default(),
        url: text("url").unwrap_or_default(),
        username: text("username"),
        password: text("password").and_then(|p| unprotect(&p)),
        bypass: text("bypass").unwrap_or_default(),
    }
}

pub fn to_save(cfg: &ProxyConfig) -> Result<Value, String> {
    let password = cfg.password.as_deref().map(|p| protect(p).ok_or("The proxy password could not be encrypted.")).transpose()?;
    Ok(json!({ "mode": cfg.mode.name(), "url": cfg.url, "username": cfg.username, "password": password, "bypass": cfg.bypass }))
}

pub fn to_show(cfg: &ProxyConfig) -> Value {
    json!({
        "mode": cfg.mode.name(), "url": cfg.url, "username": cfg.username.as_deref().unwrap_or_default(),
        "hasPassword": cfg.password.is_some(), "bypass": cfg.bypass,
    })
}

/// What the caller asks for. `keepPassword` stands for the one in use, which the caller cannot know.
pub fn from_params(asked: &Value, now: &ProxyConfig) -> Result<ProxyConfig, String> {
    if !asked.is_object() {
        return Err("The proxy settings are needed.".into());
    }
    let text = |key: &str| asked[key].as_str().unwrap_or_default().trim().to_string();
    let mode = match asked["mode"].as_str() {
        None => ProxyMode::System,
        Some(name) => ProxyMode::from_name(name).ok_or("The proxy mode is system, manual or direct.")?,
    };
    let (url, name, word) = hd_engine::split_credentials(&text("url"));
    let password = asked["password"].as_str().filter(|p| !p.is_empty()).map(str::to_string).or(word)
        .or_else(|| (asked["keepPassword"] == true).then(|| now.password.clone()).flatten());
    let cfg = ProxyConfig { mode, url, username: Some(text("username")).filter(|n| !n.is_empty()).or(name), password, bypass: text("bypass") };
    hd_engine::check_proxy(&cfg)?;
    Ok(cfg)
}

fn protect(plain: &str) -> Option<String> {
    use base64::Engine as _;
    Some(format!("{PROTECTED}{}", base64::engine::general_purpose::STANDARD.encode(crypt(plain.as_bytes(), true)?)))
}

fn unprotect(saved: &str) -> Option<String> {
    use base64::Engine as _;
    let bytes = base64::engine::general_purpose::STANDARD.decode(saved.strip_prefix(PROTECTED)?).ok()?;
    String::from_utf8(crypt(&bytes, false)?).ok()
}

/// Windows' own encryption for the signed-in user (DPAPI), there or back.
#[cfg(windows)]
fn crypt(input: &[u8], protect: bool) -> Option<Vec<u8>> {
    use windows::Win32::Foundation::{HLOCAL, LocalFree};
    use windows::Win32::Security::Cryptography::{CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData};
    let from = CRYPT_INTEGER_BLOB { cbData: u32::try_from(input.len()).ok()?, pbData: input.as_ptr().cast_mut() };
    let mut to = CRYPT_INTEGER_BLOB::default();
    // SAFETY: `from` is only read; on success `to` is a buffer of the system's, which is copied and given back.
    unsafe {
        if protect {
            CryptProtectData(&from, windows::core::PCWSTR::null(), None, None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut to).ok()?;
        } else {
            CryptUnprotectData(&from, None, None, None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut to).ok()?;
        }
        let out = std::slice::from_raw_parts(to.pbData, to.cbData as usize).to_vec();
        LocalFree(Some(HLOCAL(to.pbData.cast())));
        Some(out)
    }
}

#[cfg(not(windows))]
fn crypt(_: &[u8], _: bool) -> Option<Vec<u8>> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_password_is_neither_saved_nor_shown_as_it_is() {
        let asked = json!({"mode":"manual","url":"http://me:hunter2@127.0.0.1:8080","bypass":"<local>"});
        let cfg = from_params(&asked, &ProxyConfig::default()).unwrap();
        assert_eq!((cfg.url.as_str(), cfg.username.as_deref(), cfg.password.as_deref()), ("http://127.0.0.1:8080", Some("me"), Some("hunter2")));
        let shown = to_show(&cfg);
        assert_eq!(shown["hasPassword"], true);
        assert!(!shown.to_string().contains("hunter2"));
        let saved = to_save(&cfg).unwrap();
        assert!(!saved.to_string().contains("hunter2"));
        assert!(from_saved(&saved) == cfg);
        // what the form sends back when only something else was changed
        let again = json!({"mode":"manual","url":"127.0.0.1:9","username":"me","keepPassword":true});
        assert_eq!(from_params(&again, &cfg).unwrap().password.as_deref(), Some("hunter2"));
        let without = json!({"mode":"manual","url":"127.0.0.1:9","username":"me"});
        assert_eq!(from_params(&without, &cfg).unwrap().password, None);
    }

    #[test]
    fn settings_that_cannot_work_are_refused() {
        for bad in [json!(null), json!({"mode":"tor"}), json!({"mode":"manual"}), json!({"mode":"manual","url":"ftp://a:1"})] {
            assert!(from_params(&bad, &ProxyConfig::default()).is_err(), "{bad}");
        }
        assert!(from_saved(&Value::Null) == ProxyConfig::default());
    }

    #[test]
    fn the_proxy_survives_a_restart_and_a_change_of_other_options() {
        let dir = tempfile::tempdir().unwrap();
        let options = crate::options::Options::read(dir.path());
        assert!(options.proxy() == ProxyConfig::default());
        let cfg = ProxyConfig { mode: ProxyMode::Manual, url: "socks5://127.0.0.1:1080".into(), password: Some("hunter2".into()), ..Default::default() };
        options.set_proxy(dir.path(), &cfg).unwrap();
        options.change(dir.path(), &json!({"hd-slow-mode":true})).unwrap();
        assert!(crate::options::Options::read(dir.path()).proxy() == cfg);
        assert!(!std::fs::read_to_string(dir.path().join("options.json")).unwrap().contains("hunter2"));
        assert!(!options.export(json!({})).to_string().contains("1080"));
    }
}
