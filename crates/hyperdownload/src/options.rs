use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde_json::{Value, json};

const OPEN: &str = "hd-open-windows-links";
const OFFER: &str = "hd-offer-clipboard";
const SLOW: &str = "hd-slow-mode";
const START: &str = "hd-start-with-windows";
const SWITCHES: [(&str, bool); 18] = [
    (OPEN, true), (OFFER, false), (SLOW, false),
    ("hd-notify-started", true), ("hd-notify-finished", true),
    ("hd-notify-torrents-only", false), ("hd-show-tray", false),
    (START, false), ("hd-sort-by-kind", false), ("hd-ask-files", true),
    ("hd-passthrough", false), ("hd-remember-position", true),
    ("hd-directlook", false), ("hd-video-sites", false),
    ("enable-dht", true), ("bt-enable-lpd", true),
    ("hd-bt-listen", true), ("hd-enable-upnp", true),
];
const PORT: &str = "listen-port";
const SPLIT: &str = "split";
const FOLDER_RULES: &str = "hd-folder-rules";
const RULE_KINDS: [&str; 6] = ["Videos", "Music", "Archives", "Programs", "Documents", "Other"];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FolderRule {
    pub domains: Vec<String>,
    pub kind: Option<String>,
    pub dir: PathBuf,
}

pub fn parse_folder_rules(text: &str) -> Result<Vec<FolderRule>, String> {
    let mut rules = Vec::new();
    for (idx, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') { continue; }
        let line_no = idx + 1;
        let (lhs, rhs) = line.split_once("=>")
            .ok_or_else(|| format!("Rule {line_no}: use 'domains [| kind] => folder'."))?;
        let dir_text = rhs.trim();
        if dir_text.is_empty() || !Path::new(dir_text).is_absolute() || dir_text.contains('\0') {
            return Err(format!("Rule {line_no}: choose an absolute target folder."));
        }
        let (domain_part, kind) = match lhs.split_once('|') {
            Some((d, k)) => {
                let k = k.trim();
                let canonical = RULE_KINDS.iter().find(|v| v.eq_ignore_ascii_case(k))
                    .ok_or_else(|| format!("Rule {line_no}: unknown file type '{k}'. Use Videos, Music, Archives, Programs, Documents or Other."))?;
                (d, Some((*canonical).to_string()))
            }
            None => (lhs, None),
        };
        let mut domains = Vec::new();
        for pat in domain_part.split(',') {
            let p = pat.trim().to_ascii_lowercase();
            if p.is_empty() { continue; }
            if p.contains(char::is_whitespace) {
                return Err(format!("Rule {line_no}: domain pattern '{p}' cannot contain spaces."));
            }
            domains.push(p);
        }
        if domains.is_empty() {
            return Err(format!("Rule {line_no}: enter at least one domain or URL pattern."));
        }
        rules.push(FolderRule { domains, kind, dir: PathBuf::from(dir_text) });
    }
    Ok(rules)
}

pub fn match_folder_rule(rules: &[FolderRule], url: &str, filename: Option<&str>) -> Option<PathBuf> {
    if rules.is_empty() { return None; }
    let no_scheme = url.split_once("://").map_or(url, |(_, rest)| rest);
    let host_and_path = no_scheme.split(['?', '#']).next().unwrap_or(no_scheme).to_ascii_lowercase();
    let authority = host_and_path.split('/').next().unwrap_or_default();
    let host_port = authority.rsplit('@').next().unwrap_or(authority);
    let host = host_port.split(':').next().unwrap_or(host_port);
    let file_kind = filename.and_then(hd_torrent::folders::by_kind).unwrap_or("Other");
    for rule in rules {
        let domain_hit = rule.domains.iter().any(|pat| {
            if pat.contains('/') { host_and_path.contains(pat.as_str()) }
            else { host == pat || host.ends_with(&format!(".{pat}")) }
        });
        if !domain_hit { continue; }
        if rule.kind.as_deref().is_some_and(|k| !k.eq_ignore_ascii_case(file_kind)) { continue; }
        return Some(rule.dir.clone());
    }
    None
}
const TEXT: [(&str, &str); 2] = [("hd-player", "built-in"), ("hd-subtitle-language", "tr")];
const COUNT: &str = "max-concurrent-downloads";
const RATES: [(&str, u32); 4] = [
    ("max-overall-download-limit", 0), ("max-overall-upload-limit", 0),
    ("hd-alt-download-limit", 1 << 20), ("hd-alt-upload-limit", 256 << 10),
];

