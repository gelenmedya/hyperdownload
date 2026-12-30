// Runs extension/background.js against a made-up browser and checks what happens to a download:
//     node tools/test_extension.js
//
// A browser's two events for one download (it exists: onCreated; its name is known: onDeterminingFilename) do not come in a fixed
// order relative to the extension's own waits, so each case is run with the hold fast and with the hold slow.

const fs = require("fs");
const path = require("path");
const vm = require("vm");

const extDir = path.join(__dirname, "..", "extension");
const source = fs.readFileSync(path.join(extDir, "background.js"), "utf8");

function makeI18n(locale) {
  if (!locale) return undefined;
  const catalog = JSON.parse(fs.readFileSync(path.join(extDir, "_locales", locale, "messages.json"), "utf8"));
  return {
    getUILanguage: () => locale,
    getMessage: (key, subs) => {
      const entry = catalog[key];
      if (!entry) return "";
      let msg = entry.message;
      const list = subs === undefined ? [] : Array.isArray(subs) ? subs : [subs];
      for (const [name, def] of Object.entries(entry.placeholders || {})) {
        const m = /^\$(\d+)$/.exec(def.content || "");
        const val = m ? String(list[Number(m[1]) - 1] ?? "") : String(def.content ?? "");
        msg = msg.replace(new RegExp(`\\$${name}\\$`, "gi"), () => val);
      }
      return msg;
    },
  };
}

function browser({ holdDelay, hostAnswers, stored, locale }) {
  const state = new Map(); // id -> "in_progress" | "paused" | "cancelled"
  const erased = new Set();
  const listeners = { created: [], determining: [], message: [] };
  const local = { log: [] };
  let gets = 0;
  const later = (ms, value) => new Promise((r) => setTimeout(() => r(value), ms));
  const chrome = {
    i18n: makeI18n(locale),
    runtime: {
      id: "this-extension",
      lastError: undefined,
      onMessage: { addListener: (f) => listeners.message.push(f) },
      onInstalled: { addListener() {} },
      onStartup: { addListener() {} },
      sendNativeMessage: (_host, msg, done) => setTimeout(() => done(hostAnswers(msg)), 5),
    },
    webRequest: { onBeforeRequest: { addListener() {} } },
    storage: {
      onChanged: { addListener() {} },
      // the first read (the hold's) may be slow, as a real one can be
      sync: { get: (d) => later(gets++ === 0 ? holdDelay : 1, Object.assign({}, d, stored)) },
      local: {
        get: (d) => later(1, Object.assign({}, d, JSON.parse(JSON.stringify(local)))),
        set: (v) => later(1, Object.assign(local, JSON.parse(JSON.stringify(v)))),
      },
    },
    cookies: { getAllCookieStores: async () => [{ id: "0", tabIds: [1] }], getAll: async () => [] },
    downloads: {
      onCreated: { addListener: (f) => listeners.created.push(f) },
      onDeterminingFilename: { addListener: (f) => listeners.determining.push(f) },
      pause: async (id) => {
        if (state.get(id) === "cancelled") throw new Error("gone");
        state.set(id, "paused");
      },
      resume: async (id) => {
        if (state.get(id) === "paused") state.set(id, "in_progress");
      },
      cancel: async (id) => state.set(id, "cancelled"),
      erase: async ({ id }) => erased.add(id),
      search: async ({ id }) => [{ id, state: state.get(id) }],
    },
    contextMenus: { removeAll() {}, create() {}, onClicked: { addListener() {} } },
    // (issue 9: what the toolbar badge said, for the check after the cases)
    action: { setBadgeBackgroundColor() {}, setBadgeText({ text }) { if (text) BADGES.add(text); } },
  };
  return { chrome, state, erased, listeners, local };
}

const BADGES = new Set();

