use serde_json::Value;
use std::path::PathBuf;

#[path = "../../hd-torrent/src/folders.rs"]
mod folders;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Filter {
    All, Downloading, Queued, Paused, Seeding, Finished, Failed,
    Videos, Music, Archives, Programs, Documents, Other,
}

use Filter::*;

pub const STATES: [Filter; 7] = [All, Downloading, Queued, Paused, Seeding, Finished, Failed];
pub const KINDS: [Filter; 6] = [Videos, Music, Archives, Programs, Documents, Other];

impl Filter {
    pub fn label(self) -> &'static str {
        match self {
            All => "All", Downloading => "Downloading", Queued => "Queued", Paused => "Paused",
            Seeding => "Seeding", Finished => "Finished", Failed => "Failed", Videos => "Videos",
            Music => "Music", Archives => "Archives", Programs => "Programs", Documents => "Documents",
            Other => "Other",
        }
    }

    pub fn kind(name: &str) -> Self {
        folders::by_kind(name).and_then(|label| KINDS.into_iter().find(|k| k.label() == label)).unwrap_or(Other)
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum Sort {
    #[default]
    Default, Name, Size, Progress, Speed,
}

impl Sort {
    pub fn label(self) -> &'static str {
        match self {
            Self::Default => "Default", Self::Name => "Name", Self::Size => "Size",
            Self::Progress => "Progress", Self::Speed => "Speed",
        }
    }
}

#[derive(Debug, PartialEq)]
pub enum Bar {
    None,
    Searching,
    Segments(Vec<(u64, u64, u64, bool)>),
    Map(String),
}

#[derive(Debug, PartialEq)]
pub struct Row {
    pub gid: String,
    pub position: Option<u64>,
    pub limit: u64,
    pub name: String,
    pub raw: String,
    pub folder: String,
    pub file: Option<PathBuf>,
    pub deleted: bool,
    pub torrent: bool,
    pub ytdlp: bool,
    pub phase: Option<String>,
    pub state: Filter,
    pub kind: Filter,
    pub total: u64,
    pub done: u64,
    pub speed: u64,
    pub eta: Option<u64>,
    pub links: u64,
    pub uploaded: u64,
    pub up: u64,
    pub seen: u64,
    pub source: String,
    pub sha256: Option<String>,
    pub added: Option<u64>,
    pub finished: Option<u64>,
    pub main_file: Option<usize>,
    pub bar: Bar,
    pub choice: bool,
    error: String,
    search: String,
}

pub fn bytes(n: u64) -> String {
    let mut value = n as f64;
    for unit in ["B", "KB", "MB", "GB", "TB", "PB", "EB"] {
        if value < 1024.0 {
            return if unit == "B" { format!("{n} B") } else { format!("{value:.1} {unit}") };
        }
        value /= 1024.;
    }
    unreachable!()
}

fn num(v: &Value) -> u64 {
    v.as_u64().or_else(|| v.as_str()?.parse().ok()).unwrap_or(0)
}

fn leaf(s: &str) -> &str {
    s.trim_end_matches(['/', '\\']).rsplit(['/', '\\']).next().unwrap_or("")
}

