const DEFAULTS = { enabled: true, contextMenu: true, magnets: false, skipPrivate: false, minMb: 1, skipExts: [], excluded: [] };
const $ = (id) => document.getElementById(id);
const t = (key, subs, fallback = "") => (chrome.i18n && chrome.i18n.getMessage(key, subs)) || fallback;

if (chrome.i18n && chrome.i18n.getUILanguage) {
  document.documentElement.lang = chrome.i18n.getUILanguage().replace(/_/g, "-");
}
for (const el of document.querySelectorAll("[data-i18n]")) {
  const text = t(el.dataset.i18n);
  if (text) el.textContent = text;
}

chrome.storage.sync.get(DEFAULTS).then((s) => {
  $("enabled").checked = s.enabled;
  $("contextMenu").checked = s.contextMenu;
  $("magnets").checked = s.magnets;
  $("skipPrivate").checked = s.skipPrivate;
  $("skipExts").value = s.skipExts.join(", ");
  $("minMb").value = s.minMb;
  $("excluded").value = s.excluded.join("\n");
});

$("enabled").addEventListener("change", (e) => chrome.storage.sync.set({ enabled: e.target.checked }));
for (const id of ["contextMenu", "magnets", "skipPrivate"]) {
  $(id).addEventListener("change", (e) => chrome.storage.sync.set({ [id]: e.target.checked }));
}
$("skipExts").addEventListener("change", (e) =>
  chrome.storage.sync.set({ skipExts: e.target.value.toLowerCase().split(/[\s,;]+/).map((x) => x.replace(/^[*.]+/, "")).filter(Boolean) })
);
$("minMb").addEventListener("change", (e) => chrome.storage.sync.set({ minMb: Math.max(0, Number(e.target.value) || 0) }));
const saveExcluded = () => chrome.storage.sync.set({ excluded: $("excluded").value.split(/\r?\n/).map((l) => l.trim()).filter(Boolean) });
$("excluded").addEventListener("change", saveExcluded);
$("excludeSite").addEventListener("click", async () => {
  const [tab] = await chrome.tabs.query({ active: true, currentWindow: true });
  const url = tab && /^https?:/i.test(tab.url || "") ? new URL(tab.url) : null;
  const sites = $("excluded").value.split(/\r?\n/).map((l) => l.trim()).filter(Boolean);
  if (!url || sites.includes(url.hostname)) return;
  $("excluded").value = [...sites, url.hostname].join("\n");
  saveExcluded();
});
$("clearLog").addEventListener("click", async () => {
  await chrome.storage.local.set({ log: [] });
  $("log").textContent = t("nothingYet", undefined, "Nothing yet.");
});

// The last decisions (background.js keeps them): what was taken, and which rule left a download to the browser.
chrome.storage.local.get({ log: [] }).then(({ log }) => {
  const box = $("log");
  if (!log.length) {
    box.textContent = t("nothingYet", undefined, "Nothing yet.");
    return;
  }
  for (const e of log) {
    const row = document.createElement("div");
    // Older versions saved the display name in the log. Keep file names and paths as they were.
    const message = String(e.what).replace(/(taken by |: )hyperdownload\b/gi, "$1hyperdownload");
    if (e.taken === true || (e.taken === undefined && message.startsWith("taken"))) row.className = "taken";
    row.title = `${e.name}\n${e.site}\n${message}\n${new Date(e.at).toLocaleString()}`;
    row.append(`${e.name} `);
    const what = document.createElement("span");
    what.textContent = message;
    row.append(what);
    box.append(row);
  }
});

chrome.runtime.sendMessage({ ping: true }).then((r) => {
  const el = $("state");
  if (r && r.ok) {
    el.textContent = r.version
      ? t("stateConnectedVersion", [r.version], `Connected · hyperdownload ${r.version}`)
      : t("stateConnected", undefined, "Connected · hyperdownload");
    el.className = "state ok";
  } else {
    el.textContent = t("stateNotConnected", undefined, "Not connected: install hyperdownload in rustyfiles (Settings › Add-ons)");
    el.className = "state bad";
  }
});

// ---- what is downloading now, and slow mode: asked for while the popup is open, over one connection to the program's native host
// (a single message would start a new process each time). The host answers in the order it is asked. It does not start hyperdownload.

const HOST = "com.gelenmedya.hyperdownload";
let port = null;
let asked = [];
function ask(msg) {
  return new Promise((resolve) => {
    if (!port) {
      const p = (port = chrome.runtime.connectNative(HOST));
      p.onMessage.addListener((r) => (asked.shift() || (() => {}))(r));
      p.onDisconnect.addListener(() => {
        const error = (chrome.runtime.lastError && chrome.runtime.lastError.message) || "";
        port = null;
        for (const done of asked.splice(0)) done({ ok: false, error });
      });
    }
    asked.push(resolve);
    port.postMessage(msg);
  });
}

