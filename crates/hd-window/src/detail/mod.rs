mod model;
mod view;
mod files;
mod file_labels;

use std::time::Instant;

use gpui::*;
use serde_json::json;

use crate::client::Client;
use crate::downloads::Downloads;
use crate::tree::Tree;
use model::{Connections, Peer, Peers, Tab};
use file_labels::DetailMessage;

pub use model::History;

pub struct Pane {
    gid: String,
    opened: Instant,
    tab: Tab,
    focus: FocusHandle,
    scroll: ScrollHandle,
    file_scroll: UniformListScrollHandle,
    tree: Option<Tree>,
    visible: Vec<usize>,
    cursor: usize,
    connections: Connections,
    peers: Peers,
    trackers: Option<Vec<String>>,
    loading: Option<Task<()>>,
    error: Option<DetailMessage>,
    saving: bool,
    launching: bool,
    message: Option<DetailMessage>,
}

enum Response {
    Files(Tree),
    Peers(Vec<Peer>),
    Trackers(Vec<String>),
}

fn fetch(client: Client, gid: String, tab: Tab) -> Result<Response, DetailMessage> {
    let args = vec![json!(gid)];
    match tab {
        Tab::Files => {
            let status = client.rpc("aria2.tellStatus", args)?;
            Tree::parse(&status).map(Response::Files).ok_or(DetailMessage::Text("File information is unavailable."))
        }
        Tab::Peers => serde_json::from_value(client.rpc("hd.peers", args)?)
            .map(Response::Peers).map_err(|_| DetailMessage::Text("Could not read the peer list.")),
        Tab::Trackers => serde_json::from_value(client.rpc("hd.trackers", args)?)
            .map(Response::Trackers).map_err(|_| DetailMessage::Text("Could not read the tracker list.")),
        _ => unreachable!(),
    }
}

impl Downloads {
    pub fn show_detail(&mut self, cx: &mut Context<Self>) {
        let Some(gid) = &self.cursor else { return };
        if self.pane.as_ref().is_some_and(|p| &p.gid == gid) { return; }
        let opened = self.pane.as_ref().map_or_else(Instant::now, |p| p.opened);
        self.pane = Some(Pane {
            gid: gid.clone(), opened, tab: Tab::Overview,
            focus: cx.focus_handle().tab_stop(true), scroll: ScrollHandle::new(),
            file_scroll: UniformListScrollHandle::new(), tree: None, visible: vec![], cursor: 0,
            connections: Connections::default(), peers: Peers::default(), trackers: None,
            loading: None, error: None, saving: false, launching: false, message: None,
        });
        self.refresh_detail(cx);
        cx.notify();
    }

    pub fn close_detail(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.pane = None;
        self.focus.focus(window, cx);
        cx.notify();
    }

    pub fn focus_detail(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(p) = &self.pane { p.focus.focus(window, cx); }
    }

    fn tab(&mut self, tab: Tab, cx: &mut Context<Self>) {
        let Some(p) = &mut self.pane else { return };
        if p.tab == tab { return; }
        p.tab = tab;
        p.scroll = ScrollHandle::new();
        p.loading = None;
        p.error = None;
        p.message = None;
        p.peers = Peers::default();
        self.fetch_tab(cx);
        cx.notify();
    }

    pub fn refresh_detail(&mut self, cx: &mut Context<Self>) {
        let Some(p) = &mut self.pane else { return };
        let Some(row) = self.state.rows.iter().find(|r| r.gid == p.gid) else {
            self.pane = None;
            return;
        };
        if !Tab::for_row(row).contains(&p.tab) {
            p.tab = Tab::Overview;
            p.loading = None;
            p.error = None;
        }
        p.connections.record(row, Instant::now());
        cx.notify();
        self.fetch_tab(cx);
    }

