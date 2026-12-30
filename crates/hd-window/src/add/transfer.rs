use std::time::Duration;
use std::io::Read;
use base64::Engine as _;
use serde_json::{Value, json};

use super::batch::{Kind, Line};
use crate::client::Client;
use crate::tree::Tree;

const LIMIT: u64 = 64 << 20;

fn web() -> ureq::Agent {
    ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(12)))
        .tls_config(ureq::tls::TlsConfig::builder().root_certs(ureq::tls::RootCerts::PlatformVerifier).build())
        .build().into()
}

pub fn length(url: &str) -> Option<u64> {
    let response = web().head(url).call().ok()?;
    response.headers().get("Content-Length")?.to_str().ok()?.parse().ok()
}

pub fn begin(client: &Client, line: &Line) -> Result<String, String> {
    let mut options = json!({"hd-preview": true});
    let reply = if line.kind == Kind::Magnet {
        client.rpc("aria2.addUri", vec![json!([line.source]), options])?
    } else {
        let data = if line.kind == Kind::File {
            let mut data = vec![];
            std::fs::File::open(&line.source).and_then(|file| file.take(LIMIT + 1).read_to_end(&mut data))
                .map_err(|e| format!("Cannot open the torrent. {e}"))?;
            data
        } else {
            web().get(line.source.as_str()).call().and_then(|r|
                r.into_body().with_config().limit(LIMIT).read_to_vec())
                .map_err(|e| format!("Cannot fetch the torrent. {e}"))?
        };
        if data.is_empty() || data.len() as u64 > LIMIT { return Err("Expected a torrent up to 64 MiB.".into()); }
        options["out"] = json!(line.label().rsplit(['/', '\\']).next().unwrap_or("torrent"));
        let encoded = base64::engine::general_purpose::STANDARD.encode(data);
        client.rpc("aria2.addTorrent", vec![Value::String(encoded), json!([]), options])?
    };
    reply.as_str().map(str::to_owned).ok_or_else(|| "Missing preview ID.".into())
}

pub fn owner() -> String { format!("window-{}", std::process::id()) }

pub fn claim(client: &Client, gid: &str, release: bool) -> Result<(), String> {
    let held = client.rpc("hd.claimChoice", vec![json!(gid), json!(owner()), json!(release)])?;
    if held == true { Ok(()) } else { Err("This file list is already open or has closed.".into()) }
}

pub fn lookup(client: &Client, gid: &str, existing: bool) -> Result<Option<(Tree, Option<String>, bool)>, String> {
    let value = if existing {
        let mut list = client.rpc("hd.choices", vec![])?;
        let choice = list.as_array_mut().and_then(|a| a.iter_mut().find(|p| p["gid"] == gid))
            .ok_or("This file list is already open or has closed.")?;
        choice.take()
    } else {
        let result = client.rpc("hd.previewStatus", vec![json!(gid)])?;
        if result.is_null() { return Ok(None); }
        result
    };
    let tree = Tree::parse(&value).ok_or("The torrent has no readable files.")?;
    if existing { claim(client, gid, false)?; }
    Ok(Some((tree, value["dir"].as_str().map(str::to_owned), value["paused"] == true)))
}

pub struct Job {
    pub line: Line,
    pub gid: Option<String>,
    pub files: Option<Vec<usize>>,
    pub existing: bool,
    pub options: Value,
    pub ytdlp: Option<Value>,
}

impl Job {
    pub fn send(self, client: &Client) -> Result<(), String> {
        if let Some(mut ytdlp_opts) = self.ytdlp {
            if let (Some(dst), Some(src)) = (ytdlp_opts.as_object_mut(), self.options.as_object()) {
                for (k, v) in src {
                    dst.insert(k.clone(), v.clone());
                }
            }
            client.rpc("hd.addYtdlp", vec![json!(self.line.source), ytdlp_opts])?;
        } else if self.existing {
            client.rpc("hd.choose", vec![json!(self.gid), json!(self.files), json!(owner())])?;
        } else if let Some(gid) = self.gid {
            client.rpc("hd.acceptPreview", vec![json!(gid), json!(self.files), self.options])?;
        } else {
            client.rpc("aria2.addUri", vec![json!([self.line.source]), self.options])?;
        }
        Ok(())
    }
}
