use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::{Value, json};

use crate::model::{Bar, Filter, Row, bytes};
use crate::i18n::Language;
use crate::tree::Tree;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tab { Overview, Files, Peers, Trackers, Connections }

impl Tab {
    pub fn label(self) -> &'static str {
        match self {
            Self::Overview => "Overview", Self::Files => "Files", Self::Peers => "Peers",
            Self::Trackers => "Trackers", Self::Connections => "Connections",
        }
    }

    pub fn for_row(row: &Row) -> &'static [Self] {
        use Tab::*;
        if row.torrent && !row.source.is_empty() { &[Overview, Files, Peers, Trackers] }
        else if matches!(row.bar, Bar::Segments(_)) { &[Overview, Connections] }
        else { &[Overview] }
    }
}

pub fn selection(tree: &Tree) -> Option<Value> {
    let mut indices = tree.indices();
    if indices.is_empty() { return None; }
    indices.sort_unstable();
    let list = indices.iter().map(usize::to_string).collect::<Vec<_>>().join(",");
    Some(json!({"select-file":list}))
}

pub fn link(row: &Row) -> String {
    if row.torrent { format!("magnet:?xt=urn:btih:{}", row.source) } else { row.source.clone() }
}

pub fn source(uri: &str) -> String {
    let rest = uri.split_once("://").map_or(uri, |(_, s)| s).split(['?', '#']).next().unwrap_or_default();
    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
    let host = host.rsplit('@').next().unwrap_or_default();
    if path.is_empty() { return host.into(); }
    let tail = 60usize.saturating_sub(host.chars().count() + 2);
    let skip = path.chars().count().saturating_sub(tail);
    if skip == 0 { format!("{host}/{path}") }
    else { format!("{host}/…{}", path.chars().skip(skip).collect::<String>()) }
}

#[derive(Default)]
pub struct History {
    origin: Option<Instant>,
    samples: HashMap<String, VecDeque<(u64, u64)>>,
}

impl History {
    // Use wall-clock buckets so a slow poll or a minimized window leaves gaps.
    pub fn record(&mut self, rows: &[Row], now: Instant) {
        let second = now.duration_since(*self.origin.get_or_insert(now)).as_secs();
        self.samples.retain(|_, s| s.back().is_some_and(|(t, _)| second - t < 60));
        for row in rows.iter().filter(|r| r.speed > 0) {
            let series = self.samples.entry(row.gid.clone()).or_default();
            while series.front().is_some_and(|(t, _)| second - t >= 60) { series.pop_front(); }
            if series.back().is_some_and(|(t, _)| *t == second) { series.pop_back(); }
            series.push_back((second, row.speed));
        }
    }

    pub fn minute(&self, gid: &str, now: Instant) -> [u64; 60] {
        let mut values = [0; 60];
        if let Some(series) = self.samples.get(gid) {
            let second = now.duration_since(self.origin.unwrap()).as_secs();
            for &(t, speed) in series {
                let age = second.saturating_sub(t);
                if age < 60 { values[59 - age as usize] = speed; }
            }
        }
        values
    }
}

fn rate(previous: Option<u64>, current: u64, elapsed: Duration) -> Option<u64> {
    let delta = current.checked_sub(previous?)?;
    (!elapsed.is_zero()).then(|| (delta as f64 / elapsed.as_secs_f64()) as u64)
}

pub fn speed(value: Option<u64>) -> String {
    value.map_or_else(|| "—".into(), |n| format!("{}/s", bytes(n)))
}

pub fn age(seconds: u64, language: Language) -> String {
    match seconds {
        0..=59 => language.tr("Just now").into(),
        60..=3599 => language.format("{} min ago", &[&(seconds / 60).to_string()]),
        3600..=86399 => language.format("{} h ago", &[&(seconds / 3600).to_string()]),
        86400..=172799 => language.tr("1 day ago").into(),
        _ => language.format("{} days ago", &[&(seconds / 86400).to_string()]),
    }
}

pub fn duration(seconds: Option<u64>, language: Language) -> String {
    seconds.map_or_else(|| "—".into(), |t| match t {
        0..=59 => language.format("{} s", &[&t.to_string()]),
        60..=3599 => language.format("{} min", &[&(t / 60).to_string()]),
        _ => language.format("{} h {} min", &[&(t / 3600).to_string(), &(t / 60 % 60).to_string()]),
    })
}

