//! Video sites through yt-dlp (https://github.com/yt-dlp/yt-dlp, Unlicense): a page's address becomes the video or its sound.
//!
//! yt-dlp is not part of HyperDownload. It is fetched only when the user turns video sites on (`hd.videoSetup`), from yt-dlp's own
//! GitHub releases, and each file is checked against the SHA-256 list the same release publishes; a file whose sum differs is not
//! kept. ffmpeg comes the same way from yt-dlp's own builds (https://github.com/yt-dlp/FFmpeg-Builds): it joins a site's separate
//! picture and sound into one file and turns sound into MP3. Both live in `<data>\video` and run as separate programs, so turning
//! video sites off (`hd.videoRemove`) deletes the folder and nothing of them is left.
//!
//! A download is one yt-dlp run. Its progress comes as one JSON line a moment (`--progress-template`), its finished file as one
//! line after the last step (`--print after_move:`). A pause ends the run; yt-dlp goes on from its `.part` files when it is run
//! again with the same choice.

use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use hd_engine::{Phase, Status};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const YTDLP_RELEASE: &str = "https://github.com/yt-dlp/yt-dlp/releases/latest/download/";
const FFMPEG_RELEASE: &str = "https://github.com/yt-dlp/FFmpeg-Builds/releases/download/latest/";

/// yt-dlp's own file for this machine (the Windows on ARM build is its own).
fn ytdlp_asset() -> &'static str {
    if cfg!(target_arch = "aarch64") { "yt-dlp_arm64.exe" } else { "yt-dlp.exe" }
}

/// ffmpeg's "shared" build: the same programs as the full one with their libraries beside them, less than half its size (88 MB
/// against 196 MB for x64 on 2026-12-23).
fn ffmpeg_asset() -> &'static str {
    if cfg!(target_arch = "aarch64") { "ffmpeg-master-latest-winarm64-gpl-shared.zip" } else { "ffmpeg-master-latest-win64-gpl-shared.zip" }
}

/// A program started without a console window of its own.
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// yt-dlp follows the sites, which change often: it is looked at again once a day, when video sites are used.
const UPDATE_EVERY: Duration = Duration::from_secs(24 * 60 * 60);

/// The SHA-256 of `name` in a sum list ("<hex>  <name>" or "<hex> *<name>" lines, as `sha256sum` writes them).
pub fn sum_for(list: &str, name: &str) -> Option<String> {
    list.lines().find_map(|l| {
        let (hex, file) = l.trim().split_once(char::is_whitespace)?;
        (file.trim().trim_start_matches('*') == name && hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit())).then(|| hex.to_ascii_lowercase())
    })
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(15)))
        .timeout_recv_response(Some(Duration::from_secs(30)))
        .timeout_per_read(Some(Duration::from_secs(60)))
        .max_redirects(10)
        .tls_config(ureq::tls::TlsConfig::builder().root_certs(ureq::tls::RootCerts::PlatformVerifier).build())
        .build()
        .into()
}

fn fetch_text(url: &str) -> anyhow::Result<String> {
    Ok(agent().get(url).call()?.body_mut().with_config().limit(1 << 20).read_to_string()?)
}

/// Fetches `url` into `to`, keeping it only when its SHA-256 is `want`. `seen` is told the bytes so far.
fn fetch_checked(url: &str, want: &str, to: &Path, seen: &dyn Fn(u64)) -> anyhow::Result<()> {
    let tmp = to.with_extension("download");
    let mut body = agent().get(url).call()?.into_body().into_reader();
    let mut file = std::fs::File::create(&tmp)?;
    let mut hash = Sha256::new();
    let mut buf = vec![0u8; 256 * 1024];
    let mut got = 0u64;
    loop {
        let n = body.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
        file.write_all(&buf[..n])?;
        got += n as u64;
        seen(got);
    }
    drop(file);
    let sum: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
    if sum != want {
        let _ = std::fs::remove_file(&tmp);
        anyhow::bail!("{url}: the file's SHA-256 is not the one its release lists");
    }
    // a running yt-dlp holds its file: the old one is moved aside first (Windows lets a running program be renamed)
    if to.exists() {
        let old = to.with_extension("old");
        let _ = std::fs::remove_file(&old);
        std::fs::rename(to, &old)?;
    }
    std::fs::rename(&tmp, to)?;
    Ok(())
}

