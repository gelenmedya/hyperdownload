use std::collections::HashMap;

use serde_json::Value;

const LABELS: [&str; 5] = ["Videos", "Music", "Archives", "Programs", "Documents"];

fn leaf_name(path: &str) -> String {
    let trimmed = path.trim_end_matches(['/', '\\']);
    trimmed.rsplit(['/', '\\']).next().filter(|s| !s.is_empty()).unwrap_or(trimmed).to_owned()
}

fn default_extensions(label: &str) -> &'static [&'static str] {
    match label {
        "Videos" => &["mp4", "mkv", "webm", "avi", "mov", "wmv", "m4v", "ts", "flv", "mpg"],
        "Music" => &["mp3", "flac", "opus", "ogg", "m4a", "wav", "aac", "wma"],
        "Archives" => &["zip", "7z", "rar", "tar", "gz", "xz", "bz2", "iso", "zst"],
        "Programs" => &["exe", "msi", "msix", "apk", "dmg", "deb", "rpm", "appx"],
        _ => &["pdf", "txt", "md", "epub", "doc", "docx", "xlsx", "pptx", "odt", "csv"],
    }
}

#[derive(Clone, Debug)]
pub struct Category {
    pub label: &'static str,
    pub name: String,
    pub folder: String,
    pub extensions: Vec<String>,
}

#[derive(Clone, Debug, Default)]
pub struct SortRules {
    categories: Vec<Category>,
    by_ext: HashMap<String, usize>,
}

impl SortRules {
    pub fn defaults() -> Self {
        let mut rules = Self::default();
        for label in LABELS {
            rules.categories.push(Category {
                label,
                name: label.to_owned(),
                folder: label.to_owned(),
                extensions: default_extensions(label).iter().map(|s| (*s).to_owned()).collect(),
            });
        }
        rules.reindex();
        rules
    }

    fn reindex(&mut self) {
        self.by_ext.clear();
        for (i, category) in self.categories.iter().enumerate() {
            for ext in &category.extensions {
                self.by_ext.entry(ext.clone()).or_insert(i);
            }
        }
    }

    pub fn from_json(value: Option<&Value>) -> Self {
        let mut rules = Self::defaults();
        let Some(map) = value.and_then(Value::as_object) else { return rules };
        for category in &mut rules.categories {
            let Some(entry) = map.get(category.label).and_then(Value::as_object) else { continue };
            if let Some(folder) = entry.get("folder").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
                category.folder = folder.to_owned();
            }
            if let Some(list) = entry.get("extensions").and_then(Value::as_array) {
                category.extensions = list.iter().filter_map(Value::as_str)
                    .map(|s| s.trim().trim_start_matches('.').to_ascii_lowercase())
                    .filter(|s| !s.is_empty()).collect();
            }
            category.name = entry.get("name").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| leaf_name(&category.folder));
        }
        rules.reindex();
        rules
    }

    #[allow(dead_code)]
    pub fn to_json(&self) -> Value {
        let mut map = serde_json::Map::new();
        for category in &self.categories {
            map.insert(category.label.to_owned(), serde_json::json!({
                "name": category.name,
                "folder": category.folder,
                "extensions": category.extensions,
            }));
        }
        Value::Object(map)
    }

    pub fn categories(&self) -> &[Category] {
        &self.categories
    }

    pub fn name_of(&self, label: &str) -> Option<&str> {
        self.categories.iter().find(|c| c.label == label).map(|c| c.name.as_str())
    }

    pub fn by_kind(&self, name: &str) -> Option<(&'static str, String)> {
        let name = name.split(['?', '#']).next()?;
        let ext = name.rsplit_once('.')?.1.to_ascii_lowercase();
        let &i = self.by_ext.get(&ext)?;
        let category = &self.categories[i];
        Some((category.label, category.folder.clone()))
    }
}

/// Both the Add sheet and unattended downloads use the same folder names.
pub fn by_kind(name: &str) -> Option<&'static str> {
    let name = name.split(['?', '#']).next()?;
    Some(match name.rsplit_once('.')?.1.to_ascii_lowercase().as_str() {
        "mp4" | "mkv" | "webm" | "avi" | "mov" | "wmv" | "m4v" | "ts" | "flv" | "mpg" => "Videos",
        "mp3" | "flac" | "opus" | "ogg" | "m4a" | "wav" | "aac" | "wma" => "Music",
        "zip" | "7z" | "rar" | "tar" | "gz" | "xz" | "bz2" | "iso" | "zst" => "Archives",
        "exe" | "msi" | "msix" | "apk" | "dmg" | "deb" | "rpm" | "appx" => "Programs",
        "pdf" | "txt" | "md" | "epub" | "doc" | "docx" | "xlsx" | "pptx" | "odt" | "csv" => "Documents",
        _ => return None,
    })
}
