<p align="center"><img src="assets/hyperdownload-256.png" width="112" alt="hyperdownload"></p>

<h1 align="center">hyperdownload</h1>

The desktop interface automatically follows the system display language (Russian or English).
See [localization](docs/localization.md) for platform behavior and translation guidance.

<p align="center">
  <b>The download manager of <a href="https://github.com/gelenmedya/rustyfiles">rustyfiles</a>.</b><br>
  Many connections per file, pause and resume, torrents and magnet links, and videos you can watch before they finish.<br>
  Written in Rust, free and open source.
</p>

<p align="center">
  <a href="https://github.com/gelenmedya/hyperdownload/releases/latest"><img alt="Latest release" src="https://img.shields.io/github/v/release/gelenmedya/hyperdownload?label=release&color=ff6a1a&labelColor=232326"></a>
  <img alt="Windows 11, x64 and ARM64" src="https://img.shields.io/badge/Windows_11-x64_|_ARM64-3d3d44?labelColor=232326">
  <a href="LICENSE"><img alt="MIT licence" src="https://img.shields.io/badge/licence-MIT-3d3d44?labelColor=232326"></a>
</p>

## Install

hyperdownload is an add-on: it comes through rustyfiles and needs it.

1. In rustyfiles open **Settings › Add-ons › hyperdownload** and click **Install**. It is downloaded from this repository's
   releases, checked against its SHA-256 before it is installed, and can be removed from the same page at any time.
2. That is all for downloads started in rustyfiles. For the browser's downloads, add the extension (below).

## Use it

- Open **Downloads** in rustyfiles to bring up hyperdownload. In the window, press **Ctrl+,** for settings and **Esc** to return.
- In **Settings**, use **Page Up** and **Page Down** to move between sections. Choose the download folder, sort new downloads
  by kind, set connection and seeding limits, or choose a player. **Start with Windows** starts the engine in the background
  at sign-in. It is off by default.
- **Right-click a folder's empty space › Download from a link…** (also in the command palette): type or paste an http, https or
  magnet link and the file downloads into that folder. A link you copied is filled in for you.
- **Paste a link into a folder:** rustyfiles offers to download it there.
- **A .torrent file:** right-click › **Download with hyperdownload**. A torrent with several files asks which ones you want.
- **From Windows:** `hyperdownload.exe file.torrent` and `hyperdownload.exe "magnet:?..."` open the Add sheet by default.
  `hyperdownload --register` lists hyperdownload in
  **Open with** for `.torrent` files and in **Settings > Default apps**, and takes `magnet:` links when no other program has them;
  it never changes the program you already use for either. `--unregister` removes it all. Everything is for your account only.
- Progress, pause, resume and cancel are in rustyfiles' **Status Center**; downloads from the browser show up there too.
- **Seeding:** a torrent that has finished keeps uploading until its limit, as in aria2: `seed-ratio` (default 1.0, 0 for no ratio
  limit) and `seed-time` (minutes, default none; 0 for no seeding at all); when both are set the first one reached ends it. Give them
  with a download (`aria2.addUri`, `aria2.addTorrent`), later for one torrent with `aria2.changeOption`, or for all of them with
  `aria2.changeGlobalOption`. A torrent that is seeding answers `aria2.tellStatus` as `"active"` with everything downloaded and
  `"hdSeeding": true` (and `"seeder": "true"`, `"uploadLength"`); once its limit is reached, or when you pause or remove it, it is
  `"complete"`. A torrent stopped by its limit stays stopped after a restart until you start it again. The ratio counts what has gone
  out since the program started.
- **Watch** plays a torrent video in hyperdownload while it downloads. Older add-ons use DirectLook.

## The browser extension (Chrome and Edge)

The extension hands the browser's downloads to hyperdownload. It is **not in the Chrome Web Store or Edge Add-ons yet**, and it is
not inside the add-on that rustyfiles installs. Until it is in the stores, load it by hand:

