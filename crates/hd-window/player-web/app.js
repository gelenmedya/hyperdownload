"use strict";

const $ = (s, r = document) => r.querySelector(s);
const $$ = (s, r = document) => Array.from(r.querySelectorAll(s));
const esc = (s) => String(s ?? "").replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" })[c]);
const clamp = (v, a, b) => Math.max(a, Math.min(b, v));

const query = new URLSearchParams(location.search);
const token = query.get("token");
const gid = query.get("gid");
const fileNumber = Number(query.get("file"));
const native = command => window.ipc?.postMessage(command);
const mediaUrl = path => path + (path.includes("?") ? "&" : "?") + "token=" + encodeURIComponent(token);
let STATE, player, language = "en";
const KOREAN = Object.freeze({
  "The file is no longer available.": "더 이상 이 파일을 사용할 수 없습니다.",
  "The engine did not respond. Try again.": "엔진이 응답하지 않습니다. 다시 시도하세요.",
  "Could not save preferences": "환경설정을 저장할 수 없습니다",
  "Back to downloads": "다운로드로 돌아가기",
  "Minimize": "최소화",
  "Maximize or restore": "최대화 또는 복원",
  "Close": "닫기",
  "Media player": "미디어 플레이어",
  "Seek": "재생 위치 이동",
  "Play (Space)": "재생 (Space)",
  "Pause (Space)": "일시 정지 (Space)",
  "Mute (M)": "음소거 (M)",
  "Volume": "음량",
  "Subtitles (C)": "자막 (C)",
  "Audio and playback options": "오디오 및 재생 옵션",
  "Full screen (F)": "전체 화면 (F)",
  "Resuming at ": "이어서 재생: ",
  "Start over": "처음부터 재생",
  "Could not save position": "재생 위치를 저장할 수 없습니다",
  " · Rust decoder": " · Rust 디코더",
  "Original video with 24-bit PCM audio.": "원본 동영상과 24비트 PCM 오디오입니다.",
  "Unsupported audio": "지원하지 않는 오디오",
  "Try an external player for ": "외부 플레이어를 사용해 보세요: ",
  "The Rust decoder can’t play this track": "Rust 디코더에서 이 트랙을 재생할 수 없습니다",
  "Engine offline": "엔진 연결 끊김",
  "Downloaded": "다운로드 완료",
  "Press Space to start playback.": "Space를 눌러 재생을 시작하세요.",
  "Engine unavailable. Retrying…": "엔진을 사용할 수 없습니다. 다시 시도 중…",
  "Subtitles loaded": "자막을 불러왔습니다",
  "Could not load subtitles": "자막을 불러올 수 없습니다",
  "No subtitles": "자막 없음",
  "Could not read subtitles": "자막을 읽을 수 없습니다",
  "Choose an SRT, VTT, ASS or SSA file up to 20 MB.": "20MB 이하의 SRT, VTT, ASS 또는 SSA 파일을 선택하세요.",
  "Subtitles": "자막",
  "Off": "끄기",
  "Load from computer…": "컴퓨터에서 불러오기…",
  "Show 0.25 s earlier": "0.25초 더 일찍 표시",
  "Show 0.25 s later": "0.25초 더 늦게 표시",
  "Size": "크기",
  "Small": "작게",
  "Medium": "중간",
  "Large": "크게",
  "Audio track": "오디오 트랙",
  "Track information unavailable": "트랙 정보를 사용할 수 없습니다",
  "No audio tracks": "오디오 트랙 없음",
  "Reading tracks…": "트랙을 읽는 중…",
  "Audio engine": "오디오 엔진",
  "Browser (default track)": "브라우저 (기본 트랙)",
  "Rust decoder (24-bit PCM)": "Rust 디코더 (24비트 PCM)",
  "Open in": "다른 앱으로 열기",
  "No external players found": "외부 플레이어를 찾을 수 없습니다",
  "Audio passthrough to receiver (mpv)": "수신기로 오디오 패스스루 (mpv)",
  "Could not change audio passthrough": "오디오 패스스루를 변경할 수 없습니다",
  "Copy stream link": "스트림 링크 복사",
  "Stream link copied": "스트림 링크를 복사했습니다",
  "Use it on this PC while the engine is running.": "엔진이 실행 중인 이 PC에서 사용하세요.",
  "Could not copy the stream link": "스트림 링크를 복사할 수 없습니다",
  "Show in folder": "폴더에서 보기",
  "Could not open the download folder": "다운로드 폴더를 열 수 없습니다",
  "This track needs an external player": "이 트랙은 외부 플레이어가 필요합니다",
  "External player opened": "외부 플레이어를 열었습니다",
  "Could not open the external player": "외부 플레이어를 열 수 없습니다",
  "Could not decode audio": "오디오를 디코딩할 수 없습니다",
  "Try an external player.": "외부 플레이어를 사용해 보세요.",
  "Subtitles off": "자막 끔",
  "Opening video…": "동영상을 여는 중…",
  "Preferred player unavailable": "선호 플레이어를 사용할 수 없습니다",
  "Using the built-in player.": "내장 플레이어를 사용합니다.",
  "Engine unavailable. Check the download and try again.": "엔진을 사용할 수 없습니다. 다운로드를 확인하고 다시 시도하세요.",
  "Retry": "다시 시도",
  "This format could not be read.": "이 형식을 읽을 수 없습니다.",
  "Can’t play this file here": "이 파일을 여기에서 재생할 수 없습니다",
  " Try another player to keep the original quality.": " 원본 품질을 유지하려면 다른 플레이어를 사용해 보세요.",
  "Unsupported container ": "지원하지 않는 컨테이너: ",
  "HEVC needs the Windows HEVC Video Extensions.": "HEVC에는 Windows HEVC 비디오 확장이 필요합니다.",
  "Unsupported video codec ": "지원하지 않는 동영상 코덱: ",
  "Dolby Vision profile 5": "Dolby Vision 프로필 5",
  "There’s no HDR10 base layer. Colors may look wrong here. Try mpv.": "HDR10 기본 레이어가 없습니다. 색상이 올바르게 표시되지 않을 수 있습니다. mpv를 사용해 보세요.",
  "Buffering…": "버퍼링 중…",
  " peer": " 피어",
  " peers": " 피어",
  "\nDownloading slower than the video’s bit rate. Buffer enlarged.": "\n다운로드 속도가 동영상 비트 전송률보다 느립니다. 버퍼를 늘렸습니다.",
  "The video stream could not be opened.": "동영상 스트림을 열 수 없습니다.",
  "Delay {} s": "지연 {}초",
  "Track {}": "트랙 {}",
  "Get HEVC extensions": "HEVC 확장 설치",
  "Try {}": "{} 시도",
  "Open in {}": "{}에서 열기",
  "Dismiss": "닫기",
  "{} s": "{}초",
  "{} min": "{}분",
  "{} h": "{}시간"
});
let uiLanguage = query.get("lang") || "en";
function tr(source) { return /^ko(?:[-_]|$)/i.test(uiLanguage) && Object.hasOwn(KOREAN, source) ? KOREAN[source] : source; }
function refreshLabels() {
  document.documentElement.lang = /^ko(?:[-_]|$)/i.test(uiLanguage) ? "ko" : "en";
  for (const node of $$("[data-label]")) { node.setAttribute("aria-label", tr(node.dataset.label)); if (node.tagName === "BUTTON") node.title = tr(node.dataset.label); }
}
let pendingSubtitle = Number(query.get("subtitle"));
let writes = Promise.resolve();

