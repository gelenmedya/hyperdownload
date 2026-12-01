"""Packs extension/ for the browsers' stores.

    python tools/pack_extension.py              Chrome Web Store and Edge Add-ons: dist/hyperdownload-extension-<version>.zip
    python tools/pack_extension.py --firefox    Firefox (addons.mozilla.org, or about:debugging): dist/hyperdownload-firefox-<version>.zip

The same code goes into both; only the manifest differs.

Chrome and Edge: the manifest's "key" is left out: it only pins the id of the extension while it is loaded unpacked, and the stores
refuse a package that has one (they sign with their own key and give the item its own id).

Firefox: no "key" and no "minimum_chrome_version"; the background is a script (an event page) instead of a service worker, and the
manifest names the extension's id and the least Firefox it runs on (tools/firefox.json, which the program's --register reads too, so
that the native messaging host allows the same id).
"""
import json, os, sys, zipfile

root = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
src = os.path.join(root, "extension")


def firefox_manifest(manifest, firefox):
    out = {k: v for k, v in manifest.items() if k not in ("key", "minimum_chrome_version", "background")}
    out["background"] = {"scripts": ["background.js"]}
    out["browser_specific_settings"] = {
        "gecko": {
            "id": firefox["id"],
            "strict_min_version": firefox["strict_min_version"],
            # everything stays on this computer (the browser's downloads go to the program on it)
            "data_collection_permissions": {"required": ["none"]},
        }
    }
    return out


def pack(firefox):
    manifest = json.load(open(os.path.join(src, "manifest.json"), encoding="utf-8"))
    if firefox:
        manifest = firefox_manifest(manifest, json.load(open(os.path.join(root, "tools", "firefox.json"), encoding="utf-8")))
    else:
        manifest.pop("key", None)
    out_dir = os.path.join(root, "dist")
    os.makedirs(out_dir, exist_ok=True)
    name = "hyperdownload-firefox-%s.zip" if firefox else "hyperdownload-extension-%s.zip"
    out = os.path.join(out_dir, name % manifest["version"])
    with zipfile.ZipFile(out, "w", zipfile.ZIP_DEFLATED) as z:
        z.writestr("manifest.json", json.dumps(manifest, indent=2, ensure_ascii=False) + "\n")
        for folder, _, files in os.walk(src):
            for fname in sorted(files):
                full = os.path.join(folder, fname)
                rel = os.path.relpath(full, src).replace(os.sep, "/")
                if rel != "manifest.json":
                    z.write(full, rel)
    return out


if __name__ == "__main__":
    out = pack("--firefox" in sys.argv[1:])
    print(out)
    print("\n".join(sorted(zipfile.ZipFile(out).namelist())))
