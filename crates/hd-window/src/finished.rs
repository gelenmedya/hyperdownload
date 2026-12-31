//! Viewer for rustyfiles' `hyperdownload-history.json`, where finished downloads live once
//! rustyfiles moves them out of hyperdownload's live `jobs.json`. Entries can be opened,
//! revealed, or removed from history (optionally deleting the file on disk).

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gpui::*;
use rf_ui::dialog::{Colors, Dialog, Form};
use rf_ui::scrollbar::{Scrollbar, ScrollbarMode};
use rf_ui::tokens::{icon, radius, space, typography as ty};
use rf_ui::{FluentBuilder as _, Icon, IconName as I, h_flex, v_flex};
use serde::{Deserialize, Serialize};

use crate::downloads::Downloads;
use crate::model::{Filter, bytes};
use crate::view::{button, glyph};

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct Entry {
    pub name: String,
    pub path: PathBuf,
    #[serde(default)]
    pub size: u64,
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub torrent: bool,
    #[serde(default)]
    pub finished_ms: i64,
    /// Cached off the UI thread when loading/updating history.
    #[serde(skip)]
    pub exists: bool,
}

impl Entry {
    pub fn kind(&self) -> Filter { Filter::kind(&self.name) }

    /// `query` must already be trimmed and lowercased.
    pub fn matches(&self, filter: Filter, query: &str) -> bool {
        let filter_ok = match filter {
            Filter::All | Filter::Finished => true,
            Filter::Downloading | Filter::Queued | Filter::Paused | Filter::Seeding | Filter::Failed => false,
            kind => self.kind() == kind,
        };
        filter_ok && (query.is_empty()
            || self.name.to_lowercase().contains(query)
            || self.path.to_string_lossy().to_lowercase().contains(query)
            || source_host(&self.source).is_some_and(|h| h.to_lowercase().contains(query)))
    }

    fn same_record(&self, other: &Entry) -> bool {
        self.finished_ms == other.finished_ms && self.path == other.path && self.name == other.name
    }
}

pub fn history_path(data_dir: &Path) -> PathBuf {
    let beside = data_dir.parent().map(|p| p.join("hyperdownload-history.json"));
    if let Some(p) = beside.as_ref().filter(|p| p.is_file()) {
        return p.clone();
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        let candidate = PathBuf::from(local).join("rustyfiles").join("hyperdownload-history.json");
        if candidate.is_file() { return candidate; }
    }
    beside.unwrap_or_else(|| data_dir.join("hyperdownload-history.json"))
}

pub fn load(data_dir: &Path) -> Vec<Entry> {
    let Ok(bytes) = std::fs::read(history_path(data_dir)) else { return Vec::new() };
    let mut entries = parse(&bytes);
    for e in &mut entries { e.exists = e.path.exists(); }
    entries
}

pub fn parse(data: &[u8]) -> Vec<Entry> {
    serde_json::from_slice::<Vec<Entry>>(data).unwrap_or_default()
}

fn without_entry(entries: Vec<Entry>, target: &Entry) -> Vec<Entry> {
    let mut removed = false;
    entries.into_iter().filter(|e| {
        if !removed && e.same_record(target) { removed = true; false } else { true }
    }).collect()
}

fn remove_from_history(data_dir: &Path, target: &Entry, delete_file: bool) -> Result<Vec<Entry>, String> {
    if delete_file && target.path.exists() {
        let res = if target.path.is_dir() { std::fs::remove_dir_all(&target.path) } else { std::fs::remove_file(&target.path) };
        res.map_err(|e| format!("Could not delete file: {e}"))?;
    }
    let path = history_path(data_dir);
    let mut updated = without_entry(std::fs::read(&path).map(|b| parse(&b)).unwrap_or_default(), target);
    let json = serde_json::to_vec_pretty(&updated).map_err(|e| format!("Could not serialize history: {e}"))?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, json).and_then(|_| std::fs::rename(&tmp, &path))
        .map_err(|e| format!("Could not update history: {e}"))?;
    for e in &mut updated { e.exists = e.path.exists(); }
    Ok(updated)
}

pub fn source_host(source: &str) -> Option<&str> {
    let rest = source.split(['?', '#']).next()?.split_once("://")?.1;
    let host = rest.split('/').next()?.rsplit('@').next()?;
    (!host.is_empty()).then_some(host)
}

fn format_when(finished_ms: i64) -> String {
    if finished_ms <= 0 { return String::new(); }
    let Ok(elapsed) = SystemTime::now().duration_since(UNIX_EPOCH + Duration::from_millis(finished_ms as u64)) else {
        return "Just now".into();
    };
    match elapsed.as_secs() {
        0..=59 => "Just now".into(),
        s @ 60..=3599 => format!("{} min ago", s / 60),
        s @ 3600..=86_399 => format!("{} hr ago", s / 3600),
        86_400..=172_799 => "Yesterday".into(),
        s => format!("{} days ago", s / 86_400),
    }
}

