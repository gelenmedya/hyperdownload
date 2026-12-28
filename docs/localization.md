# Interface localization

The desktop interface follows the user's OS display-language preferences automatically.
It uses Russian when Russian is the first supported preference, and English otherwise.
There is no language selector, saved interface-language setting, or language override.
Restart the application and its background engine after changing OS display languages.

On Windows, `hd-i18n` reads `GetUserPreferredUILanguages`, falling back to
`GetUserDefaultUILanguage`. Regional date/number settings and rustyfiles' theme file
do not override this choice. On other platforms it reads locale environment variables
(`LC_ALL`, `LC_MESSAGES`, `LANGUAGE`, `LANG`) and falls back to English.

The player receives the same language from the local engine through `/player/i18n.js`.
It does not choose a different language from WebView or browser preferences. That script
is served by the existing authenticated local player routes and complies with the
player's existing Content Security Policy.

The browser extension uses the browser's built-in `chrome.i18n` support. Its Russian
catalog is `extension/_locales/ru/messages.json`; the browser chooses the appropriate
catalog without an extension language setting. A browser with its own UI-language
preference can differ from the OS.

## Maintaining translations

English source messages are the fallback. Russian messages are in
`crates/hd-i18n/locales/ru.json`. Use `hd_i18n::tr("English message")` for text and
`hd_i18n::tr_format!("Message {name}", name = name)` for formatted messages.
The build script generates literal format arms so Rust checks both languages' formatting
arguments. Preserve placeholder names, positions, and format specifications in translations.
If the same English word has different meanings, use a context, for example
`hd_i18n::context("noun", "Download")`; contextual catalog keys use the gettext-style
U+0004 separator between the context and the source message.

Keep persisted identifiers, paths, RPC field names, action identifiers, and preference
values in their original form. Translate their displayed labels. The subtitle-language
preference is separate from the interface language; this change preserves its existing
default and saved values.

## Validation

```sh
cargo test --locked -p hd-i18n -p hd-window
cargo test --locked -p hyperdownload notify::tests
node tools/test_extension.js
node tools/test_player_i18n.js
```

The locale preference tests cover Russian variants, English precedence, unsupported
languages, and an empty preference list. The player checks exercise both English and
Russian without changing the machine's language. Existing desktop and notification
checks retain assertions for both languages, including byte units, file-type filters,
and message placeholders.
