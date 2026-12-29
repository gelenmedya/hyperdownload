use std::time::Duration;
use base64::Engine as _;
use serde_json::{Value, json};

use super::batch::{Kind, Line};
use crate::client::Client;
use crate::ui_error::UiError;
use super::torrent_file;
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

pub fn begin(client: &Client, line: &Line) -> Result<String, UiError> {
    let mut options = json!({"hd-preview": true});
    let reply = if line.kind == Kind::Magnet {
        client.rpc("aria2.addUri", vec![json!([line.source]), options])?
    } else {
        let data = if line.kind == Kind::File {
            torrent_file::read(std::path::Path::new(&line.source), LIMIT)?
        } else {
            web().get(line.source.as_str()).call().and_then(|r|
                r.into_body().with_config().limit(LIMIT).read_to_vec())
                .map_err(|e| UiError::WithDiagnostic("Cannot fetch the torrent. {}", e.to_string()))?
        };
        torrent_file::validate(&data, LIMIT)?;
        options["out"] = json!(line.label().rsplit(['/', '\\']).next().unwrap_or("torrent"));
        let encoded = base64::engine::general_purpose::STANDARD.encode(data);
        client.rpc("aria2.addTorrent", vec![Value::String(encoded), json!([]), options])?
    };
    reply.as_str().map(str::to_owned).ok_or(UiError::Text("Missing preview ID."))
}

pub fn owner() -> String { format!("window-{}", std::process::id()) }

pub fn claim(client: &Client, gid: &str, release: bool) -> Result<(), UiError> {
    let held = client.rpc("hd.claimChoice", vec![json!(gid), json!(owner()), json!(release)])?;
    if held == true { Ok(()) } else { Err(UiError::Text("This file list is already open or has closed.")) }
}

pub fn lookup(client: &Client, gid: &str, existing: bool) -> Result<Option<(Tree, Option<String>, bool)>, UiError> {
    let value = if existing {
        let mut list = client.rpc("hd.choices", vec![])?;
        let choice = list.as_array_mut().and_then(|a| a.iter_mut().find(|p| p["gid"] == gid))
            .ok_or(UiError::Text("This file list is already open or has closed."))?;
        choice.take()
    } else {
        let result = client.rpc("hd.previewStatus", vec![json!(gid)])?;
        if result.is_null() { return Ok(None); }
        result
    };
    let tree = Tree::parse(&value).ok_or(UiError::Text("The torrent has no readable files."))?;
    if existing { claim(client, gid, false)?; }
    Ok(Some((tree, value["dir"].as_str().map(str::to_owned), value["paused"] == true)))
}

pub struct Job {
    pub line: Line,
    pub gid: Option<String>,
    pub files: Option<Vec<usize>>,
    pub existing: bool,
    pub options: Value,
}

impl Job {
    pub fn send(self, client: &Client) -> Result<(), String> {
        if self.existing {
            client.rpc("hd.choose", vec![json!(self.gid), json!(self.files), json!(owner())])?;
        } else if let Some(gid) = self.gid {
            client.rpc("hd.acceptPreview", vec![json!(gid), json!(self.files), self.options])?;
        } else {
            client.rpc("aria2.addUri", vec![json!([self.line.source]), self.options])?;
        }
        Ok(())
    }
}
