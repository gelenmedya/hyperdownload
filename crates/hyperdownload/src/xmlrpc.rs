//! aria2's XML-RPC transport. Keep authorization and the download operations in rpc.

use std::sync::Arc;

use axum::{extract::State, http::header, response::IntoResponse};
use quick_xml::escape::escape;
use roxmltree::{Document, Node, ParsingOptions};
use serde_json::{Value, json};

use crate::{hub::Hub, rpc};

pub async fn handle(State(hub): State<Arc<Hub>>, body: bytes::Bytes) -> impl IntoResponse {
    let result = match parse(&body) {
        Some((method, params)) => rpc::call(&hub, &method, params, rpc::Client::Xml).await,
        None => Err((1, "Invalid XML-RPC request".into())),
    };
    ([(header::CONTENT_TYPE, "text/xml; charset=utf-8")], response(result))
}

fn parse(body: &[u8]) -> Option<(String, Vec<Value>)> {
    let options = ParsingOptions { allow_dtd: false, nodes_limit: 65536 };
    let doc = Document::parse_with_options(std::str::from_utf8(body).ok()?, options).ok()?;
    let root = doc.root_element();
    if !root.has_tag_name("methodCall") {
        return None;
    }
    let mut children = root.children().filter(Node::is_element);
    let method = children.next().filter(|n| n.has_tag_name("methodName"))?.text()?.trim();
    let mut params = Vec::new();
    if let Some(list) = children.next() {
        if !list.has_tag_name("params") || children.next().is_some() {
            return None;
        }
        for param in list.children().filter(Node::is_element) {
            if !param.has_tag_name("param") {
                return None;
            }
            let arg = param.first_element_child()?;
            if arg.next_sibling_element().is_some() {
                return None;
            }
            params.push(value(arg, 0)?);
        }
    }
    Some((method.to_owned(), params))
}

fn value(node: Node<'_, '_>, depth: usize) -> Option<Value> {
    if depth > 16 || !node.has_tag_name("value") {
        return None;
    }
    let Some(kind) = node.first_element_child() else {
        // XML-RPC permits an untyped string, also inside an options struct.
        return Some(Value::from(node.text().unwrap_or_default()));
    };
    if kind.next_sibling_element().is_some() {
        return None;
    }
    let text = kind.text().unwrap_or_default();
    match kind.tag_name().name() {
        "string" | "base64" | "int" | "i4" | "i8" if kind.first_element_child().is_some() => None,
        "string" => Some(Value::from(text)),
        "base64" => Some(Value::from(text.split_ascii_whitespace().collect::<String>())),
        "int" | "i4" | "i8" => Some(Value::from(text.trim().parse::<i64>().ok()?)),
        "array" => {
            let data = kind.first_element_child().filter(|n| n.has_tag_name("data"))?;
            let items = data.children().filter(Node::is_element).map(|v| value(v, depth + 1));
            Some(Value::Array(items.collect::<Option<_>>()?))
        }
        "struct" => {
            let mut options = serde_json::Map::new();
            for member in kind.children().filter(Node::is_element) {
                if !member.has_tag_name("member") {
                    return None;
                }
                let name = member.first_element_child().filter(|n| n.has_tag_name("name"))?;
                options.insert(name.text()?.into(), value(name.next_sibling_element()?, depth + 1)?);
            }
            Some(Value::Object(options))
        }
        _ => None,
    }
}

fn response(result: Result<Value, rpc::Fail>) -> String {
    let mut out = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?><methodResponse>");
    match result {
        Ok(v) => {
            out.push_str("<params><param>");
            write_value(&mut out, &v);
            out.push_str("</param></params>");
        }
        Err((code, message)) => {
            out.push_str("<fault>");
            write_value(&mut out, &json!({"faultCode": code, "faultString": message}));
            out.push_str("</fault>");
        }
    }
    out.push_str("</methodResponse>");
    out
}

