use std::path::Path;
use std::sync::Mutex;

use serde_json::{Value, json};

const OPEN: &str = "hd-open-windows-links";
const OFFER: &str = "hd-offer-clipboard";
const SLOW: &str = "hd-slow-mode";
const SWITCHES: [(&str, bool); 7] = [
    (OPEN, true), (OFFER, false), (SLOW, false),
    ("hd-notify-started", true), ("hd-notify-finished", true),
    ("hd-notify-torrents-only", false), ("hd-show-tray", false),
];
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
        let values = std::fs::read(data.join("options.json")).ok()
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok()).filter(Value::is_object)
            .unwrap_or_else(|| json!({}));
        Self(Mutex::new(values))
    }

    pub fn open_links(&self) -> bool {
        boolean(&self.0.lock().unwrap()[OPEN]).unwrap_or(true)
    }

    pub fn export(&self, mut options: Value) -> Value {
        let values = self.0.lock().unwrap();
        for (key, default) in SWITCHES {
            options[key] = json!(boolean(&values[key]).unwrap_or(default).to_string());
        }
        for (key, default) in RATES.into_iter().chain([(COUNT, 0)]) {
            options[key] = json!(values[key].as_u64().unwrap_or(default as u64).to_string());
        }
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
        if next != *values {
            let tmp = data.join("options.json.tmp");
            std::fs::write(&tmp, next.to_string()).and_then(|_| std::fs::rename(tmp, data.join("options.json")))
                .map_err(|e| e.to_string())?;
            *values = next;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