impl Row {
    fn parse(v: &Value) -> Option<Self> {
        let gid = v["gid"].as_str()?.to_owned();
        let torrent = v["hdKind"] == "torrent";
        let ytdlp = v["hdKind"] == "ytdlp";
        let phase = v["hdPhase"].as_str().filter(|s| !s.is_empty()).map(str::to_owned);
        let total = num(&v["totalLength"]);
        let done = num(&v["completedLength"]);
        let speed = num(&v["downloadSpeed"]);
        let choice = v["hdChoice"] == true;
        let position = v["hdQueuePosition"].as_u64();
        let error = v["errorMessage"].as_str().unwrap_or_default().to_owned();
        let state = match v["status"].as_str()? {
            "complete" => Finished,
            "error" => Failed,
            "paused" => Paused,
            "active" if v["hdSeeding"] == true => Seeding,
            "active" => Downloading,
            "waiting" if position.is_none() && torrent && total == 0 && !choice && error.is_empty() => Downloading,
            "waiting" => Queued,
            _ => return None,
        };
        let path = v["files"][0]["path"].as_str().unwrap_or_default();
        let uri = v["files"][0]["uris"][0]["uri"].as_str().unwrap_or_default();
        let source = uri.split(['?', '#']).next().unwrap_or_default();
        let host = source.split_once("://").map(|(_, s)| s.split('/').next().unwrap_or_default())
            .and_then(|s| s.rsplit('@').next()).unwrap_or_default();
        let raw = if torrent {
            v["bittorrent"]["info"]["name"].as_str().unwrap_or_default()
        } else if path.is_empty() {
            if source.trim_end_matches('/').ends_with(host) { host } else { leaf(source) }
        } else {
            leaf(path)
        };
        let name = v["hdTitle"].as_str().filter(|s| !s.is_empty()).unwrap_or(raw);
        let name = if name.is_empty() {
            if torrent { "Torrent" } else if ytdlp { "Video" } else { "Download" }
        } else { name };
        let folder = v["dir"].as_str().unwrap_or_default().to_owned();
        let search = format!("{name}\n{raw}\n{host}\n{folder}").to_lowercase();
        let kind = if torrent && num(&v["hdMainFile"]) > 0 {
            Videos
        } else if ytdlp {
            let detected = Filter::kind(raw);
            if detected == Other { Videos } else { detected }
        } else {
            Filter::kind(raw)
        };
        let bar = match state {
            Finished | Seeding | Failed => Bar::None,
            Downloading if v["status"] == "waiting" => Bar::Searching,
            Downloading if ytdlp && (total == 0 || phase.is_some()) => Bar::Searching,
            _ if choice => Bar::None,
            _ if torrent => Bar::Map(v["hdMap"].as_str().unwrap_or_default().to_owned()),
            _ if ytdlp => Bar::Segments(vec![]),
            _ => Bar::Segments(v["hdSegments"].as_array().into_iter().flatten().filter_map(|s| {
                Some((s[0].as_u64()?, s[1].as_u64()?, s[2].as_u64()?, s[3].as_bool()?))
            }).collect()),
        };
        Some(Self {
            position, limit: num(&v["hdDownloadLimit"]),
            gid, name: name.into(), raw: raw.into(), folder, deleted: false,
            file: (!torrent && !path.is_empty()).then(|| PathBuf::from(path)),
            torrent, ytdlp, phase, state, kind, total, done, speed, links: num(&v["connections"]),
            up: num(&v["uploadSpeed"]), seen: num(&v["hdSeenPeers"]),
            source: if torrent { v["infoHash"].as_str().unwrap_or_default() } else { uri }.into(),
            sha256: v["hdSha256"].as_str().map(str::to_owned),
            added: v["hdAdded"].as_u64(), finished: v["hdFinished"].as_u64(),
            main_file: Some(num(&v["hdMainFile"]) as usize).filter(|i| *i != 0),
            eta: v["hdEta"].as_u64().or_else(|| (total > done).then(|| (total - done).checked_div(speed)).flatten()),
            uploaded: num(&v["uploadLength"]), bar, choice, error, search,
        })
    }

    pub fn group(&self) -> Filter {
        if self.state == Seeding { Finished } else { self.state }
    }

    pub fn matches(&self, filter: Filter) -> bool {
        filter == All || filter == self.state || filter == self.group() || filter == self.kind
    }

    pub fn fraction(&self) -> f32 {
        if self.group() == Finished { 1. }
        else if self.total == 0 { 0. }
        else { (self.done as f32 / self.total as f32).min(1.) }
    }

    pub fn caption(&self) -> String {
        match self.state {
            Failed if self.error.is_empty() => return "Failed".into(),
            Failed => return format!("Failed · {}", self.error),
            Seeding => return format!("Seeding · {} · ratio {:.2} · {} sent", bytes(self.total),
                self.uploaded as f64 / self.done.max(1) as f64, bytes(self.uploaded)),
            Finished => {
                let mut parts = vec![if self.deleted { "Deleted" } else { "Finished" }.to_string()];
                if self.total > 0 { parts.push(bytes(self.total)); }
                if !self.folder.is_empty() { parts.push(leaf(&self.folder).to_string()); }
                return parts.join(" · ");
            }
            Downloading if self.phase.is_some() => return self.phase.clone().unwrap_or_default(),
            _ if self.bar == Bar::Searching && !self.ytdlp => return "Looking for peers…".into(),
            _ if self.bar == Bar::Searching && self.ytdlp => return "Starting yt-dlp…".into(),
            _ if self.choice => return "Choose files".into(),
            _ => {}
        }
        let mut parts = vec![self.state.label().to_owned()];
        if let Some(i) = self.position { parts[0] = format!("Queued · #{}", i + 1); }
        if self.limit > 0 { parts.push(format!("Limit {}/s", bytes(self.limit))); }
        if self.total > 0 {
            parts.push(format!("{:.0}% · {} / {}", self.fraction() * 100., bytes(self.done), bytes(self.total)));
        } else if self.done > 0 {
            parts.push(bytes(self.done));
        }
        if self.state == Downloading {
            parts.push(format!("{}/s", bytes(self.speed)));
            if let Some(t) = self.eta {
                parts.push(match t {
                    0..=59 => format!("{t} s left"),
                    60..=3599 => format!("{} min left", t / 60),
                    _ => format!("{} h {} min left", t / 3600, t / 60 % 60),
                });
            }
            if !self.ytdlp {
                let unit = if self.torrent { "peer" } else { "connection" };
                parts.push(format!("{} {unit}{}", self.links, if self.links == 1 { "" } else { "s" }));
            }
        }
        parts.join(" · ")
    }

