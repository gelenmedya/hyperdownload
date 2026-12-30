use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde_json::{Value, json};

const OPEN: &str = "hd-open-windows-links";
const OFFER: &str = "hd-offer-clipboard";
const SLOW: &str = "hd-slow-mode";
const START: &str = "hd-start-with-windows";
const SCHEDULED: &str = "hd-slow-schedule-enabled";
const SWITCHES: [(&str, bool); 19] = [
    (OPEN, true), (OFFER, false), (SLOW, false), (SCHEDULED, false),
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
const TEXT: [(&str, &str); 2] = [("hd-player", "built-in"), ("hd-subtitle-language", "tr")];
const COUNT: &str = "max-concurrent-downloads";
// The schedule of slow mode: from and to in minutes after midnight, and the days (Monday is bit 0). (name, default, highest)
const SCHEDULE: [(&str, u64, u64); 3] = [
    ("hd-slow-schedule-start", 9 * 60, 24 * 60 - 1), ("hd-slow-schedule-end", 23 * 60, 24 * 60 - 1),
    ("hd-slow-schedule-days", 0x7f, 0x7f),
];
// Whether the schedule's hours were on when it was last looked at. Kept, so that a start of the program is not taken for a change.
const WITHIN: &str = "hd-slow-schedule-within";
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

/// Whether a time is within the schedule's hours. A range over midnight belongs to the day it starts on.
fn within(minute: u64, day: u64, [start, end, days]: [u64; 3]) -> bool {
    let on = |day: u64| days & (1 << (day % 7)) != 0;
    if start <= end { on(day) && (start..end).contains(&minute) }
    else { on(day) && minute >= start || on(day + 6) && minute < end }
}

/// The local time as minutes after midnight, and the day of the week from Monday (0).
#[cfg(windows)]
pub fn local_time() -> (u64, u64) {
    let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    (t.wHour as u64 * 60 + t.wMinute as u64, (t.wDayOfWeek as u64 + 6) % 7)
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

// (on the disk before it takes the old one's place, as the other lists)
fn write_beside(data: &Path, next: &Value) -> Result<PathBuf, String> {
    let tmp = data.join("options.json.tmp");
    std::fs::File::create(&tmp).and_then(|mut f| std::io::Write::write_all(&mut f, next.to_string().as_bytes()).and_then(|()| f.sync_all()))
        .map_err(|e| e.to_string())?;
    Ok(tmp)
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
        for (key, min, max) in [(COUNT, 0, 10), (PORT, 1, 65535), (SPLIT, 0, 16)].into_iter().chain(SCHEDULE.map(|(key, _, max)| (key, 0, max))) {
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
        for (key, default, _) in SCHEDULE {
            options[key] = json!(values[key].as_u64().unwrap_or(default).to_string());
        }
        for (key, default) in TEXT {
            options[key] = json!(values[key].as_str().unwrap_or(default));
        }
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

    /// Slow mode, its two limits and its schedule, as `hd.getTurtle` answers.
    pub fn turtle(&self) -> Value {
        let v = self.0.lock().unwrap();
        let limit = |i: usize| v[RATES[i].0].as_u64().unwrap_or(RATES[i].1 as u64);
        let [start, end, days] = SCHEDULE.map(|(key, default, _)| v[key].as_u64().unwrap_or(default));
        json!({
            "enabled": boolean(&v[SLOW]).unwrap_or(false), "downloadLimit": limit(2), "uploadLimit": limit(3),
            "scheduleEnabled": boolean(&v[SCHEDULED]).unwrap_or(false),
            "scheduleStart": start, "scheduleEnd": end, "scheduleDays": days,
        })
    }

    /// The names `hd.setTurtle` uses; what is not given stays as it is.
    pub fn set_turtle(&self, data: &Path, changes: &Value) -> Result<(), String> {
        let mut named = json!({});
        for (from, to) in [
            ("enabled", SLOW), ("downloadLimit", RATES[2].0), ("uploadLimit", RATES[3].0), ("scheduleEnabled", SCHEDULED),
            ("scheduleStart", SCHEDULE[0].0), ("scheduleEnd", SCHEDULE[1].0), ("scheduleDays", SCHEDULE[2].0),
        ] {
            if let Some(value) = changes.get(from).filter(|v| !v.is_null()) { named[to] = value.clone(); }
        }
        self.change(data, &named)
    }

    /// Switches slow mode when the schedule's hours begin or end. In between it stays as the user last set it.
    pub fn follow_schedule(&self, data: &Path, minute: u64, day: u64) -> Result<(), String> {
        let mut values = self.0.lock().unwrap();
        let was = boolean(&values[WITHIN]);
        let now = (boolean(&values[SCHEDULED]) == Some(true))
            .then(|| within(minute, day, SCHEDULE.map(|(key, default, _)| values[key].as_u64().unwrap_or(default))));
        if now == was { return Ok(()); }
        let mut next = values.clone();
        next[WITHIN] = json!(now);
        match (was, now) {
            (_, Some(true)) => next[SLOW] = json!(true),
            (Some(true), Some(false)) => next[SLOW] = json!(false),
            // (a schedule that was just switched on or off says nothing about slow mode outside its hours)
            _ => {}
        }
        std::fs::rename(write_beside(data, &next)?, data.join("options.json")).map_err(|e| e.to_string())?;
        *values = next;
        Ok(())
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
        ].into_iter().chain(SCHEDULE.map(|(key, _, max)| (key, changes.get(key), 0, max))) {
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
        let mut seed = changes.clone();
        if seed.get("seed-time").is_some_and(|v| v.is_null() || v == "") {
            seed.as_object_mut().unwrap().remove("seed-time");
            next["seed-time"] = Value::Null;
        }
        let limits = hd_torrent::seeding::Overrides::from_options(&seed)?;
        if let Some(n) = limits.ratio { next["seed-ratio"] = json!(n); }
        if let Some(n) = limits.time_minutes { next["seed-time"] = json!(n); }
        if next != *values {
            let tmp = write_beside(data, &next)?;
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
    fn a_schedule_covers_its_hours_and_the_night_after_its_days() {
        let (monday, tuesday, saturday, sunday) = (0, 1, 5, 6);
        let office = [9 * 60, 17 * 60, 0b0011111];
        assert!(within(9 * 60, monday, office));
        assert!(!within(9 * 60 - 1, monday, office));
        assert!(!within(17 * 60, monday, office), "the end is not part of it");
        assert!(!within(12 * 60, saturday, office));
        let sunday_night = [22 * 60, 6 * 60, 1 << sunday];
        assert!(within(23 * 60, sunday, sunday_night));
        assert!(within(5 * 60, monday, sunday_night), "it goes on over midnight");
        assert!(!within(5 * 60, sunday, sunday_night), "that night began on Saturday");
        assert!(!within(23 * 60, monday, sunday_night));
        assert!(!within(5 * 60, tuesday, sunday_night));
        assert!(!within(12 * 60, monday, [540, 540, 0x7f]), "no time at all");
        assert!(!within(12 * 60, monday, [540, 1380, 0]), "no day at all");
    }

    #[test]
    fn slow_mode_follows_the_schedule_and_a_switch_by_hand_holds_until_the_next_change() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path();
        let options = Options::read(data);
        let slow = |o: &Options| o.turtle()["enabled"] == true;
        options.set_turtle(data, &json!({"enabled": true, "scheduleStart": 600, "scheduleEnd": 660})).unwrap();
        options.follow_schedule(data, 630, 0).unwrap();
        assert!(slow(&options), "no schedule: nothing is touched");
        options.set_turtle(data, &json!({"scheduleEnabled": true})).unwrap();
        options.follow_schedule(data, 500, 0).unwrap();
        assert!(slow(&options), "switched on before its hours: slow mode stays as it was set");
        options.set_turtle(data, &json!({"enabled": false})).unwrap();

        options.follow_schedule(data, 600, 0).unwrap();
        assert!(slow(&options), "its hours began");
        options.set_turtle(data, &json!({"enabled": false})).unwrap();
        options.follow_schedule(data, 601, 0).unwrap();
        assert!(!slow(&options), "switched off by hand");
        let options = Options::read(data);
        options.follow_schedule(data, 602, 0).unwrap();
        assert!(!slow(&options), "and a restart does not switch it on again");
        options.set_turtle(data, &json!({"enabled": true})).unwrap();

        // the program was closed when the hours ended
        let options = Options::read(data);
        options.follow_schedule(data, 900, 0).unwrap();
        assert!(!slow(&options), "its hours are over");
        assert!(options.set_turtle(data, &json!({"scheduleStart": 1440})).is_err());
        assert!(options.set_turtle(data, &json!({"scheduleDays": 128})).is_err());
        let t = options.turtle();
        assert_eq!((t["scheduleStart"].as_u64(), t["scheduleEnd"].as_u64(), t["scheduleDays"].as_u64()), (Some(600), Some(660), Some(127)));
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
}