async function run(name, { holdDelay, item, hostAnswers = () => ({ ok: true }), stored = {}, picked, locale }, expect) {
  const b = browser({ holdDelay, hostAnswers, stored, locale });
  const context = { chrome: b.chrome, console: { debug() {} }, navigator: { userAgent: "test" }, URL, setTimeout, Date, Map, Promise, Object, String, JSON };
  vm.createContext(context);
  vm.runInContext(source, context);
  b.state.set(item.id, "in_progress");
  // (issue 12: alt.js told the addresses under the pointer when the menu opened)
  if (picked) for (const f of b.listeners.message) f({ picked }, {}, () => {});
  let suggested = 0;
  let invalidSuggest = false;
  for (const f of b.listeners.created) f(item);
  for (const f of b.listeners.determining)
    f(item, () => {
      suggested++;
      if (b.erased.has(item.id)) invalidSuggest = true;
    });
  await new Promise((r) => setTimeout(r, 250));
  const entry = b.local.log[0] || {};
  const got = { state: b.state.get(item.id), said: entry.what, taken: entry.taken, suggested, invalidSuggest };
  const wantSuggest = expect.state === "cancelled" ? 0 : 1;
  const ok =
    got.state === expect.state &&
    !got.invalidSuggest &&
    got.suggested === wantSuggest &&
    (expect.said === undefined || String(got.said).startsWith(expect.said)) &&
    (expect.taken === undefined || got.taken === expect.taken);
  console.log(`${ok ? "ok  " : "FAIL"} ${name}: ${got.state}, "${got.said}"${got.invalidSuggest ? " (suggest after erase!)" : ""}`);
  return ok;
}