function size(n) {
  if (n >= 1 << 30) return `${(n / (1 << 30)).toFixed(2)} GB`;
  if (n >= 1 << 20) return `${(n / (1 << 20)).toFixed(1)} MB`;
  return `${Math.round(n / 1024)} KB`;
}
function time(s) {
  const two = (n) => String(n).padStart(2, "0");
  return s >= 3600 ? `${Math.floor(s / 3600)}:${two(Math.floor((s % 3600) / 60))}:${two(s % 60)}` : `${Math.floor(s / 60)}:${two(s % 60)}`;
}

async function control(action, more) {
  const r = await ask({ type: "control", action, ...more });
  $("failed").hidden = !!r.ok;
  $("failed").textContent = r.ok ? "" : r.error || t("errorNoAnswer", undefined, "no answer");
  await refresh();
}

// A row stays the same element from one look to the next: a button that was replaced while it was pressed would not be clicked.
const rows = new Map();
function rowOf(gid) {
  if (rows.has(gid)) return rows.get(gid);
  const make = (tag, className = "") => Object.assign(document.createElement(tag), { className });
  const row = { box: make("div", "item"), name: make("span"), act: make("button"), dismiss: make("button"), fill: make("div"), info: make("small") };
  const [top, bar] = [make("div", "row"), make("div", "bar")];
  row.dismiss.textContent = "×";
  row.dismiss.title = t("dismiss", undefined, "Remove from the list");
  row.act.addEventListener("click", () => control(row.action, { gid }));
  row.dismiss.addEventListener("click", () => control("dismiss", { gid }));
  top.append(row.name, row.act, row.dismiss);
  bar.append(row.fill);
  row.box.append(top, bar, row.info);
  rows.set(gid, row);
  return row;
}

function show(r) {
  $("live").hidden = !(r.ok && r.running);
  if ($("live").hidden) return;
  const limit = r.turtle && r.turtle.downloadLimit;
  $("slow").checked = !!(r.turtle && r.turtle.enabled);
  $("slowLabel").textContent = limit ? t("slowModeLimit", [`${size(limit)}/s`], `Slow mode (${size(limit)}/s)`) : t("slowMode", undefined, "Slow mode");
  $("downloads").hidden = !r.items.length;
  $("summary").textContent = t("downloadsHeading", undefined, "Downloads") + (r.speed ? ` · ${size(r.speed)}/s` : "");
  $("open").hidden = !r.opens;
  $("pauseAll").hidden = !(r.active || r.waiting);
  $("resumeAll").hidden = !r.pausedCount;
  const more = r.totalItems - r.items.length;
  $("more").hidden = !more;
  $("more").textContent = t("moreDownloads", [String(more)], `and ${more} more`);
  for (const [gid, row] of rows) {
    if (r.items.some((i) => i.gid === gid)) continue;
    row.box.remove();
    rows.delete(gid);
  }
  for (const i of r.items) {
    const row = rowOf(i.gid);
    if (!row.box.isConnected) $("items").append(row.box);
    const failed = i.status === "error";
    row.box.className = failed ? "item failed" : "item";
    row.name.textContent = row.name.title = i.name;
    row.action = i.status === "active" || i.status === "waiting" ? "pause" : "resume";
    row.act.textContent = failed ? t("retry", undefined, "Retry") : row.action === "pause" ? t("pause", undefined, "Pause") : t("resume", undefined, "Resume");
    row.dismiss.hidden = !failed;
    row.fill.style.width = `${i.total ? Math.min(100, (100 * i.done) / i.total) : 0}%`;
    const state = failed ? i.error || t("statusFailed", undefined, "failed")
      : i.status === "paused" ? t("statusPaused", undefined, "paused")
      : i.status === "waiting" ? t("statusWaiting", undefined, "waiting")
      : [`${size(i.speed)}/s`, i.eta ? time(i.eta) : ""].filter(Boolean).join(" · ");
    row.info.textContent = row.info.title = [i.total ? `${size(i.done)} / ${size(i.total)}` : i.done ? size(i.done) : "", state].filter(Boolean).join(" · ");
  }
}

let looking = false;
async function refresh() {
  if (looking) return;
  looking = true;
  try {
    show(await ask({ type: "status" }));
  } finally {
    looking = false;
  }
}

$("slow").addEventListener("change", (e) => control("setTurtle", { enabled: e.target.checked }));
$("open").addEventListener("click", () => control("open"));
$("pauseAll").addEventListener("click", () => control("pauseAll"));
$("resumeAll").addEventListener("click", () => control("resumeAll"));
refresh();
setInterval(() => document.hidden || refresh(), 1500);
