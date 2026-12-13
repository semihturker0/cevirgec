#!/usr/bin/env python3
"""Copies Firefox's translation models into a folder, for the models-v1
release (decisions.md, D20). The app downloads them from there, not from
Mozilla's CDN: that hosting is for Firefox, and fxtranslate's author asks
projects to serve their own copies. The models are MPL-2.0.

Writes, for every pair Mozilla has released (best architecture per pair):

    out/<src>-<trg>.<kind>.gz     kind: model, vocab, srcvocab, trgvocab, lex
    out/models.json               what the app reads (see local.rs)

Each file is kept gzipped as Mozilla serves it; models.json has the size
and SHA-256 of the file once unzipped, which the app checks.

Standard library only. Usage: mirror_models.py OUT_DIR [PAIR,PAIR...]
(the pairs: only those, for trying it out)
"""

import gzip
import hashlib
import json
import sys
import time
import urllib.request

REGISTRY = (
    "https://storage.googleapis.com/moz-fx-translations-data--303e-prod-"
    "translations-data/db/models.json"
)
# Mozilla's file names, as the app knows them (local.rs, ModelFiles::find).
KINDS = {
    "model": "model",
    "vocab": "vocab",
    "srcVocab": "srcvocab",
    "trgVocab": "trgvocab",
    "lexicalShortlist": "lex",
}
# Smallest first: tiny models are faster on phones.
PREFERENCE = ["tiny", "base-memory", "base"]


def fetch(url, tries=4):
    for attempt in range(tries):
        try:
            req = urllib.request.Request(url, headers={"User-Agent": "cevirgec-model-mirror"})
            with urllib.request.urlopen(req, timeout=120) as response:
                return response.read()
        except OSError as e:
            if attempt == tries - 1:
                raise
            print(f"  retry {url}: {e}", flush=True)
            time.sleep(5 * (attempt + 1))


def main(out, only=None):
    registry = json.loads(fetch(REGISTRY))
    base = registry["baseUrl"]
    manifest = {"format": 1, "source": REGISTRY, "license": "MPL-2.0", "pairs": {}}
    for pair, entries in sorted(registry["models"].items()):
        released = [e for e in entries if e.get("releaseStatus") == "Release"]
        if not released or (only and pair not in only):
            continue
        released.sort(key=lambda e: PREFERENCE.index(e["architecture"])
                      if e["architecture"] in PREFERENCE else len(PREFERENCE))
        entry = released[0]
        files = []
        for key, kind in KINDS.items():
            info = entry["files"].get(key)
            if not info:
                continue
            gz = fetch(f"{base}/{info['path']}")
            plain = gzip.decompress(gz)
            name = f"{pair}.{kind}.gz"
            with open(f"{out}/{name}", "wb") as f:
                f.write(gz)
            files.append({
                "kind": kind,
                "name": name,
                "size": len(plain),
                "download_size": len(gz),
                "sha256": hashlib.sha256(plain).hexdigest(),
            })
        expected = entry["files"]["model"].get("uncompressedHash")
        model = next(f for f in files if f["kind"] == "model")
        if expected and expected != model["sha256"]:
            sys.exit(f"{pair}: model hash differs from Mozilla's registry")
        manifest["pairs"][pair] = {
            "architecture": entry["architecture"],
            "files": files,
        }
        print(f"{pair}: {entry['architecture']}, "
              f"{sum(f['download_size'] for f in files) // 1000} kB", flush=True)
    with open(f"{out}/models.json", "w") as f:
        json.dump(manifest, f, indent=1, sort_keys=True)
    print(f"{len(manifest['pairs'])} pairs")


if __name__ == "__main__":
    main(sys.argv[1], sys.argv[2].split(",") if len(sys.argv) > 2 else None)
