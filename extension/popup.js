const DEFAULTS = { enabled: true, minMb: 1, excluded: [] };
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
  $("minMb").value = s.minMb;
  $("excluded").value = s.excluded.join("\n");
});

$("enabled").addEventListener("change", (e) => chrome.storage.sync.set({ enabled: e.target.checked }));
$("minMb").addEventListener("change", (e) => chrome.storage.sync.set({ minMb: Math.max(0, Number(e.target.value) || 0) }));
$("excluded").addEventListener("change", (e) =>
  chrome.storage.sync.set({ excluded: e.target.value.split(/\r?\n/).map((l) => l.trim()).filter(Boolean) })
);

// The last decisions (background.js keeps them): what was taken, and which rule left a download to the browser.
chrome.storage.local.get({ log: [] }).then(({ log }) => {
  const box = $("log");
  if (!log.length) {
    box.textContent = t("nothingYet", undefined, "Nothing yet.");
    return;
  }
  for (const e of log) {
    const row = document.createElement("div");
    if (e.taken === true || (e.taken === undefined && String(e.what).startsWith("taken"))) row.className = "taken";
    row.title = `${e.name}\n${e.site}\n${e.what}\n${new Date(e.at).toLocaleString()}`;
    row.append(`${e.name} `);
    const what = document.createElement("span");
    what.textContent = e.what;
    row.append(what);
    box.append(row);
  }
});

chrome.runtime.sendMessage({ ping: true }).then((r) => {
  const el = $("state");
  if (r && r.ok) {
    el.textContent = r.version
      ? t("stateConnectedVersion", [r.version], `Connected · HyperDownload ${r.version}`)
      : t("stateConnected", undefined, "Connected · HyperDownload");
    el.className = "state ok";
  } else {
    el.textContent = t("stateNotConnected", undefined, "Not connected: install HyperDownload in rustyfiles (Settings › Add-ons)");
    el.className = "state bad";
  }
});