fn write_value(out: &mut String, v: &Value) {
    out.push_str("<value>");
    match v {
        Value::Object(map) => {
            out.push_str("<struct>");
            for (name, value) in map {
                if value.is_null() || name.starts_with("hd") {
                    continue;
                }
                out.push_str("<member><name>");
                out.push_str(&escape(name));
                out.push_str("</name>");
                write_value(out, value);
                out.push_str("</member>");
            }
            out.push_str("</struct>");
        }
        Value::Array(items) => {
            out.push_str("<array><data>");
            for item in items {
                write_value(out, item);
            }
            out.push_str("</data></array>");
        }
        Value::String(s) => {
            out.push_str("<string>");
            // A control character in a torrent name or error must not invalidate the entire queue.
            for c in escape(s).chars() {
                match c {
                    '\0'..='\u{8}' | '\u{b}' | '\u{c}' | '\u{e}'..='\u{1f}' | '\u{fffe}' | '\u{ffff}' => out.push('\u{fffd}'),
                    _ => out.push(c),
                }
            }
            out.push_str("</string>");
        }
        Value::Number(n) => out.push_str(&format!("<int>{n}</int>")),
        Value::Bool(b) => out.push_str(if *b { "<boolean>1</boolean>" } else { "<boolean>0</boolean>" }),
        Value::Null => out.push_str("<string/>"),
    }
    out.push_str("</value>");
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rpc::{Client, call};
    use hd_torrent::engine::{Engine, EngineConfig, StorageMode};
    use std::{fs, time::Duration};

    #[test]
    fn arrays_options_and_binary_arguments() {
        let xml = br#"<methodCall><methodName>aria2.addTorrent</methodName><params>
            <param><value><string>token:a&amp;b</string></value></param>
            <param><value><base64>YQ==
            </base64></value></param>
            <param><value><array><data /></array></value></param>
            <param><value><struct><member><name>dir</name><value>C:\A &amp; B</value></member></struct></value></param>
        </params></methodCall>"#;
        let (method, params) = parse(xml).unwrap();
        assert_eq!(method, "aria2.addTorrent");
        assert_eq!(params, json!(["token:a&b", "YQ==", [], {"dir": r"C:\A & B"}]).as_array().unwrap().as_slice());
    }

    #[test]
    fn invalid_requests_and_escaped_faults() {
        assert!(parse(b"<methodCall>").is_none());
        assert!(parse(br#"<!DOCTYPE methodCall [<!ENTITY x "x">]><methodCall><methodName>&x;</methodName></methodCall>"#).is_none());
        let xml = response(Err((1, "bad <name> & value\0".into())));
        let doc = Document::parse(&xml).unwrap();
        let fault = doc.root_element().first_element_child().unwrap();
        assert!(fault.has_tag_name("fault"));
        assert_eq!(
            value(fault.first_element_child().unwrap(), 0),
            Some(json!({
                "faultCode": 1, "faultString": "bad <name> & value\u{fffd}"
            }))
        );
    }

    #[test]
    fn xml_rpc_requires_explicit_opt_in() {
        let data = tempfile::tempdir().unwrap();
        let config = || crate::rpc_config(data.path()).unwrap();
        assert!(!config().enabled);
        assert_ne!(config().token, config().token);
        let path = data.path().join("aria2.json");
        for contents in [r#"{"port":6800,"token":"example"}"#, r#"{"enabled":false,"port":6800,"token":"example"}"#] {
            fs::write(&path, contents).unwrap();
            let cfg = config();
            assert!(!cfg.enabled);
            assert!(cfg.port.is_none());
            assert_ne!(cfg.token, "example");
        }
        fs::write(&path, r#"{"enabled":true}"#).unwrap();
        assert!(config().enabled);
        assert!(config().port.is_none());
        assert_ne!(config().token, config().token);
        fs::write(&path, r#"{"enabled":true,"port":6800,"token":"example"}"#).unwrap();
        let cfg = config();
        assert!(cfg.enabled);
        assert_eq!(cfg.port.unwrap().get(), 6800);
        assert_eq!(cfg.token, "example");
    }

    #[tokio::test]
    async fn broken_config_and_busy_port_fall_back_to_desktop_defaults() {
        let data = tempfile::tempdir().unwrap();
        let path = data.path().join("aria2.json");
        let busy = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = busy.local_addr().unwrap().port();
        let fixed = json!({"enabled":true, "port":port, "token":"example"}).to_string();
        for contents in ["{", r#"{"enabled":"true"}"#, r#"{"enabled":true,"token":" "}"#, r#"{"enabled":true,"port":0}"#, &fixed] {
            fs::write(&path, contents).unwrap();
            let (listener, cfg) = crate::bind_rpc(data.path()).await.unwrap();
            assert!(!cfg.enabled);
            assert!(cfg.port.is_none());
            assert_eq!(cfg.token.len(), 64);
            assert_ne!(listener.local_addr().unwrap().port(), port);
            assert_eq!(fs::read_to_string(&path).unwrap(), contents);
        }
        drop(busy);
        let (listener, cfg) = crate::bind_rpc(data.path()).await.unwrap();
        assert!(cfg.enabled);
        assert_eq!(listener.local_addr().unwrap().port(), port);
        assert_eq!(cfg.token, "example");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn unattended_torrent_status_and_removal() {
        let data = tempfile::tempdir().unwrap();
        let downloads = data.path().join("downloads");
        let cfg = EngineConfig {
            data_dir: data.path().join("torrent"),
            default_download_dir: downloads.clone(),
            storage: StorageMode::Disk,
            listen_port: 0,
        };
        let engine = Engine::start(cfg, Arc::new(|_| {})).await.unwrap();
        engine.set_ask_files(true).unwrap();
        engine.set_ask_all_files(true).unwrap();
        let hub = Arc::new(Hub::new("test".into(), data.path().to_owned(), downloads.clone(), engine.clone()));
        let token = json!("token:test");
        let request = |method, params| call(&hub, method, params, Client::Xml);
        assert_eq!(request("aria2.getVersion", vec![json!("token:wrong")]).await.unwrap_err().1, "Unauthorized");
        assert_eq!(request("aria2.getVersion", vec![token.clone()]).await.unwrap()["version"], "1.34.0");
        assert_eq!(request("aria2.getGlobalOption", vec![token.clone()]).await.unwrap()["dir"], json!(downloads));

        // A single piece spanning two one-byte files, already present in the requested folder.
        let dir = data.path().join("a & b");
        let folder = dir.join("pair");
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("a.bin"), b"a").unwrap();
        fs::write(folder.join("b.bin"), b"b").unwrap();
        let torrent = "ZDQ6aW5mb2Q1OmZpbGVzbGQ2Omxlbmd0aGkxZTQ6cGF0aGw1OmEuYmluZWVkNjpsZW5ndGhpMWU0OnBhdGhsNTpiLmJpbmVlZTQ6bmFtZTQ6cGFpcjEyOnBpZWNlIGxlbmd0aGkxNjM4NGU2OnBpZWNlczIwOtojYU4CRpoNfHvRvatcnEdLGQTcZWU=";
        let hash = "205828c7fdb6a1bca6a8283e63c5a84ee48750b3";
        let gid = request("aria2.addTorrent", vec![token.clone(), json!(torrent), json!([]), json!({"dir":dir})]).await.unwrap();
        let args = vec![token.clone(), gid];
        assert_eq!(request("aria2.tellStatus", args.clone()).await.unwrap()["infoHash"], hash);
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let active = request("aria2.tellActive", vec![token.clone()]).await.unwrap();
                if active[0]["completedLength"] == "2" {
                    assert_eq!(active[0]["files"][0]["path"], json!(folder.join("a.bin")));
                    assert_eq!(active[0]["files"][1]["path"], json!(folder.join("b.bin")));
                    assert_eq!(active[0]["bittorrent"]["info"]["name"], "pair");
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .unwrap();
        assert!(request("aria2.removeDownloadResult", args.clone()).await.is_err());
        request("aria2.pause", args.clone()).await.unwrap();
        let stopped = request("aria2.tellStopped", vec![token.clone(), json!(0), json!(10240)]).await.unwrap();
        assert_eq!(stopped[0]["status"], "complete");
        assert_eq!(request("aria2.removeDownloadResult", args.clone()).await.unwrap(), "OK");
        assert!(request("aria2.tellStatus", args).await.is_err());
        assert_eq!(fs::read(folder.join("a.bin")).unwrap(), b"a");

        let magnet = format!("magnet:?xt=urn:btih:{hash}&dn=pair");
        let gid = request("aria2.addUri", vec![token.clone(), json!([magnet]), json!({})]).await.unwrap();
        let args = vec![token, gid.clone()];
        assert_eq!(request("aria2.tellStatus", args.clone()).await.unwrap()["infoHash"], hash);
        assert_eq!(request("aria2.forceRemove", args).await.unwrap(), gid);
        engine.shutdown().await;
    }
}
