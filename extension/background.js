// hyperdownload's browser extension: a download the browser starts is handed to hyperdownload (the download manager of
// rustyfiles) through native messaging, with what the server may need to give it (the page it came from, the site's cookies, the
// browser's user agent, and the address the browser's own download had reached after redirects).
//
// THE BROWSER'S DOWNLOAD IS HELD, NOT CANCELLED, WHILE IT IS DECIDED. It is paused the moment it exists (`onCreated`), and the
// decision waits for `onDeterminingFilename`, where its real name and size are known and before the browser asks "Save as". Taken by
// hyperdownload, it is cancelled and leaves the browser's list; left to the browser, it is resumed where it was. So a download is
// never asked for twice by the browser (a one-time link stays good), a small file cannot slip through by finishing first, and the
// "Save as" window does not come up behind hyperdownload. (The way Chromium allows it; learnt from how other download managers'
// extensions do it, written here anew.)
//
// Firefox runs the same code (tools/pack_extension.py --firefox makes its package). It has no onDeterminingFilename, so there the
// download is decided right after it is created, still held meanwhile; a file that finished before it could be held stays with
// the browser.
//
// A magnet link clicked on a page is no download of the browser's: alt.js sends it here when that is switched on in the popup.
//
// A right-click on a link, an image, a video or an audio file offers "Download with hyperdownload": the same hand-over as above, for
// an address the person picked by hand (the page it was on is its referrer, and the site's cookies go with it).
//
// The browser keeps the download when:
//   - the extension is switched off (its popup), or the site or the file's type is in the list left to the browser,
//   - it belongs to a private window and those are left to the browser (nothing is noted then),
//   - the link was clicked with Alt held (alt.js tells this script),
//   - the person right-clicked this very address and the download follows: "Save image as...", "Save link as..." and the like
//     (issue 12: the browser asks "Save as" for them, and a download taken here never gets that window),
//   - the file is known to be smaller than the size set in the popup,
//   - it is not http or https (blob:, data:, a file made by the page itself), or this extension started it,
//   - it answered a form that was posted (the server wants that form again, which hyperdownload cannot send),
//   - hyperdownload cannot be reached.

const HOST = "com.gelenmedya.hyperdownload";
const DEFAULTS = { enabled: true, contextMenu: true, magnets: false, skipPrivate: false, minMb: 1, skipExts: [], excluded: [] };
const t = (key, subs, fallback = "") => (chrome.i18n && chrome.i18n.getMessage(key, subs)) || fallback;

let altUntil = 0;
// addresses that answered a form post a moment ago (the downloads they bring stay with the browser)
const posted = new Map();
const POSTED_MS = 120000;

// How each download was decided, by its id. A download is held in onCreated and decided in onDeterminingFilename, and the two do
// not come in a fixed order: when the hold landed AFTER the download had been given back to the browser, it stayed paused for
// good, with nothing left to resume it (issue 1: a download that "just freezes").
const settled = new Map();
function settle(id, how) {
  settled.set(id, how);
  if (settled.size > 200) settled.delete(settled.keys().next().value);
}

// The last decisions, for the popup: whether a download was taken, or which rule left it to the browser (issue 1: "hyperdownload
// catches nothing", and no way to see why short of opening the service worker's console). Kept on this computer only.
const LOG_MAX = 20;
async function note(item, what, taken = false) {
  try {
    const { log } = await chrome.storage.local.get({ log: [] });
    const site = hostOf(item.finalUrl || item.url);
    const name = (item.filename || "").split(/[\\/]/).pop() || site || t("fallbackDownloadName", undefined, "download");
    log.unshift({ at: Date.now(), name, site, what, taken });
    await chrome.storage.local.set({ log: log.slice(0, LOG_MAX) });
  } catch {}
}

chrome.runtime.onMessage.addListener((msg, sender, reply) => {
  if (msg && msg.alt) altUntil = Date.now() + 3000;
  if (msg && msg.picked) rememberPicked(msg.picked);
  if (msg && msg.unpicked) rememberPicked([]);
  if (msg && msg.magnet) {
    takeMagnet(String(msg.magnet), sender.tab || {}).then((taken) => reply({ taken }), () => reply({ taken: false }));
    return true;
  }
  if (msg && msg.ping) {
    send({ type: "ping" }).then(reply);
    return true;
  }
  return false;
});

chrome.webRequest.onBeforeRequest.addListener(
  (d) => {
    if (d.method !== "POST") return;
    posted.set(d.url.split("#")[0], Date.now());
    if (posted.size > 64) posted.delete(posted.keys().next().value);
  },
  { urls: ["http://*/*", "https://*/*"], types: ["main_frame", "sub_frame"] }
);

