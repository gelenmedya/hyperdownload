//! Native `yt-dlp` runner, binary discovery, metadata probing, and progress tracking.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::oneshot;

const PROGRESS_PREFIX: &str = "HDPROG|";
const FILE_PREFIX: &str = "HDFILE|";
const PROBE_TIMEOUT: Duration = Duration::from_secs(25);
const DEFAULT_TEMPLATE: &str = "%(title)s.%(ext)s";

fn which(exe: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .filter(|d| d.is_absolute())
        .map(|d| d.join(exe))
        .find(|p| p.is_file())
}

fn env_path(var: &str, rest: &str) -> Option<PathBuf> {
    std::env::var_os(var).map(|v| PathBuf::from(v).join(rest))
}

fn beside_exe(exe: &str) -> Option<PathBuf> {
    let current = std::env::current_exe().ok()?;
    let candidate = current.parent()?.join(exe);
    candidate.is_file().then_some(candidate)
}

#[cfg(windows)]
fn exe_name(base: &str) -> String {
    format!("{base}.exe")
}

#[cfg(not(windows))]
fn exe_name(base: &str) -> String {
    base.to_owned()
}

pub fn find_ytdlp(custom_path: Option<&str>) -> Option<PathBuf> {
    if let Some(custom) = custom_path.map(str::trim).filter(|s| !s.is_empty()) {
        let p = PathBuf::from(custom);
        if p.is_file() {
            return Some(p);
        }
    }
    let name = exe_name("yt-dlp");
    if let Some(p) = which(&name) {
        return Some(p);
    }
    if let Some(p) = beside_exe(&name) {
        return Some(p);
    }
    #[cfg(windows)]
    {
        let candidates = [
            Some(PathBuf::from(r"C:\ProgramData\chocolatey\bin\yt-dlp.exe")),
            env_path("USERPROFILE", r"scoop\apps\yt-dlp\current\yt-dlp.exe"),
            env_path("LOCALAPPDATA", r"Programs\yt-dlp\yt-dlp.exe"),
            env_path("LOCALAPPDATA", r"Microsoft\WinGet\Links\yt-dlp.exe"),
        ];
        return candidates.into_iter().flatten().find(|p| p.is_file());
    }
    #[cfg(not(windows))]
    {
        None
    }
}

pub fn find_ffmpeg(ytdlp_dir: Option<&Path>) -> Option<PathBuf> {
    let name = exe_name("ffmpeg");
    if let Some(p) = which(&name) {
        return Some(p);
    }
    if let Some(dir) = ytdlp_dir {
        let p = dir.join(&name);
        if p.is_file() {
            return Some(p);
        }
    }
    if let Some(p) = beside_exe(&name) {
        return Some(p);
    }
    #[cfg(windows)]
    {
        let candidates = [
            Some(PathBuf::from(r"C:\ProgramData\chocolatey\bin\ffmpeg.exe")),
            env_path("USERPROFILE", r"scoop\apps\ffmpeg\current\bin\ffmpeg.exe"),
            env_path("LOCALAPPDATA", r"Microsoft\WinGet\Links\ffmpeg.exe"),
        ];
        return candidates.into_iter().flatten().find(|p| p.is_file());
    }
    #[cfg(not(windows))]
    {
        None
    }
}

pub fn tooling_status(custom_path: Option<&str>) -> Value {
    let ytdlp = find_ytdlp(custom_path);
    let ffmpeg = find_ffmpeg(ytdlp.as_deref().and_then(Path::parent));
    json!({
        "available": ytdlp.is_some(),
        "path": ytdlp.as_ref().map(|p| p.display().to_string()),
        "ffmpeg": ffmpeg.is_some(),
    })
}