/// Keep the measured range/state/rate as data until rendering with the current locale.
pub struct ConnectionLine {
    range: Option<(u64, u64)>,
    state: &'static str,
    done: u64,
    bps: Option<u64>,
    pub fraction: f32,
}

impl ConnectionLine {
    pub fn range_label(&self, language: Language) -> String {
        match self.range {
            Some((start, end)) => language.format("Bytes {}–{}", &[&start.to_string(), &(end - 1).to_string()]),
            None => language.tr("Open-ended stream").into(),
        }
    }

    pub fn caption(&self, language: Language) -> String {
        let status = language.tr(self.state);
        let value = if self.range.is_some() { format!("{:.0}%", self.fraction * 100.) } else { bytes(self.done) };
        format!("{status} · {value} · {}", speed(self.bps))
    }
}

#[derive(Default)]
pub struct Connections {
    sample: Option<Instant>,
    ranges: HashMap<(u64, u64), u64>,
    pub lines: Vec<ConnectionLine>,
}

impl Connections {
    pub fn record(&mut self, row: &Row, now: Instant) {
        self.lines.clear();
        let Bar::Segments(segments) = &row.bar else { return };
        let elapsed = self.sample.replace(now).map(|t| now.duration_since(t)).unwrap_or_default();
        let previous = std::mem::take(&mut self.ranges);
        for &(start, end, done, active) in segments {
            let Some(len) = end.checked_sub(start).filter(|n| *n > 0) else { continue };
            // For streams of unknown length the engine's end is the current write position.
            if row.total == 0 && segments.len() == 1 {
                self.lines.push(ConnectionLine { range: None, state: row.state.label(), done, bps: Some(row.speed), fraction: 0. });
                continue;
            }
            let fraction = (done as f32 / len as f32).min(1.);
            let state = if done >= len { "Finished" } else if row.state == Filter::Paused { "Paused" }
                else if active { "Downloading" } else { "Waiting" };
            // Splits and merges change both endpoints. Never attribute old bytes to a new range.
            self.ranges.insert((start, end), done);
            let bps = if active && done < len && row.state == Filter::Downloading {
                rate(previous.get(&(start, end)).copied(), done, elapsed)
            } else { Some(0) };
            self.lines.push(ConnectionLine { range: Some((start, end)), state, done, bps, fraction });
        }
    }
}

#[derive(Deserialize)]
pub struct Peer {
    pub address: String,
    pub client: Option<String>,
    pub transport: Option<String>,
    pub interested: bool,
    pub progress: Option<f64>,
    pub downloaded: u64,
    pub uploaded: u64,
    #[serde(skip)]
    pub rates: String,
}

#[derive(Default)]
pub struct Peers {
    pub sample: Option<Instant>,
    pub rows: Vec<Peer>,
}