function checkLocales() {
  const manifest = JSON.parse(fs.readFileSync(path.join(extDir, "manifest.json"), "utf8"));
  const localesDir = path.join(extDir, "_locales");
  const locales = fs.readdirSync(localesDir).sort();
  const base = JSON.parse(fs.readFileSync(path.join(localesDir, manifest.default_locale, "messages.json"), "utf8"));
  const baseKeys = Object.keys(base).sort();
  const problems = [];

  for (const loc of locales) {
    const data = JSON.parse(fs.readFileSync(path.join(localesDir, loc, "messages.json"), "utf8"));
    const keys = Object.keys(data).sort();
    for (const k of baseKeys) if (!(k in data)) problems.push(`${loc}: missing key ${k}`);
    for (const k of keys) if (!(k in base)) problems.push(`${loc}: extra key ${k}`);
    for (const k of keys) {
      const entry = data[k];
      if (!entry || typeof entry.message !== "string" || !entry.message.trim()) problems.push(`${loc}.${k}: empty message`);
      const wantPh = Object.keys((base[k] && base[k].placeholders) || {}).sort();
      const gotPh = Object.keys((entry && entry.placeholders) || {}).sort();
      if (wantPh.join(",") !== gotPh.join(",")) problems.push(`${loc}.${k}: placeholder mismatch (${gotPh.join(",")} != ${wantPh.join(",")})`);
      for (const ph of gotPh) {
        if (!new RegExp(`\\$${ph}\\$`, "i").test(entry.message)) problems.push(`${loc}.${k}: unused placeholder $${ph}$`);
        const wantContent = base[k].placeholders[ph] && base[k].placeholders[ph].content;
        const gotContent = entry.placeholders[ph] && entry.placeholders[ph].content;
        if (gotContent !== wantContent) problems.push(`${loc}.${k}: placeholder ${ph} content mismatch (${gotContent} != ${wantContent})`);
      }
    }
  }

  // Every referenced key in manifest.json, popup.html, popup.js, and background.js must exist in the default locale.
  const used = new Set();
  for (const m of JSON.stringify(manifest).matchAll(/__MSG_([A-Za-z0-9_@]+)__/g)) used.add(m[1]);
  const popupHtml = fs.readFileSync(path.join(extDir, "popup.html"), "utf8");
  for (const m of popupHtml.matchAll(/data-i18n="([^"]+)"/g)) used.add(m[1]);
  for (const file of ["popup.js", "background.js"]) {
    const text = fs.readFileSync(path.join(extDir, file), "utf8");
    for (const m of text.matchAll(/\bt\("([^"]+)"/g)) used.add(m[1]);
  }
  for (const k of used) if (!(k in base)) problems.push(`missing key referenced in code: ${k}`);
  for (const k of baseKeys) if (!used.has(k)) problems.push(`unused locale key: ${k}`);

  const ok = problems.length === 0;
  console.log(`${ok ? "ok  " : "FAIL"} locales (${locales.join(", ")}, ${baseKeys.length} keys)${ok ? "" : ": " + problems.join("; ")}`);
  return ok;
}

async function runTaps(name, answer, expect, gap = 0) {
  let adds = 0;
  const b = browser({ holdDelay: 1, hostAnswers: (msg) => answer(++adds, msg) });
  const context = { chrome: b.chrome, console: { debug() {} }, navigator: { userAgent: "test" }, URL, setTimeout, Date, Map, Promise, Object, String, JSON };
  vm.createContext(context);
  vm.runInContext(source, context);
  const items = [1, 2].map((id) => ({ id, url: "https://example.com/tap.zip", finalUrl: "https://example.com/tap.zip", filename: "tap.zip", totalBytes: 50 << 20 }));
  for (const item of items) {
    if (gap) await new Promise((r) => setTimeout(r, gap));
    b.state.set(item.id, "in_progress");
    for (const f of b.listeners.created) f(item);
    for (const f of b.listeners.determining) f(item, () => {});
  }
  await new Promise((r) => setTimeout(r, 250));
  const got = { states: items.map((i) => b.state.get(i.id)), adds };
  const ok = expect(got);
  console.log(`${ok ? "ok  " : "FAIL"} ${name}: ${got.states.join()}, sent ${got.adds}`);
  return ok;
}

// A click on a link of a page (alt.js), with the background script behind it: what was sent, and whether the browser got the link.
async function runMagnet(name, { href = "magnet:?xt=urn:btih:abc&dn=Some%20film", stored = { magnets: true }, page = "https://example.com/list", answer = { ok: true }, click = {}, gone }, expect) {
  const sent = [];
  const b = browser({ holdDelay: 1, hostAnswers: (msg) => (sent.push(msg), answer), stored });
  const common = { console: { debug() {} }, navigator: { userAgent: "test" }, URL, setTimeout, Date, Map, Promise, Object, String, JSON };
  vm.runInContext(source, vm.createContext({ chrome: b.chrome, ...common }));
  class Element {}
  const on = {};
  let opened = 0;
  const link = Object.assign(new Element(), { href, matches: (q) => q === "a[href]", click: () => opened++ });
  const pageChrome = { ...b.chrome, runtime: { ...b.chrome.runtime, sendMessage: (msg) => {
    if (gone) throw new Error("Extension context invalidated.");
    return new Promise((done) => b.listeners.message.forEach((f) => f(msg, { tab: { id: 1, url: page } }, done)));
  } } };
  const document = { addEventListener: (type, f) => (on[type] = f) };
  vm.runInContext(fs.readFileSync(path.join(extDir, "alt.js"), "utf8"), vm.createContext({ chrome: pageChrome, document, Element, ...common }));
  await new Promise((r) => setTimeout(r, 20));
  let prevented = false;
  on.click({ isTrusted: true, button: 0, composedPath: () => [new Object(), link], preventDefault: () => (prevented = true), ...click });
  await new Promise((r) => setTimeout(r, 60));
  // (not prevented, the browser opens the link itself)
  const got = { sent: sent.map((m) => m.url), opened: prevented ? opened : 1, said: (b.local.log[0] || {}).name };
  const ok = got.sent.length === (expect.sent ?? 0) && got.opened === expect.opened && (!expect.said || got.said === expect.said);
  console.log(`${ok ? "ok  " : "FAIL"} ${name}: sent ${got.sent.length}, opened by the browser ${got.opened}`);
  return ok;
}

// The popup, on a page of made-up elements: what it shows of an answer of the program, and what its slow mode switch sends.
async function runPopup() {
  const make = () => ({
    children: [], on: {}, style: {}, dataset: {}, isConnected: false, textContent: "",
    addEventListener(type, f) { this.on[type] = f; },
    append(...c) { for (const x of c) { if (x && x.children) x.isConnected = true; this.children.push(x); } },
    remove() { this.isConnected = false; },
  });
  const ids = {};
  const sent = [];
  let turtle = { enabled: false, downloadLimit: 1 << 20 };
  let answer = { ok: true, running: true, active: 1, waiting: 0, pausedCount: 0, totalItems: 10, speed: 2 << 20, items: [
    { gid: "a", name: "film.mkv", status: "active", done: 50 << 20, total: 100 << 20, speed: 2 << 20, eta: 25, error: "" },
    { gid: "b", name: "old.zip", status: "error", done: 0, total: 0, speed: 0, eta: null, error: "HTTP 403" },
  ] };
  const chrome = browser({ holdDelay: 1, hostAnswers: () => ({}), stored: {} }).chrome;
  chrome.runtime.sendMessage = async () => ({ ok: true, version: "1" });
  chrome.runtime.connectNative = () => {
    let done;
    return {
      onMessage: { addListener: (f) => (done = f) }, onDisconnect: { addListener() {} },
      postMessage(msg) {
        sent.push(msg);
        if (msg.action === "setTurtle") turtle = { ...turtle, enabled: msg.enabled };
        setTimeout(() => done(msg.type === "status" ? { ...answer, turtle } : { ok: true }), 1);
      },
    };
  };
  const document = { documentElement: {}, hidden: false, querySelectorAll: () => [], createElement: make, getElementById: (id) => (ids[id] ||= make()) };
  vm.runInContext(fs.readFileSync(path.join(extDir, "popup.js"), "utf8"), vm.createContext({ chrome, document, console, setTimeout, setInterval() {}, Object, String, Math, Map, Promise, Date }));
  const settle = () => new Promise((r) => setTimeout(r, 40));
  await settle();
  const texts = (el) => el.children.map((c) => (c.children && c.children.length ? texts(c) : c.textContent)).flat().join("|");
  const list = ids.items.children.map(texts);
  const checks = {
    "shows the downloads": !ids.live.hidden && list[0] === "film.mkv|Pause|×||50.0 MB / 100.0 MB · 2.0 MB/s · 0:25" && list[1] === "old.zip|Retry|×||HTTP 403",
    "says how many more there are": ids.more.textContent === "and 8 more",
    "says what slow mode does": ids.slowLabel.textContent === "Slow mode (1.0 MB/s)" && ids.slow.checked === false,
  };
  ids.slow.on.change({ target: { checked: true } });
  await settle();
  const last = sent.filter((m) => m.type === "control").pop();
  checks["switches slow mode"] = last.action === "setTurtle" && last.enabled === true && ids.slow.checked === true;
  ids.items.children[1].children[0].children[2].on.click();
  await settle();
  const dismissed = sent.filter((m) => m.type === "control").pop();
  checks["takes a failed download off"] = dismissed.action === "dismiss" && dismissed.gid === "b";
  answer = { ok: true, running: false };
  ids.pauseAll.on.click();
  await settle();
  checks["hides itself when hyperdownload is not running"] = ids.live.hidden === true;
  return Object.entries(checks).map(([name, ok]) => (console.log(`${ok ? "ok  " : "FAIL"} the popup ${name}`), ok));
}

(async () => {
  const big = { id: 1, url: "https://example.com/big.zip", finalUrl: "https://example.com/big.zip", filename: "big.zip", totalBytes: 50 << 20 };
  const small = { id: 2, url: "https://example.com/small.txt", finalUrl: "https://example.com/small.txt", filename: "small.txt", totalBytes: 2000 };
  const results = [];
  for (const holdDelay of [1, 80]) {
    const speed = holdDelay === 1 ? "hold first" : "hold lands late";
    results.push(await run(`a big file is taken (${speed})`, { holdDelay, item: big }, { state: "cancelled", said: "taken by hyperdownload" }));
    // the case of issue 1: left to the browser, the download has to RUN there, whenever the hold lands
    results.push(await run(`a small file runs on in the browser (${speed})`, { holdDelay, item: small }, { state: "in_progress", said: "left to the browser: small file" }));
    results.push(
      await run(
        `a file hyperdownload refuses runs on in the browser (${speed})`,
        { holdDelay, item: big, hostAnswers: () => ({ ok: false, error: "not running" }) },
        { state: "in_progress", said: "left to the browser: hyperdownload: not running" }
      )
    );
    results.push(await run(`an excluded site's file runs on in the browser (${speed})`, { holdDelay, item: big, stored: { excluded: ["example.com"] } }, { state: "in_progress", said: "left to the browser: site left" }));
  }
  // issue 12: "Save image as..." on a big (or unsized) file keeps the browser's own Save window
  results.push(await run("a right-clicked address runs on in the browser", { holdDelay: 1, item: big, picked: [big.url] }, { state: "in_progress", said: "left to the browser: Save as" }));
  results.push(await run("another address is still taken after a right-click", { holdDelay: 1, item: big, picked: ["https://example.com/other.zip"] }, { state: "cancelled", said: "taken by hyperdownload" }));
  results.push(await run("switched off, nothing is held or noted", { holdDelay: 1, item: big, stored: { enabled: false } }, { state: "in_progress", said: "undefined" }));
  const secret = { ...big, incognito: true };
  results.push(await run("a private window's file is taken as before", { holdDelay: 1, item: secret }, { state: "cancelled", said: "taken by hyperdownload" }));
  results.push(await run("private windows left to the browser are not noted", { holdDelay: 1, item: secret, stored: { skipPrivate: true } }, { state: "in_progress", said: "undefined" }));
  results.push(await run("a file type of the list runs on in the browser", { holdDelay: 1, item: { ...big, filename: "C:\\dl.d\\Guide.PDF" }, stored: { skipExts: ["pdf"] } }, { state: "in_progress", said: "left to the browser: file type" }));
  results.push(await run("a file without a type goes by its address", { holdDelay: 1, item: { ...big, filename: "big" }, stored: { skipExts: ["zip"] } }, { state: "in_progress", said: "left to the browser: file type" }));
  results.push(await run("another file type is taken", { holdDelay: 1, item: big, stored: { skipExts: ["pdf"] } }, { state: "cancelled", said: "taken by hyperdownload" }));
  results.push(await runTaps("a repeated tap is not sent again", () => ({ ok: true }), (got) => got.states.join() === "cancelled,cancelled" && got.adds === 1));
  results.push(await runTaps("a failed tap can be tried again", (n) => (n === 1 ? { ok: false, error: "not running" } : { ok: true }), (got) => got.states.join() === "in_progress,cancelled" && got.adds === 2, 100));
  results.push(await runMagnet("a clicked magnet link is taken", {}, { sent: 1, opened: 0, said: "Some film" }));
  results.push(await runMagnet("a magnet link stays with the browser until that is switched on", { stored: {} }, { opened: 1 }));
  results.push(await runMagnet("a magnet link of an excluded site stays with the browser", { stored: { magnets: true, excluded: ["example.com"] } }, { opened: 1 }));
  results.push(await runMagnet("switched off, a magnet link stays with the browser", { stored: { magnets: true, enabled: false } }, { opened: 1 }));
  results.push(await runMagnet("a magnet link hyperdownload refuses is opened as before", { answer: { ok: false, error: "not running" } }, { sent: 1, opened: 1 }));
  results.push(await runMagnet("a magnet link on a page older than the extension is opened as before", { gone: true }, { opened: 1 }));
  results.push(await runMagnet("a magnet link clicked with Ctrl is left alone", { click: { ctrlKey: true } }, { opened: 1 }));
  results.push(await runMagnet("a click the page handled itself is left alone", { click: { defaultPrevented: true } }, { opened: 1 }));
  results.push(await runMagnet("an ordinary link is left alone", { href: "https://example.com/a.html" }, { opened: 1 }));
  results.push(...(await runPopup()));
  results.push(checkLocales());
  results.push(await run("Korean locale marks taken downloads", { holdDelay: 1, item: big, locale: "ko" }, { state: "cancelled", said: "hyperdownload로 받음", taken: true }));
  results.push(await run("Korean locale formats browser fallback reasons", { holdDelay: 1, item: small, locale: "ko" }, { state: "in_progress", said: "브라우저에 맡김: 작은 파일", taken: false }));
  results.push(await run("Simplified Chinese locale marks taken downloads", { holdDelay: 1, item: big, locale: "zh_CN" }, { state: "cancelled", said: "已接管", taken: true }));
  results.push(await run("Simplified Chinese locale formats browser fallback reasons", { holdDelay: 1, item: small, locale: "zh_CN" }, { state: "in_progress", said: "浏览器下载：文件较小", taken: false }));
  let failed = results.filter((r) => !r).length;
  // issue 9: a taken file says OK on the badge, one hyperdownload refused says !
  const badged = BADGES.has("OK") && BADGES.has("!");
  console.log(`${badged ? "ok  " : "FAIL"} the badge says OK for a taken file and ! for a refused one: ${[...BADGES].join(" ")}`);
  if (!badged) failed++;
  console.log(failed ? `${failed} of ${results.length} failed` : `all ${results.length} passed`);
  process.exit(failed ? 1 : 0);
})();