struct RemoveHistoryForm {
    focus: FocusHandle,
    owner: WeakEntity<Downloads>,
    entry: Entry,
    delete_file: Arc<AtomicBool>,
}

impl Focusable for RemoveHistoryForm {
    fn focus_handle(&self, _: &App) -> FocusHandle { self.focus.clone() }
}

impl Form for RemoveHistoryForm {
    fn body(&self, _: &Window, cx: &mut Context<Dialog<Self>>) -> (Div, Colors) {
        let p = self.owner.upgrade().expect("the dialog belongs to the window").read(cx).look.palette;
        let checked = self.delete_file.load(Ordering::Relaxed);
        let flag = self.delete_file.clone();
        let body = v_flex().gap(space::SM)
            .child(div().id("hist-subject").track_focus(&self.focus).child(self.entry.name.clone()))
            .child(div().text_color(p.secondary).child(if checked {
                "This removes the entry and permanently deletes the file from disk."
            } else {
                "This only removes the entry from download history."
            }))
            .when(self.entry.exists, |d| d.child(h_flex().id("hist-delete-toggle").mt(space::XS).gap(space::SM)
                .cursor_pointer().rounded(radius::SMALL).py(space::XS)
                .on_click(cx.listener(move |_, _, _, cx| {
                    flag.store(!flag.load(Ordering::Relaxed), Ordering::Relaxed);
                    cx.notify();
                }))
                .child(h_flex().size(px(16.)).flex_shrink_0().items_center().justify_center()
                    .rounded(px(4.)).border(px(1.)).border_color(if checked { p.danger } else { p.border })
                    .when(checked, |b| b.bg(p.danger).child(Icon::new(I::Check).size(px(11.)).text_color(p.accent_text))))
                .child(div().text_color(if checked { p.danger } else { p.text }).child("Also delete the file from disk"))));
        (body, Colors {
            card: p.card, text: p.text, border: p.border, danger: p.danger,
            normal: [p.card, p.card.blend(p.hover), p.card.blend(p.pressed)],
            accent: [p.accent, p.accent.opacity(0.9), p.accent.opacity(0.8)], accent_text: p.accent_text,
        })
    }

    fn field_row(&self, window: &Window, _: &App) -> Option<usize> {
        self.focus.is_focused(window).then_some(0)
    }

    fn submit(&self, cx: &mut App) -> Result<(), &'static str> {
        let entry = self.entry.clone();
        let delete_file = entry.exists && self.delete_file.load(Ordering::Relaxed);
        self.owner.update(cx, |v, cx| v.delete_history_entry(entry, delete_file, cx))
            .map_err(|_| "The window closed.")
    }
}

impl Downloads {
    pub fn toggle_history(&mut self, cx: &mut Context<Self>) {
        self.show_history = !self.show_history;
        self.sort_open = false;
        self.more = None;
        if self.show_history {
            self.pane = None;
            if !matches!(self.filter, Filter::All | Filter::Videos | Filter::Music | Filter::Archives
                | Filter::Programs | Filter::Documents | Filter::Other) {
                self.filter = Filter::All;
            }
            self.reload_finished(cx);
        }
        cx.notify();
    }

    pub fn reload_finished(&mut self, cx: &mut Context<Self>) {
        let data_dir = self.places.data.clone();
        cx.spawn(async move |this, cx| {
            let loaded = cx.background_spawn(async move { load(&data_dir) }).await;
            let _ = this.update(cx, |v, cx| {
                v.finished = loaded;
                cx.notify();
            });
        }).detach();
    }

    fn confirm_remove_history(&mut self, entry: Entry, window: &mut Window, cx: &mut Context<Self>) {
        let form = RemoveHistoryForm {
            focus: cx.focus_handle(),
            owner: cx.weak_entity(),
            entry,
            delete_file: Arc::new(AtomicBool::new(false)),
        };
        let owner = cx.weak_entity();
        self.dialog = Some(Dialog::open(form, "Remove from history?", "Cancel", "Remove", ScrollbarMode::Hover,
            window, cx, move |cx| {
                let _ = owner.update(cx, |v, cx| { v.dialog = None; cx.notify(); });
            }));
        cx.notify();
    }

    fn delete_history_entry(&mut self, entry: Entry, delete_file: bool, cx: &mut Context<Self>) {
        let data_dir = self.places.data.clone();
        cx.spawn(async move |this, cx| {
            let result = cx.background_spawn(async move { remove_from_history(&data_dir, &entry, delete_file) }).await;
            let _ = this.update(cx, |v, cx| {
                match result {
                    Ok(updated) => { v.finished = updated; v.error = None; }
                    Err(msg) => v.error = Some(msg),
                }
                cx.notify();
            });
        }).detach();
    }