fn hide_window(cmd: &mut tokio::process::Command) {
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(not(windows))]
    let _ = cmd;
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct YtdlpOptions {
    pub mode: String,
    pub quality: String,
    pub format: String,
    pub subtitles: bool,
    pub embed_subs: bool,
    pub sub_langs: String,
    pub embed_thumbnail: bool,
    pub embed_metadata: bool,
    pub sponsorblock: bool,
    pub cookies_from_browser: String,
    pub playlist: bool,
    pub output_template: String,
    pub extra_args: String,
}

impl Default for YtdlpOptions {
    fn default() -> Self {
        Self {
            mode: "video".into(),
            quality: "best".into(),
            format: "mp4".into(),
            subtitles: false,
            embed_subs: false,
            sub_langs: String::new(),
            embed_thumbnail: false,
            embed_metadata: false,
            sponsorblock: false,
            cookies_from_browser: String::new(),
            playlist: false,
            output_template: String::new(),
            extra_args: String::new(),
        }
    }
}

impl YtdlpOptions {
    pub fn from_json(v: &Value, default_cookies: &str) -> Self {
        let s = |k: &str, d: &str| v.get(k).and_then(Value::as_str).unwrap_or(d).trim().to_owned();
        let b = |k: &str| v.get(k).is_some_and(|x| x == true || x == "true");
        let mode = match s("mode", "video").as_str() {
            "audio" => "audio",
            "video_only" => "video_only",
            _ => "video",
        }.to_owned();
        let default_fmt = if mode == "audio" { "mp3" } else { "mp4" };
        let cookies = v.get("cookies_from_browser")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or(default_cookies)
            .to_ascii_lowercase();
        Self {
            mode,
            quality: s("quality", "best").to_ascii_lowercase(),
            format: s("format", default_fmt).to_ascii_lowercase(),
            subtitles: b("subtitles"),
            embed_subs: b("embed_subs"),
            sub_langs: s("sub_langs", ""),
            embed_thumbnail: b("embed_thumbnail"),
            embed_metadata: b("embed_metadata"),
            sponsorblock: b("sponsorblock"),
            cookies_from_browser: cookies,
            playlist: b("playlist"),
            output_template: s("output_template", ""),
            extra_args: s("extra_args", ""),
        }
    }

    pub fn is_audio(&self) -> bool {
        self.mode == "audio"
    }
}

/// Quote-aware argument splitter for user-supplied extra `yt-dlp` flags.
pub fn split_args(input: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        match quote {
            Some(q) if ch == q => quote = None,
            Some(_) => {
                if ch == '\\' && let Some(&next) = chars.peek() && (next == '"' || next == '\\') {
                    current.push(chars.next().unwrap());
                } else {
                    current.push(ch);
                }
            }
            None => match ch {
                '"' | '\'' => quote = Some(ch),
                c if c.is_whitespace() => {
                    if !current.is_empty() {
                        args.push(std::mem::take(&mut current));
                    }
                }
                _ => current.push(ch),
            },
        }
    }
    if !current.is_empty() {
        args.push(current);
    }
    args
}

