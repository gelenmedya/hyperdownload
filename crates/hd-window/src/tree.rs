use std::collections::HashSet;
use std::ops::Range;

use serde_json::Value;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Check { None, Some, All }

#[derive(Clone, Copy)]
pub enum Pick { Suggested, Videos, All, None }

pub struct File {
    pub index: usize,
    pub path: String,
    pub kind: String,
    pub done: u64,
    bytes: u64,
    selected: bool,
    included: bool,
    suggested: bool,
}

pub struct Node {
    pub label: String,
    pub depth: usize,
    pub folder: bool,
    pub bytes: u64,
    pub expanded: bool,
    range: Range<usize>,
    count: usize,
}

impl Node {
    pub fn check(&self) -> Check {
        if self.count == 0 { Check::None }
        else if self.count == self.range.len() { Check::All }
        else { Check::Some }
    }
}

pub struct Tree {
    files: Vec<File>,
    pub nodes: Vec<Node>,
    pub selected: usize,
    pub bytes: u64,
}

impl Tree {
    // Keep the one-based RPC indices even though folders are grouped in path order.
    pub fn parse(value: &Value) -> Option<Self> {
        let suggested: HashSet<usize> = value["suggested"].as_array()?.iter()
            .filter_map(|v| v.as_str()?.parse().ok()).collect();
        let mut files = Vec::new();
        for item in value["files"].as_array()? {
            let index = item["index"].as_str()?.parse().ok()?;
            let selected = match &item["selected"] {
                Value::Null => suggested.contains(&index),
                v => v == "true" || v == true,
            };
            files.push(File {
                index, path: item["path"].as_str()?.replace('\\', "/"),
                done: item["completedLength"].as_str().and_then(|s| s.parse().ok()).unwrap_or(0),
                bytes: item["length"].as_str()?.parse().ok()?,
                kind: item["kind"].as_str().unwrap_or_default().into(),
                selected, included: selected, suggested: suggested.contains(&index),
            });
        }
        if files.is_empty() { return None; }
        files.sort_by(|a, b| a.path.cmp(&b.path));
        let mut nodes: Vec<Node> = Vec::new();
        let mut parents: Vec<usize> = Vec::new();
        for (i, file) in files.iter().enumerate() {
            let mut parts = file.path.split('/').peekable();
            let mut depth = 0;
            while let Some(label) = parts.next() {
                let folder = parts.peek().is_some();
                if folder && depth < parents.len() && nodes[parents[depth]].label == label {
                    let node = &mut nodes[parents[depth]];
                    node.bytes = node.bytes.saturating_add(file.bytes);
                    node.range.end = i + 1;
                } else {
                    parents.truncate(depth);
                    if folder { parents.push(nodes.len()); }
                    nodes.push(Node { label: label.into(), depth, folder, bytes: file.bytes,
                        expanded: true, range: i..i + 1, count: 0 });
                }
                depth += 1;
            }
        }
        let mut tree = Self { files, nodes, selected: 0, bytes: 0 };
        tree.recount();
        Some(tree)
    }

    pub fn visible(&self) -> Vec<usize> {
        let mut skip = usize::MAX;
        let mut rows = vec![];
        for (i, node) in self.nodes.iter().enumerate() {
            if node.depth > skip { continue; }
            rows.push(i);
            skip = if node.expanded { usize::MAX } else { node.depth };
        }
        rows
    }

    pub fn len(&self) -> usize { self.files.len() }

    pub fn file(&self, node: usize) -> Option<&File> {
        let n = self.nodes.get(node)?;
        (!n.folder).then(|| &self.files[n.range.start])
    }

    pub fn changed(&self) -> bool {
        self.files.iter().any(|f| f.included != f.selected)
    }

    pub fn applied(&mut self) {
        for f in &mut self.files { f.included = f.selected; }
    }

    // Progress updates must leave an unfinished edit and collapsed folders alone.
    pub fn refresh(&mut self, next: Self) {
        if self.files.len() != next.len() || self.files.iter().zip(&next.files)
            .any(|(a, b)| a.index != b.index || a.path != b.path) {
            *self = next;
            return;
        }
        let editing = self.changed();
        for (old, new) in self.files.iter_mut().zip(next.files) {
            old.done = new.done;
            old.included = new.included;
            if !editing { old.selected = new.selected; }
        }
        self.recount();
    }

