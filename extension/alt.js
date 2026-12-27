// A link clicked with Alt held stays with the browser: the background script is told just before the download starts.
document.addEventListener(
  "mousedown",
  (e) => {
    if (e.altKey) chrome.runtime.sendMessage({ alt: true }).catch(() => {});
    // a left click after a right-click: the menu was left without a choice, the note of what was under it goes
    if (e.button === 0 && told) {
      told = false;
      chrome.runtime.sendMessage({ unpicked: true }).catch(() => {});
    }
  },
  true
);

// Issue 12: the addresses under the pointer when the browser's menu opens. A download of one of them that follows is the person's
// own "Save image as..." or "Save link as...", which the browser asks "Save as" for; the background script leaves it to the browser.
let told = false;
document.addEventListener(
  "contextmenu",
  (e) => {
    const t = e.target instanceof Element ? e.target : null;
    if (!t) return;
    const urls = [];
    const media = t.closest("img, video, audio, source");
    if (media) urls.push(media.currentSrc || media.src);
    const link = t.closest("a[href]");
    if (link) urls.push(link.href);
    const list = urls.filter((u) => /^https?:/i.test(u || "")).map((u) => u.split("#")[0]);
    told = list.length > 0;
    chrome.runtime.sendMessage({ picked: list }).catch(() => {});
  },
  true
);

// A magnet link clicked on the page goes to hyperdownload when that is switched on in the popup; otherwise, and whenever
// hyperdownload does not take it, to the program Windows opens magnet links with, as without the extension.
let magnets = false;
chrome.storage.sync.get({ magnets: false }).then((s) => (magnets = s.magnets), () => {});
chrome.storage.onChanged.addListener((changes, area) => {
  if (area === "sync" && changes.magnets) magnets = !!changes.magnets.newValue;
});
// (not in the capture phase: a page that does something of its own with the click keeps it)
document.addEventListener("click", (e) => {
  if (!magnets || !e.isTrusted || e.defaultPrevented || e.button !== 0 || e.altKey || e.ctrlKey || e.metaKey || e.shiftKey) return;
  const link = e.composedPath().find((n) => n instanceof Element && n.matches("a[href]"));
  if (!link || !/^magnet:\?/i.test(link.href)) return;
  e.preventDefault();
  // (a click made by a script is not trusted, so it does not come back here)
  const openAsBefore = () => link.click();
  try {
    chrome.runtime.sendMessage({ magnet: link.href }).then((r) => r && r.taken || openAsBefore(), openAsBefore);
  } catch {
    // the extension was updated or removed since the page was opened
    openAsBefore();
  }
});