    pub fn history_count(&self, filter: Filter, query: &str) -> usize {
        self.finished.iter().filter(|e| e.matches(filter, query)).count()
    }

    pub fn history_list(&self, query: &str, cx: &Context<Self>) -> Div {
        let p = self.look.palette;
        let items: Vec<(usize, &Entry)> = self.finished.iter().enumerate()
            .filter(|(_, e)| e.matches(self.filter, query))
            .collect();
        if items.is_empty() {
            let (sym, heading, hint) = if self.finished.is_empty() {
                (I::Clock, "No finished downloads yet", "Completed downloads recorded by rustyfiles appear here.")
            } else {
                (I::SearchX, "No matching history", "Try another filter or clear the search.")
            };
            return v_flex().flex_1().min_h_0().items_center().justify_center()
                .gap(space::SM).px(space::LG).text_center()
                .child(Icon::new(sym).size(px(36.)).text_color(p.secondary))
                .child(ty::LABEL.apply(div()).child(heading))
                .child(ty::BODY.apply(div()).max_w(rems(24.)).text_color(p.secondary).child(hint));
        }
        let mut list = v_flex().id("history-list").flex_1().min_h_0().overflow_y_scroll()
            .track_scroll(&self.finished_scroll).p(space::MD).gap(space::XS);
        for (ix, entry) in items {
            let exists = entry.exists;
            let kind = glyph(if entry.torrent { Filter::All } else { entry.kind() });
            let mut meta = Vec::new();
            if entry.size > 0 { meta.push(bytes(entry.size)); }
            let when = format_when(entry.finished_ms);
            if !when.is_empty() { meta.push(when); }
            if let Some(host) = source_host(&entry.source) { meta.push(host.to_owned()); }
            if !exists { meta.push("Missing".into()); }
            let subtitle = meta.join(" · ");
            let (open_path, reveal_path, to_remove) = (entry.path.clone(), entry.path.clone(), entry.clone());

            list = list.child(h_flex().id(("hist", ix)).w_full().gap(space::SM).px(space::SM).py(space::XS)
                .rounded(radius::MEDIUM).border(px(1.)).border_color(transparent_black())
                .hover(|s| s.bg(p.hover))
                .child(Icon::new(kind).size(icon::XL).text_color(if exists { p.secondary } else { p.tertiary }))
                .child(v_flex().flex_1().min_w_0().gap(px(2.))
                    .child(ty::LABEL.apply(div()).truncate()
                        .text_color(if exists { p.text } else { p.tertiary }).child(entry.name.clone()))
                    .when(!subtitle.is_empty(), |d| d.child(ty::CAPTION.apply(div()).truncate()
                        .text_color(p.secondary).child(subtitle))))
                .when(exists, |d| d
                    .child(button(("hist-open", ix), "Open file", p).size(rems(1.875))
                        .child(Icon::new(I::ExternalLink).size(icon::MD).text_color(p.secondary))
                        .on_click(cx.listener(move |_, _, _, cx| { cx.stop_propagation(); cx.open_with_system(&open_path); })))
                    .child(button(("hist-reveal", ix), "Show in folder", p).size(rems(1.875))
                        .child(Icon::new(I::FolderOpen).size(icon::MD).text_color(p.secondary))
                        .on_click(cx.listener(move |_, _, _, cx| { cx.stop_propagation(); cx.reveal_path(&reveal_path); }))))
                .child(button(("hist-remove", ix), "Remove from history", p).size(rems(1.875))
                    .child(Icon::new(I::X).size(icon::MD).text_color(p.secondary))
                    .on_click(cx.listener(move |v, _, window, cx| {
                        cx.stop_propagation();
                        v.confirm_remove_history(to_remove.clone(), window, cx);
                    }))));
        }
        v_flex().relative().flex_1().min_h_0()
            .child(list)
            .child(Scrollbar::vertical("history-scroll", &self.finished_scroll, ScrollbarMode::Hover))
    }
}

#[cfg(test)]
mod tests {
    use super::{Filter, parse, source_host, without_entry};

    #[test]
    fn parses_filters_and_removes_history_entries() {
        let raw = br#"[
            {"name":"a.exe","path":"C:\\a.exe","size":1024,"source":"https://example.com/a.exe?t=1","finished_ms":1},
            {"name":"b.zip","path":"C:\\b.zip","finished_ms":2}
        ]"#;
        let items = parse(raw);
        assert_eq!(items.len(), 2);
        assert_eq!(source_host(&items[0].source), Some("example.com"));
        assert!(items[0].matches(Filter::All, ""));
        assert!(items[0].matches(Filter::Programs, "a.e"));
        assert!(!items[0].matches(Filter::Videos, ""));
        let left = without_entry(items.clone(), &items[0]);
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].name, "b.zip");
        assert!(parse(b"{bad").is_empty());
        assert_eq!(source_host(""), None);
    }
}