pub struct Traffic {
    pub down: u32,
    pub up: u32,
    pub count: usize,
}

pub fn rate(value: &Value) -> Result<u32, String> {
    let text = value.as_str().map(str::trim).map(str::to_owned).unwrap_or_else(|| value.to_string());
    let (number, unit) = match text.as_bytes().last() {
        Some(b'K' | b'k') => (&text[..text.len() - 1], 1024),
        Some(b'M' | b'm') => (&text[..text.len() - 1], 1 << 20),
        _ => (text.as_str(), 1),
    };
    // The torrent quota clock has nanosecond resolution.
    number.parse::<u32>().ok().and_then(|n| n.checked_mul(unit)).filter(|&n| n <= 1_000_000_000)
        .ok_or_else(|| "Enter a rate from 0 to 1,000,000,000 bytes per second.".into())
}

pub fn job_rate(options: &Value) -> Result<Option<u32>, String> {
    options.get("max-download-limit").map(rate).transpose()
}

pub struct Options(Mutex<Value>);

fn boolean(value: &Value) -> Option<bool> {
    match value.as_str() {
        Some("true") => Some(true),
        Some("false") => Some(false),
        _ => value.as_bool(),
    }
}

impl Options {
    pub fn read(data: &Path) -> Self {
        let mut values = std::fs::read(data.join("options.json")).ok()
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok()).filter(Value::is_object)
            .unwrap_or_else(|| json!({}));
        // Accept both the stored numbers and the strings returned by getGlobalOption.
        for (key, _) in RATES {
            if let Some(n) = values.get(key).and_then(|v| rate(v).ok()) { values[key] = json!(n); }
        }
        for (key, min, max) in [(COUNT, 0, 10), (PORT, 1, 65535), (SPLIT, 0, 16)] {
            if let Some(value) = values.get(key) {
                let n = value.as_u64().or_else(|| value.as_str()?.parse().ok());
                values[key] = json!(n.filter(|n| (min..=max).contains(n)));
            }
        }
        for key in ["seed-time", "seed-ratio"] {
            if let Some(value) = values.get(key) {
                let n = value.as_f64().or_else(|| value.as_str()?.parse().ok());
                values[key] = json!(n.filter(|n| n.is_finite() && *n >= 0.0));
            }
        }
        // Uninstall removes the Run entry but keeps download history and preferences.
        #[cfg(windows)]
        if boolean(&values[START]) == Some(true) && !crate::register::starts_at_sign_in() {
            values[START] = json!(false);
        }
        // Older player builds saved this preference in the torrent session.
        if values.get("hd-passthrough").is_none()
            && let Ok(bytes) = std::fs::read(data.join("torrent/settings.json"))
            && let Ok(settings) = serde_json::from_slice::<Value>(&bytes)
            && settings["passthrough"] == true {
            values["hd-passthrough"] = json!(true);
        }
        Self(Mutex::new(values))
    }

    pub fn folder(&self, fallback: &Path) -> PathBuf {
        self.0.lock().unwrap()["dir"].as_str().filter(|s| !s.is_empty())
            .map(PathBuf::from).unwrap_or_else(|| fallback.to_owned())
    }

    pub fn port(&self) -> u16 {
        self.0.lock().unwrap()[PORT].as_u64().and_then(|n| u16::try_from(n).ok())
            .filter(|&n| n > 0).unwrap_or(6891)
    }

    pub fn flag(&self, key: &str, default: bool) -> bool {
        boolean(&self.0.lock().unwrap()[key]).unwrap_or(default)
    }

    pub fn connections(&self) -> usize {
        self.0.lock().unwrap()[SPLIT].as_u64().filter(|&n| n <= 16).unwrap_or(0) as usize
    }

    pub fn sort_by_kind(&self) -> bool {
        boolean(&self.0.lock().unwrap()["hd-sort-by-kind"]) == Some(true)
    }

    pub fn match_folder_rule(&self, url: &str, filename: Option<&str>) -> Option<PathBuf> {
        let text = self.0.lock().unwrap()[FOLDER_RULES].as_str().unwrap_or_default().to_owned();
        if text.trim().is_empty() { return None; }
        let rules = parse_folder_rules(&text).ok()?;
        match_folder_rule(&rules, url, filename)
    }

    pub fn apply(&self, engine: &hd_torrent::engine::Engine, seeding: &hd_torrent::seeding::Seeding) {
        let v = self.0.lock().unwrap();
        engine.apply_preferences(boolean(&v["hd-ask-files"]).unwrap_or(true),
            boolean(&v["hd-passthrough"]).unwrap_or(false));
        let mut limits = seeding.defaults();
        if let Some(ratio) = v["seed-ratio"].as_f64() { limits.ratio = ratio; }
        if let Some(time) = v.get("seed-time") { limits.time_minutes = time.as_f64(); }
        seeding.replace_defaults(limits);
    }

    pub fn open_links(&self) -> bool {
        boolean(&self.0.lock().unwrap()[OPEN]).unwrap_or(true)
    }

    pub fn export(&self, mut options: Value) -> Value {
        let values = self.0.lock().unwrap();
        for (key, default) in SWITCHES {
            options[key] = json!(boolean(&values[key]).unwrap_or(default).to_string());
        }
        for (key, default) in RATES.into_iter().chain([(COUNT, 0), (PORT, 6891), (SPLIT, 0)]) {
            options[key] = json!(values[key].as_u64().unwrap_or(default as u64).to_string());
        }
        for (key, default) in TEXT {
            options[key] = json!(values[key].as_str().unwrap_or(default));
        }
        options[FOLDER_RULES] = json!(values[FOLDER_RULES].as_str().unwrap_or(""));
        if let Some(dir) = values["dir"].as_str().filter(|s| !s.is_empty()) { options["dir"] = json!(dir); }
        options["max-connection-per-server"] = options[SPLIT].clone();
        options
    }

    pub fn traffic(&self) -> Traffic {
        let values = self.0.lock().unwrap();
        let offset = if boolean(&values[SLOW]) == Some(true) { 2 } else { 0 };
        let [down, up] = [offset, offset + 1].map(|i| {
            let (key, default) = RATES[i];
            values[key].as_u64().unwrap_or(default as u64) as u32
        });
        Traffic { down, up, count: values[COUNT].as_u64().unwrap_or(0) as usize }
    }

    pub fn change(&self, data: &Path, changes: &Value) -> Result<(), String> {
        let mut values = self.0.lock().unwrap();
        let mut next = values.clone();
        for (key, _) in SWITCHES {
            if let Some(value) = changes.get(key) {
                next[key] = json!(boolean(value).ok_or_else(|| format!("{key} must be true or false"))?);
            }
        }
        for (key, _) in RATES {
            if let Some(value) = changes.get(key) { next[key] = json!(rate(value)?); }
        }
        if let Some(value) = changes.get(COUNT) {
            let count = value.as_u64().or_else(|| value.as_str()?.parse().ok()).filter(|&n| n <= 10)
                .ok_or("Choose 1–10 downloads or 0 for unlimited.")?;
            next[COUNT] = json!(count);
        }
        if let Some(value) = changes.get("dir") {
            let dir = value.as_str().ok_or("Choose a download folder.")?;
            if !Path::new(dir).is_absolute() || dir.contains('\0') { return Err("Choose an absolute download folder.".into()); }
            next["dir"] = json!(dir);
        }
        for (key, value, low, high) in [
            (SPLIT, changes.get(SPLIT).or_else(|| changes.get("max-connection-per-server")), 0, 16),
            (PORT, changes.get(PORT), 1, 65535),
        ] {
            if let Some(value) = value {
                let n = value.as_u64().or_else(|| value.as_str()?.parse().ok()).filter(|n| (low..=high).contains(n))
                    .ok_or_else(|| format!("{key} needs a number from {low} to {high}."))?;
                next[key] = json!(n);
            }
        }
        if let Some(value) = changes.get("hd-player") {
            match value.as_str() {
                Some("built-in" | "mpv" | "vlc" | "mpc-hc" | "mpc-be" | "potplayer") => next["hd-player"] = value.clone(),
                _ => return Err("Choose a supported player.".into()),
            }
        }
        if let Some(value) = changes.get("hd-subtitle-language") {
            let code = value.as_str().unwrap_or_default().trim();
            if !(2..=3).contains(&code.len()) || !code.bytes().all(|b| b.is_ascii_alphabetic()) {
                return Err("Enter a two or three letter language code.".into());
            }
            next["hd-subtitle-language"] = json!(code.to_ascii_lowercase());
        }
        if let Some(value) = changes.get(FOLDER_RULES) {
            let text = value.as_str().ok_or("Folder rules must be text.")?.trim();
            parse_folder_rules(text)?;
            next[FOLDER_RULES] = json!(text);
        }
        let mut seed = changes.clone();
        if seed.get("seed-time").is_some_and(|v| v.is_null() || v == "") {
            seed.as_object_mut().unwrap().remove("seed-time");
            next["seed-time"] = Value::Null;
        }
        let limits = hd_torrent::seeding::Overrides::from_options(&seed)?;
        if let Some(n) = limits.ratio { next["seed-ratio"] = json!(n); }
        if let Some(n) = limits.time_minutes { next["seed-time"] = json!(n); }
        if next != *values {
            let tmp = data.join("options.json.tmp");
            // (on the disk before it takes the old one's place, as the other lists)
            std::fs::File::create(&tmp).and_then(|mut f| std::io::Write::write_all(&mut f, next.to_string().as_bytes()).and_then(|()| f.sync_all()))
                .map_err(|e| e.to_string())?;
            let startup_changed = boolean(&next[START]).unwrap_or(false) != boolean(&values[START]).unwrap_or(false);
            if startup_changed && let Err(message) = crate::register::startup(next[START] == true) {
                let _ = std::fs::remove_file(tmp);
                return Err(message);
            }
            if let Err(e) = std::fs::rename(tmp, data.join("options.json")) {
                if startup_changed { let _ = crate::register::startup(boolean(&values[START]).unwrap_or(false)); }
                return Err(e.to_string());
            }
            *values = next;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_changes_leave_the_entire_previous_file_in_place() {
        let data = tempfile::tempdir().unwrap();
        let options = Options::read(data.path());
        options.change(data.path(), &json!({"split":16,"seed-time":0})).unwrap();
        let file = data.path().join("options.json");
        let saved = std::fs::read(&file).unwrap();
        for change in [
            json!({"split":17}), json!({"listen-port":0}), json!({"listen-port":65536}),
            json!({"dir":"relative"}), json!({"hd-player":"other.exe"}), json!({"hd-ask-files":"no"}),
            json!({"hd-subtitle-language":"123"}), json!({"seed-time":-1}), json!({"seed-ratio":"NaN"}),
        ] {
            let mut change = change;
            change["hd-sort-by-kind"] = json!(true);
            assert!(options.change(data.path(), &change).is_err());
            assert_eq!(std::fs::read(&file).unwrap(), saved);
            assert!(!options.sort_by_kind());
        }
        assert_eq!(options.connections(), 16);
    }

    #[test]
    fn notification_defaults_and_changes_survive_restart() {
        let dir = tempfile::tempdir().unwrap();
        let options = Options::read(dir.path());
        let defaults = options.export(json!({}));
        let changes = json!({"hd-notify-started":false, "hd-notify-finished":"false",
            "hd-notify-torrents-only":true, "hd-show-tray":"true"});
        options.change(dir.path(), &changes).unwrap();
        let restored = Options::read(dir.path()).export(json!({}));
        for (key, value) in changes.as_object().unwrap() {
            let on = boolean(value).unwrap();
            assert_eq!(defaults[key], (!on).to_string());
            assert_eq!(restored[key], on.to_string());
        }
    }

    #[test]
    fn both_speed_profiles_and_the_queue_survive_restart() {
        let dir = tempfile::tempdir().unwrap();
        let options = Options::read(dir.path());
        assert_eq!(options.traffic().count, 0);
        assert_eq!(options.traffic().down, 0);
        options.change(dir.path(), &json!({
            "hd-slow-mode": "true", "max-concurrent-downloads": "3",
            "max-overall-download-limit": "4M", "hd-alt-upload-limit": "128K"
        })).unwrap();
        let restored = Options::read(dir.path());
        let t = restored.traffic();
        assert_eq!((t.count, t.down, t.up), (3, 1 << 20, 128 << 10));
        assert!(restored.change(dir.path(), &json!({"max-concurrent-downloads": 11, "hd-slow-mode": false})).is_err());
        assert_eq!(restored.export(json!({}))[SLOW], "true");
        restored.change(dir.path(), &json!({"hd-slow-mode": false})).unwrap();
        assert_eq!(restored.traffic().down, 4 << 20);
        assert!(rate(&json!("999999M")).is_err());
    }

    #[test]
    fn windows_links_are_on_and_clipboard_off_until_changed() {
        let path = std::env::temp_dir().join(format!("hd-add-options-{}", std::process::id()));
        std::fs::create_dir(&path).unwrap();
        let options = Options::read(&path);
        assert!(options.open_links());
        assert_eq!(options.export(json!({}))[OFFER], "false");
        options.change(&path, &json!({"hd-open-windows-links":"false","hd-offer-clipboard":true})).unwrap();
        let saved = Options::read(&path);
        assert!(!saved.open_links());
        assert_eq!(saved.export(json!({}))[OFFER], "true");
        std::fs::remove_file(path.join("options.json")).unwrap();
        std::fs::remove_dir(path).unwrap();
    }

    #[test]
    fn torrent_privacy_defaults_malformed_fallback_and_persistence() {
        let dir = tempfile::tempdir().unwrap();
        let keys = ["enable-dht", "bt-enable-lpd", "hd-bt-listen", "hd-enable-upnp"];

        let defaults = Options::read(dir.path());
        let exported = defaults.export(json!({}));
        for key in keys {
            assert_eq!(exported[key], "true", "default for {key}");
            assert!(defaults.flag(key, true), "flag default for {key}");
        }

        // Malformed values in options.json fall back safely to true.
        std::fs::write(
            dir.path().join("options.json"),
            json!({"enable-dht": "maybe", "bt-enable-lpd": 42, "hd-bt-listen": null, "hd-enable-upnp": []}).to_string(),
        ).unwrap();
        let malformed = Options::read(dir.path());
        let exported = malformed.export(json!({}));
        for key in keys {
            assert_eq!(exported[key], "true", "fallback for {key}");
            assert!(malformed.flag(key, true), "flag fallback for {key}");
        }

        malformed.change(dir.path(), &json!({
            "enable-dht": false, "bt-enable-lpd": "false",
            "hd-bt-listen": false, "hd-enable-upnp": "false",
        })).unwrap();
        let restored = Options::read(dir.path());
        let exported = restored.export(json!({}));
        for key in keys {
            assert_eq!(exported[key], "false", "persisted for {key}");
            assert!(!restored.flag(key, true), "flag persisted for {key}");
        }
    }

    #[test]
    fn folder_rules_parse_match_and_validate() {
        let base = tempfile::tempdir().unwrap();
        let code_dir = base.path().join("code");
        let vid_dir = base.path().join("vids");
        let path_dir = base.path().join("releases");
        let text = format!(
            "# comment\n\ngithub.com/org/repo => {}\ngithub.com, cdn.example.org | Archives => {}\nexample.org | Videos => {}\n",
            path_dir.display(), code_dir.display(), vid_dir.display(),
        );
        let rules = parse_folder_rules(&text).unwrap();
        assert_eq!(rules.len(), 3);
        assert_eq!(match_folder_rule(&rules, "https://github.com/org/repo/archive/main.zip", Some("main.zip")), Some(path_dir.clone()));
        assert_eq!(match_folder_rule(&rules, "https://sub.cdn.example.org/pack.7z?tok=1", Some("pack.7z")), Some(code_dir.clone()));
        assert_eq!(match_folder_rule(&rules, "https://github.com/other/file.txt", Some("file.txt")), None);
        assert_eq!(match_folder_rule(&rules, "https://example.org/clip.mp4", Some("clip.mp4")), Some(vid_dir.clone()));
        assert_eq!(match_folder_rule(&rules, "https://example.org/clip.pdf", Some("clip.pdf")), None);
        assert_eq!(match_folder_rule(&rules, "https://evilgithub.com/pack.zip", Some("pack.zip")), None);

        let opts = Options::read(base.path());
        assert_eq!(opts.export(json!({}))[FOLDER_RULES], "");
        let saved_path = base.path().join("options.json");
        opts.change(base.path(), &json!({ FOLDER_RULES: text })).unwrap();
        let before = std::fs::read(&saved_path).unwrap();
        for bad in [
            "github.com => relative/dir".to_string(),
            "no-arrow.com".to_string(),
            format!("github.com | Bogus => {}", code_dir.display()),
            format!("bad domain.com => {}", code_dir.display()),
        ] {
            assert!(opts.change(base.path(), &json!({ FOLDER_RULES: bad })).is_err(), "should fail: {bad}");
            assert_eq!(std::fs::read(&saved_path).unwrap(), before);
        }
        let reloaded = Options::read(base.path());
        assert_eq!(reloaded.match_folder_rule("https://github.com/a/b.zip", Some("b.zip")), Some(code_dir));
        reloaded.change(base.path(), &json!({ FOLDER_RULES: "" })).unwrap();
        assert_eq!(reloaded.match_folder_rule("https://github.com/a/b.zip", Some("b.zip")), None);
    }
}
