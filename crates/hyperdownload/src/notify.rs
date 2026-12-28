//! Follow transfers even with the window closed. Only build a full file list at a transition.
use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Component, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde_json::Value;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Kind { Started, Finished, Failed, Choice }

#[derive(Clone, Copy, PartialEq)]
enum State { Waiting, Running, Finished, Failed, Checking, Choosing }

#[derive(Default)]
pub struct Tracker(Mutex<HashMap<u64, Transfer>>);

struct Transfer {
    announce: bool,
    state: State,
}

impl Tracker {
    pub fn add(&self, gid: u64, from_sheet: bool) {
        self.0.lock().unwrap().insert(gid, Transfer { announce: !from_sheet, state: State::Waiting });
    }

    // A second failure can happen between two samples, even before a connection opens.
    pub fn resumed(&self, gid: u64) {
        if let Some(t) = self.0.lock().unwrap().get_mut(&gid) && t.state == State::Failed {
            t.state = State::Waiting;
        }
    }

    fn observe(&self, gid: u64, state: State) -> [Option<Kind>; 2] {
        let mut transfers = self.0.lock().unwrap();
        // Restored transfers establish a baseline. In particular, don't replay finished history.
        if state == State::Checking { return [None, None]; }
        let baseline = if matches!(crate::hub::named(gid), crate::hub::Named::Adding(_)) { State::Waiting } else { state };
        let transfer = transfers.entry(gid).or_insert(Transfer { announce: false, state: baseline });
        let start = match state {
            State::Waiting | State::Choosing => false,
            State::Failed => { transfer.announce = false; false }
            _ => std::mem::take(&mut transfer.announce),
        };
        let previous = std::mem::replace(&mut transfer.state, state);
        let end = match state {
            State::Finished if previous != state => Some(Kind::Finished),
            State::Failed if previous != state => Some(Kind::Failed),
            State::Choosing if previous != state => Some(Kind::Choice),
            _ => None,
        };
        [start.then_some(Kind::Started), end]
    }
}

fn enabled(options: &Value, kind: Kind, torrent: bool) -> bool {
    (torrent || options["hd-notify-torrents-only"] != "true")
        && options[if matches!(kind, Kind::Started | Kind::Choice) { "hd-notify-started" } else { "hd-notify-finished" }] != "false"
}

// A click can outlive a session. Never put paths, links or credentials in launch arguments.
// A recycled ID must still refer to the same file or swarm when the user clicks it.
pub fn identity(row: &Value) -> String {
    let mut hash = DefaultHasher::new();
    for field in [&row["infoHash"], &row["dir"], &row["files"][0]["path"],
        &row["files"][0]["uris"][0]["uri"], &row["bittorrent"]["info"]["name"]] {
        field.as_str().hash(&mut hash);
    }
    format!("{:016x}", hash.finish())
}

pub fn video(row: &Value) -> Option<&str> {
    let index = row["hdMainFile"].as_str()?;
    row["files"].as_array()?.iter().any(|f|
        f["index"] == index && f["selected"] == "true" && f["kind"] == "video").then_some(index)
}

pub fn target(row: &Value) -> Option<PathBuf> {
    let mut selected = row["files"].as_array()?.iter().filter(|f| f["selected"] == "true");
    let first = selected.next()?;
    let path = PathBuf::from(first["path"].as_str()?);
    if path.as_os_str().is_empty() { return None; }
    if row["hdKind"] == "http" { return Some(path); }
    let dir = PathBuf::from(row["dir"].as_str()?);
    if dir.as_os_str().is_empty() { return None; }
    if selected.next().is_some() { return Some(dir); }
    path.components().all(|p| matches!(p, Component::Normal(_))).then(|| dir.join(path))
}

fn escape(text: &str) -> String {
    text.chars().filter(|c| *c >= ' ' && !matches!(*c, '\u{fffe}' | '\u{ffff}')).take(240).collect::<String>()
        .replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&apos;")
}

