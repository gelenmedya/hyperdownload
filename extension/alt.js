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