pub fn build_args(
    opts: &YtdlpOptions,
    dir: &Path,
    limit_bps: u32,
    ffmpeg: Option<&Path>,
    url: &str,
) -> Vec<String> {
    let mut args: Vec<String> = vec![
        "--newline".into(),
        "--continue".into(),
        "--no-color".into(),
        "--no-warnings".into(),
        "--progress-template".into(),
        format!("download:{PROGRESS_PREFIX}%(progress.downloaded_bytes)s|%(progress.total_bytes)s|%(progress.total_bytes_estimate)s|%(progress.speed)s|%(progress.eta)s"),
        "--print".into(),
        format!("after_move:{FILE_PREFIX}%(filepath)s"),
        "-P".into(),
        dir.to_string_lossy().into_owned(),
        "-o".into(),
        if opts.output_template.trim().is_empty() {
            DEFAULT_TEMPLATE.into()
        } else {
            opts.output_template.trim().into()
        },
    ];

    if let Some(ff) = ffmpeg {
        args.push("--ffmpeg-location".into());
        args.push(ff.to_string_lossy().into_owned());
    }

    if opts.playlist {
        args.push("--yes-playlist".into());
    } else {
        args.push("--no-playlist".into());
    }

    match opts.mode.as_str() {
        "audio" => {
            args.push("-f".into());
            args.push("bestaudio/best".into());
            args.push("-x".into());
            if matches!(opts.format.as_str(), "mp3" | "m4a" | "opus" | "flac" | "wav") {
                args.push("--audio-format".into());
                args.push(opts.format.clone());
            }
            let audio_q = match opts.quality.as_str() {
                "320k" => "320K",
                "192k" => "192K",
                "128k" => "128K",
                _ => "0",
            };
            args.push("--audio-quality".into());
            args.push(audio_q.into());
        }
        "video_only" => {
            let selector = match opts.quality.parse::<u32>() {
                Ok(h) => format!("bestvideo[height<={h}]/bestvideo"),
                Err(_) => "bestvideo".into(),
            };
            args.push("-f".into());
            args.push(selector);
        }
        _ => {
            let h_filter = opts
                .quality
                .parse::<u32>()
                .map(|h| format!("[height<={h}]"))
                .unwrap_or_default();
            if ffmpeg.is_some() {
                match opts.format.as_str() {
                    "mp4" => {
                        args.push("-f".into());
                        args.push(format!(
                            "bestvideo{h_filter}[ext=mp4]+bestaudio[ext=m4a]/bestvideo{h_filter}+bestaudio/best{h_filter}/best"
                        ));
                        args.push("--merge-output-format".into());
                        args.push("mp4".into());
                    }
                    "webm" => {
                        args.push("-f".into());
                        args.push(format!(
                            "bestvideo{h_filter}[ext=webm]+bestaudio[ext=webm]/bestvideo{h_filter}+bestaudio/best{h_filter}/best"
                        ));
                        args.push("--merge-output-format".into());
                        args.push("webm".into());
                    }
                    "mkv" => {
                        args.push("-f".into());
                        args.push(format!("bestvideo{h_filter}+bestaudio/best{h_filter}/best"));
                        args.push("--merge-output-format".into());
                        args.push("mkv".into());
                    }
                    _ => {
                        args.push("-f".into());
                        args.push(format!("bestvideo{h_filter}+bestaudio/best{h_filter}/best"));
                    }
                }
            } else {
                let ext = match opts.format.as_str() {
                    "mp4" | "webm" => opts.format.as_str(),
                    _ => "mp4",
                };
                args.push("-f".into());
                args.push(format!("best{h_filter}[ext={ext}]/best{h_filter}/best"));
            }
        }
    }

    if opts.subtitles {
        args.push("--write-subs".into());
        args.push("--write-auto-subs".into());
        if !opts.sub_langs.trim().is_empty() {
            args.push("--sub-langs".into());
            args.push(opts.sub_langs.trim().into());
        }
        if opts.embed_subs {
            args.push("--embed-subs".into());
        }
    }

    if opts.embed_thumbnail {
        args.push("--embed-thumbnail".into());
    }
    if opts.embed_metadata {
        args.push("--embed-metadata".into());
    }
    if opts.sponsorblock {
        args.push("--sponsorblock-remove".into());
        args.push("sponsor,selfpromo,interaction".into());
    }

    if matches!(opts.cookies_from_browser.as_str(), "chrome" | "edge" | "firefox" | "brave") {
        args.push("--cookies-from-browser".into());
        args.push(opts.cookies_from_browser.clone());
    }

    if limit_bps > 0 {
        args.push("--limit-rate".into());
        args.push(limit_bps.to_string());
    }

    if !opts.extra_args.trim().is_empty() {
        args.extend(split_args(&opts.extra_args));
    }

    args.push("--".into());
    args.push(url.to_owned());
    args
}

fn looks_like_playlist(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    lower.contains("/playlist?") || lower.contains("/playlist/") || lower.contains("list=")
}