    pub fn toggle(&self) -> Option<(&'static str, &'static str)> {
        match self.state {
            Downloading if self.bar != Bar::Searching || self.ytdlp => Some(("Pause", "aria2.pause")),
            Seeding => Some(("Stop sharing", "aria2.pause")),
            Paused => Some(("Resume", "aria2.unpause")),
            Failed if !self.choice => Some(("Retry", "aria2.unpause")),
            Queued if self.position.is_some() => Some(("Start now", "aria2.forceStart")),
            _ => None,
        }
    }

    pub fn remove(&self) -> &'static str {
        if !self.torrent && matches!(self.state, Finished | Failed) {
            "aria2.removeDownloadResult"
        } else {
            "aria2.remove"
        }
    }
}

#[derive(Default, PartialEq)]
pub struct Snapshot {
    pub options: Value,
    pub players: Value,
    pub version: String,
    pub browser: String,
    pub slow: bool,
    pub concurrent: u64,
    pub rates: [u64; 4],
    pub rows: Vec<Row>,
    pub down: u64,
    pub up: u64,
    pub disk: Option<String>,
    pub open_links: bool,
    pub offer_clipboard: bool,
    pub notify_started: bool,
    pub notify_finished: bool,
    pub torrents_only: bool,
    pub show_tray: bool,
    pub ytdlp_available: bool,
    pub ytdlp_ffmpeg: bool,
    pub ytdlp_path: Option<String>,
}

impl Snapshot {
    pub fn parse(v: &Value) -> Result<Self, String> {
        let downloads = v["downloads"].as_array().ok_or("The engine returned no download list.")?;
        let disk = v["disk"]["free"].as_u64().map(|free| {
            format!("{} {} free", v["disk"]["drive"].as_str().unwrap_or_default(), bytes(free))
        });
        Ok(Self {
            options: v["options"].clone(),
            players: v["players"].clone(),
            version: v["version"].as_str().unwrap_or("Unknown").to_owned(),
            browser: String::new(),
            slow: v["options"]["hd-slow-mode"] == "true",
            concurrent: num(&v["options"]["max-concurrent-downloads"]),
            rates: crate::limits::RATES.map(|(key, _, default)| v["options"].get(key).map_or(default, num)),
            rows: downloads.iter().filter_map(Row::parse).collect(),
            open_links: v["options"]["hd-open-windows-links"] != "false",
            offer_clipboard: v["options"]["hd-offer-clipboard"] == "true",
            notify_started: v["options"]["hd-notify-started"] != "false",
            notify_finished: v["options"]["hd-notify-finished"] != "false",
            torrents_only: v["options"]["hd-notify-torrents-only"] == "true",
            show_tray: v["options"]["hd-show-tray"] == "true",
            ytdlp_available: v["ytdlp"]["available"] == true,
            ytdlp_ffmpeg: v["ytdlp"]["ffmpeg"] == true,
            ytdlp_path: v["ytdlp"]["path"].as_str().map(str::to_owned),
            down: num(&v["stat"]["downloadSpeed"]), up: num(&v["stat"]["uploadSpeed"]), disk,
        })
    }