fn sha256_of(path: &Path) -> Option<String> {
    let mut f = std::fs::File::open(path).ok()?;
    let mut hash = Sha256::new();
    std::io::copy(&mut f, &mut hash).ok()?;
    Some(hash.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// What the tools' folder is doing.
#[derive(Clone, Debug, PartialEq)]
pub enum Setup {
    Idle,
    /// Fetching: what, and how many bytes of it so far.
    Working(String, u64),
    Failed(String),
}

/// yt-dlp and ffmpeg in `<data>\video`.
pub struct Tools {
    dir: PathBuf,
    setup: Mutex<Setup>,
}

impl Tools {
    pub fn new(dir: PathBuf) -> Arc<Tools> {
        Arc::new(Tools { dir, setup: Mutex::new(Setup::Idle) })
    }

    pub fn ytdlp(&self) -> PathBuf {
        self.dir.join("yt-dlp.exe")
    }

    fn ffmpeg_dir(&self) -> PathBuf {
        self.dir.join("ffmpeg")
    }

    pub fn has_ffmpeg(&self) -> bool {
        self.ffmpeg_dir().join("ffmpeg.exe").is_file() && self.ffmpeg_dir().join("ffprobe.exe").is_file()
    }

    /// Video sites are on: yt-dlp is here (ffmpeg makes more choices, but is not needed).
    pub fn ready(&self) -> bool {
        self.ytdlp().is_file()
    }

    fn version(&self) -> Option<String> {
        std::fs::read_to_string(self.dir.join("version.txt")).ok().map(|v| v.trim().to_string()).filter(|v| !v.is_empty())
    }

    pub fn status(&self) -> Value {
        let setup = self.setup.lock().unwrap().clone();
        let (state, step, bytes, error) = match setup {
            Setup::Idle => ("idle", None, 0, None),
            Setup::Working(what, n) => ("working", Some(what), n, None),
            Setup::Failed(e) => ("failed", None, 0, Some(e)),
        };
        json!({
            "ytdlp": self.ready().then(|| self.version().unwrap_or_default()),
            "ffmpeg": self.has_ffmpeg(),
            "setup": state,
            "step": step,
            "bytes": bytes.to_string(),
            "error": error,
        })
    }

    /// Fetches yt-dlp, then ffmpeg, on a thread of its own (`status` follows it). A second call while it works does nothing.
    pub fn setup_in_background(self: &Arc<Self>) {
        {
            let mut s = self.setup.lock().unwrap();
            if matches!(*s, Setup::Working(..)) {
                return;
            }
            *s = Setup::Working("yt-dlp".into(), 0);
        }
        let me = self.clone();
        std::thread::spawn(move || {
            let r = me.install_ytdlp(true).and_then(|_| if me.has_ffmpeg() { Ok(()) } else { me.install_ffmpeg() });
            *me.setup.lock().unwrap() = match r {
                Ok(()) => Setup::Idle,
                Err(e) => Setup::Failed(format!("{e:#}")),
            };
        });
    }

    fn step(&self, what: &str, n: u64) {
        *self.setup.lock().unwrap() = Setup::Working(what.into(), n);
    }

    /// yt-dlp from its latest release, when it is missing or differs from that release's file. `always` fetches the sum list even when
    /// the last look was less than a day ago.
    fn install_ytdlp(&self, always: bool) -> anyhow::Result<()> {
        std::fs::create_dir_all(&self.dir)?;
        let stamp = self.dir.join("checked");
        let fresh = std::fs::metadata(&stamp).and_then(|m| m.modified()).ok().and_then(|t| SystemTime::now().duration_since(t).ok()).is_some_and(|age| age < UPDATE_EVERY);
        if !always && fresh && self.ready() {
            return Ok(());
        }
        let sums = fetch_text(&format!("{YTDLP_RELEASE}SHA2-256SUMS"))?;
        let want = sum_for(&sums, ytdlp_asset()).ok_or_else(|| anyhow::anyhow!("yt-dlp's release lists no sum for {}", ytdlp_asset()))?;
        if sha256_of(&self.ytdlp()).as_deref() != Some(want.as_str()) {
            fetch_checked(&format!("{YTDLP_RELEASE}{}", ytdlp_asset()), &want, &self.ytdlp(), &|n| self.step("yt-dlp", n))?;
            let _ = std::fs::remove_file(self.ytdlp().with_extension("old"));
            let version = run_quiet(&self.ytdlp(), &["--version"], Duration::from_secs(60)).map(|o| o.trim().to_string()).unwrap_or_default();
            std::fs::write(self.dir.join("version.txt"), version)?;
        }
        std::fs::write(&stamp, b"")?;
        Ok(())
    }

    fn install_ffmpeg(&self) -> anyhow::Result<()> {
        self.step("ffmpeg", 0);
        let sums = fetch_text(&format!("{FFMPEG_RELEASE}checksums.sha256"))?;
        let want = sum_for(&sums, ffmpeg_asset()).ok_or_else(|| anyhow::anyhow!("ffmpeg's release lists no sum for {}", ffmpeg_asset()))?;
        let zip = self.dir.join("ffmpeg.zip");
        fetch_checked(&format!("{FFMPEG_RELEASE}{}", ffmpeg_asset()), &want, &zip, &|n| self.step("ffmpeg", n))?;
        let unpacked = self.dir.join("ffmpeg-unpacked");
        let _ = std::fs::remove_dir_all(&unpacked);
        std::fs::create_dir_all(&unpacked)?;
        // Windows' own tar (in System32 since Windows 10 1803) reads zip files: no unpacker of our own for one download
        let tar = std::env::var_os("SystemRoot").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\Windows")).join(r"System32\tar.exe");
        let out = hidden(Command::new(&tar).arg("-xf").arg(&zip).arg("-C").arg(&unpacked)).output()?;
        let _ = std::fs::remove_file(&zip);
        if !out.status.success() {
            anyhow::bail!("the ffmpeg archive was not unpacked: {}", String::from_utf8_lossy(&out.stderr).trim());
        }
        // the archive holds one folder whose bin\ has the programs and their libraries
        let bin = std::fs::read_dir(&unpacked)?.flatten().map(|e| e.path().join("bin")).find(|b| b.join("ffmpeg.exe").is_file()).ok_or_else(|| anyhow::anyhow!("no ffmpeg.exe in the archive"))?;
        let _ = std::fs::remove_dir_all(self.ffmpeg_dir());
        std::fs::create_dir_all(self.ffmpeg_dir())?;
        for e in std::fs::read_dir(&bin)?.flatten() {
            let name = e.file_name();
            // ffplay is a player: yt-dlp never runs it
            if name.to_string_lossy().eq_ignore_ascii_case("ffplay.exe") {
                continue;
            }
            std::fs::rename(e.path(), self.ffmpeg_dir().join(name))?;
        }
        let _ = std::fs::remove_dir_all(&unpacked);
        Ok(())
    }

    /// Video sites off: the whole folder goes. Fails while a download still runs yt-dlp (Windows keeps a running program's file).
    pub fn remove(&self) -> anyhow::Result<()> {
        if matches!(*self.setup.lock().unwrap(), Setup::Working(..)) {
            anyhow::bail!("the tools are being fetched");
        }
        if self.dir.exists() {
            std::fs::remove_dir_all(&self.dir)?;
        }
        *self.setup.lock().unwrap() = Setup::Idle;
        Ok(())
    }

    /// A newer yt-dlp, looked for at most once a day and on a thread of its own (a video's page is never kept waiting for it).
    pub fn update_now_and_then(self: &Arc<Self>) {
        if matches!(*self.setup.lock().unwrap(), Setup::Working(..)) {
            return;
        }
        let me = self.clone();
        std::thread::spawn(move || {
            let _ = me.install_ytdlp(false);
        });
    }

    /// The arguments every run gets.
    fn base_args(&self) -> Vec<String> {
        let mut a: Vec<String> = ["--encoding", "utf-8", "--no-warnings", "--no-playlist", "--ignore-config"].map(String::from).to_vec();
        if self.has_ffmpeg() {
            a.push("--ffmpeg-location".into());
            a.push(self.ffmpeg_dir().display().to_string());
        }
        a
    }

    /// What a page offers: its title and the choices for [`choices`]. Runs yt-dlp (some seconds): call it off the async threads.
    pub fn info(&self, url: &str) -> anyhow::Result<Value> {
        if !self.ready() {
            anyhow::bail!("video sites are off");
        }
        let mut args = self.base_args();
        args.extend(["-J".to_string(), "--".to_string(), url.to_string()]);
        let out = run_quiet(&self.ytdlp(), &args.iter().map(String::as_str).collect::<Vec<_>>(), Duration::from_secs(90))?;
        let v: Value = serde_json::from_str(&out).map_err(|e| anyhow::anyhow!("yt-dlp's answer was not read: {e}"))?;
        Ok(json!({
            "title": v.get("title").and_then(Value::as_str).unwrap_or_default(),
            "site": v.get("extractor_key").or_else(|| v.get("extractor")).and_then(Value::as_str).unwrap_or_default(),
            "duration": v.get("duration").and_then(Value::as_f64).map(|d| d.round() as u64),
            "thumbnail": v.get("thumbnail").and_then(Value::as_str),
            "choices": choices(&v, self.has_ffmpeg()),
        }))
    }
}

/// Starts a program without a window, its own lines read as UTF-8.
fn hidden(cmd: &mut Command) -> &mut Command {
    use std::os::windows::process::CommandExt as _;
    cmd.creation_flags(CREATE_NO_WINDOW).env("PYTHONUTF8", "1").env("PYTHONIOENCODING", "utf-8").stdin(Stdio::null())
}

/// Runs `exe` and gives its output, or its last error line when it fails. Ends it after `limit`.
fn run_quiet(exe: &Path, args: &[&str], limit: Duration) -> anyhow::Result<String> {
    let mut child = hidden(Command::new(exe).args(args)).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
    let mut out = child.stdout.take().expect("piped");
    let mut err = child.stderr.take().expect("piped");
    let reader = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = out.read_to_string(&mut s);
        s
    });
    let err_reader = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = err.read_to_string(&mut s);
        s
    });
    let start = Instant::now();
    let status = loop {
        if let Some(s) = child.try_wait()? {
            break s;
        }
        if start.elapsed() > limit {
            let _ = child.kill();
            anyhow::bail!("yt-dlp did not answer in {} s", limit.as_secs());
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    let out = reader.join().unwrap_or_default();
    let err = err_reader.join().unwrap_or_default();
    if !status.success() {
        anyhow::bail!("{}", last_error(&err).unwrap_or_else(|| format!("yt-dlp stopped ({status})")));
    }
    Ok(out)
}

/// yt-dlp's last "ERROR: …" line, without the word.
fn last_error(stderr: &str) -> Option<String> {
    stderr.lines().rev().find_map(|l| l.trim().strip_prefix("ERROR:").map(|e| e.trim().to_string())).filter(|e| !e.is_empty())
}

/// The heights a choice is offered for: the usual steps, each when the page has it.
const HEIGHTS: &[u64] = &[4320, 2160, 1440, 1080, 720, 480, 360, 240, 144];

fn size_of(f: &Value) -> Option<u64> {
    f.get("filesize").and_then(Value::as_u64).or_else(|| f.get("filesize_approx").and_then(Value::as_f64).map(|s| s as u64))
}

fn has(f: &Value, key: &str) -> bool {
    f.get(key).and_then(Value::as_str).is_some_and(|c| c != "none")
}

/// The choices of a page ([`selector`] turns one back into yt-dlp's arguments): one a height, from the highest, and the sound
/// alone. With ffmpeg any picture is joined with the best sound; without it only the formats that carry both are offered, and the
/// sound comes as the site sends it (no MP3).
pub fn choices(info: &Value, ffmpeg: bool) -> Vec<Value> {
    let formats: Vec<&Value> = info.get("formats").and_then(Value::as_array).map(|a| a.iter().collect()).unwrap_or_default();
    let best_audio = formats.iter().filter(|f| has(f, "acodec") && !has(f, "vcodec")).filter_map(|f| size_of(f)).max();
    let mut out = Vec::new();
    for (i, &h) in HEIGHTS.iter().enumerate() {
        // the formats this height's choice would pick from: pictures of at most this height and above the next step
        let lower = HEIGHTS.get(i + 1).copied().unwrap_or(0);
        let fits = |f: &&&Value| f.get("height").and_then(Value::as_u64).is_some_and(|fh| fh <= h && fh > lower) && has(f, "vcodec") && (ffmpeg || has(f, "acodec"));
        let here: Vec<&&Value> = formats.iter().filter(fits).collect();
        if here.is_empty() {
            continue;
        }
        let video = here.iter().filter_map(|f| size_of(f)).max();
        let size = match (video, ffmpeg && here.iter().all(|f| !has(f, "acodec"))) {
            (Some(v), true) => best_audio.map(|a| v + a),
            (v, _) => v,
        };
        out.push(json!({ "id": format!("v{h}"), "kind": "video", "height": h, "size": size.map(|s| s.to_string()) }));
    }
    if formats.iter().any(|f| has(f, "acodec") && !has(f, "vcodec")) {
        if ffmpeg {
            out.push(json!({ "id": "mp3", "kind": "audio", "ext": "mp3", "size": best_audio.map(|s| s.to_string()) }));
            out.push(json!({ "id": "m4a", "kind": "audio", "ext": "m4a", "size": best_audio.map(|s| s.to_string()) }));
        } else {
            out.push(json!({ "id": "audio", "kind": "audio", "size": best_audio.map(|s| s.to_string()) }));
        }
    }
    out
}

/// yt-dlp's arguments for a choice of [`choices`]. Only these choices are taken: nothing the caller writes reaches the command line
/// but the page's address, after `--`.
pub fn selector(choice: &str, ffmpeg: bool) -> Option<Vec<String>> {
    let s = |v: &[&str]| Some(v.iter().map(|a| a.to_string()).collect());
    match choice {
        "mp3" if ffmpeg => s(&["-f", "ba/b", "-x", "--audio-format", "mp3", "--audio-quality", "0"]),
        "m4a" if ffmpeg => s(&["-f", "ba[ext=m4a]/ba/b", "-x", "--audio-format", "m4a"]),
        "audio" => s(&["-f", "ba[ext=m4a]/ba"]),
        _ => {
            let h: u64 = choice.strip_prefix('v')?.parse().ok().filter(|h| HEIGHTS.contains(h))?;
            if ffmpeg {
                // (mp4 when the picture and the sound fit in one; mkv otherwise, which every player opens)
                Some(vec!["-f".into(), format!("bv*[height<={h}]+ba/b[height<={h}]"), "-S".into(), "res,ext:mp4:m4a".into(), "--merge-output-format".into(), "mp4/mkv".into()])
            } else {
                Some(vec!["-f".into(), format!("b[height<={h}]"), "-S".into(), "res,ext:mp4:m4a".into()])
            }
        }
    }
}

/// A line of `--progress-template "download:HDPROG %(progress)j"`.
#[derive(Debug, PartialEq)]
pub struct Progress {
    pub file: String,
    pub tmp: Option<String>,
    pub done: u64,
    pub total: Option<u64>,
    pub speed: u64,
    pub finished: bool,
}

pub fn progress_line(line: &str) -> Option<Progress> {
    let v: Value = serde_json::from_str(line.strip_prefix("HDPROG ")?).ok()?;
    let num = |k: &str| v.get(k).and_then(|x| x.as_u64().or_else(|| x.as_f64().map(|f| f as u64)));
    Some(Progress {
        file: v.get("filename").and_then(Value::as_str)?.to_string(),
        tmp: v.get("tmpfilename").and_then(Value::as_str).map(str::to_string),
        done: num("downloaded_bytes").unwrap_or(0),
        total: num("total_bytes").or_else(|| num("total_bytes_estimate")),
        speed: num("speed").unwrap_or(0),
        finished: v.get("status").and_then(Value::as_str) == Some("finished"),
    })
}

/// The bytes of a run that fetches more than one file (a picture and its sound): what the files before this one had, and this one.
#[derive(Default, Debug)]
pub struct Count {
    before: u64,
    file: Option<String>,
    done: u64,
    total: Option<u64>,
}

impl Count {
    pub fn take(&mut self, p: &Progress) {
        if self.file.as_deref() != Some(p.file.as_str()) {
            if self.file.is_some() {
                self.before += self.total.unwrap_or(self.done).max(self.done);
            }
            self.file = Some(p.file.clone());
        }
        self.done = p.done;
        self.total = p.total;
    }

    pub fn done(&self) -> u64 {
        self.before + self.done
    }

    pub fn total(&self) -> Option<u64> {
        self.total.map(|t| self.before + t.max(self.done))
    }
}

struct Run {
    phase: Phase,
    count: Count,
    speed: u64,
    file: Option<PathBuf>,
    /// The files a run wrote on the way (the `.part` files, a picture and its sound before they are joined): a cancel removes them.
    leftovers: Vec<PathBuf>,
    /// The program running now.
    pid: Option<u32>,
    /// Which run the program's threads belong to: a run that was ended does not change the next one.
    generation: u64,
}

/// One video's download.
#[derive(Clone)]
pub struct VideoJob {
    pub url: String,
    pub choice: String,
    pub dir: PathBuf,
    tools: Arc<Tools>,
    run: Arc<Mutex<Run>>,
}

impl VideoJob {
    fn new(tools: Arc<Tools>, url: String, choice: String, dir: PathBuf, phase: Phase, file: Option<PathBuf>) -> VideoJob {
        VideoJob { url, choice, dir, tools, run: Arc::new(Mutex::new(Run { phase, count: Count::default(), speed: 0, file, leftovers: Vec::new(), pid: None, generation: 0 })) }
    }

    pub fn start(tools: Arc<Tools>, url: String, choice: String, dir: PathBuf) -> VideoJob {
        let job = VideoJob::new(tools, url, choice, dir, Phase::Starting, None);
        job.spawn();
        job
    }

    /// One that was not finished when the program ended: paused, to go on when asked.
    pub fn paused(tools: Arc<Tools>, url: String, choice: String, dir: PathBuf, file: Option<PathBuf>) -> VideoJob {
        VideoJob::new(tools, url, choice, dir, Phase::Paused, file)
    }

    pub fn target(&self) -> Option<PathBuf> {
        self.run.lock().unwrap().file.clone()
    }

    pub fn status(&self) -> Status {
        let r = self.run.lock().unwrap();
        let name = r.file.as_ref().and_then(|f| f.file_name()).map(|n| n.to_string_lossy().into_owned());
        Status { phase: r.phase.clone(), name, total: r.count.total(), done: r.count.done(), speed: r.speed, connections: 1, resumable: true, segments: Vec::new() }
    }

    fn spawn(&self) {
        let Some(mut args) = selector(&self.choice, self.tools.has_ffmpeg()) else {
            self.run.lock().unwrap().phase = Phase::Failed(format!("not a choice: {}", self.choice));
            return;
        };
        if !self.tools.ready() {
            self.run.lock().unwrap().phase = Phase::Failed("video sites are off".into());
            return;
        }
        let mut all = self.tools.base_args();
        all.append(&mut args);
        all.extend(
            [
                "--newline",
                "--progress",
                "--no-simulate",
                // the file's date is the day it came, not the day the site got it (a new file is found among the newest)
                "--no-mtime",
                "--progress-template",
                "download:HDPROG %(progress)j",
                "--print",
                "after_move:HDFILE %(filepath)s",
                "-P",
            ]
            .map(String::from),
        );
        all.push(self.dir.display().to_string());
        all.extend(["-o".to_string(), "%(title).180B.%(ext)s".to_string(), "--".to_string(), self.url.clone()]);
        let _ = std::fs::create_dir_all(&self.dir);
        let child = hidden(Command::new(self.tools.ytdlp()).args(&all)).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn();
        let mut child = match child {
            Ok(c) => c,
            Err(e) => {
                self.run.lock().unwrap().phase = Phase::Failed(format!("yt-dlp did not start: {e}"));
                return;
            }
        };
        let generation = {
            let mut r = self.run.lock().unwrap();
            r.generation += 1;
            r.pid = Some(child.id());
            r.phase = Phase::Running;
            r.count = Count::default();
            r.generation
        };
        let out = child.stdout.take().expect("piped");
        let err = child.stderr.take().expect("piped");
        let run = self.run.clone();
        let errors = Arc::new(Mutex::new(String::new()));
        {
            let errors = errors.clone();
            std::thread::spawn(move || {
                for line in BufReader::new(err).lines().map_while(Result::ok) {
                    let mut e = errors.lock().unwrap();
                    if e.len() < 64 * 1024 {
                        e.push_str(&line);
                        e.push('\n');
                    }
                }
            });
        }
        std::thread::spawn(move || {
            for line in BufReader::new(out).lines().map_while(Result::ok) {
                let mut r = run.lock().unwrap();
                if r.generation != generation {
                    continue;
                }
                if let Some(p) = progress_line(&line) {
                    r.count.take(&p);
                    r.speed = if p.finished { 0 } else { p.speed };
                    for f in [Some(p.file.clone()), p.tmp.clone()].into_iter().flatten() {
                        let f = PathBuf::from(f);
                        if !r.leftovers.contains(&f) {
                            r.leftovers.push(f);
                        }
                    }
                    if r.file.is_none() {
                        r.file = Some(PathBuf::from(&p.file));
                    }
                } else if let Some(f) = line.strip_prefix("HDFILE ") {
                    r.file = Some(PathBuf::from(f.trim()));
                }
            }
            let status = child.wait();
            let mut r = run.lock().unwrap();
            if r.generation != generation {
                return;
            }
            r.pid = None;
            r.speed = 0;
            if matches!(r.phase, Phase::Paused | Phase::Cancelled) {
                return;
            }
            let file = r.file.clone().filter(|f| f.is_file());
            r.phase = match (status, file) {
                (Ok(s), Some(f)) if s.success() => {
                    let size = std::fs::metadata(&f).map(|m| m.len()).unwrap_or(0);
                    r.count = Count { before: 0, file: None, done: size, total: Some(size) };
                    Phase::Done(f)
                }
                (Ok(s), _) => Phase::Failed(last_error(&errors.lock().unwrap()).unwrap_or_else(|| format!("yt-dlp stopped ({s})"))),
                (Err(e), _) => Phase::Failed(e.to_string()),
            };
        });
    }

    /// Ends the running program and the ones it started (ffmpeg joining the files).
    fn end_program(&self, pid: Option<u32>) {
        if let Some(pid) = pid {
            let taskkill = std::env::var_os("SystemRoot").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\Windows")).join(r"System32\taskkill.exe");
            let _ = hidden(Command::new(taskkill).args(["/PID", &pid.to_string(), "/T", "/F"])).stdout(Stdio::null()).stderr(Stdio::null()).status();
        }
    }

    pub fn pause(&self) {
        let pid = {
            let mut r = self.run.lock().unwrap();
            if !matches!(r.phase, Phase::Starting | Phase::Running) {
                return;
            }
            r.phase = Phase::Paused;
            r.speed = 0;
            r.pid.take()
        };
        self.end_program(pid);
    }

    pub fn resume(&self) {
        if matches!(self.run.lock().unwrap().phase, Phase::Paused | Phase::Failed(_)) {
            self.spawn();
        }
    }

    /// Ends it and removes what it had written on the way (a finished file stays, as with an HTTP download).
    pub fn cancel(&self) {
        let (pid, leftovers, finished) = {
            let mut r = self.run.lock().unwrap();
            let finished = matches!(r.phase, Phase::Done(_));
            if !finished {
                r.phase = Phase::Cancelled;
            }
            (r.pid.take(), std::mem::take(&mut r.leftovers), finished)
        };
        self.end_program(pid);
        if finished {
            return;
        }
        std::thread::spawn(move || {
            // (the program lets go of its files a moment after it is ended)
            std::thread::sleep(Duration::from_millis(500));
            for f in leftovers {
                for p in [f.clone(), PathBuf::from(format!("{}.part", f.display())), PathBuf::from(format!("{}.ytdl", f.display()))] {
                    let _ = std::fs::remove_file(p);
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sum_is_found_by_its_file_name_only() {
        let list = "4ecf269cf8d492df9a1e5c8b52658a2b531bb18cb7739045229707fa3d8c76b6  yt-dlp.exe\n\
                    1111111111111111111111111111111111111111111111111111111111111111  yt-dlp_x86.exe\n\
                    ED7D2F91EAF6548F4BBC151CD5CA4098DE4066209A69166055B2D0DC8CB37B75 *ffmpeg.zip\n";
        assert_eq!(sum_for(list, "yt-dlp.exe").as_deref(), Some("4ecf269cf8d492df9a1e5c8b52658a2b531bb18cb7739045229707fa3d8c76b6"));
        assert_eq!(sum_for(list, "ffmpeg.zip").as_deref(), Some("ed7d2f91eaf6548f4bbc151cd5ca4098de4066209a69166055b2d0dc8cb37b75"));
        assert_eq!(sum_for(list, "yt-dlp"), None, "a name that only starts another one is not it");
        assert_eq!(sum_for("abc  yt-dlp.exe", "yt-dlp.exe"), None, "not a SHA-256");
    }

    fn page() -> Value {
        json!({ "formats": [
            { "format_id": "140", "vcodec": "none", "acodec": "mp4a.40.2", "filesize": 300 },
            { "format_id": "251", "vcodec": "none", "acodec": "opus", "filesize": 250 },
            { "format_id": "160", "vcodec": "avc1", "acodec": "none", "height": 144, "filesize": 100 },
            { "format_id": "134", "vcodec": "avc1", "acodec": "none", "height": 360, "filesize": 1000 },
            { "format_id": "18", "vcodec": "avc1", "acodec": "mp4a", "height": 360, "filesize": 1200 },
            { "format_id": "137", "vcodec": "avc1", "acodec": "none", "height": 1080, "filesize_approx": 9000.5 },
        ]})
    }

    #[test]
    fn with_ffmpeg_every_height_is_offered_and_the_sound_as_mp3() {
        let c = choices(&page(), true);
        let ids: Vec<&str> = c.iter().map(|c| c["id"].as_str().unwrap()).collect();
        assert_eq!(ids, ["v1080", "v360", "v144", "mp3", "m4a"]);
        assert_eq!(c[0]["size"], "9300", "a picture without sound is counted with the best sound");
        assert_eq!(c[1]["size"], "1200", "a height that has a format with both is its largest one");
    }

    #[test]
    fn without_ffmpeg_only_formats_with_both_are_offered() {
        let c = choices(&page(), false);
        let ids: Vec<&str> = c.iter().map(|c| c["id"].as_str().unwrap()).collect();
        assert_eq!(ids, ["v360", "audio"]);
    }

    #[test]
    fn only_known_choices_become_arguments() {
        assert!(selector("v1080", true).unwrap().iter().any(|a| a == "bv*[height<=1080]+ba/b[height<=1080]"));
        assert_eq!(selector("v1080", false).unwrap()[1], "b[height<=1080]");
        assert!(selector("mp3", true).unwrap().contains(&"mp3".to_string()));
        assert_eq!(selector("mp3", false), None, "no MP3 without ffmpeg");
        assert_eq!(selector("v1000", true), None, "not a height we offer");
        assert_eq!(selector("--exec calc", true), None);
        assert_eq!(selector("v1080 --exec calc", true), None);
    }

    #[test]
    fn a_progress_line_is_read_and_two_files_are_counted_as_one_download() {
        let a = progress_line(r#"HDPROG {"status": "downloading", "downloaded_bytes": 1024, "total_bytes": 223779, "tmpfilename": "out\\x.f395.mp4.part", "filename": "out\\x.f395.mp4", "speed": 2663270.3}"#).unwrap();
        assert_eq!((a.done, a.total, a.speed, a.finished), (1024, Some(223779), 2663270, false));
        assert_eq!(a.tmp.as_deref(), Some("out\\x.f395.mp4.part"));
        let a_end = progress_line(r#"HDPROG {"status": "finished", "downloaded_bytes": 223779, "total_bytes": 223779, "filename": "out\\x.f395.mp4"}"#).unwrap();
        let b = progress_line(r#"HDPROG {"status": "downloading", "downloaded_bytes": 100, "total_bytes_estimate": 252182.0, "filename": "out\\x.f251.webm", "speed": null}"#).unwrap();
        assert_eq!(b.speed, 0);
        let mut c = Count::default();
        c.take(&a);
        assert_eq!((c.done(), c.total()), (1024, Some(223779)));
        c.take(&a_end);
        c.take(&b);
        assert_eq!((c.done(), c.total()), (223779 + 100, Some(223779 + 252182)));
        assert!(progress_line("[download] Destination: x").is_none());
        assert!(progress_line("HDPROG not json").is_none());
    }

    #[test]
    fn the_last_error_line_is_the_message() {
        assert_eq!(last_error("WARNING: a\nERROR: [youtube] abc: Video unavailable\n").as_deref(), Some("[youtube] abc: Video unavailable"));
        assert_eq!(last_error("nothing"), None);
    }
}