// Issue 12: "Save image as..." / "Save link as..." made the browser ask "Save as", and with this extension on, no window came: the
// download was taken here (a picture of unknown size, or over the size set in the popup) and went to hyperdownload's folder.
// Chromium tells an extension nothing about it: the download's "ask where to save" flag (its target disposition) is not in the
// chrome.downloads API, and answering onDeterminingFilename with no suggestion leaves that flag alone (checked in
// download_target_determiner.cc: the prompt reason comes from the disposition before the extensions are asked, and an empty
// suggestion changes neither it nor the conflict action). So the best signal is the person's own right-click: alt.js sends the
// addresses under the pointer when the menu opens, and a download of one of them within a couple of minutes is left to the
// browser. The cost: choosing "Download with hyperdownload" never reaches here (no browser download), but a link right-clicked
// and then opened by another way within that time is also left to the browser; alt.js drops the note at the next left click.
// Kept in storage.session, as the worker may sleep while the menu is open.
const PICKED_MS = 120000;
let pickedMem = { urls: [], at: 0 };
async function rememberPicked(urls) {
  pickedMem = { urls: urls.filter((u) => typeof u === "string").slice(0, 4), at: Date.now() };
  try {
    if (chrome.storage.session) await chrome.storage.session.set({ picked: pickedMem });
  } catch {}
}
async function wasPicked(...urls) {
  let p = pickedMem;
  try {
    if (chrome.storage.session) p = (await chrome.storage.session.get({ picked: p })).picked || p;
  } catch {}
  if (!p.urls.length || Date.now() - p.at > PICKED_MS) return false;
  const hit = urls.some((u) => u && p.urls.includes(u.split("#")[0]));
  // one right-click, one download
  if (hit) rememberPicked([]);
  return hit;
}

function wasPosted(...urls) {
  return urls.some((u) => {
    const at = u && posted.get(u.split("#")[0]);
    return !!at && Date.now() - at < POSTED_MS;
  });
}

// Issue 25: repeated taps on the same download button sent the same link to hyperdownload again and again. A link taken a
// moment ago is not sent again, and the browser's extra download is cancelled like one taken. Kept in memory, as the window is
// shorter than the worker's idle life.
// shortcut: a deliberate second download of the same link within DUPLICATE_MS is dropped too; ask (or key on more) if wanted.
const DUPLICATE_MS = 10000;
let recent = [];
function reserve(...urls) {
  const now = Date.now();
  recent = recent.filter((r) => now - r.at < DUPLICATE_MS);
  const keys = urls.filter((u, i, a) => u && a.indexOf(u) === i);
  if (recent.some((r) => r.urls.some((u) => keys.includes(u)))) return null;
  const held = { urls: keys, at: now };
  recent.push(held);
  return held;
}
function release(held) {
  recent = recent.filter((r) => r !== held);
}

async function settings() {
  return Object.assign({}, DEFAULTS, await chrome.storage.sync.get(DEFAULTS));
}

function hostOf(url) {
  try {
    return new URL(url).hostname.toLowerCase();
  } catch {
    return "";
  }
}

// The type by the file's name, or by the address when the name has none.
function skippedType(item, list) {
  const type = (name) => (/\.([^./\\]+)$/.exec(name || "") || [])[1];
  let path = "";
  try {
    path = new URL(item.finalUrl || item.url).pathname;
  } catch {}
  const ext = (type(item.filename) || type(path) || "").toLowerCase();
  return !!ext && list.includes(ext);
}

function excludedHost(host, list) {
  return list.some((s) => {
    const d = String(s).trim().toLowerCase().replace(/^\*\./, "");
    return d && (host === d || host.endsWith("." + d));
  });
}

// The site's cookies for the address, from the store of the window the download belongs to (a private window's own). Chrome names
// the stores "0" (the normal windows) and "1", "2"... (private ones); Firefox "firefox-default", "firefox-private" and
// "firefox-container-N". A menu click in Firefox knows its tab's store, which covers containers too.
const DEFAULT_STORES = ["0", "firefox-default"];
function isPrivateStore(id) {
  return id === "firefox-private" || !(DEFAULT_STORES.includes(id) || String(id).startsWith("firefox-container"));
}

async function cookieHeader(url, incognito, storeId) {
  try {
    let id = storeId;
    if (!id) {
      const stores = await chrome.cookies.getAllCookieStores();
      const wanted = (s) => (incognito ? isPrivateStore(s.id) : DEFAULT_STORES.includes(s.id));
      const store = stores.find((s) => s.tabIds.length && wanted(s)) || stores.find(wanted);
      id = store && store.id;
    }
    const all = await chrome.cookies.getAll(id ? { url, storeId: id } : { url });
    return all.map((c) => `${c.name}=${c.value}`).join("; ");
  } catch {
    return "";
  }
}