    pub fn visible(&self, filter: Filter, query: &str, sort: Sort) -> Vec<usize> {
        let query = query.trim().to_lowercase();
        let mut indices: Vec<_> = self.rows.iter().enumerate()
            .filter(|(_, r)| r.matches(filter) && r.search.contains(&query)).map(|(i, _)| i).collect();
        indices.sort_by(|&a, &b| {
            let (a, b) = (&self.rows[a], &self.rows[b]);
            let group = |r: &Row| match r.group() {
                Downloading => 0, Queued => 1, Paused => 2, Failed => 3, _ => 4,
            };
            let section = if filter == All { group(a).cmp(&group(b)) } else { std::cmp::Ordering::Equal };
            if matches!(filter, All | Queued) && a.state == Queued && b.state == Queued {
                return a.position.unwrap_or(u64::MAX).cmp(&b.position.unwrap_or(u64::MAX));
            }
            section.then_with(|| match sort {
                Sort::Default => std::cmp::Ordering::Equal,
                Sort::Name => a.search.cmp(&b.search),
                Sort::Size => b.total.cmp(&a.total),
                Sort::Speed => b.speed.cmp(&a.speed),
                Sort::Progress => b.fraction().total_cmp(&a.fraction()),
            })
        });
        indices
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn queue_order_is_independent_of_name_and_metadata() {
        let state = Snapshot::parse(&json!({"options":{"hd-slow-mode":"true","max-concurrent-downloads":"1"},
            "downloads":[
                {"gid":"b","status":"waiting","hdQueuePosition":1,"files":[{"path":"a"}]},
                {"gid":"c","status":"waiting","hdKind":"torrent","hdChoice":true},
                {"gid":"a","status":"waiting","hdKind":"torrent","hdQueuePosition":0,"hdTitle":"Z"}
            ]})).unwrap();
        assert!(state.slow);
        assert_eq!(state.concurrent, 1);
        assert_eq!(state.rates[2..], [1 << 20, 256 << 10]);
        assert_eq!(state.visible(All, "", Sort::Name), [2, 0, 1]);
        assert_eq!(state.rows[2].toggle().unwrap().1, "aria2.forceStart");
        assert!(state.rows[1].toggle().is_none());
    }

    #[test]
    fn general_settings_follow_the_engine_and_keep_older_defaults() {
        let old = Snapshot::parse(&json!({"downloads":[]})).unwrap();
        assert!(old.open_links && !old.offer_clipboard);
        assert!(old.notify_started && old.notify_finished && !old.torrents_only && !old.show_tray);
        let saved = Snapshot::parse(&json!({"downloads":[], "options":{
            "hd-open-windows-links":"false", "hd-offer-clipboard":"true",
            "hd-notify-started":"false", "hd-notify-finished":"false",
            "hd-notify-torrents-only":"true", "hd-show-tray":"true"
        }})).unwrap();
        assert!(!saved.open_links && saved.offer_clipboard);
        assert!(!saved.notify_started && !saved.notify_finished && saved.torrents_only && saved.show_tray);
    }

    #[test]
    fn a_status_becomes_a_row() {
        let r = Row::parse(&json!({
            "gid":"a1", "status":"active", "totalLength":"1000", "completedLength":"400",
            "downloadSpeed":"100", "connections":"8", "files":[{"path":"C:\\d\\ubuntu.iso"}],
            "hdKind":"http", "hdSegments":[[0,500,300,true],[500,1000,100,false]]
        })).unwrap();
        assert_eq!(r.name, "ubuntu.iso");
        assert_eq!(r.caption(), "Downloading · 40% · 400 B / 1000 B · 100 B/s · 6 s left · 8 connections");
        assert_eq!(r.bar, Bar::Segments(vec![(0,500,300,true), (500,1000,100,false)]));
        assert_eq!(r.toggle().unwrap().1, "aria2.pause");
        let t = Row::parse(&json!({
            "gid":"x", "status":"paused", "hdKind":"torrent", "hdTitle":"Film (2026)",
            "bittorrent":{"info":{"name":"Film.2026.1080p"}}, "hdEta":40, "hdMap":"904"
        })).unwrap();
        assert_eq!(t.name, "Film (2026)");
        assert_eq!(t.raw, "Film.2026.1080p");
        assert_eq!(t.eta, Some(40));
        assert_eq!(t.caption(), "Paused");
        assert_eq!(t.bar, Bar::Map("904".into()));
        assert_eq!(t.toggle().unwrap().1, "aria2.unpause");
    }

    #[test]
    fn a_magnet_without_its_file_list_is_searching() {
        let mut v = json!({"gid":"x", "status":"waiting", "totalLength":"0", "hdKind":"torrent", "hdChoice":false});
        let r = Row::parse(&v).unwrap();
        assert_eq!(r.bar, Bar::Searching);
        assert_eq!(r.caption(), "Looking for peers…");
        assert!(r.toggle().is_none());
        v["hdChoice"] = json!(true);
        assert_eq!(Row::parse(&v).unwrap().caption(), "Choose files");
        v["hdChoice"] = json!(false);
        v["hdKind"] = json!("http");
        assert_eq!(Row::parse(&v).unwrap().caption(), "Queued");
        v["hdKind"] = json!("torrent");
        v["status"] = json!("error");
        v["errorMessage"] = json!("no peers");
        let r = Row::parse(&v).unwrap();
        assert_eq!(r.bar, Bar::None);
        assert_eq!(r.caption(), "Failed · no peers");
        assert_eq!(r.toggle(), Some(("Retry", "aria2.unpause")));
    }

    #[test]
    fn seeding_counts_as_finished_but_can_stop_sharing() {
        let r = Row::parse(&json!({"gid":"x", "status":"active", "totalLength":"140",
            "completedLength":"140", "uploadLength":"70", "hdKind":"torrent", "hdSeeding":true})).unwrap();
        assert!(r.matches(Finished) && r.matches(Seeding) && !r.matches(Downloading));
        assert_eq!(r.caption(), "Seeding · 140 B · ratio 0.50 · 70 B sent");
        assert_eq!(r.bar, Bar::None);
        assert_eq!(r.toggle().unwrap().0, "Stop sharing");
        assert_eq!(r.remove(), "aria2.remove");
    }

    #[test]
    fn filters_combine_with_search_and_hide_removed_jobs() {
        let s = Snapshot::parse(&json!({"downloads":[
            {"gid":"a", "status":"complete", "dir":"C:\\Books",
                "files":[{"path":"guide.PDF","uris":[{"uri":"https://example.org/guide.pdf?secret"}]}]},
            {"gid":"b", "status":"removed"}, {"gid":"c", "status":"active"}
        ], "stat":{"downloadSpeed":"20"}, "disk":{"drive":"C:", "free":1024}})).unwrap();
        assert_eq!(s.down, 20);
        assert_eq!(s.disk.as_deref(), Some("C: 1.0 KB free"));
        assert_eq!(s.visible(All, "", Sort::Default), vec![1, 0]);
        for term in ["GUIDE", "Books", "Example"] {
            assert_eq!(s.visible(Documents, term, Sort::Default), vec![0]);
        }
        assert!(s.visible(All, "secret", Sort::Default).is_empty());
        assert_eq!(s.rows[0].remove(), "aria2.removeDownloadResult");
    }

    #[test]
    fn sorting_keeps_sections_and_a_kind_filter_is_flat() {
        let s = Snapshot::parse(&json!({"downloads":[
            {"gid":"1", "status":"complete", "hdKind":"torrent", "hdMainFile":"1", "hdTitle":"A"},
            {"gid":"2", "status":"active", "hdKind":"torrent", "hdMainFile":"2", "hdTitle":"C",
             "totalLength":"400", "completedLength":"100", "downloadSpeed":"9"},
            {"gid":"3", "status":"active", "files":[{"path":"B.mp4"}],
             "totalLength":"100", "completedLength":"90", "downloadSpeed":"3"}
        ]})).unwrap();
        assert_eq!(s.visible(All, "", Sort::Name), vec![2, 1, 0]);
        assert_eq!(s.visible(Videos, "", Sort::Name), vec![0, 2, 1]);
        assert_eq!(s.visible(Downloading, "", Sort::Progress), vec![2, 1]);
        assert_eq!(s.visible(Downloading, "", Sort::Speed), vec![1, 2]);
        assert_eq!(s.visible(Downloading, "", Sort::Size), vec![1, 2]);
    }

    #[test]
    fn ytdlp_rows_track_phase_and_allow_pause_while_starting() {
        let s = Snapshot::parse(&json!({
            "ytdlp": { "available": true, "path": "C:\\bin\\yt-dlp.exe", "ffmpeg": true },
            "downloads": [
                {
                    "gid": "7974000000000001", "status": "active", "hdKind": "ytdlp",
                    "hdTitle": "Demo Video", "totalLength": "0", "completedLength": "0",
                    "downloadSpeed": "0", "connections": "0", "dir": "C:\\Videos"
                },
                {
                    "gid": "7974000000000002", "status": "active", "hdKind": "ytdlp",
                    "hdTitle": "Merging Clip", "hdPhase": "Merging formats…",
                    "totalLength": "1000", "completedLength": "1000", "downloadSpeed": "0",
                    "dir": "C:\\Videos"
                }
            ]
        })).unwrap();
        assert!(s.ytdlp_available && s.ytdlp_ffmpeg);
        assert_eq!(s.ytdlp_path.as_deref(), Some(r"C:\bin\yt-dlp.exe"));
        let r0 = &s.rows[0];
        assert!(r0.ytdlp);
        assert_eq!(r0.kind, Videos);
        assert_eq!(r0.bar, Bar::Searching);
        assert_eq!(r0.caption(), "Starting yt-dlp…");
        assert_eq!(r0.toggle(), Some(("Pause", "aria2.pause")));
        assert_eq!(r0.remove(), "aria2.remove");
        let r1 = &s.rows[1];
        assert_eq!(r1.caption(), "Merging formats…");
        assert_eq!(r1.bar, Bar::Searching);
    }
}
