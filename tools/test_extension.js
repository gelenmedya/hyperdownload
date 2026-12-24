// Runs extension/background.js against a made-up browser and checks what happens to a download:
//     node tools/test_extension.js
//
// A browser's two events for one download (it exists: onCreated; its name is known: onDeterminingFilename) do not come in a fixed
// order relative to the extension's own waits, so each case is run with the hold fast and with the hold slow.

const fs = require("fs");
const path = require("path");
const vm = require("vm");

const source = fs.readFileSync(path.join(__dirname, "..", "extension", "background.js"), "utf8");

function browser({ holdDelay, hostAnswers, stored }) {
  const state = new Map(); // id -> "in_progress" | "paused" | "cancelled"
  const erased = new Set();
  const listeners = { created: [], determining: [], message: [] };
  const local = { log: [] };
  let gets = 0;
  const later = (ms, value) => new Promise((r) => setTimeout(() => r(value), ms));
  const chrome = {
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

async function run(name, { holdDelay, item, hostAnswers = () => ({ ok: true }), stored = {}, picked }, expect) {
  const b = browser({ holdDelay, hostAnswers, stored });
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
  const got = { state: b.state.get(item.id), said: (b.local.log[0] || {}).what, suggested, invalidSuggest };
  const wantSuggest = expect.state === "cancelled" ? 0 : 1;
  const ok =
    got.state === expect.state &&
    !got.invalidSuggest &&
    got.suggested === wantSuggest &&
    (expect.said === undefined || String(got.said).startsWith(expect.said));
  console.log(`${ok ? "ok  " : "FAIL"} ${name}: ${got.state}, "${got.said}"${got.invalidSuggest ? " (suggest after erase!)" : ""}`);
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
  let failed = results.filter((r) => !r).length;
  // issue 9: a taken file says OK on the badge, one hyperdownload refused says !
  const badged = BADGES.has("OK") && BADGES.has("!");
  console.log(`${badged ? "ok  " : "FAIL"} the badge says OK for a taken file and ! for a refused one: ${[...BADGES].join(" ")}`);
  if (!badged) failed++;
  console.log(failed ? `${failed} of ${results.length} failed` : `all ${results.length} passed`);
  process.exit(failed ? 1 : 0);
})();