function send(msg) {
  return new Promise((resolve) => {
    try {
      const extensionVersion = chrome.runtime.getManifest?.().version;
      chrome.runtime.sendNativeMessage(HOST, extensionVersion ? { ...msg, extensionVersion } : msg, (reply) => {
        if (chrome.runtime.lastError) resolve({ ok: false, error: chrome.runtime.lastError.message });
        else resolve(reply || { ok: false, error: t("errorNoAnswer", undefined, "no answer") });
      });
    } catch (e) {
      resolve({ ok: false, error: String(e) });
    }
  });
}

function eligible(item, s) {
  const url = item.finalUrl || item.url;
  return s.enabled && !(s.skipPrivate && item.incognito) && /^https?:/i.test(url) && item.byExtensionId !== chrome.runtime.id;
}

// Firefox has no onDeterminingFilename: the download is decided right after it is created, with it held meanwhile.
const HAS_DETERMINING = !!chrome.downloads.onDeterminingFilename;

// held the moment it exists
chrome.downloads.onCreated.addListener(async (item) => {
  if (!eligible(item, await settings())) return;
  try {
    await chrome.downloads.pause(item.id);
  } catch {
    // finished already, or not pausable: the decision below handles it
  }
  // decided for the browser while the hold was on its way: the hold just made is taken off again
  if (settled.get(item.id) === "browser") {
    try {
      await chrome.downloads.resume(item.id);
    } catch {}
  }
  if (HAS_DETERMINING) return;
  try {
    const [now] = await chrome.downloads.search({ id: item.id });
    // a small file can be finished before it was held: it stays with the browser
    if (now && now.state === "complete") return;
    await decide(Object.assign({}, item, now));
  } catch (e) {
    console.debug(`hyperdownload: ${e}`);
  }
});

async function decide(item) {
  const giveBack = async (why) => {
    console.debug(`hyperdownload: left to the browser (${why}): ${item.url}`);
    settle(item.id, "browser");
    // (a download that was never ours to take, as with the extension switched off, is not worth a line)
    if (why !== "not taken") note(item, t("logLeftToBrowser", [why], `left to the browser: ${why}`));
    try {
      await chrome.downloads.resume(item.id);
    } catch {}
  };
  const erase = async () => {
    try {
      await chrome.downloads.cancel(item.id);
      await chrome.downloads.erase({ id: item.id });
    } catch {}
  };
  const s = await settings();
  const url = item.url;
  const finalUrl = item.finalUrl || item.url;
  if (!eligible(item, s)) return giveBack("not taken");
  if (Date.now() < altUntil) {
    altUntil = 0;
    return giveBack(t("reasonAltHeld", undefined, "Alt was held"));
  }
  if (await wasPicked(url, finalUrl)) return giveBack(t("reasonSaveAs", undefined, "Save as picked"));
  if (excludedHost(hostOf(url), s.excluded) || excludedHost(hostOf(finalUrl), s.excluded)) return giveBack(t("reasonExcludedSite", undefined, "site left to the browser"));
  if (skippedType(item, s.skipExts)) return giveBack(t("reasonFileType", undefined, "file type left to the browser"));
  if (wasPosted(url, finalUrl)) return giveBack(t("reasonFormPost", undefined, "it answered a form"));
  const size = item.totalBytes > 0 ? item.totalBytes : item.fileSize;
  if (size > 0 && size < s.minMb * 1024 * 1024) return giveBack(t("reasonSmallFile", undefined, "small file"));
  const held = reserve(url, finalUrl);
  if (!held) {
    settle(item.id, "taken");
    note(item, t("logAlreadyDownloading", undefined, "already downloading (same link tapped again)"));
    badge(-1, "OK", "#1a7f37");
    return erase();
  }

  const name = (item.filename || "").split(/[\\/]/).pop();
  const reply = await send({
    type: "add",
    url,
    finalUrl: finalUrl !== url ? finalUrl : undefined,
    name: name || undefined,
    referer: item.referrer || undefined,
    cookie: (await cookieHeader(url, item.incognito)) || undefined,
    userAgent: navigator.userAgent,
    size: size > 0 ? size : undefined,
  });
  // (issue 9: "no feedback of any kind that the download actually started": the toolbar button's badge says it, as it does for
  // the right-click entry; a failure of hyperdownload's own shows too, the download then going on in the browser)
  if (!reply.ok) {
    release(held);
    badge(-1, "!", "#c42b1c");
    return giveBack(`hyperdownload: ${reply.error}`);
  }
  settle(item.id, "taken");
  note(item, t("logTaken", undefined, "taken by hyperdownload"), true);
  badge(-1, "OK", "#1a7f37");
  // hyperdownload has it: the browser's own copy goes
  await erase();
}

