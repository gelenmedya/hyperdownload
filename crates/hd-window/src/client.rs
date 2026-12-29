use std::net::{Ipv4Addr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::{Value, json};

use crate::model::{Filter, Snapshot};

#[derive(Clone)]
pub struct Places {
    pub data: PathBuf,
    pub downloads: PathBuf,
    pub engine: PathBuf,
    pub rustyfiles: Option<PathBuf>,
}

/// What became of an engine that no longer answers.
pub enum Found {
    Running(Client),
    /// Its address is still there and nobody listens at it: it takes that away when it ends as it should.
    Crashed,
    Ended,
}

impl Places {
    pub fn read(dir: &Path) -> Self {
        let v: Value = read(&dir.join("host.json")).unwrap_or_default();
        let path = |key: &str| v[key].as_str().filter(|s| !s.is_empty()).map(PathBuf::from);
        Self {
            data: path("data").unwrap_or_else(|| std::env::var_os("LOCALAPPDATA").map(PathBuf::from)
                .unwrap_or_else(std::env::temp_dir).join("HyperDownload")),
            downloads: path("downloads").unwrap_or_else(|| std::env::var_os("USERPROFILE").map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from(".")).join("Downloads")),
            engine: dir.join("hyperdownload.exe"),
            rustyfiles: path("rustyfiles").filter(|p| p.is_absolute()),
        }
    }

    fn start(&self) -> Result<(), String> {
        let mut cmd = Command::new(&self.engine);
        cmd.arg("serve").arg("--data").arg(&self.data).arg("--downloads").arg(&self.downloads)
            .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const DETACHED_PROCESS: u32 = 0x0000_0008;
            const BREAKAWAY: u32 = 0x0100_0000;
            // Some launchers forbid leaving their job. Retry inside it in that case.
            match cmd.creation_flags(DETACHED_PROCESS | BREAKAWAY).spawn() {
                Ok(_) => return Ok(()),
                Err(e) if e.raw_os_error() == Some(5) => { cmd.creation_flags(DETACHED_PROCESS); }
                Err(e) => return Err(format!("Could not start hyperdownload.exe. {e}")),
            }
        }
        cmd.spawn().map(|_| ()).map_err(|e| format!("Could not start hyperdownload.exe. {e}"))
    }

    pub fn connect(&self) -> Result<(Client, Snapshot), String> {
        let client = self.endpoint()?;
        let snapshot = client.snapshot()?;
        Ok((client, snapshot))
    }

    /// Looks for the engine without starting one. After a crash it has another port and another token.
    pub fn look(&self) -> Found {
        match read::<Endpoint>(&self.data.join("rpc.json")).filter(|e| e.port != 0 && !e.token.is_empty()) {
            Some(e) if TcpStream::connect((Ipv4Addr::LOCALHOST, e.port)).is_ok() => Found::Running(Client::new(e, self.data.join("extension.version"))),
            Some(_) => Found::Crashed,
            None => Found::Ended,
        }
    }

    pub fn endpoint(&self) -> Result<Client, String> {
        let until = Instant::now() + Duration::from_secs(15);
        let mut started = false;
        loop {
            // A busy engine may miss a status deadline. Never replace its token
            // or start a second writer just because a request timed out.
            if let Found::Running(client) = self.look() {
                return Ok(client);
            }
            if !started {
                self.start()?;
                started = true;
            }
            if Instant::now() >= until {
                return Err("The engine did not respond within 15 seconds.".into());
            }
            std::thread::sleep(Duration::from_millis(150));
        }
    }
}