impl Peers {
    pub fn record(&mut self, mut peers: Vec<Peer>, now: Instant) {
        let elapsed = self.sample.replace(now).map(|t| now.duration_since(t)).unwrap_or_default();
        let previous: HashMap<_, _> = self.rows.iter().map(|p| (&p.address, p)).collect();
        for p in &mut peers {
            let old = previous.get(&p.address);
            let down = rate(old.map(|o| o.downloaded), p.downloaded, elapsed);
            let up = rate(old.map(|o| o.uploaded), p.uploaded, elapsed);
            p.rates = format!("↓ {}   ↑ {}", speed(down), speed(up));
        }
        self.rows = peers;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Snapshot;
    use crate::tree::Pick;

    #[test]
    fn elapsed_and_remaining_time_follow_current_locale_without_changing_thresholds() {
        for (s, en, ko) in [
            (59, "Just now", "방금"),
            (60, "1 min ago", "1분 전"),
            (3600, "1 h ago", "1시간 전"),
            (86400, "1 day ago", "1일 전"),
            (172800, "2 days ago", "2일 전"),
        ] {
            assert_eq!(age(s, Language::English), en);
            assert_eq!(age(s, Language::Korean), ko);
        }
        assert_eq!(duration(None, Language::Korean), "—");
        assert_eq!(duration(Some(59), Language::Korean), "59초");
        assert_eq!(duration(Some(60), Language::Korean), "1분");
        assert_eq!(duration(Some(3660), Language::Korean), "1시간 1분");
        assert_eq!(duration(Some(3660), Language::English), "1 h 1 min");
    }

    #[test]
    fn http_details_hide_credentials_and_measure_only_matching_ranges() {
        let mut snapshot = Snapshot::parse(&json!({"downloads":[{
            "gid":"a","status":"active","hdKind":"http","totalLength":"200","hdSegments":[[0,100,10,true],[100,200,100,false]],
            "files":[{"uris":[{"uri":"https://user:password@site.test/path/movie?token=x#y"}]}]
        }]})).unwrap();
        let r = &mut snapshot.rows[0];
        assert_eq!(source(&r.source), "site.test/path/movie");
        assert!(link(r).contains("?token=x"));
        assert_eq!(Tab::for_row(r), &[Tab::Overview, Tab::Connections]);
        let now = Instant::now();
        let mut c = Connections::default();
        c.record(r, now);
        assert_eq!(c.lines[0].range_label(Language::English), "Bytes 0–99");
        assert_eq!(c.lines[0].range_label(Language::Korean), "바이트 0–99");
        assert!(c.lines[1].caption(Language::English).starts_with("Finished"));
        r.bar = Bar::Segments(vec![(0,100,60,true), (100,150,20,true)]);
        c.record(r, now + Duration::from_millis(500));
        assert_eq!(c.lines[0].caption(Language::English), "Downloading · 60% · 100 B/s");
        assert_eq!(c.lines[0].caption(Language::Korean), "다운로드 중 · 60% · 100 B/s");
        assert!(c.lines[1].caption(Language::English).ends_with('—'));
        r.total = 0;
        r.bar = Bar::Segments(vec![(0,60,60,true)]);
        c.record(r, now + Duration::from_secs(1));
        assert_eq!(c.lines[0].caption(Language::English), "Downloading · 60 B · 0 B/s");
        assert_eq!(c.lines[0].caption(Language::Korean), "다운로드 중 · 60 B · 0 B/s");
        assert_eq!(c.lines[0].range_label(Language::Korean), "길이가 정해지지 않은 스트림");
    }

    #[test]
    fn peer_rates_follow_addresses_and_reset_on_reconnection() {
        let sample = |address: &str, downloaded: u64| serde_json::from_value::<Peer>(json!({
            "address":address, "interested":true, "downloaded":downloaded, "uploaded":10,
            "progress":0.25, "transport":"tcp"
        })).unwrap();
        let now = Instant::now();
        let mut peers = Peers::default();
        peers.record(vec![sample("a", 40), sample("b", 50)], now);
        peers.record(vec![sample("b", 100), sample("a", 1)], now + Duration::from_secs(1));
        assert_eq!(peers.rows[0].rates, "↓ 50 B/s   ↑ 0 B/s");
        assert_eq!(peers.rows[1].rates, "↓ —   ↑ 0 B/s");
    }

    #[test]
    fn torrent_details_keep_live_selection_separate_from_suggestions() {
        let mut v = json!({"gid":"b","status":"active","hdKind":"torrent","infoHash":"abc",
            "hdSeenPeers":5,"connections":"2","downloadSpeed":"150","hdMainFile":"1",
            "suggested":["1"],"files":[
                {"index":"1","path":"z.mkv","kind":"video","length":"90","completedLength":"3","selected":"false"},
                {"index":"2","path":"a.srt","kind":"subtitle","length":"10","completedLength":"5","selected":"true"}
            ]});
        let s = Snapshot::parse(&json!({"downloads":[v]})).unwrap();
        let r = &s.rows[0];
        assert_eq!(Tab::for_row(r), &[Tab::Overview, Tab::Files, Tab::Peers, Tab::Trackers]);
        assert_eq!((r.links, r.seen), (2, 5));
        assert_eq!(link(r), "magnet:?xt=urn:btih:abc");
        let mut t = Tree::parse(&v).unwrap();
        assert_eq!(selection(&t), Some(json!({"select-file":"2"})));
        t.pick(Pick::Suggested);
        v["files"][0]["completedLength"] = json!("9");
        t.refresh(Tree::parse(&v).unwrap());
        assert_eq!(t.file(1).unwrap().done, 9);
        assert!(t.changed());
        assert_eq!(selection(&t), Some(json!({"select-file":"1"})));
        t.pick(Pick::None);
        assert_eq!(selection(&t), None);
        let now = Instant::now();
        let mut h = History::default();
        h.record(&s.rows, now);
        assert_eq!(h.minute("b", now + Duration::from_secs(59))[0], 150);
        assert_eq!(h.minute("b", now + Duration::from_secs(60)), [0; 60]);
    }
}