// the decision, before the browser settles the file's place ("Save as" waits for it: returning true holds it)
if (HAS_DETERMINING)
  chrome.downloads.onDeterminingFilename.addListener((item, suggest) => {
    decide(item)
      .catch((e) => console.debug(`hyperdownload: ${e}`))
      .finally(() => {
        // taken downloads are already cancelled and erased; calling suggest() afterwards triggers
        // "Unchecked runtime.lastError: Invalid download ID" in Chromium
        if (settled.get(item.id) === "taken") return;
        try {
          suggest();
        } catch {}
      });
    return true;
  });

// ---- the right-click menu: "Download with hyperdownload" on links, images, video and audio

const MENU_ID = "hyperdownload-download";

async function createMenu() {
  const { contextMenu } = await settings();
  try {
    chrome.contextMenus.removeAll(() => {
      void chrome.runtime.lastError;
      if (!contextMenu) return;
      chrome.contextMenus.create({ id: MENU_ID, title: t("contextMenuDownload", undefined, "Download with hyperdownload"), contexts: ["link", "image", "video", "audio"] }, () => void chrome.runtime.lastError);
    });
  } catch (e) {
    console.debug(`hyperdownload: no menu: ${e}`);
  }
}
chrome.runtime.onInstalled.addListener(createMenu);
chrome.runtime.onStartup.addListener(createMenu);
chrome.storage.onChanged.addListener((changes, area) => {
  if (area === "sync" && changes.contextMenu) createMenu();
});

// What the menu was opened on: a link wins (a picture that is a link goes by its link, as "Save link as" does); otherwise the
// picture, video or audio file itself.
function menuTarget(info) {
  const url = info.linkUrl || info.srcUrl || "";
  return /^(https?:|magnet:)/i.test(url) ? url : "";
}

// A magnet link clicked on a page. False: it is opened as it would be without the extension.
async function takeMagnet(url, tab) {
  const s = await settings();
  if (!/^magnet:\?/i.test(url) || !s.enabled || !s.magnets || (s.skipPrivate && tab.incognito) || excludedHost(hostOf(tab.url), s.excluded)) return false;
  const tabId = tab.id >= 0 ? tab.id : -1;
  const item = { url, filename: new URL(url).searchParams.get("dn") || "magnet" };
  const held = reserve(url);
  if (!held) {
    badge(tabId, "OK", "#1a7f37");
    return true;
  }
  // (the page it was on: rustyfiles can sort by site)
  const answer = await send({ type: "add", url, page: /^https?:/i.test(tab.url || "") ? tab.url : undefined });
  if (!answer.ok) release(held);
  note(item, answer.ok ? t("logTakenMagnet", undefined, "taken by hyperdownload (magnet link)") : t("logLeftToBrowser", [`hyperdownload: ${answer.error}`], `left to the browser: hyperdownload: ${answer.error}`), answer.ok);
  badge(tabId, answer.ok ? "OK" : "!", answer.ok ? "#1a7f37" : "#c42b1c");
  return !!answer.ok;
}

// The little badge on the toolbar button says how it went (no notification permission is needed for that).
function badge(tabId, text, color) {
  try {
    chrome.action.setBadgeBackgroundColor({ color });
    chrome.action.setBadgeText({ text, ...(tabId >= 0 ? { tabId } : {}) });
    setTimeout(() => chrome.action.setBadgeText({ text: "", ...(tabId >= 0 ? { tabId } : {}) }), 3000);
  } catch {}
}

chrome.contextMenus.onClicked.addListener(async (info, tab) => {
  if (info.menuItemId !== MENU_ID) return;
  const tabId = tab && tab.id >= 0 ? tab.id : -1;
  const url = menuTarget(info);
  if (!url) return badge(tabId, "!", "#c42b1c");
  const referer = info.frameUrl || info.pageUrl || (tab && tab.url) || "";
  const web = /^https?:/i.test(url);
  const held = reserve(url);
  if (!held) {
    note({ url }, t("logAlreadyDownloading", undefined, "already downloading (same link tapped again)"));
    return badge(tabId, "OK", "#1a7f37");
  }
  const reply = await send({
    type: "add",
    url,
    referer: web && /^https?:/i.test(referer) ? referer : undefined,
    page: !web && /^https?:/i.test(referer) ? referer : undefined,
    cookie: web ? (await cookieHeader(url, !!(tab && tab.incognito), tab && tab.cookieStoreId)) || undefined : undefined,
    userAgent: navigator.userAgent,
  });
  if (!reply.ok) {
    release(held);
    console.debug(`hyperdownload: ${reply.error}`);
  }
  note(
    { url },
    reply.ok
      ? t("logTakenFromMenu", undefined, "taken by hyperdownload (from the menu)")
      : t("logNotTakenFromMenu", [reply.error], `not taken from the menu: ${reply.error}`),
    reply.ok
  );
  badge(tabId, reply.ok ? "OK" : "!", reply.ok ? "#1a7f37" : "#c42b1c");
});
