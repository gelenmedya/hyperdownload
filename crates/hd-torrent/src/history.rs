//! İzleme geçmişi ("kaldığın yerden devam"): `<data_dir>/history.json`. Film verisi kapatınca
//! silinir; burada yalnızca yeniden açmak için kaynak (magnet / .torrent) ve konum tutulur.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

/// Geçmişte en çok tutulan giriş sayısı (en eskiler düşer).
const MAX_ENTRIES: usize = 200;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HistoryEntry {
    pub info_hash: String,
    pub name: String,
    /// Magnet URI'si ya da base64 .torrent baytları.
    pub source: String,
    pub file: usize,
    pub position_secs: f64,
    pub duration_secs: Option<f64>,
    pub audio_track: Option<u64>,
    pub subtitle_track: Option<u64>,
    pub updated_unix: u64,
}

/// Dosyayı atomik yazar: geçici dosya + yeniden adlandırma. Yazma başarısız olursa eski içerik
/// olduğu gibi kalır (yarım dosya bırakılmaz).
pub fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    // (on the disk before it takes the old one's place: after a power cut the new name could stand for an empty file)
    let written = std::fs::File::create(&tmp).and_then(|mut f| std::io::Write::write_all(&mut f, bytes).and_then(|()| f.sync_all()));
    if let Err(e) = written {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    std::fs::rename(&tmp, path).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

// Keep one source per torrent (it can contain a whole .torrent file), but let
// different episodes resume independently. Old history files have no positions map.
#[derive(Serialize, Deserialize)]
struct Record {
    #[serde(flatten)]
    latest: HistoryEntry,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    positions: std::collections::BTreeMap<usize, f64>,
}

pub struct History {
    path: PathBuf,
    entries: Mutex<Vec<Record>>,
}

pub fn now_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

impl History {
    /// `dir/history.json` yüklenir; yoksa ya da bozuksa boş başlar.
    pub fn load(dir: &Path) -> Self {
        let path = dir.join("history.json");
        let entries = std::fs::read(&path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        Self { path, entries: Mutex::new(entries) }
    }

    fn save(&self, entries: &[Record]) {
        let write = || -> anyhow::Result<()> {
            if let Some(p) = self.path.parent() {
                std::fs::create_dir_all(p)?;
            }
            // Yarım yazılmış dosya bırakmamak için geçici dosya + yeniden adlandırma.
            write_atomic(&self.path, &serde_json::to_vec_pretty(entries)?)?;
            Ok(())
        };
        if let Err(e) = write() {
            tracing::warn!("geçmiş yazılamadı: {e:#}");
        }
    }

    /// Aynı info hash'li girişi değiştirir (yoksa ekler).
    pub fn upsert(&self, entry: HistoryEntry) {
        let mut g = self.entries.lock().unwrap();
        let mut positions = std::collections::BTreeMap::new();
        if let Some(i) = g.iter().position(|r| r.latest.info_hash == entry.info_hash) {
            let old = g.remove(i);
            positions = old.positions;
            if old.latest.position_secs > 0.0 && old.latest.file != entry.file {
                positions.insert(old.latest.file, old.latest.position_secs);
            }
            positions.remove(&entry.file);
        }
        g.push(Record { latest: entry, positions });
        if g.len() > MAX_ENTRIES {
            g.sort_by_key(|r| r.latest.updated_unix);
            let extra = g.len() - MAX_ENTRIES;
            g.drain(..extra);
        }
        self.save(&g);
    }

    pub fn remove(&self, info_hash: &str) {
        let mut g = self.entries.lock().unwrap();
        let before = g.len();
        g.retain(|r| r.latest.info_hash != info_hash);
        if g.len() != before {
            self.save(&g);
        }
    }

    pub fn get(&self, info_hash: &str) -> Option<HistoryEntry> {
        self.entries.lock().unwrap().iter().find(|r| r.latest.info_hash == info_hash).map(|r| r.latest.clone())
    }

    pub fn position(&self, hash: &str, file: usize) -> Option<f64> {
        let entries = self.entries.lock().unwrap();
        let r = entries.iter().find(|r| r.latest.info_hash == hash)?;
        if r.latest.file == file { Some(r.latest.position_secs) } else { r.positions.get(&file).copied() }
    }

    /// Yeniden eskiye.
    pub fn list(&self) -> Vec<HistoryEntry> {
        let mut v: Vec<_> = self.entries.lock().unwrap().iter().map(|r| r.latest.clone()).collect();
        v.reverse(); // eşit zamanda en son eklenen önce
        v.sort_by(|a, b| b.updated_unix.cmp(&a.updated_unix));
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn episodes_resume_independently_with_one_history_entry() {
        let d = tempfile::tempdir().unwrap();
        let put = |file, position_secs| History::load(d.path()).upsert(HistoryEntry {
            info_hash: "hash".into(), name: "series".into(), source: "source".into(),
            file, position_secs, duration_secs: None, audio_track: None, subtitle_track: None, updated_unix: 1,
        });
        put(1, 40.);
        put(2, 150.);
        let history = History::load(d.path());
        assert_eq!(history.list().len(), 1);
        assert_eq!(history.position("hash", 1), Some(40.));
        assert_eq!(history.position("hash", 2), Some(150.));
        put(1, 0.);
        put(2, 160.);
        assert_eq!(History::load(d.path()).position("hash", 1), None);
    }

    #[test]
    fn write_atomic_replaces_existing_file() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("sources.json");
        write_atomic(&p, b"old").unwrap();
        write_atomic(&p, b"new-content").unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), b"new-content");
        assert!(!d.path().join("sources.json.tmp").exists());
    }

    #[test]
    fn failed_write_leaves_old_content() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("paused.json");
        std::fs::write(&p, b"old").unwrap();
        // Geçici dosya yolunu klasör yaparak yazmayı başarısız kıl.
        std::fs::create_dir(d.path().join("paused.json.tmp")).unwrap();
        assert!(write_atomic(&p, b"new").is_err());
        assert_eq!(std::fs::read(&p).unwrap(), b"old");
    }
}