pub fn read<T: serde::de::DeserializeOwned>(path: &Path) -> Option<T> {
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

#[derive(Clone, Deserialize)]
struct Endpoint {
    port: u16,
    token: String,
}

#[derive(Clone)]
pub struct Client {
    endpoint: Endpoint,
    extension: PathBuf,
    agent: ureq::Agent,
}

fn has_player(version: &Value) -> bool {
    version["enabledFeatures"].as_array().is_some_and(|features| features.iter().any(|f| f == "player"))
}

impl Client {
    pub fn same_engine(&self, other: &Self) -> bool {
        self.endpoint.token == other.endpoint.token && self.endpoint.port == other.endpoint.port
    }

    fn new(endpoint: Endpoint, extension: PathBuf) -> Self {
        // The engine secret must stay on the loopback connection.
        let agent = ureq::Agent::config_builder().proxy(None).max_redirects(0)
            .timeout_global(Some(Duration::from_secs(5))).build().into();
        Self { endpoint, extension, agent }
    }

    fn call(&self, method: &str, gid: Option<&str>) -> Result<Value, String> {
        self.rpc(method, gid.into_iter().map(|g| json!(g)).collect())
    }

    pub fn rpc(&self, method: &str, args: Vec<Value>) -> Result<Value, String> {
        let mut params = vec![json!(format!("token:{}", self.endpoint.token))];
        params.extend(args);
        let request = json!({"jsonrpc":"2.0", "id":1, "method":method, "params":params});
        let body = self.agent.post(&format!("http://127.0.0.1:{}/jsonrpc", self.endpoint.port))
            .header("Content-Type", "application/json").send(request.to_string())
            .map_err(|e| format!("Could not reach the engine. {e}"))?
            .into_body().with_config().limit(64 * 1024 * 1024).read_to_string().map_err(|e| e.to_string())?;
        let mut reply: Value = serde_json::from_str(&body).map_err(|e| e.to_string())?;
        if let Some(message) = reply["error"]["message"].as_str() {
            return Err(message.to_owned());
        }
        reply.get_mut("result").map(Value::take).ok_or_else(|| "Invalid engine response.".into())
    }

    pub fn snapshot(&self) -> Result<Snapshot, String> {
        let mut state = Snapshot::parse(&self.call("hd.state", None)?)?;
        state.browser = browser_status(&self.extension);
        for row in &mut state.rows {
            if row.state == Filter::Finished && let Some(file) = &row.file {
                match file.metadata() {
                    Ok(m) if row.total == 0 => row.total = m.len(),
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => row.deleted = true,
                    _ => {}
                }
            }
        }
        Ok(state)
    }

    #[cfg(windows)]
    pub fn player_url(&self, gid: &str, file: usize, subtitle: Option<usize>) -> String {
        let mut url = format!("http://127.0.0.1:{}/player/?token={}&gid={gid}&file={file}", self.endpoint.port, self.endpoint.token);
        if let Some(index) = subtitle { url.push_str(&format!("&subtitle={index}")); }
        url
    }

    pub fn watch(&self, gid: &str, file: usize, subtitle: Option<usize>) -> Result<(), String> {
        // Older installations treat any launch as a request to focus the list.
        let version = self.rpc("aria2.getVersion", vec![])?;
        if !has_player(&version) {
            return Err("Playback isn’t available in this version.".into());
        }
        let mut player = Command::new(std::env::current_exe().map_err(|e| e.to_string())?);
        player.arg("--watch").arg(gid).arg(file.to_string());
        if let Some(index) = subtitle { player.arg("--subtitle").arg(index.to_string()); }
        player.spawn().map(|_| ()).map_err(|e| format!("Could not open the player. {e}"))
    }

    pub fn change(&self, jobs: Vec<(&'static str, String)>) -> Result<(), String> {
        for (method, gid) in jobs {
            self.call(method, Some(&gid))?;
        }
        Ok(())
    }
}

fn browser_status(path: &Path) -> String {
    let Some(age) = path.metadata().ok().and_then(|m| m.modified().ok()).and_then(|t| t.elapsed().ok()) else {
        return "No connection yet. Open the extension in your browser to check.".into();
    };
    let version = std::fs::read_to_string(path).unwrap_or_default();
    let contact = match age.as_secs() {
        0..60 => "Connected in the last minute".to_owned(),
        n @ 60..3600 => format!("Last connected {} min ago", n / 60),
        n @ 3600..86400 => format!("Last connected {} h ago", n / 3600),
        n => format!("Last connected {} d ago", n / 86400),
    };
    if version.is_empty() { contact } else { format!("{contact} · v{version}") }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browser_contact_is_local_and_older_extensions_can_omit_the_version() {
        let path = std::env::temp_dir().join(format!("hd-extension-{}.version", std::process::id()));
        std::fs::write(&path, "0.2.2").unwrap();
        assert!(browser_status(&path).ends_with("v0.2.2"));
        std::fs::write(&path, "").unwrap();
        assert!(browser_status(&path).starts_with("Connected"));
        std::fs::remove_file(&path).unwrap();
        assert!(browser_status(&path).starts_with("No connection"));
    }

    #[test]
    fn older_engines_and_window_only_builds_do_not_offer_the_player() {
        assert!(!has_player(&json!({"version":"0.2.0"})));
        assert!(!has_player(&json!({"enabledFeatures":["BitTorrent", "HTTPS", "HyperDownload"]})));
        assert!(!has_player(&json!({"enabledFeatures":["window"]})));
        assert!(has_player(&json!({"enabledFeatures":["window", "player"]})));
    }
}

#[cfg(test)]
mod look_tests {
    use super::*;

    #[test]
    fn a_crashed_engine_is_told_from_one_that_ended() {
        let data = std::env::temp_dir().join(format!("hd-look-{}", std::process::id()));
        std::fs::create_dir_all(&data).unwrap();
        let places = Places { data: data.clone(), downloads: data.clone(), engine: data.join("none.exe"), rustyfiles: None };
        assert!(matches!(places.look(), Found::Ended));
        let listener = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        std::fs::write(data.join("rpc.json"), json!({"port": port, "token": "t"}).to_string()).unwrap();
        assert!(matches!(places.look(), Found::Running(c) if c.endpoint.port == port));
        drop(listener);
        assert!(matches!(places.look(), Found::Crashed));
        let _ = std::fs::remove_dir_all(&data);
    }
}