async function api(path, {body, timeout = 6000, raw = false} = {}) {
  const headers = {"x-hd-token": token};
  const init = { headers, signal: AbortSignal.timeout(timeout), cache: "no-store", redirect: "error" };
  if (body !== undefined) {
    init.method = "POST";
    if (!raw) headers["Content-Type"] = "application/json";
    init.body = raw ? body : JSON.stringify(body);
  }
  const response = await fetch(path, init);
  if (!response.ok) throw new Error(response.status === 404 ? tr("The file is no longer available.") : tr("The engine did not respond. Try again."));
  if (response.status === 204) return null;
  return response.headers.get("Content-Type")?.includes("application/json") ? response.json() : response.text();
}

const storage = {
  get(key, fallback = null) { return STATE.preferences[key] ?? fallback; },
  set(key, value) {
    STATE.preferences[key] = value;
    writes = writes.then(() => api("/player/preferences", {body: {key, value}}))
      .catch(() => toast({title: tr("Could not save preferences"), id: "prefs"}));
  }
};

async function updateLook() {
  try {
    const look = await api("/player/look");
    if (!look) {
      document.documentElement.dataset.theme = query.get("theme") || (window.matchMedia?.("(prefers-color-scheme: light)").matches ? "light" : "dark");
      return;
    }
    const html = document.documentElement;
    html.dataset.theme = look.theme;
    html.toggleAttribute("data-static", look.animations === false || look.animations === "off");
    html.style.fontSize = clamp(Number(look.text_percent) || 100, 75, 200) + "%";
    html.style.fontFamily = look.font || "";
    language = look.language || "en";
    uiLanguage = look.language && look.language !== "system" ? look.language : query.get("lang") || "en";
    refreshLabels();
    for (const key of ["window","card","border","hover","pressed","text","text_secondary","accent","accent_text","danger","divider"]) {
      const color = look.colors[key] || (key === "accent" && look.accent);
      html.style.setProperty("--" + key, /^#[a-f0-9]{6}([a-f0-9]{2})?$/i.test(color) ? color : "");
    }
  } catch {}
  finally { setTimeout(updateLook, 2000); }
}

const ICONS = {
  play: '<path d="M6 4.5v15a1 1 0 0 0 1.5.87l12.5-7.5a1 1 0 0 0 0-1.74L7.5 3.63A1 1 0 0 0 6 4.5z" fill="currentColor" stroke="none"/>',
  pause: '<rect x="14" y="4" width="4" height="16" rx="1" fill="currentColor" stroke="none"/><rect x="6" y="4" width="4" height="16" rx="1" fill="currentColor" stroke="none"/>',
  settings: '<line x1="21" x2="14" y1="4" y2="4"/><line x1="10" x2="3" y1="4" y2="4"/><line x1="21" x2="12" y1="12" y2="12"/><line x1="8" x2="3" y1="12" y2="12"/><line x1="21" x2="16" y1="20" y2="20"/><line x1="12" x2="3" y1="20" y2="20"/><line x1="14" x2="14" y1="2" y2="6"/><line x1="8" x2="8" y1="10" y2="14"/><line x1="16" x2="16" y1="18" y2="22"/>',
  x: '<path d="M18 6 6 18"/><path d="m6 6 12 12"/>',
  upload: '<path d="M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4"/><polyline points="17 8 12 3 7 8"/><line x1="12" x2="12" y1="3" y2="15"/>',
  external: '<path d="M15 3h6v6"/><path d="M10 14 21 3"/><path d="M18 13v6a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2h6"/>',
  captions: '<rect width="18" height="14" x="3" y="5" rx="2" ry="2"/><path d="M7 15h4M15 15h2M7 11h2M13 11h4"/>',
  volume: '<path d="M11 4.702a.705.705 0 0 0-1.203-.498L6.413 7.587A1.4 1.4 0 0 1 5.416 8H3a1 1 0 0 0-1 1v6a1 1 0 0 0 1 1h2.416a1.4 1.4 0 0 1 .997.413l3.383 3.384A.705.705 0 0 0 11 19.298z"/><path d="M16 9a5 5 0 0 1 0 6"/><path d="M19.364 18.364a9 9 0 0 0 0-12.728"/>',
  mute: '<path d="M11 4.702a.705.705 0 0 0-1.203-.498L6.413 7.587A1.4 1.4 0 0 1 5.416 8H3a1 1 0 0 0-1 1v6a1 1 0 0 0 1 1h2.416a1.4 1.4 0 0 1 .997.413l3.383 3.384A.705.705 0 0 0 11 19.298z"/><line x1="22" x2="16" y1="9" y2="15"/><line x1="16" x2="22" y1="9" y2="15"/>',
  maximize: '<path d="M8 3H5a2 2 0 0 0-2 2v3"/><path d="M21 8V5a2 2 0 0 0-2-2h-3"/><path d="M3 16v3a2 2 0 0 0 2 2h3"/><path d="M16 21h3a2 2 0 0 0 2-2v-3"/>',
  minimize: '<path d="M8 3v3a2 2 0 0 1-2 2H3"/><path d="M21 8h-3a2 2 0 0 1-2-2V3"/><path d="M3 16h3a2 2 0 0 1 2 2v3"/><path d="M16 21v-3a2 2 0 0 1 2-2h3"/>',
  back: '<path d="m15 18-6-6 6-6"/>',
  check: '<path d="M20 6 9 17l-5-5"/>',
  back10: '<path d="M3 12a9 9 0 1 0 9-9 9.75 9.75 0 0 0-6.74 2.74L3 8"/><path d="M3 3v5h5"/>',
  fwd10: '<path d="M21 12a9 9 0 1 1-9-9c2.52 0 4.93 1 6.74 2.74L21 8"/><path d="M21 3v5h-5"/>',
  loader: '<path d="M21 12a9 9 0 1 1-6.219-8.56"/>',
  alert: '<circle cx="12" cy="12" r="10"/><line x1="12" x2="12" y1="8" y2="12"/><line x1="12" x2="12.01" y1="16" y2="16"/>',
  info: '<circle cx="12" cy="12" r="10"/><path d="M12 16v-4"/><path d="M12 8h.01"/>',
  circleCheck: '<circle cx="12" cy="12" r="10"/><path d="m9 12 2 2 4-4"/>',
};
const icon = (name, cls = "ico") =>
  `<svg class="${cls}" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">${ICONS[name] || ""}</svg>`;
function hydrateIcons(root = document) {
  for (const el of $$("[data-icon]", root)) {
    const size = /\bico(-sm|-xs)?\b/.test(el.className) ? "" : "ico-sm ";
    el.outerHTML = icon(el.dataset.icon, `${size}${el.className}`.trim());
  }
}

const nf1 = new Intl.NumberFormat("en", { maximumFractionDigits: 1, minimumFractionDigits: 1 });
const nf0 = new Intl.NumberFormat("en", { maximumFractionDigits: 0 });
function fmtBytes(b) {
  if (!b || b < 1) return "0 B";
  const u = ["B", "KB", "MB", "GB", "TB"];
  const i = Math.min(u.length - 1, Math.floor(Math.log(b) / Math.log(1024)));
  const v = b / 1024 ** i;
  return `${i >= 2 ? nf1.format(v) : nf0.format(v)} ${u[i]}`;
}
const fmtSpeed = (mbps) => `${fmtBytes((mbps || 0) * 1048576)}/s`;
function fmtDur(s) {
  if (s == null || !isFinite(s)) return "–";
  s = Math.max(0, Math.round(s));
  if (s < 60) return tr("{} s").replace("{}", s);
  const m = Math.round(s / 60);
  if (m < 60) return tr("{} min").replace("{}", m);
  const h = Math.floor(m / 60);
  return tr("{} h").replace("{}", h) + (m % 60 ? " " + tr("{} min").replace("{}", m % 60) : "");
}
function fmtClock(t) {
  if (!isFinite(t) || t < 0) t = 0;
  t = Math.floor(t);
  const h = Math.floor(t / 3600), m = Math.floor((t % 3600) / 60), s = t % 60;
  return h ? `${h}:${String(m).padStart(2, "0")}:${String(s).padStart(2, "0")}` : `${m}:${String(s).padStart(2, "0")}`;
}
const pct = (a, b) => (b > 0 ? clamp((a / b) * 100, 0, 100) : 0);

const TOAST_ICON = { success: ["circleCheck", "i-success"], error: ["alert", "i-error"], warning: ["alert", "i-warning"], info: ["info", ""] };
function toast({ kind = "info", title, desc, action, timeout = 5000, id }) {
  const host = $("#toasts");
  if (id) $$(`[data-toast-id="${id}"]`, host).forEach((n) => n.remove());
  const el = document.createElement("div");
  el.className = "toast";
  el.dataset.glass = "thick";
  if (id) el.dataset.toastId = id;
  const [ic, cls] = TOAST_ICON[kind] || TOAST_ICON.info;
  const loud = kind === "error" || kind === "warning";
  el.innerHTML = `${icon(ic, `ico ${cls}`)}<div class="body"><div class="title">${esc(title)}</div>${desc ? `<div class="descr">${esc(desc)}</div>` : ""}</div>${action ? `<button class="act pressable ${loud ? "loud" : ""}" type="button">${esc(action.label)}</button>` : ""}`;
  const close = () => { el.dataset.leaving = ""; setTimeout(() => el.remove(), 260); };
  if (action) el.querySelector(".act").onclick = () => { action.onClick(); close(); };
  host.appendChild(el);
  while (host.children.length > 3) host.firstElementChild.remove();
  if (timeout) setTimeout(close, timeout);
  return close;
}

let openMenuEl = null;
function closeMenu() { openMenuEl?.anchor.focus(); openMenuEl?.remove(); openMenuEl = null; }
function openMenu(anchor, items, { label, up = false } = {}) {
  closeMenu();
  const m = document.createElement("div");
  m.className = "menu";
  m.anchor = anchor;
  m.setAttribute("aria-label", anchor.getAttribute("aria-label"));
  m.addEventListener("keydown", e => {
    const buttons = $$("button:enabled", m);
    const i = buttons.indexOf(document.activeElement);
    const step = e.key === "ArrowDown" ? 1 : e.key === "ArrowUp" ? -1 : 0;
    if (step) { e.preventDefault(); buttons[(i + step + buttons.length) % buttons.length].focus(); }
    if (e.key === "Tab") closeMenu();
  });
  m.dataset.glass = "thick";
  m.setAttribute("role", "menu");
  m.innerHTML = (label ? `<div class="label">${esc(label)}</div>` : "") + items.map((it, i) =>
    it === "-" ? "<hr>" : it.label && it.heading ? `<div class="label">${esc(it.label)}</div>` :
    `<button class="menu-item ${it.danger ? "danger" : ""}" role="${it.checked == null ? "menuitem" : "menuitemradio"}" ${it.checked == null ? "" : 'aria-checked="' + !!it.checked + '"'} data-i="${i}" ${it.disabled ? "disabled" : ""}>${it.icon ? icon(it.icon) : ""}<span class="truncate">${esc(it.label)}</span>${it.checked ? icon("check", "ico-sm check") : it.sub ? `<span class="sub">${esc(it.sub)}</span>` : ""}</button>`).join("");
  m.addEventListener("click", (e) => {
    const b = e.target.closest("[data-i]");
    if (!b) return;
    const it = items[+b.dataset.i];
    if (!it.keepOpen) closeMenu();
    it.onSelect?.();
  });
  document.body.appendChild(m);
  const r = anchor.getBoundingClientRect();
  const mw = m.offsetWidth, mh = m.offsetHeight;
  let left = clamp(r.right - mw, 8, innerWidth - mw - 8);
  let top = up || r.bottom + mh + 8 > innerHeight ? r.top - mh - 8 : r.bottom + 8;
  m.style.left = `${left}px`;
  m.style.top = `${Math.max(8, top)}px`;
  openMenuEl = m;
  m.querySelector(".menu-item:enabled")?.focus({ preventScroll: true });
}
document.addEventListener("pointerdown", (e) => { if (openMenuEl && !openMenuEl.contains(e.target) && !e.target.closest("[data-menu-anchor]")) closeMenu(); }, true);

const AUDIO_MIME = { aac: 'audio/mp4; codecs="mp4a.40.2"', mp3: "audio/mpeg", opus: 'audio/webm; codecs="opus"', vorbis: 'audio/webm; codecs="vorbis"', flac: 'audio/mp4; codecs="flac"', ac3: 'audio/mp4; codecs="ac-3"', eac3: 'audio/mp4; codecs="ec-3"', dts: 'audio/mp4; codecs="dtsc"', truehd: 'audio/mp4; codecs="mlpa"' };
const AUDIO_OK = new Set(["aac", "mp3", "opus", "vorbis", "flac", "pcm_s16le", "pcm_s24le"]);
function audioSupported(codec) {
  if (AUDIO_OK.has(codec)) return true;
  try { return !!AUDIO_MIME[codec] && MediaSource.isTypeSupported(AUDIO_MIME[codec]); } catch { return false; }
}
const CODEC_NAMES = { truehd: "TrueHD", eac3: "E-AC-3 (DD+)", ac3: "AC-3", dts: "DTS", aac: "AAC", flac: "FLAC", opus: "Opus", mp3: "MP3", vorbis: "Vorbis", pcm: "PCM" };
function isAtmos(a) {
  if (!a) return false;
  if (a.atmos === undefined || a.atmos === null) return /atmos/i.test(a.title || "");
  return a.atmos === "yes";
}
function codecLabel(a) {
  if (!a) return "";
  const ch = a.channels ? (a.channels > 2 ? `${a.channels - 1}.1` : a.channels === 2 ? "Stereo" : "Mono") : "";
  const atmos = isAtmos(a) ? " Atmos" : "";
  return `${CODEC_NAMES[a.codec] || String(a.codec || "").toUpperCase()}${atmos}${ch ? ` ${ch}` : ""}`;
}
function videoSupported(codec) {
  if (["h264", "vp8", "vp9", "av1"].includes(codec)) return true;
  if (codec === "hevc") {
    try { return MediaSource.isTypeSupported('video/mp4; codecs="hvc1.1.6.L120.90"') || MediaSource.isTypeSupported('video/mp4; codecs="hev1.1.6.L120.90"'); } catch { return false; }
  }
  return false;
}

function renderTags() {
  const {probe, mode} = player;
  const v = probe?.video;
  const a = player.audioTrack();
  const base = {1:"HDR10", 2:"SDR", 4:"HLG"};
  const tags = ["Original stream", v && [v.codec?.toUpperCase(), v.height && v.height + "p"].filter(Boolean).join(" · "),
    v?.dv_profile && "Dolby Vision P" + v.dv_profile + " · " + (base[v.dv_compat] || "No base layer"),
    v?.hdr, (v?.bits === 10 || /10le|p010|10be/.test(v?.pix_fmt)) && "10-bit",
    a && [codecLabel(a), a.lang, mode === "compat" ? "Rust · 24-bit PCM" : "Browser"].filter(Boolean).join(" · ")];
  $("#tags").innerHTML = tags.filter(Boolean).map(t => "<span>" + esc(t) + "</span>").join("");
}

function episode(name) {
  return name.match(/(?:^|[^a-z0-9])(s\d{1,3}[ ._-]*e\d{1,4}|\d{1,3}x\d{1,4})(?!\d)/i)?.[1].toLowerCase().replace(/[ ._-]/g, "");
}

function seriesKey(file, torrent) {
  const name = episode(file) ? file : torrent;
  const title = name.replaceAll("_", " ").split(/\bs\d{1,3}[ ._-]*e\d+|\b\d{1,3}x\d+|\bseason[ ._-]*\d+|\b(?:720|1080|2160)p/i)[0];
  return (title.replace(/[._-]+/g, " ").trim() || torrent).toLowerCase().slice(0, 100);
}

function lang(name) {
  const words = String(name || "").toLowerCase().split(/[^a-züç]+/);
  for (const [code, aliases] of Object.entries({
    tr:["tur","turk","türkçe","turkce","turkish"], en:["eng","english"], fr:["fra","fre","french"],
    de:["deu","ger","german"], es:["spa","spanish"], it:["ita","italian"], ja:["jpn","japanese"],
    pt:["por","portuguese"], ru:["rus","russian"], ko:["kor","korean"], zh:["chi","zho","chinese"], ar:["ara","arabic"]
  })) {
    if (words.includes(code) || aliases.some(a => words.includes(a))) return code;
  }
  return words.length === 1 ? words[0] : "";
}

class Player {
  constructor(root, tid) {
    this.root = root;
    this.tid = tid;
    this.file = null;
    this.mode = "direct";
    this.audio = 0;
    this.audT0 = 0;
    this.probe = null;
    this.cues = [];
    this.subFile = null;
    this.subDelay = 0;
    this.stalls = 0;
    this.gating = false;
    this.started = false;
    this.wantPlay = false;
    this.lastRep = null;
    this.alive = true;
    root.innerHTML = `
      <div id="tags"></div>
      <video preload="metadata" playsinline></video>
      <div class="subs-layer"><span hidden></span></div>
      <div class="buffering" hidden>${icon("loader", "ico spin")}<span role="status"></span><button data-c="force" class="primary">Play now</button></div>
      <div class="controls" data-glass="thick">
        <div class="seek" data-seek tabindex="0" role="slider" aria-label="${esc(tr("Seek"))}" data-label="Seek" aria-valuemin="0" aria-valuemax="100"><div class="rail"><div class="have" data-have></div><div class="played" data-played></div></div><span class="knob" data-knob></span><span class="tip" data-tip></span></div>
        <div class="crow">
          <button class="cbtn" data-c="play" aria-label="${esc(tr("Play (Space)"))}" data-label="Play (Space)">${icon("play", "ico-sm")}</button>
          <span class="time" data-time>0:00 / 0:00</span>
          <span class="cspace"></span>
          <div class="volbox">
            <button class="cbtn" data-c="mute" aria-label="${esc(tr("Mute (M)"))}" data-label="Mute (M)">${icon("volume", "ico-sm")}</button>
            <input class="vol" type="range" min="0" max="1" step="0.02" aria-label="${esc(tr("Volume"))}" data-label="Volume" data-vol>
          </div>
          <button class="cbtn" data-c="subs" data-menu-anchor aria-label="${esc(tr("Subtitles (C)"))}" data-label="Subtitles (C)">${icon("captions", "ico-sm")}</button>
          <button class="cbtn" data-c="more" data-menu-anchor aria-label="${esc(tr("Audio and playback options"))}" data-label="Audio and playback options">${icon("settings", "ico-sm")}</button>
          <button class="cbtn" data-c="fs" aria-label="${esc(tr("Full screen (F)"))}" data-label="Full screen (F)">${icon("maximize", "ico-sm")}</button>
        </div>
      </div>`;
    this.video = $("video", root);
    this.aud = new Audio();
    this.aud.preload = "auto";
    this.subEl = $(".subs-layer span", root);
    this.bufEl = $(".buffering", root);
    this.volume = storage.get("volume", 1);
    this.muted = storage.get("muted", false);
    this.applyVolume();
    this.bind();
    this.loop = setInterval(() => this.tick(), 700);
    this.raf = requestAnimationFrame(this.frame);
  }

  time() { return this.video.currentTime || 0; }
  dur() { return this.probe?.duration || (isFinite(this.video.duration) ? this.video.duration : NaN); }
  bitrate() {
    const br = Number(this.probe?.bit_rate);
    if (br > 0) return br / 8;
    const f = this.torrent?.files?.find((x) => x.idx === this.file);
    const d = this.dur();
    return f && d > 0 ? f.len / d : null;
  }
  audioTrack() { return this.probe?.audio?.[this.audio] || null; }
  rustCan(track) { return !!track && (STATE?.rust_audio || []).includes(track.codec); }

  load() {
    this.torrent = STATE.torrent;
    this.file = STATE.file;
    this.item = this.torrent.files.find(f => f.idx === this.file);
    this.series = seriesKey(this.item.name, this.torrent.name);
    this.base = "/api/torrents/" + this.tid;
    this.started = this.wantPlay = true;
    this.generation = 0;
    this.subRequest = 0;
    $("#title").textContent = this.item.name;
    $("#title").title = this.item.path;
    if (this.item.kind === "audio") {
      const label = document.createElement("strong");
      label.className = "audio-name";
      label.textContent = this.item.name;
      this.root.appendChild(label);
    }
    initialLook.then(() => { if (!this.subRequest) this.autoSubtitle(); });
    api(this.base + "/probe/" + this.file, {timeout: 95000}).then(p => {
      this.probe = p;
      const preferred = storage.get("audio:" + this.series);
      const def = Math.max(0, p.audio.findIndex(a => a.default));
      this.audio = def;
      if (preferred) {
        const i = p.audio.findIndex((a, i) => lang(a.lang) === preferred && (i === def || this.rustCan(a)));
        if (i >= 0 && i !== def) this.selectAudio(i, false);
      }
      renderTags();
      this.checkCompat();
      this.pollAtmos(this.file);
    }).catch(() => {
      this.probeFailed = true;
      if (this.video.error) this.unsupported(tr("This format could not be read."));
    });
    const at = STATE.position || 0;
    if (at > 0) toast({title: tr("Resuming at ") + fmtClock(at), action: {label: tr("Start over"), onClick: () => this.seek(0)}, timeout: 6000});
    this.seek(at, true);
    this.positionTimer = setInterval(() => { if (!this.video.paused) this.save(); }, 5000);
  }

  save() {
    if (STATE.remember === false || !this.hasPlayed || this.pendingTime != null) return this.saving;
    const t = this.time(), d = this.dur();
    const body = {file: this.file, secs: this.video.ended || d - t < 90 ? 0 : t, duration_secs: d || null,
      audio_track: this.audioTrack()?.id ?? null, subtitle_track: this.subFile != null && this.subFile >= 0 ? this.subFile : null};
    this.saving = Promise.resolve(this.saving).then(() => api(this.base + "/position", {body}))
      .catch(() => toast({title:tr("Could not save position"), id:"position"}));
    return this.saving;
  }

  pollAtmos(file) {
    clearTimeout(this.atmosTimer);
    const started = this.atmosStart || (this.atmosStart = Date.now());
    const pending = (this.probe?.audio || []).some((a) => a.atmos === "unknown");
    if (!pending || Date.now() - started > 120000 || this.file !== file || !this.alive) { this.atmosStart = 0; return; }
    this.atmosTimer = setTimeout(() => {
      api(`/api/torrents/${this.tid}/probe/${file}`).then((p) => {
        if (this.file !== file || !this.alive) return;
        const same = (p.audio || []).length === (this.probe?.audio || []).length;
        if (same) { this.probe.audio.forEach((a, i) => { if (p.audio[i]?.atmos) a.atmos = p.audio[i].atmos; }); renderTags(); }
        this.pollAtmos(file);
      }).catch(() => this.pollAtmos(file));
    }, 3000);
  }

  unsupported(reason, hevc = false) {
    this.wantPlay = false;
    this.video.pause();
    this.gate(false);
    const alt = this.torrent.files.find(f => f.idx !== this.file && f.kind === "video" && /\.(mp4|m4v|mkv|webm|mov)$/i.test(f.name));
    this.showMsg(tr("Can’t play this file here"), reason + tr(" Try another player to keep the original quality."), alt, hevc);
  }

  checkCompat() {
    const p = this.probe, v = p.video?.codec, a = this.audioTrack();
    if (this.item.kind === "video" && !/matroska|webm|mp4|mov/i.test(p.container || "")) {
      return this.unsupported(tr("Unsupported container ") + String(p.container || "").toUpperCase() + ".");
    }
    if (v && !videoSupported(v)) {
      return this.unsupported(v === "hevc" ? tr("HEVC needs the Windows HEVC Video Extensions.") :
        tr("Unsupported video codec ") + v.toUpperCase() + ".", v === "hevc");
    }
    if (p.video?.dv_profile === 5) {
      this.showMsg(tr("Dolby Vision profile 5"), tr("There’s no HDR10 base layer. Colors may look wrong here. Try mpv."));
    }
    if (a && !audioSupported(a.codec) && this.mode !== "compat") {
      if (this.rustCan(a)) {
        toast({title: codecLabel(a) + tr(" · Rust decoder"), desc: tr("Original video with 24-bit PCM audio.")});
        this.setMode("compat");
      } else toast({kind:"warning", title:tr("Unsupported audio"), desc:tr("Try an external player for ") + codecLabel(a) + "."});
    }
  }

  setMode(mode) {
    const track = this.audioTrack();
    if (mode === "compat" && !this.rustCan(track)) {
      return toast({ kind: "warning", title: tr("The Rust decoder can’t play this track"), desc: track ? codecLabel(track) : "" });
    }
    if (mode === "compat" && !this.video.paused) this.gate(true);
    this.mode = mode;
    if (mode !== "compat") this.stopAudio();
    this.applyVolume();
    renderTags();
    if (this.started && mode === "compat") this.startAudio(this.pendingTime ?? this.time());
  }

  seek(t, first = false) {
    const d = this.dur();
    t = clamp(t, 0, isFinite(d) ? Math.max(0, d - 1) : Infinity);
    this.generation++;
    this.lastRep = null;
    this.gate(true);
    if (first) this.video.src = mediaUrl(this.base + "/stream/" + this.file);
    if (this.video.readyState) this.video.currentTime = t;
    else this.pendingTime = t;
    if (this.mode === "compat") this.startAudio(t);
    this.tick();
  }

  startAudio(t) {
    const tr = this.audioTrack();
    if (!tr) return;
    this.audT0 = t;
    this.aud.src = mediaUrl(`/api/torrents/${this.tid}/audio/${this.file}?t=${t.toFixed(3)}&track=${tr.id}`);
    this.aud.playbackRate = 1;
    this.applyVolume();
    if (!this.video.paused) this.aud.play().catch(() => {});
  }
  stopAudio() {
    this.aud.pause();
    this.aud.removeAttribute("src");
    this.aud.load();
  }

  gate(on) {
    this.gating = on;
    if (on) this.video.pause();
    else this.ungatedAt = performance.now();
    this.renderPlay();
    this.renderBuffering();
  }

  togglePlay() {
    if (this.gating && this.wantPlay) { this.wantPlay = false; this.gate(false); return; }
    if (this.video.paused) { this.wantPlay = true; this.gate(true); this.tick(); }
    else { this.wantPlay = false; this.video.pause(); }
  }

  async tick() {
    const gen = this.generation;
    if (this.inFlight === gen || !this.alive) return;
    this.inFlight = gen;
    const t = this.pendingTime ?? this.time();
    const d = this.dur();
    const q = new URLSearchParams({ t: t.toFixed(2), stalls: this.stalls });
    if (isFinite(d)) q.set("dur", d.toFixed(2));
    const br = this.bitrate();
    if (br) q.set("br", br.toFixed(0));
    let rep;

    try {
      rep = await api(this.base + "/buffer/" + this.file + "?" + q);
    } catch {
      if (gen === this.generation) {
        $("#speed").textContent = tr("Engine offline");
        this.offline = true;
        this.renderBuffering();
      }
      return;
    } finally {
      if (this.inFlight === gen) this.inFlight = null;
    }
    // Reports requested before a seek must never release the new gate.
    if (gen !== this.generation || !this.alive) return;
    this.offline = false;
    this.lastRep = rep;
    const downloaded = rep.complete && rep.map?.every(n => n === 255);
    $("#speed").textContent = downloaded ? tr("Downloaded") : "↓ " + fmtSpeed(rep.rate / 1048576);
    this.renderHave(rep.map);
    if (this.gating) {
      const audioReady = this.mode !== "compat" || this.aud.readyState >= 2 || this.aud.error;
      if (rep.ready && this.video.readyState >= 1 && audioReady && this.pendingTime == null) this.release();
    } else if (this.wantPlay && !this.video.paused && !rep.complete && rep.ahead_secs < 1.5
        && this.browserAhead() < 3 && performance.now() - this.ungatedAt > 2500) {
      this.stalls++;
      this.gate(true);
    }
    this.renderBuffering();
  }

  release() {
    this.gate(false);
    if (this.wantPlay) this.video.play().catch(e => {
      if (e.name !== "AbortError" && !this.video.error) toast({title:tr("Press Space to start playback.")});
    });
  }

  browserAhead() {
    const v = this.video, t = v.currentTime;
    for (let i = 0; i < v.buffered.length; i++) {
      if (v.buffered.start(i) <= t + 0.25 && v.buffered.end(i) > t) return v.buffered.end(i) - t;
    }
    return 0;
  }

  renderBuffering() {
    const el = this.bufEl;
    if (!this.gating) { el.hidden = true; return; }
    const r = this.lastRep;
    let text = tr("Buffering…");
    if (r) {
      const percent = r.ready ? 100 : Math.floor(pct(r.ahead_secs, Math.max(0.1, r.need_secs)));
      text = "Buffering " + percent + "%";
      if (r.eta_secs > 2) text += " · ~" + fmtDur(r.eta_secs);
      text += " · " + fmtSpeed(r.rate / 1048576) + " · " + r.peers + (r.peers === 1 ? tr(" peer") : tr(" peers"));
      if (r.ratio < 1 && !r.complete) text += tr("\nDownloading slower than the video’s bit rate. Buffer enlarged.");
    }
    $("span", el).textContent = this.offline ? tr("Engine unavailable. Retrying…") : text;
    el.hidden = false;
  }

  renderHave(map) {
    if (!map?.length) return;
    const n = map.length;
    const stops = [];
    for (let i = 0; i < n; i++) {
      const c = `color-mix(in srgb, var(--text) ${Math.round((map[i] / 255) * 48)}%, transparent)`;
      stops.push(`${c} ${(i / n) * 100}%`, `${c} ${((i + 1) / n) * 100}%`);
    }
    $("[data-have]", this.root).style.cssText = `width:100%;background:linear-gradient(90deg,${stops.join(",")})`;
  }

  renderTime() {
    const t = this.pendingTime ?? this.time(), d = this.dur();
    const second = Math.floor(t);
    if (this.lastSecond !== second || d !== this.lastDuration) {
      this.lastSecond = second;
      this.lastDuration = d;
      $("[data-time]", this.root).textContent = `${fmtClock(t)} / ${isFinite(d) ? fmtClock(d) : "–:––"}`;
      const p = isFinite(d) && d > 0 ? pct(t, d) : 0;
      const slider = $("[data-seek]", this.root);
      slider.setAttribute("aria-valuenow", Math.round(p));
      slider.setAttribute("aria-valuetext", fmtClock(t));
    }
    const p = isFinite(d) && d > 0 ? pct(t, d) : 0;
    $("[data-played]", this.root).style.width = `${p}%`;
    $("[data-knob]", this.root).style.left = `${p}%`;
  }

  renderPlay() {
    const playing = !this.video.paused || (this.gating && this.wantPlay);
    const b = $('[data-c="play"]', this.root);
    b.innerHTML = icon(playing ? "pause" : "play", "ico-sm");
    b.dataset.label = playing ? "Pause (Space)" : "Play (Space)";
    b.setAttribute("aria-label", tr(b.dataset.label));
    b.title = tr(b.dataset.label);
  }

  frame = () => {
    if (!this.alive) return;
    if (this.started) {
      if (!this.root.hasAttribute("data-idle")) this.renderTime();
      this.renderSub();
      this.syncAudio();
    }
    this.raf = requestAnimationFrame(this.frame);
  };

  syncAudio() {
    if (this.mode !== "compat" || this.video.paused || this.aud.paused || this.aud.readyState < 2) return;
    const drift = this.audT0 + this.aud.currentTime - this.video.currentTime;
    if (Math.abs(drift) > 0.35) { this.startAudio(this.video.currentTime); return; }
    const rate = Math.abs(drift) < 0.012 ? 1 : clamp(1 - drift * 0.8, 0.95, 1.05);
    if (Math.abs(this.aud.playbackRate - rate) > 0.002) this.aud.playbackRate = rate;
  }

  renderSub() {
    if (!this.cues.length) { if (!this.subEl.hidden) this.subEl.hidden = true; return; }
    const t = this.time() - this.subDelay;
    let lo = 0, hi = this.cues.length - 1, cue = null;
    while (lo <= hi) {
      const mid = (lo + hi) >> 1;
      const c = this.cues[mid];
      if (t < c.s) hi = mid - 1; else if (t > c.e) lo = mid + 1; else { cue = c; break; }
    }
    const text = cue ? cue.text : "";
    if (this.subEl._t !== text || (text && this.subEl.hidden)) {
      this.subEl._t = text;
      this.subEl.textContent = text;
      this.subEl.hidden = !text;
    }
  }

  subtitles() { return this.torrent.files.filter(f => f.kind === "subtitle"); }

  async setSubtitleFile(idx, remember = true) {
    const request = ++this.subRequest;
    const key = "subtitle:" + this.series;
    if (idx == null) {
      this.cues = [];
      this.subFile = null;
      if (remember) storage.set(key, "off");
      return;
    }
    const sub = this.subtitles().find(f => f.idx === idx);
    if (!sub) return;
    try {
      const text = await api(this.base + "/subtitle/" + idx, {timeout: 90000});
      if (request !== this.subRequest) return;
      this.useCues(text, idx);
      if (remember) storage.set(key, lang(sub.path));
      toast({title: tr("Subtitles loaded"), desc: sub.name, id: "sub", timeout: 2000});
    } catch {
      if (request === this.subRequest) toast({kind:"error", title:tr("Could not load subtitles"), desc:sub.name});
    }
  }

  useCues(text, idx) {
    const cues = parseVtt(text);
    if (!cues.length) throw new Error(tr("No subtitles"));
    this.cues = cues;
    this.subFile = idx;
    this.subEl._t = null;
  }

  async loadLocalSubtitle(file) {
    if (!file) return;
    const request = ++this.subRequest;
    try {
      if (!/\.(srt|ass|ssa|vtt)$/i.test(file.name) || file.size > 20 * 1024 * 1024) throw new Error();
      const text = await api("/api/subtitle/convert?name=" + encodeURIComponent(file.name), {body:file, raw:true});
      if (request !== this.subRequest) return;
      this.useCues(text, -1);
      this.localSubName = file.name;
      toast({kind:"success", title:tr("Subtitles loaded"), desc:file.name, timeout:2500});
    } catch {
      toast({kind:"error", title:tr("Could not read subtitles"), desc:tr("Choose an SRT, VTT, ASS or SSA file up to 20 MB.")});
    }
  }

  autoSubtitle() {
    if (pendingSubtitle > 0) return this.setSubtitleFile(pendingSubtitle - 1);
    const preferred = storage.get("subtitle:" + this.series);
    if (preferred === "off") return;
    const ep = episode(this.item.name);
    const subs = this.subtitles().filter(f => !ep || !episode(f.path) || episode(f.path) === ep);
    subs.sort((a, b) => Number(!!episode(b.path)) - Number(!!episode(a.path)));
    for (const code of [preferred, lang(STATE.language || "tr"), lang(language.split("-")[0])]) {
      const sub = code && subs.find(f => lang(f.path) === code || f.path.toLowerCase().split(/[^a-z]+/).includes(code));
      if (sub) return this.setSubtitleFile(sub.idx, false);
    }
  }

  subsMenu(anchor) {
    const subs = (this.torrent?.files || []).filter((f) => f.kind === "subtitle");
    const scale = storage.get("sub-scale", 1);
    openMenu(anchor, [
      { label: tr("Subtitles"), heading: true },
      { label: tr("Off"), checked: !this.cues.length, onSelect: () => this.setSubtitleFile(null) },
      ...subs.map((f) => ({ label: f.name, checked: this.subFile === f.idx, onSelect: () => this.setSubtitleFile(f.idx) })),
      ...(this.subFile === -1 ? [{ label: this.localSubName, checked: true }] : []),
      { label: tr("Load from computer…"), icon: "upload", onSelect: () => $("#sub-input").click() },
      "-",
      { label: tr("Delay {} s").replace("{}", (this.subDelay > 0 ? "+" : "") + this.subDelay.toFixed(2)), heading: true },
      { label: tr("Show 0.25 s earlier"), icon: "back10", keepOpen: true, onSelect: () => { this.subDelay -= 0.25; this.subsMenu(anchor); } },
      { label: tr("Show 0.25 s later"), icon: "fwd10", keepOpen: true, onSelect: () => { this.subDelay += 0.25; this.subsMenu(anchor); } },
      "-",
      { label: tr("Size"), heading: true },
      ...[[0.8, tr("Small")], [1, tr("Medium")], [1.3, tr("Large")]].map(([v, l]) => ({ label: l, checked: scale === v, onSelect: () => { storage.set("sub-scale", v); this.root.style.setProperty("--sub-scale", v); } })),
    ], { up: true });
  }

  moreMenu(anchor) {
    const tracks = this.probe?.audio || [];
    const ps = STATE?.players || [];
    const cur = this.audioTrack();
    openMenu(anchor, [
      { label: tr("Audio track"), heading: true },
      ...(tracks.length ? tracks.map((a, i) => ({
        label: [a.lang?.toUpperCase(), a.title, codecLabel(a)].filter(Boolean).join(" · ") || tr("Track {}").replace("{}", i + 1),
        sub: audioSupported(a.codec) ? "" : this.rustCan(a) ? "Rust" : "External",
        checked: this.audio === i,
        onSelect: () => this.selectAudio(i),
      })) : [{ label: this.probeFailed ? tr("Track information unavailable") : this.probe ? tr("No audio tracks") : tr("Reading tracks…"), disabled: true }]),
      "-",
      { label: tr("Audio engine"), heading: true },
      { label: tr("Browser (default track)"), checked: this.mode === "direct", disabled: cur && (!audioSupported(cur.codec) || this.audio !== Math.max(0, tracks.findIndex(a => a.default))), onSelect: () => this.setMode("direct") },
      { label: tr("Rust decoder (24-bit PCM)"), checked: this.mode === "compat", disabled: !this.rustCan(cur), onSelect: () => this.setMode("compat") },
      "-",
      { label: tr("Open in"), heading: true },
      ...(ps.length ? ps.map((p) => ({ label: p.name, icon: "external", onSelect: () => this.openExternal(p.id) })) : [{ label: tr("No external players found"), disabled: true }]),
      { label: tr("Audio passthrough to receiver (mpv)"), checked: STATE.passthrough, onSelect: async () => {
        try {
          const result = await api("/player/passthrough", {body: !STATE.passthrough});
          STATE.passthrough = result.passthrough;
        } catch { toast({title:tr("Could not change audio passthrough")}); }
      }},
      "-",
      { label: tr("Copy stream link"), onSelect: async () => {
        try {
          await navigator.clipboard.writeText(STATE.link);
          toast({title:tr("Stream link copied"), desc:tr("Use it on this PC while the engine is running.")});
        } catch { toast({title:tr("Could not copy the stream link")}); }
      }},
      { label: tr("Show in folder"), onSelect: () => api("/player/" + this.tid + "/open-folder/" + this.file, {body:{}})
        .catch(() => toast({title:tr("Could not open the download folder")})) },
    ], { up: true });
  }

  selectAudio(i, remember = true) {
    const tracks = this.probe?.audio || [];
    const a = tracks[i];
    const def = Math.max(0, tracks.findIndex((x) => x.default));
    const browserOk = i === def && audioSupported(a.codec);
    if (!browserOk && !this.rustCan(a)) {
      return toast({ kind: "warning", title: tr("This track needs an external player"), desc: `${codecLabel(a)}` });
    }
    if (remember && a.lang) storage.set("audio:" + this.series, lang(a.lang));
    this.audio = i;
    this.setMode(browserOk ? "direct" : "compat");
  }

  async openExternal(id) {
    try {
      await api("/player/" + this.tid + "/play-external/" + this.file, {body: {
        player: id, sub: this.subFile >= 0 ? this.subFile : null
      }});
      this.wantPlay = false;
      this.video.pause();
      this.gate(false);
      toast({title:tr("External player opened"), timeout:2500});
    } catch { toast({kind:"error", title:tr("Could not open the external player")}); }
  }

  toggleFullscreen() {
    const fs = document.body.toggleAttribute("data-full");
    native(fs ? "full" : "restore");
    $('[data-c="fs"]').innerHTML = icon(fs ? "minimize" : "maximize", "ico-sm");
  }

  showMsg(title, desc, alt, hevc) {
    this.hideMsg();
    const box = document.createElement("section");
    box.className = "player-msg";
    box.setAttribute("role", "alert");
    box.innerHTML = "<strong>" + esc(title) + "</strong><p>" + esc(desc) + "</p>";
    const add = (label, action) => {
      const b = document.createElement("button");
      b.textContent = label;
      b.onclick = action;
      box.appendChild(b);
    };
    if (hevc) add(tr("Get HEVC extensions"), () => native("store"));
    if (alt) add(tr("Try {}").replace("{}", () => alt.name), () => native("watch:" + (alt.idx + 1)));
    for (const p of STATE.players) add(tr("Open in {}").replace("{}", () => p.name), () => this.openExternal(p.id));
    add(tr("Dismiss"), () => this.hideMsg());
    this.root.appendChild(box);
  }

  hideMsg() { $(".player-msg")?.remove(); }

  applyVolume() {
    this.aud.volume = this.volume;
    this.aud.muted = this.muted;
    this.video.volume = this.volume;
    this.video.muted = this.muted || this.mode === "compat";
    this.renderVol();
  }
  setVolume(v) { this.volume = clamp(v, 0, 1); this.muted = this.volume === 0; storage.set("volume", this.volume); storage.set("muted", this.muted); this.applyVolume(); }
  toggleMute() { this.muted = !this.muted; storage.set("muted", this.muted); this.applyVolume(); }

  bind() {
    const v = this.video, root = this.root;

    v.addEventListener("play", () => this.renderPlay());
    v.addEventListener("playing", () => {
      this.hasPlayed = true;
      native("playing");
      this.wake();
      if (this.mode === "compat") this.aud.play().catch(() => {});
    });
    v.addEventListener("pause", () => {
      native("paused");
      this.renderPlay();
      this.aud.pause();
      this.wake();
      if (!this.gating && !this.closing) this.save();
    });
    v.addEventListener("waiting", () => {
      this.aud.pause();
      native("paused");
      if (!this.gating && this.wantPlay && !v.seeking && performance.now() - this.ungatedAt > 2500) {
        this.stalls++;
        this.gate(true);
      }
    });
    v.addEventListener("loadedmetadata", () => {
      const t = this.pendingTime;
      this.pendingTime = null;
      if (t) v.currentTime = t;
      this.renderTime();
    });
    v.addEventListener("ended", () => { this.wantPlay = false; this.save(); this.renderPlay(); });
    v.addEventListener("error", () => {
      native("paused");
      this.aud.pause();
      if (!this.probe || !this.probe.video || videoSupported(this.probe.video.codec)) this.unsupported(tr("The video stream could not be opened."));
    });
    this.aud.addEventListener("error", () => {
      if (this.mode === "compat" && this.aud.getAttribute("src")) toast({kind:"error", title:tr("Could not decode audio"), desc:tr("Try an external player.")});
    });
    root.style.setProperty("--sub-scale", storage.get("sub-scale", 1));

    root.addEventListener("click", (e) => {
      const anchor = e.target.closest("[data-c]");
      switch (anchor?.dataset.c) {
        case "play": return this.togglePlay();
        case "mute": return this.toggleMute();
        case "subs": return this.subsMenu(anchor);
        case "more": return this.moreMenu(anchor);
        case "fs": return this.toggleFullscreen();
        case "force": this.wantPlay = true; this.release(); return;
      }
      if (e.target.closest(".controls, .buffering, .player-msg")) return;
      if (e.target === v && e.detail === 1) {
        clearTimeout(this.clickTimer);
        this.clickTimer = setTimeout(() => this.togglePlay(), 220);
      }
    });
    root.addEventListener("dblclick", (e) => {
      if (e.target === v) { clearTimeout(this.clickTimer); this.toggleFullscreen(); }
    });
    $("[data-vol]", root).addEventListener("input", (e) => this.setVolume(+e.target.value));

    const seekEl = $("[data-seek]", root);
    const tAt = (x) => { const r = seekEl.getBoundingClientRect(); return clamp((x - r.left) / r.width, 0, 1) * (this.dur() || 0); };
    seekEl.addEventListener("pointermove", (e) => {
      const tip = $("[data-tip]", root);
      const r = seekEl.getBoundingClientRect();
      tip.style.left = `${clamp(e.clientX - r.left, 48, r.width - 48)}px`;
      tip.textContent = fmtClock(tAt(e.clientX));
    });
    seekEl.addEventListener("pointerdown", (e) => { if (isFinite(this.dur())) this.seek(tAt(e.clientX)); });

    let idleTimer;
    this.wake = () => {
      delete root.dataset.idle;
      clearTimeout(idleTimer);
      idleTimer = setTimeout(() => { if (!v.paused && !openMenuEl && !root.querySelector(":focus-visible")) root.dataset.idle = ""; }, 2500);
    };

    root.addEventListener("focusin", this.wake);
    root.addEventListener("pointermove", this.wake);
  }

  renderVol() {
    const off = this.muted || this.volume === 0;
    const b = $('[data-c="mute"]', this.root);
    if (b) b.innerHTML = icon(off ? "mute" : "volume", "ico-sm");
    const r = $("[data-vol]", this.root);
    if (r) { r.value = off ? 0 : this.volume; r.style.setProperty("--v", `${(off ? 0 : this.volume) * 100}%`); }
  }

}

function parseVtt(text) {
  const cues = [];
  const toSec = (s) => {
    const p = s.trim().replace(",", ".").split(":");
    return p.length === 3 ? +p[0] * 3600 + +p[1] * 60 + parseFloat(p[2]) : +p[0] * 60 + parseFloat(p[1]);
  };
  for (const block of text.replace(/\r/g, "").split(/\n{2,}/)) {
    const lines = block.split("\n");
    const i = lines.findIndex((l) => l.includes("-->"));
    if (i < 0) continue;
    const [a, b] = lines[i].split("-->");
    const s = toSec(a), e = toSec(b.trim().split(/\s+/)[0]);
    const body = lines.slice(i + 1).join("\n").replace(/<[^>]+>/g, "").trim();
    if (body && isFinite(s) && isFinite(e)) cues.push({ s, e, text: body });
  }
  return cues.sort((x, y) => x.s - y.s);
}

document.addEventListener("keydown", e => {
  if (!player || e.ctrlKey || e.metaKey || e.altKey) return;
  player.wake();
  if (e.key === "Escape") {
    if (document.body.hasAttribute("data-full")) player.toggleFullscreen();
    else if (openMenuEl) closeMenu();
    else player.hideMsg();
    return;
  }
  if (openMenuEl || e.target.matches("input") && e.key.startsWith("Arrow")) return;
  if (e.key === " " && e.target.matches("button:focus-visible")) return;
  const k = e.key.toLowerCase();
  const map = {
    " ": () => player.togglePlay(), k: () => player.togglePlay(),
    arrowleft: () => player.seek(player.time() - 10), j: () => player.seek(player.time() - 10),
    arrowright: () => player.seek(player.time() + 10), l: () => player.seek(player.time() + 10),
    arrowup: () => player.setVolume(player.volume + 0.05),
    arrowdown: () => player.setVolume(player.volume - 0.05),
    f: () => player.toggleFullscreen(), m: () => player.toggleMute(),
    c: () => {
      const subs = (player.torrent?.files || []).filter((f) => f.kind === "subtitle");
      const i = subs.findIndex((f) => f.idx === player.subFile);
      const next = subs[i + 1];
      player.setSubtitleFile(next ? next.idx : null);
      if (!next) toast({title:tr("Subtitles off"), id:"sub", timeout:1800});
    },
  };
  if (Object.hasOwn(map, k)) { e.preventDefault(); map[k](); }
});

function setupWindow() {
  hydrateIcons();
  for (const b of $$("header button")) b.onclick = () => {
    if (b.dataset.win === "close") window.finish();
    else native(b.dataset.win);
  };
  $("header").onmousedown = e => {
    if (e.button === 0 && !e.target.closest("button")) native(e.detail === 2 ? "max" : "drag");
  };
  for (const dir of ["n","s","e","w","ne","nw","se","sw"]) {
    const edge = document.createElement("div");
    edge.className = "edge " + dir;
    edge.style.cursor = dir + "-resize";
    edge.onpointerdown = () => native("resize:" + dir);
    document.body.appendChild(edge);
  }
  document.addEventListener("dragover", e => e.preventDefault());
  document.addEventListener("drop", e => {
    e.preventDefault();
    player?.loadLocalSubtitle(e.dataTransfer.files[0]);
  });
  $("#sub-input").onchange = e => {
    player?.loadLocalSubtitle(e.target.files[0]);
    e.target.value = "";
  };
  window.addEventListener("resize", closeMenu);
}

window.useSubtitle = number => {
  pendingSubtitle = number;
  if (player) player.setSubtitleFile(number - 1);
};

window.finish = async () => {
  if (player) {
    player.closing = true;
    player.video.pause();
    clearInterval(player.positionTimer);
    await Promise.race([Promise.all([player.save(), writes]), new Promise(resolve => setTimeout(resolve, 1000))]);
  }
  native("close");
};

async function openPlayer() {
  const status = $("#status");
  status.textContent = tr("Opening video…");
  try {
    STATE = await api("/player/session/" + encodeURIComponent(gid) + "/" + fileNumber, {body:{}, timeout:90000});
    if (STATE.player && STATE.player !== "built-in") {
      try {
        await api("/player/" + STATE.torrent.id + "/play-external/" + STATE.file, {body: {
          player: STATE.player, sub: pendingSubtitle > 0 ? pendingSubtitle - 1 : null
        }});
        native("close");
        return;
      } catch {
        toast({title:tr("Preferred player unavailable"), desc:tr("Using the built-in player.")});
      }
    }
    status.hidden = true;
    player = new Player($("main"), STATE.torrent.id);
    player.load();
  } catch (e) {
    status.hidden = false;
    status.textContent = e instanceof TypeError ? tr("Engine unavailable. Check the download and try again.") : e.message;
    const retry = document.createElement("button");
    retry.textContent = tr("Retry");
    retry.className = "primary";
    retry.onclick = openPlayer;
    status.appendChild(retry);
  }
  for (const b of $$("button[aria-label]")) b.title = b.getAttribute("aria-label");
}

refreshLabels();
setupWindow();
const initialLook = updateLook();
openPlayer();