1. Install hyperdownload from rustyfiles first (step 1 above): that also tells Chrome and Edge where hyperdownload is.
2. Download this repository as a ZIP (**Code › Download ZIP**, or
   [this link](https://github.com/gelenmedya/hyperdownload/archive/refs/heads/main.zip)) and unzip it.
3. Open `chrome://extensions` (or `edge://extensions`), switch on **Developer mode**, click **Load unpacked** and choose the
   `extension` folder from the unzipped files.

**Right-click** a link, an image, a video or an audio file and choose **Download with hyperdownload** to send just that one (with the
page it was on and the site's cookies, as for the browser's own downloads, even when the extension is switched off or the site is in
the list left to the browser). A magnet link in a page works the same way.

Small files, sites you exclude in the extension's pop-up, downloads that answer a posted form and links clicked with **Alt** held
stay with the browser.

## The browser extension for Firefox

The same extension runs in Firefox 140 or newer. It is **not on addons.mozilla.org yet**, so for now it is loaded as a temporary
add-on (Firefox forgets it when it closes):

1. Install hyperdownload from rustyfiles, then run `hyperdownload --register` once: Firefox needs its own entry for the program
   (Chrome and Edge are told by rustyfiles, Firefox is told by this command).
2. Download `hyperdownload-<version>-firefox.zip` from the [latest release](https://github.com/gelenmedya/hyperdownload/releases/latest)
   (or make it yourself: `python tools/pack_extension.py --firefox` gives `dist/hyperdownload-firefox-<version>.zip`).
3. Open `about:debugging#/runtime/this-firefox`, click **Load Temporary Add-on...** and choose that zip.

What is different in Firefox: it has no hook that holds a download until its name is known, so hyperdownload takes a download
right after the browser starts it (a small file can finish in the browser before it is taken, and then stays there), and the
site's cookies come from the window's own store (a container tab's too, for the right-click menu). Everything else is as in Chrome.

<details>
<summary><b>How it works</b></summary>

#### Downloads

- One file over several connections: it starts with four and adds one while each added connection makes the download faster, up
  to sixteen. A connection that is done with its part helps with the parts still left.
- Each piece is written in its place in the file, so there is no "joining the parts" at the end.
- Pause and resume, also after a restart; a file that changed on the server starts again instead of mixing two versions.
- The SHA-256 is checked when the site gives one, and a finished file is marked as coming from the internet (the Mark of the Web),
  as browsers do.

#### The extension

The browser's own download is paused, not cancelled, while the extension decides, so a download hyperdownload does not take goes
on in the browser where it was and a one-time link stays good. A private window's download goes with that window's cookies. When a
site refuses the link itself, hyperdownload tries once from the address the browser's download had reached (without the cookies
when that is another site). It talks to `hyperdownload.exe --native-host` through native messaging; rustyfiles registers it when
it installs the add-on (by hand: `hyperdownload --register`). While loaded unpacked its id is
`pbnficneolckhnkmpagjimjbhjahcepa`.

#### The program's interface

`hyperdownload serve` listens on `127.0.0.1` on a free port and writes the port and a secret to `rpc.json` in its data folder
(`--data`; rustyfiles uses `%LOCALAPPDATA%\rustyfiles\hyperdownload`, without it `%LOCALAPPDATA%\HyperDownload`). `POST /jsonrpc` takes aria2's JSON-RPC (`aria2.addUri`, `aria2.addTorrent`,
`aria2.tellStatus`, `aria2.pause`, `aria2.unpause`, `aria2.remove`, `aria2.changeOption` with `select-file`, ...), with
`"token:<secret>"` as the first parameter. Requests must use the local server's host and port. If an `Origin` header is present,
it must match `http://127.0.0.1:<port>` exactly.

`hd.state` returns `downloads` (including HTTP segments and torrent piece maps), `stat` (global speeds and counts),
`options` (global settings), `version`, detected `players` and `disk` (`drive`, `free` and `total`, with sizes in bytes or `null` when unavailable).
`hd.choices` and `hd.choose` handle torrent file selection. `hd.streamUrl` gives the address for playing a file while it downloads.

Read settings with `aria2.getGlobalOption` and send just the changed keys with `aria2.changeGlobalOption`. The engine saves them
in `options.json`. The global `dir` takes precedence over the fallback from `--downloads` or `host.json`. Omit `dir` on additions
to use the current folder and `hd-sort-by-kind`. An explicit destination stays as supplied. The Video sites preference is
`hd-video-sites` (`"true"` or `"false"`). A blank global `seed-time` clears the time limit. Changes to `listen-port` apply at
the next engine start.

Check `aria2.getVersion` for each feature in `enabledFeatures` and look for `hyperdownload-window.exe` beside the engine.
With `window`, run it without arguments for Downloads or with `--settings` for Settings. Both reuse the open window.
With `player`, pass `--watch <gid> <file>` using the live `gid` and one-based file index from `aria2.tellStatus`.
If the executable or the corresponding feature is missing, keep the downloads tab or DirectLook.

#### Project layout

| Path | What |
|---|---|
| `crates/hd-engine` | The HTTP/HTTPS engine: pieces, connections, pause, resume |
| `crates/hd-torrent` | Torrents and magnet links, and watching while downloading: librqbit, the buffer, the local stream, subtitles, audio |
| `crates/hyperdownload` | The program rustyfiles starts: both engines behind the aria2-compatible JSON-RPC interface |
| `crates/hd-window` | The downloads window and torrent video player |
| `extension/` | The Chrome and Edge extension (Manifest V3) |
| `vendor/librqbit` | [librqbit](https://github.com/ikatson/rqbit) 9.1.0 (Apache-2.0) with a few patches, listed in `vendor/librqbit/TORWATCH.md` |

#### Build

```
cargo build --release -p hyperdownload -p hd-window
```

A tag like `v0.2.0` builds the x64 and ARM64 zips with their SHA-256 and publishes them as a release.

</details>

## Third-party code

- librqbit and librqbit-dualstack-sockets by Igor Katson, Apache-2.0 (`vendor/`, their notices kept there).
- The audio decoders and the container readers are crates under MIT or Apache-2.0 (see `Cargo.lock`).

## Licence

MIT, see [LICENSE](LICENSE).