pub async fn probe(
    ytdlp: PathBuf,
    ffmpeg: bool,
    url: String,
    cookies_browser: Option<String>,
) -> Result<Value, String> {
    let mut cmd = tokio::process::Command::new(ytdlp);
    hide_window(&mut cmd);
    cmd.args(["--dump-single-json", "--no-warnings", "--no-download"]);
    if looks_like_playlist(&url) && url.to_ascii_lowercase().contains("/playlist") {
        cmd.arg("--flat-playlist");
    } else {
        cmd.arg("--no-playlist");
    }
    if let Some(browser) = cookies_browser.as_deref().map(str::trim)
        && matches!(browser.to_ascii_lowercase().as_str(), "chrome" | "edge" | "firefox" | "brave")
    {
        cmd.args(["--cookies-from-browser", browser]);
    }
    cmd.arg("--").arg(&url);
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());

    let output = tokio::time::timeout(PROBE_TIMEOUT, cmd.output())
        .await
        .map_err(|_| "Timed out while fetching video info.".to_owned())?
        .map_err(|e| format!("Could not run yt-dlp: {e}"))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let line = stderr
            .lines()
            .rev()
            .find(|l| !l.trim().is_empty())
            .unwrap_or("yt-dlp failed to fetch video info.");
        return Err(line.trim().to_owned());
    }

    let v: Value = serde_json::from_slice(&output.stdout)
        .map_err(|e| format!("Could not parse yt-dlp metadata: {e}"))?;

    let is_playlist = v["_type"] == "playlist" || v["entries"].is_array();
    let entry_count = v["playlist_count"]
        .as_u64()
        .or_else(|| v["entries"].as_array().map(|a| a.len() as u64));

    let mut heights: Vec<u64> = v["formats"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|f| f["vcodec"].as_str().is_some_and(|c| c != "none"))
        .filter_map(|f| f["height"].as_u64())
        .filter(|&h| h >= 144)
        .collect();
    heights.sort_unstable_by(|a, b| b.cmp(a));
    heights.dedup();

    let subtitles: Vec<String> = v["subtitles"]
        .as_object()
        .map(|m| m.keys().take(30).cloned().collect())
        .unwrap_or_default();

    Ok(json!({
        "title": v["title"].as_str().unwrap_or_default(),
        "uploader": v["uploader"].as_str().or_else(|| v["channel"].as_str()).unwrap_or_default(),
        "duration": v["duration"].as_u64().or_else(|| v["duration"].as_f64().map(|f| f as u64)),
        "thumbnail": v["thumbnail"].as_str(),
        "isPlaylist": is_playlist,
        "entryCount": entry_count,
        "qualities": heights,
        "subtitles": subtitles,
        "hasFfmpeg": ffmpeg,
    }))
}

