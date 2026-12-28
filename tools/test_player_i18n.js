// Run with: node tools/test_player_i18n.js
// Checks both languages without changing Windows or WebView language preferences.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");

const root = path.join(__dirname, "..");
const messages = JSON.parse(fs.readFileSync(path.join(root, "crates/hd-i18n/locales/ru.json"), "utf8"));
const source = fs.readFileSync(path.join(root, "crates/hd-window/player-web/app.js"), "utf8");
const helpers = source.slice(0, source.indexOf("const TOAST_ICON"));
const fields = text => [...text.matchAll(/\{([^{}]*)\}/g)].map(m => m[1]).sort();
for (const [english, russian] of Object.entries(messages)) {
  assert.ok(russian.trim(), `Empty translation: ${english}`);
  assert.deepEqual(fields(russian), fields(english), `Changed placeholders: ${english}`);
}

function player(language, catalog) {
  const context = vm.createContext({
    window: {HD_I18N: {language, messages: catalog}},
    document: {documentElement: {}}, location: {search: ""}, URLSearchParams, Intl,
  });
  return vm.runInContext(helpers + "\n({tr, tf, fmtBytes, fmtDur, fmtSpeed, language: document.documentElement.lang})", context);
}

const english = player("en", {});
assert.equal(english.language, "en");
assert.equal(english.tr("Subtitles"), "Subtitles");
assert.equal(english.fmtBytes(1048576), "1.0 MB");
assert.equal(english.fmtDur(65), "1 min");
assert.equal(english.tf("Track {index}", {index: 2}), "Track 2");

const russian = player("ru", messages);
assert.equal(russian.language, "ru");
assert.equal(russian.tr("Subtitles"), "Субтитры");
assert.equal(russian.tr("Play now"), "Воспроизвести сейчас");
assert.equal(russian.fmtBytes(1048576), "1,0 МБ");
assert.equal(russian.fmtDur(65), "1 мин");
assert.equal(russian.fmtSpeed(1), "1,0 МБ/с");
assert.equal(russian.tf("Track {index}", {index: 2}), "Дорожка 2");
assert.equal(russian.tr("Unknown future message"), "Unknown future message");
console.log("Player localization checks passed (English, Russian, placeholders, fallback).");