fn xml(title: &str, detail: &str, buttons: &str) -> String {
    let mut body = format!("<text>{}</text>", escape(title));
    if !detail.is_empty() { body.push_str(&format!("<text>{}</text>", escape(detail))); }
    let actions = if buttons.is_empty() { String::new() } else { format!("<actions>{buttons}</actions>") };
    format!(r#"<toast launch="window"><visual><binding template="ToastGeneric">{body}</binding></visual>{actions}<audio silent="true"/></toast>"#)
}

fn single(kind: Kind, row: &Value) -> String {
    let first = &row["files"][0];
    let name = [row["hdTitle"].as_str(), row["bittorrent"]["info"]["name"].as_str(),
        first["path"].as_str().and_then(|s| s.rsplit(['/', '\\']).next()),
        first["uris"][0]["uri"].as_str().and_then(|s| s.split(['?', '#']).next()?.split_once("://")?.1
            .split_once('/')?.1.rsplit('/').next())]
        .into_iter().flatten().find(|s| !s.is_empty()).unwrap_or(hd_i18n::context("noun", "Download"));
    let bytes = row["totalLength"].as_str().and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
    let mut size = String::new();
    let mut value = bytes as f64;
    for unit in [hd_i18n::tr("B"), hd_i18n::tr("KB"), hd_i18n::tr("MB"), hd_i18n::tr("GB"), hd_i18n::tr("TB"), hd_i18n::tr("PB"), hd_i18n::tr("EB")] {
        if value < 1024. {
            if bytes > 0 {
                size = if unit == hd_i18n::tr("B") { hd_i18n::tr_format!(" · {bytes} B", bytes = bytes) } else { hd_i18n::decimal(format!(" · {value:.1} {unit}")) };
            }
            break;
        }
        value /= 1024.;
    }
    let id = format!("{}:{}", row["gid"].as_str().unwrap_or_default(), identity(row));
    let mut buttons = String::new();
    let mut button = |label: &str, action: &str| {
        let arg = if action == "window" { action.to_owned() } else { format!("{action}:{id}") };
        buttons.push_str(&format!(r#"<action content="{label}" arguments="{}"/>"#, escape(&arg)));
    };
    let mut detail = "";
    let title = match kind {
        Kind::Choice => {
            button(hd_i18n::tr("Open hyperdownload"), "choose");
            hd_i18n::tr_format!("Choose files for {name}", name = name)
        }
        Kind::Started => {
            if video(row).is_some() { button(hd_i18n::tr("Watch"), "watch"); }
            button(hd_i18n::tr("Open hyperdownload"), "window");
            hd_i18n::tr_format!("Downloading {name}{size}", name = name, size = size)
        }
        Kind::Finished => {
            if target(row).is_some() {
                button(hd_i18n::tr("Open"), "open");
                button(hd_i18n::tr("Show in folder"), "show");
            }
            if video(row).is_some() { button(hd_i18n::tr("Watch"), "watch"); }
            hd_i18n::tr_format!("{name} finished{size}", name = name, size = size)
        }
        Kind::Failed => {
            button(hd_i18n::tr("Retry"), "retry");
            detail = row["errorMessage"].as_str().unwrap_or_default();
            hd_i18n::tr_format!("{name} failed", name = name)
        }
    };
    xml(&title, detail, &buttons)
}

pub struct Toast {
    pub group: String,
    pub tag: String,
    pub body: String,
    pub replace_group: bool,
    pub quiet: bool,
}

struct Batch {
    since: Instant,
    group: String,
    count: usize,
}

impl Batch {
    fn new(now: Instant) -> Self {
        let mut bytes = [0; 8];
        let _ = getrandom::fill(&mut bytes);
        Self { since: now, group: format!("{:016x}", u64::from_le_bytes(bytes)), count: 0 }
    }

    // Let small batches through immediately. The fifth replaces this minute's individual
    // entries in Notification Center. Later completions update that same summary silently.
    fn push(&mut self, now: Instant, kind: Kind, rows: &[Value]) -> Vec<Toast> {
        if now.duration_since(self.since) >= Duration::from_secs(60) { *self = Self::new(now); }
        let before = self.count;
        self.count += rows.len();
        if self.count < 5 {
            return rows.iter().enumerate().map(|(i, row)| Toast {
                group: self.group.clone(), tag: (before + i).to_string(), body: single(kind, row),
                replace_group: false, quiet: false,
            }).collect();
        }
        let verb = match kind {
            Kind::Started => hd_i18n::tr("started"), Kind::Finished => hd_i18n::tr("finished"), Kind::Failed => hd_i18n::tr("failed"),
            Kind::Choice => hd_i18n::tr("waiting for file selection"),
        };
        vec![Toast {
            group: self.group.clone(), tag: "summary".into(),
            body: xml(&hd_i18n::tr_format!("{} downloads {verb}", self.count, verb = verb), "", ""),
            replace_group: before > 0 && before < 5, quiet: before >= 5,
        }]
    }
}

#[cfg(windows)]
pub fn spawn(hub: std::sync::Arc<crate::hub::Hub>) {
    use crate::hub::{ADDING, TORRENT};
    use hd_engine::Phase;
    use hd_torrent::engine::PendingAttention;
    use std::collections::HashSet;

    let (tx, rx) = std::sync::mpsc::channel();
    let data = hub.data.clone();
    let _ = std::thread::Builder::new().name("notifications".into()).spawn(move || crate::win::toast::run(&data, rx));
    let mut batches = HashMap::new();
    tokio::spawn(async move {
        loop {
            let options = hub.options.export(serde_json::json!({}));
            let tray = options["hd-show-tray"] == "true";
            let mut progress = crate::tray::Progress::default();
            let mut gone: HashSet<_> = hub.notices.0.lock().unwrap().keys().copied().collect();
            let mut events = Vec::new();
            let mut observe = |gid, state, torrent| {
                gone.remove(&gid);
                for kind in hub.notices.observe(gid, state).into_iter().flatten() {
                    if enabled(&options, kind, torrent) { events.push((gid, kind)); }
                }
            };
            for job in hub.http_jobs() {
                let state = match job.download.phase() {
                    Phase::Starting | Phase::Running => State::Running,
                    Phase::Paused => State::Waiting,
                    Phase::Done(_) => State::Finished,
                    Phase::Failed(_) => State::Failed,
                    Phase::Cancelled => continue,
                };
                if tray && matches!(state, State::Running | State::Waiting) {
                    let s = job.download.status();
                    progress.add(matches!(s.phase, Phase::Paused), s.done, s.total.unwrap_or(0));
                }
                observe(job.gid, state, false);
            }
            let torrents = hub.torrent.session.with_torrents(|it|
                it.map(|(id, h)| (id, h.clone())).collect::<Vec<_>>());
            for (id, h) in torrents {
                let gid = TORRENT | id as u64;
                let stats = h.stats();
                if tray && !stats.finished && stats.error.is_none() {
                    progress.add(h.is_paused(), stats.progress_bytes, stats.total_bytes);
                }
                // A restored torrent may already be complete when its initial check ends.
                if h.is_checking() { observe(gid, State::Checking, true); continue; }
                let state = if stats.error.is_some() { State::Failed }
                    else if stats.finished { State::Finished }
                    else if h.is_paused() { State::Waiting }
                    else { State::Running };
                observe(gid, state, true);
            }
            for (key, attention) in hub.torrent.pending_attention() {
                let state = match attention {
                    PendingAttention::Failed => State::Failed,
                    PendingAttention::Choosing if !hub.from_sheet(key) => State::Choosing,
                    _ => State::Checking,
                };
                observe(ADDING | key, state, true);
            }
            if !gone.is_empty() {
                let mut transfers = hub.notices.0.lock().unwrap();
                for gid in gone { transfers.remove(&gid); }
            }
            progress.publish(&hub, &options);
            let now = Instant::now();
            for kind in [Kind::Started, Kind::Finished, Kind::Failed, Kind::Choice] {
                let rows: Vec<_> = events.iter().filter(|(_, k)| *k == kind)
                    .filter_map(|(gid, _)| crate::rpc::notice_row(&hub, *gid)).collect();
                if rows.is_empty() { continue; }
                let batch = batches.entry(kind).or_insert_with(|| Batch::new(now));
                for toast in batch.push(now, kind, &rows) { let _ = tx.send(toast); }
            }
            tokio::time::sleep(Duration::from_millis(750)).await;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn film() -> Value {
        json!({
            "gid":"7470000000000001", "hdKind":"torrent", "hdTitle":"Film & <friends>",
            "totalLength":"4509715661", "hdMainFile":"2", "dir":"Films",
            "files":[{"index":"1","selected":"false","path":"readme.txt"},
                     {"index":"2","selected":"true","kind":"video","path":"Film.mkv"}]
        })
    }

    #[test]
    fn start_names_the_video_and_only_offers_a_selected_main_file() {
        let mut row = film();
        let body = single(Kind::Started, &row);
        assert!(body.contains(if hd_i18n::language() == hd_i18n::Language::Russian { "Загрузка: Film &amp; &lt;friends&gt; · 4,2 ГБ" } else { "Downloading Film &amp; &lt;friends&gt; · 4.2 GB" }));
        assert!(body.contains(if hd_i18n::language() == hd_i18n::Language::Russian { "Открыть hyperdownload" } else { "Open hyperdownload" }));
        assert!(body.contains("arguments=\"watch:7470000000000001:"));
        assert_eq!(body.matches("<action ").count(), 2);
        row["files"][1]["selected"] = json!("false");
        assert!(!single(Kind::Started, &row).contains(if hd_i18n::language() == hd_i18n::Language::Russian { "Смотреть" } else { "Watch" }));
        assert!(!single(Kind::Finished, &row).contains("<action "));
    }

    #[test]
    fn finished_actions_refer_to_a_file_or_the_torrent_folder() {
        let mut row = film();
        let body = single(Kind::Finished, &row);
        for label in [if hd_i18n::language() == hd_i18n::Language::Russian { "Открыть" } else { "Open" }, if hd_i18n::language() == hd_i18n::Language::Russian { "Показать в папке" } else { "Show in folder" }, if hd_i18n::language() == hd_i18n::Language::Russian { "Смотреть" } else { "Watch" }] {
            assert!(body.contains(&format!("content=\"{label}\"")));
        }
        assert_eq!(body.matches("<action ").count(), 3);
        assert_eq!(target(&row).unwrap(), PathBuf::from("Films").join("Film.mkv"));
        row["files"][0]["selected"] = json!("true");
        assert_eq!(target(&row).unwrap(), PathBuf::from("Films"));
        row["files"][0]["selected"] = json!("false");
        row["files"][1]["path"] = json!("../other");
        assert!(target(&row).is_none());
    }

    #[test]
    fn web_downloads_do_not_expose_links_or_offer_the_torrent_player() {
        let mut row = json!({"gid":"0000000000000002","hdKind":"http",
            "files":[{"path":"Movies/a.mp4","selected":"true","uris":[{"uri":"https://example.org/a.mp4?secret"}]}]});
        let start = single(Kind::Started, &row);
        let end = single(Kind::Finished, &row);
        assert_eq!(start.matches("<action ").count(), 1);
        assert_eq!(end.matches("<action ").count(), 2);
        assert!(!end.contains(if hd_i18n::language() == hd_i18n::Language::Russian { "Смотреть" } else { "Watch" }) && !end.contains("secret") && !end.contains("Movies"));
        let id = identity(&row);
        row["files"][0]["path"] = json!("another.mp4");
        assert_ne!(identity(&row), id);
    }

    #[test]
    fn a_waiting_torrent_opens_the_chooser_without_suggesting_playback() {
        let row = json!({"gid":"6164000000000001", "bittorrent":{"info":{"name":"Album"}}});
        let body = single(Kind::Choice, &row);
        assert!(body.contains(if hd_i18n::language() == hd_i18n::Language::Russian { "Выберите файлы: Album" } else { "Choose files for Album" }) && body.contains("choose:6164000000000001:"));
        assert_eq!(body.matches("<action ").count(), 1);
        assert!(!enabled(&json!({"hd-notify-started":"false"}), Kind::Choice, true));
    }

    #[test]
    fn failure_explains_why_and_only_offers_retry() {
        let mut row = film();
        row["errorMessage"] = json!("Missing \"a&b\"\u{1}");
        let body = single(Kind::Failed, &row);
        assert!(body.contains("Missing &quot;a&amp;b&quot;</text>"));
        assert!(body.contains(if hd_i18n::language() == hd_i18n::Language::Russian { "content=\"Повторить\"" } else { "content=\"Retry\"" }));
        assert_eq!(body.matches("<action ").count(), 1);
    }

    #[test]
    fn five_finishes_in_one_minute_replace_the_individual_notices() {
        let now = Instant::now();
        let mut batch = Batch::new(now);
        let four = batch.push(now, Kind::Finished, &vec![film(); 4]);
        let five = batch.push(now + Duration::from_secs(59), Kind::Finished, &[film()]);
        assert_eq!(five.len(), 1);
        assert!(five[0].replace_group && four.iter().all(|t| t.group == five[0].group));
        assert!(five[0].body.contains(if hd_i18n::language() == hd_i18n::Language::Russian { "Загрузок: 5 · завершены" } else { "5 downloads finished" }));
        assert!(!five[0].body.contains("<action "));
        let six = batch.push(now + Duration::from_secs(59), Kind::Finished, &[film()]);
        assert_eq!(six[0].tag, five[0].tag);
        assert!(six[0].quiet && six[0].body.contains(if hd_i18n::language() == hd_i18n::Language::Russian { "Загрузок: 6 · завершены" } else { "6 downloads finished" }));
        let next = batch.push(now + Duration::from_secs(60), Kind::Finished, &[film()]);
        assert!(!next[0].quiet && next[0].body.contains(if hd_i18n::language() == hd_i18n::Language::Russian { "Смотреть" } else { "Watch" }));
        let burst = Batch::new(now).push(now, Kind::Finished, &vec![film(); 5]);
        assert_eq!(burst.len(), 1);
        assert!(burst[0].body.contains(if hd_i18n::language() == hd_i18n::Language::Russian { "Загрузок: 5 · завершены" } else { "5 downloads finished" }));
    }

    #[test]
    fn queued_sheet_restored_and_fast_jobs_emit_only_their_transitions() {
        use Kind::{Failed, Finished, Started};
        let t = Tracker::default();
        let none = [None, None];
        assert_eq!(t.observe(1, State::Finished), none);
        t.add(2, false);
        assert_eq!(t.observe(2, State::Checking), none);
        assert_eq!(t.observe(2, State::Waiting), none);
        assert_eq!(t.observe(2, State::Running), [Some(Started), None]);
        assert_eq!(t.observe(2, State::Waiting), none);
        assert_eq!(t.observe(2, State::Running), none);
        assert_eq!(t.observe(2, State::Finished), [None, Some(Finished)]);
        assert_eq!(t.observe(2, State::Finished), none);
        t.add(3, true);
        assert_eq!(t.observe(3, State::Running), none);
        assert_eq!(t.observe(3, State::Failed), [None, Some(Failed)]);
        assert_eq!(t.observe(3, State::Failed), none);
        t.resumed(3);
        assert_eq!(t.observe(3, State::Failed), [None, Some(Failed)]);
        t.add(4, false);
        assert_eq!(t.observe(4, State::Finished), [Some(Started), Some(Finished)]);
        let key = crate::hub::ADDING | 1;
        assert_eq!(t.observe(key, State::Failed), [None, Some(Failed)]);
        assert_eq!(t.observe(key, State::Failed), none);
    }

    #[test]
    fn filtering_respects_each_switch_and_groups_failures_with_finishes() {
        let options = json!({"hd-notify-torrents-only":"true","hd-notify-finished":"false"});
        assert!(!enabled(&options, Kind::Started, false));
        assert!(enabled(&options, Kind::Started, true));
        assert!(!enabled(&options, Kind::Finished, true));
        assert!(!enabled(&options, Kind::Failed, true));
        assert!(!enabled(&json!({"hd-notify-started":"false"}), Kind::Started, true));
        assert!(enabled(&json!({}), Kind::Finished, false));
    }
}