#[derive(Debug, PartialEq)]
pub enum LineEvent {
    Progress {
        done: u64,
        total: Option<u64>,
        speed: u64,
        eta: Option<u64>,
    },
    File(PathBuf),
    Phase(&'static str),
}

fn parse_num(s: &str) -> Option<u64> {
    let trimmed = s.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("NA") || trimmed.eq_ignore_ascii_case("none") {
        return None;
    }
    trimmed
        .parse::<u64>()
        .ok()
        .or_else(|| trimmed.parse::<f64>().ok().filter(|f| f.is_finite() && *f >= 0.0).map(|f| f as u64))
}

pub fn parse_line(line: &str) -> Option<LineEvent> {
    let line = line.trim();
    if let Some(rest) = line.strip_prefix(PROGRESS_PREFIX) {
        let mut parts = rest.split('|');
        let done = parts.next().and_then(parse_num).unwrap_or(0);
        let total = parts.next().and_then(parse_num);
        let estimate = parts.next().and_then(parse_num);
        let speed = parts.next().and_then(parse_num).unwrap_or(0);
        let eta = parts.next().and_then(parse_num);
        return Some(LineEvent::Progress {
            done,
            total: total.or(estimate),
            speed,
            eta,
        });
    }
    if let Some(path) = line.strip_prefix(FILE_PREFIX) {
        let trimmed = path.trim();
        if !trimmed.is_empty() {
            return Some(LineEvent::File(PathBuf::from(trimmed)));
        }
    }
    if line.starts_with("[Merger]") {
        return Some(LineEvent::Phase("Merging formats…"));
    }
    if line.starts_with("[ExtractAudio]") {
        return Some(LineEvent::Phase("Extracting audio…"));
    }
    if line.starts_with("[EmbedSubtitle]") {
        return Some(LineEvent::Phase("Embedding subtitles…"));
    }
    if line.starts_with("[Metadata]") || line.starts_with("[EmbedThumbnail]") {
        return Some(LineEvent::Phase("Embedding metadata…"));
    }
    if line.starts_with("[SponsorBlock]") {
        return Some(LineEvent::Phase("Removing sponsor segments…"));
    }
    None
}

#[derive(Clone, Debug, PartialEq)]
pub enum YtdlpPhase {
    Starting,
    Running,
    Paused,
    Done(PathBuf),
    Failed(String),
    Cancelled,
}

#[derive(Clone, Debug)]
pub struct YtdlpStatus {
    pub gid: u64,
    pub url: String,
    pub dir: PathBuf,
    pub title: String,
    pub options: YtdlpOptions,
    pub limit: u32,
    pub added: Option<u64>,
    pub finished: Option<u64>,
    pub target: Option<PathBuf>,
    pub done: u64,
    pub total: Option<u64>,
    pub speed: u64,
    pub eta: Option<u64>,
    pub phase_note: Option<String>,
    pub phase: YtdlpPhase,
}

enum StopReason {
    Pause,
    Cancel,
}

struct Inner {
    gid: u64,
    url: String,
    dir: PathBuf,
    title: String,
    options: YtdlpOptions,
    limit: u32,
    added: Option<u64>,
    finished: Option<u64>,
    target: Option<PathBuf>,
    done: u64,
    total: Option<u64>,
    speed: u64,
    eta: Option<u64>,
    phase_note: Option<String>,
    phase: YtdlpPhase,
    cancel_tx: Option<oneshot::Sender<StopReason>>,
}

#[derive(Clone)]
pub struct YtdlpJob {
    inner: Arc<Mutex<Inner>>,
}

impl YtdlpJob {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        gid: u64,
        url: String,
        dir: PathBuf,
        title: String,
        options: YtdlpOptions,
        limit: u32,
        added: Option<u64>,
        finished: Option<u64>,
        target: Option<PathBuf>,
        phase: YtdlpPhase,
    ) -> Self {
        Self {
            inner: Arc::new(Mutex::new(Inner {
                gid,
                url,
                dir,
                title,
                options,
                limit,
                added,
                finished,
                target,
                done: 0,
                total: None,
                speed: 0,
                eta: None,
                phase_note: None,
                phase,
                cancel_tx: None,
            })),
        }
    }

    pub fn gid(&self) -> u64 {
        self.inner.lock().unwrap().gid
    }

    pub fn phase(&self) -> YtdlpPhase {
        self.inner.lock().unwrap().phase.clone()
    }

    pub fn limit(&self) -> u32 {
        self.inner.lock().unwrap().limit
    }

    pub fn set_limit(&self, limit: u32) {
        self.inner.lock().unwrap().limit = limit;
    }

    pub fn can_resume(&self) -> bool {
        matches!(self.inner.lock().unwrap().phase, YtdlpPhase::Paused | YtdlpPhase::Failed(_))
    }

    pub fn is_active(&self) -> bool {
        matches!(self.inner.lock().unwrap().phase, YtdlpPhase::Starting | YtdlpPhase::Running)
    }

