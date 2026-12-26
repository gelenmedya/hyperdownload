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

(async () => {
  const big = { id: 1, url: "https://example.com/big.zip", finalUrl: "https://example.com/big.zip", filename: "big.zip", totalBytes: 50 << 20 };
  const small = { id: 2, url: "https://example.com/small.txt", finalUrl: "https://example.com/small.txt", filename: "small.txt", totalBytes: 2000 };
  const results = [];
  for (const field of ["url", "finalUrl", "referrer"]) {
    const item = { ...big, [field]: "https://takeout.google.com/download?id=1" };
    results.push(await run("Takeout stays in the browser via " + field, { holdDelay: 1, item }, { state: "in_progress", said: "undefined" }));
  }
  const other = { ...big, url: "https://takeout.google.com.example/big.zip" };
  results.push(await run("a similar hostname is still taken", { holdDelay: 1, item: other }, { state: "cancelled", said: "taken by hyperdownload" }));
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
  results.push(await runTaps("a repeated tap is not sent again", () => ({ ok: true }), (got) => got.states.join() === "cancelled,cancelled" && got.adds === 1));
  results.push(await runTaps("a failed tap can be tried again", (n) => (n === 1 ? { ok: false, error: "not running" } : { ok: true }), (got) => got.states.join() === "in_progress,cancelled" && got.adds === 2, 100));
  results.push(checkLocales());
  results.push(await run("Korean locale marks taken downloads", { holdDelay: 1, item: big, locale: "ko" }, { state: "cancelled", said: "hyperdownload로 받음", taken: true }));
  results.push(await run("Korean locale formats browser fallback reasons", { holdDelay: 1, item: small, locale: "ko" }, { state: "in_progress", said: "브라우저에 맡김: 작은 파일", taken: false }));
  let failed = results.filter((r) => !r).length;
  // issue 9: a taken file says OK on the badge, one hyperdownload refused says !
  const badged = BADGES.has("OK") && BADGES.has("!");
  console.log(`${badged ? "ok  " : "FAIL"} the badge says OK for a taken file and ! for a refused one: ${[...BADGES].join(" ")}`);
  if (!badged) failed++;
  console.log(failed ? `${failed} of ${results.length} failed` : `all ${results.length} passed`);
  process.exit(failed ? 1 : 0);
})();