    fn fetch_tab(&mut self, cx: &mut Context<Self>) {
        let Some(p) = &mut self.pane else { return };
        if p.loading.is_some() || p.saving || p.error.is_some()
            || matches!(p.tab, Tab::Overview | Tab::Connections)
            || (p.tab == Tab::Trackers && p.trackers.is_some()) { return; }
        let Some(client) = self.client.clone() else { return };
        let gid = p.gid.clone();
        let tab = p.tab;
        // Dropping this task on tab or download changes discards a late reply.
        p.loading = Some(cx.spawn(async move |this, cx| {
            let result = cx.background_spawn(async move { fetch(client, gid, tab) }).await;
            let _ = this.update(cx, |v, cx| {
                let Some(p) = &mut v.pane else { return };
                p.loading = None;
                match result {
                    Ok(Response::Files(next)) => {
                        if let Some(tree) = &mut p.tree { tree.refresh(next); } else { p.tree = Some(next); }
                        p.visible = p.tree.as_ref().unwrap().visible();
                        p.cursor = p.cursor.min(p.visible.len().saturating_sub(1));
                    }
                    Ok(Response::Peers(peers)) => p.peers.record(peers, Instant::now()),
                    Ok(Response::Trackers(urls)) => p.trackers = Some(urls),
                    Err(e) => p.error = Some(e),
                }
                cx.notify();
            });
        }));
    }

    fn apply_files(&mut self, cx: &mut Context<Self>) {
        let (Some(p), Some(client)) = (&mut self.pane, self.client.clone()) else { return };
        let Some(tree) = &p.tree else { return };
        if p.saving || !tree.changed() { return; }
        let Some(options) = model::selection(tree) else { return };
        let gid = p.gid.clone();
        let focus = p.focus.clone();
        p.loading = None;
        p.saving = true;
        p.message = None;
        cx.spawn(async move |this, cx| {
            let args = vec![json!(gid), options];
            let result = cx.background_spawn(async move { client.rpc("aria2.changeOption", args) }).await;
            let _ = this.update(cx, |v, cx| {
                if let Some(p) = &mut v.pane && p.focus == focus && p.saving {
                    p.saving = false;
                    match result {
                        Ok(_) => {
                            if let Some(tree) = &mut p.tree { tree.applied(); }
                            if p.tab == Tab::Files { p.message = Some(DetailMessage::Text("Selection updated")); }
                        }
                        Err(e) => p.error = Some(e.into()),
                    }
                    v.fetch_tab(cx);
                } else if let Err(e) = result {
                    v.error = Some(e.into());
                }
                cx.notify();
            });
        }).detach();
        cx.notify();
    }

    pub fn detail_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(p) = &mut self.pane else { return false };
        if !p.focus.is_focused(window) || p.error.is_some() { return false; }
        let key = event.keystroke.key.as_str();
        if p.tab == Tab::Files {
            let Some(&i) = p.visible.get(p.cursor) else { return false };
            let Some(tree) = &mut p.tree else { return false };
            match key {
                "up" => p.cursor = p.cursor.saturating_sub(1),
                "down" => p.cursor = (p.cursor + 1).min(p.visible.len() - 1),
                "home" => p.cursor = 0,
                "end" => p.cursor = p.visible.len() - 1,
                "space" if !p.saving && !event.is_held => { tree.toggle(i); p.message = None; }
                "left" | "right" if tree.nodes[i].folder => {
                    tree.nodes[i].expanded = key == "right";
                    p.visible = tree.visible();
                }
                "enter" if !event.is_held => {
                    if event.keystroke.modifiers.control { self.apply_files(cx); }
                    else { self.play_file(i, cx); }
                    return true;
                }
                _ => return false,
            }
            p.file_scroll.scroll_to_item(p.cursor, ScrollStrategy::Nearest);
        } else {
            let step = px(self.look.rem * 2.);
            let page = p.scroll.bounds().size.height;
            let mut offset = p.scroll.offset();
            offset.y = match key {
                "up" => offset.y + step, "down" => offset.y - step,
                "pageup" => offset.y + page, "pagedown" => offset.y - page,
                "home" => px(0.), "end" => -p.scroll.max_offset().y,
                _ => return false,
            };
            p.scroll.set_offset(offset);
        }
        true
    }
}