    pub fn status(&self) -> YtdlpStatus {
        let g = self.inner.lock().unwrap();
        YtdlpStatus {
            gid: g.gid,
            url: g.url.clone(),
            dir: g.dir.clone(),
            title: g.title.clone(),
            options: g.options.clone(),
            limit: g.limit,
            added: g.added,
            finished: g.finished,
            target: g.target.clone(),
            done: g.done,
            total: g.total,
            speed: g.speed,
            eta: g.eta,
            phase_note: g.phase_note.clone(),
            phase: g.phase.clone(),
        }
    }

    pub fn pause(&self) {
        let tx = {
            let mut g = self.inner.lock().unwrap();
            if matches!(g.phase, YtdlpPhase::Done(_) | YtdlpPhase::Cancelled) {
                return;
            }
            g.phase = YtdlpPhase::Paused;
            g.speed = 0;
            g.eta = None;
            g.phase_note = None;
            g.cancel_tx.take()
        };
        if let Some(tx) = tx {
            let _ = tx.send(StopReason::Pause);
        }
    }

    pub fn cancel(&self) {
        let tx = {
            let mut g = self.inner.lock().unwrap();
            g.phase = YtdlpPhase::Cancelled;
            g.speed = 0;
            g.eta = None;
            g.phase_note = None;
            g.cancel_tx.take()
        };
        if let Some(tx) = tx {
            let _ = tx.send(StopReason::Cancel);
        }
    }