    pub fn main_path(&self) -> Option<&str> {
        self.files.iter().filter(|f| f.selected).max_by_key(|f| f.bytes).map(|f| f.path.as_str())
    }

    pub fn only_video(&self) -> Option<usize> {
        let mut videos = self.files.iter().filter(|f| f.kind == "video");
        let first = videos.next()?;
        (first.selected && videos.next().is_none()).then_some(first.index)
    }

    pub fn indices(&self) -> Vec<usize> {
        self.files.iter().filter(|f| f.selected).map(|f| f.index).collect()
    }

    pub fn toggle(&mut self, i: usize) {
        let node = &self.nodes[i];
        let select = node.check() != Check::All;
        for file in &mut self.files[node.range.clone()] { file.selected = select; }
        self.recount();
    }

    pub fn pick(&mut self, pick: Pick) {
        for f in &mut self.files {
            f.selected = match pick {
                Pick::Suggested => f.suggested,
                Pick::Videos => matches!(f.kind.as_str(), "video" | "subtitle"),
                Pick::All => true,
                Pick::None => false,
            };
        }
        self.recount();
    }

    fn recount(&mut self) {
        // Each folder spans a contiguous range. Prefix counts avoid rescanning nested folders.
        let mut counts = Vec::with_capacity(self.files.len() + 1);
        self.selected = 0;
        self.bytes = 0;
        counts.push(0);
        for f in &self.files {
            if f.selected {
                self.selected += 1;
                self.bytes = self.bytes.saturating_add(f.bytes);
            }
            counts.push(self.selected);
        }
        for n in &mut self.nodes { n.count = counts[n.range.end] - counts[n.range.start]; }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn fixture() -> Tree {
        Tree::parse(&json!({"suggested":["1","3"],"files":[
            {"index":"1","path":"Film/main.mkv","length":"50","kind":"video"},
            {"index":"2","path":"Film/extra.mp4","length":"20","kind":"video"},
            {"index":"3","path":"Film\\Subs\\a.srt","length":"2","kind":"subtitle"},
            {"index":"4","path":"readme","length":"3","kind":"other"}
        ]})).unwrap()
    }

    #[test]
    fn watch_requires_one_video_and_its_selection() {
        assert_eq!(fixture().only_video(), None);
        let mut tree = Tree::parse(&json!({"suggested":["2"],"files":[
            {"index":"1","path":"notes.txt","kind":"other","length":"1"},
            {"index":"2","path":"movie.mkv","kind":"video","length":"100"}
        ]})).unwrap();
        assert_eq!(tree.only_video(), Some(2));
        tree.pick(Pick::None);
        assert_eq!(tree.only_video(), None);
    }

    #[test]
    fn nested_folders_propagate_both_ways() {
        let mut t = fixture();
        assert_eq!((t.nodes[0].label.as_str(), t.nodes[0].bytes), ("Film", 72));
        assert_eq!(t.nodes[0].check(), Check::Some);
        assert_eq!(t.nodes[1].check(), Check::All);
        t.toggle(0);
        assert_eq!((t.selected, t.bytes), (3, 72));
        assert_eq!(t.nodes[0].check(), Check::All);
        t.toggle(2);
        assert_eq!(t.nodes[1].check(), Check::None);
        assert_eq!(t.nodes[0].check(), Check::Some);
        t.nodes[0].expanded = false;
        assert_eq!(t.visible(), vec![0, 5]);
        t.toggle(0);
        t.toggle(0);
        assert_eq!((t.selected, t.bytes), (0, 0));
    }

    #[test]
    fn picks_keep_the_original_indices_and_subtitles() {
        let mut t = fixture();
        t.pick(Pick::None);
        assert!(t.indices().is_empty());
        t.pick(Pick::All);
        assert_eq!((t.selected, t.bytes), (4, 75));
        t.pick(Pick::Videos);
        assert_eq!((t.selected, t.bytes), (3, 72));
        t.pick(Pick::Suggested);
        assert_eq!(t.indices(), [3, 1]);
        assert_eq!(t.bytes, 52);
    }
}