    pub fn start(&self, ytdlp_path: Option<PathBuf>, ffmpeg_path: Option<PathBuf>) {
        let Some(ytdlp_exe) = ytdlp_path else {
            let mut g = self.inner.lock().unwrap();
            g.phase = YtdlpPhase::Failed("yt-dlp was not found. Install yt-dlp or set its path in Settings.".into());
            g.speed = 0;
            g.eta = None;
            g.phase_note = None;
            return;
        };

        let (tx, mut rx) = oneshot::channel::<StopReason>();
        let (opts, dir, limit, url) = {
            let mut g = self.inner.lock().unwrap();
            if let Some(old) = g.cancel_tx.take() {
                let _ = old.send(StopReason::Pause);
            }
            g.phase = YtdlpPhase::Starting;
            g.speed = 0;
            g.eta = None;
            g.phase_note = None;
            g.cancel_tx = Some(tx);
            (g.options.clone(), g.dir.clone(), g.limit, g.url.clone())
        };

        let args = build_args(&opts, &dir, limit, ffmpeg_path.as_deref(), &url);
        let inner = self.inner.clone();

        tokio::spawn(async move {
            let _ = std::fs::create_dir_all(&dir);
            let mut cmd = tokio::process::Command::new(ytdlp_exe);
            hide_window(&mut cmd);
            cmd.args(&args).stdout(Stdio::piped()).stderr(Stdio::piped());

            let mut child = match cmd.spawn() {
                Ok(c) => c,
                Err(e) => {
                    let mut g = inner.lock().unwrap();
                    if matches!(g.phase, YtdlpPhase::Starting | YtdlpPhase::Running) {
                        g.phase = YtdlpPhase::Failed(format!("Could not start yt-dlp: {e}"));
                        g.cancel_tx = None;
                    }
                    return;
                }
            };

            {
                let mut g = inner.lock().unwrap();
                if matches!(g.phase, YtdlpPhase::Starting) {
                    g.phase = YtdlpPhase::Running;
                }
            }

            let stdout = child.stdout.take();
            let stderr = child.stderr.take();
            let last_error = Arc::new(Mutex::new(String::new()));

            let inner_out = inner.clone();
            let out_task = stdout.map(|out| {
                tokio::spawn(async move {
                    let mut lines = BufReader::new(out).lines();
                    while let Ok(Some(line)) = lines.next_line().await {
                        if let Some(ev) = parse_line(&line) {
                            let mut g = inner_out.lock().unwrap();
                            match ev {
                                LineEvent::Progress { done, total, speed, eta } => {
                                    g.done = done;
                                    if total.is_some() {
                                        g.total = total;
                                    }
                                    g.speed = speed;
                                    g.eta = eta;
                                    g.phase_note = None;
                                }
                                LineEvent::File(path) => {
                                    if g.title.is_empty()
                                        && let Some(stem) = path.file_stem()
                                    {
                                        g.title = stem.to_string_lossy().into_owned();
                                    }
                                    g.target = Some(path);
                                }
                                LineEvent::Phase(label) => {
                                    g.phase_note = Some(label.to_owned());
                                    g.speed = 0;
                                    g.eta = None;
                                }
                            }
                        }
                    }
                })
            });

            let err_buf = last_error.clone();
            let inner_err = inner.clone();
            let err_task = stderr.map(|err| {
                tokio::spawn(async move {
                    let mut lines = BufReader::new(err).lines();
                    while let Ok(Some(line)) = lines.next_line().await {
                        let trimmed = line.trim();
                        if trimmed.is_empty() {
                            continue;
                        }
                        if let Some(LineEvent::Phase(label)) = parse_line(trimmed) {
                            let mut g = inner_err.lock().unwrap();
                            g.phase_note = Some(label.to_owned());
                            g.speed = 0;
                            g.eta = None;
                        } else if !trimmed.starts_with("WARNING:") {
                            *err_buf.lock().unwrap() = trimmed.to_owned();
                        }
                    }
                })
            });

            let stopped = tokio::select! {
                status = child.wait() => {
                    if let Some(t) = out_task { let _ = t.await; }
                    if let Some(t) = err_task { let _ = t.await; }
                    Err(status)
                }
                reason = &mut rx => {
                    let _ = child.kill().await;
                    if let Some(t) = out_task { t.abort(); }
                    if let Some(t) = err_task { t.abort(); }
                    Ok(reason.unwrap_or(StopReason::Pause))
                }
            };

            let mut g = inner.lock().unwrap();
            g.cancel_tx = None;
            g.speed = 0;
            g.eta = None;
            match stopped {
                Ok(StopReason::Pause) => {
                    g.phase = YtdlpPhase::Paused;
                    g.phase_note = None;
                }
                Ok(StopReason::Cancel) => {
                    g.phase = YtdlpPhase::Cancelled;
                    g.phase_note = None;
                }
                Err(Ok(exit)) if exit.success() => {
                    if matches!(g.phase, YtdlpPhase::Starting | YtdlpPhase::Running) {
                        let target = g.target.clone().unwrap_or_default();
                        if let Some(meta) = target.exists().then(|| target.metadata().ok()).flatten() {
                            g.done = meta.len();
                            g.total = Some(meta.len());
                        } else if let Some(t) = g.total {
                            g.done = t;
                        }
                        g.phase = YtdlpPhase::Done(target);
                        g.phase_note = None;
                        g.finished = Some(hd_torrent::history::now_unix());
                    }
                }
                Err(Ok(exit)) => {
                    if matches!(g.phase, YtdlpPhase::Starting | YtdlpPhase::Running) {
                        let msg = last_error.lock().unwrap().clone();
                        let error = if msg.is_empty() {
                            format!("yt-dlp exited with code {}", exit.code().unwrap_or(-1))
                        } else {
                            msg
                        };
                        g.phase = YtdlpPhase::Failed(error);
                        g.phase_note = None;
                    }
                }
                Err(Err(e)) => {
                    if matches!(g.phase, YtdlpPhase::Starting | YtdlpPhase::Running) {
                        g.phase = YtdlpPhase::Failed(format!("yt-dlp failed: {e}"));
                        g.phase_note = None;
                    }
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_args_for_video_with_and_without_ffmpeg() {
        let dir = Path::new("/tmp/videos");
        let opts = YtdlpOptions {
            mode: "video".into(),
            quality: "1080".into(),
            format: "mp4".into(),
            ..Default::default()
        };
        let args = build_args(&opts, dir, 512_000, Some(Path::new("/usr/bin/ffmpeg")), "https://youtu.be/abc");
        assert!(args.contains(&"--merge-output-format".into()));
        assert!(args.contains(&"mp4".into()));
        assert!(args.contains(&"--limit-rate".into()));
        assert!(args.contains(&"512000".into()));
        assert!(args.contains(&"--no-playlist".into()));
        assert!(args.iter().any(|a| a.contains("[height<=1080]")));
        assert_eq!(&args[args.len() - 2..], ["--", "https://youtu.be/abc"]);

        let no_ff = build_args(&opts, dir, 0, None, "https://youtu.be/abc");
        assert!(!no_ff.contains(&"--merge-output-format".into()));
        assert!(no_ff.iter().any(|a| a == "best[height<=1080][ext=mp4]/best[height<=1080]/best"));
    }

    #[test]
    fn build_args_for_audio_and_advanced_flags() {
        let dir = Path::new("/tmp/music");
        let opts = YtdlpOptions {
            mode: "audio".into(),
            quality: "192k".into(),
            format: "mp3".into(),
            subtitles: true,
            embed_subs: true,
            sub_langs: "en,tr".into(),
            embed_thumbnail: true,
            embed_metadata: true,
            sponsorblock: true,
            cookies_from_browser: "firefox".into(),
            playlist: true,
            output_template: "%(playlist_index)s-%(title)s.%(ext)s".into(),
            extra_args: r#"--split-chapters --replace-in-metadata title " " "_""#.into(),
        };
        let args = build_args(&opts, dir, 0, Some(Path::new("/bin/ffmpeg")), "https://youtube.com/playlist?list=123");
        assert!(args.contains(&"-x".into()));
        assert!(args.contains(&"--audio-format".into()));
        assert!(args.contains(&"mp3".into()));
        assert!(args.contains(&"--audio-quality".into()));
        assert!(args.contains(&"192K".into()));
        assert!(args.contains(&"--yes-playlist".into()));
        assert!(args.contains(&"--write-subs".into()));
        assert!(args.contains(&"--embed-subs".into()));
        assert!(args.contains(&"en,tr".into()));
        assert!(args.contains(&"--embed-thumbnail".into()));
        assert!(args.contains(&"--embed-metadata".into()));
        assert!(args.contains(&"--sponsorblock-remove".into()));
        assert!(args.contains(&"--cookies-from-browser".into()));
        assert!(args.contains(&"firefox".into()));
        assert!(args.contains(&"--split-chapters".into()));
        assert!(args.contains(&"--replace-in-metadata".into()));
        assert!(args.contains(&"_".into()));
    }

    #[test]
    fn parse_line_handles_progress_files_and_postprocessing() {
        assert_eq!(
            parse_line("HDPROG|1024|4096|NA|512.5|6"),
            Some(LineEvent::Progress {
                done: 1024,
                total: Some(4096),
                speed: 512,
                eta: Some(6),
            })
        );
        assert_eq!(
            parse_line("HDPROG|500|NA|2000|NA|NA"),
            Some(LineEvent::Progress {
                done: 500,
                total: Some(2000),
                speed: 0,
                eta: None,
            })
        );
        assert_eq!(
            parse_line("HDFILE|C:\\Videos\\Clip.mp4"),
            Some(LineEvent::File(PathBuf::from(r"C:\Videos\Clip.mp4")))
        );
        assert_eq!(
            parse_line("[Merger] Merging formats into \"clip.mp4\""),
            Some(LineEvent::Phase("Merging formats…"))
        );
        assert_eq!(
            parse_line("[ExtractAudio] Destination: song.mp3"),
            Some(LineEvent::Phase("Extracting audio…"))
        );
        assert_eq!(parse_line("random info line"), None);
    }
}
