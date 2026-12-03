#!/usr/bin/env bash
# Assemble the web demo from a built pack.
#
# Usage: scripts/build_demo.sh <pack-dir> [site-dir] [tiles-dir]
#
#   pack-dir   output of `climbid-data build` (pack.db + manifest.json)
#   site-dir   where to write the site (default: site)
#   tiles-dir  where imagery.pmtiles / topo.pmtiles live, with the
#              manifest.json of the build that made them (default: pack-dir).
#              Their SHA-256 must match that manifest.
#
# Then: python3 scripts/serve_demo.py site  →  http://127.0.0.1:8000
set -euo pipefail

pack=$1
site=${2:-site}
tiles=${3:-$pack}
cd "$(dirname "$0")/.."

mkdir -p "$site/data"
cp demo/index.html demo/app.js demo/style.css "$site/"
cargo run --quiet --release --locked -p climbid-data -- export-web "$pack" --out-dir "$site/data"

python3 - "$tiles" "$site/data" <<'PY'
import hashlib, json, os, shutil, sys
tiles, out = sys.argv[1], sys.argv[2]
manifest = json.load(open(os.path.join(tiles, "manifest.json")))
listed = {f["path"]: f for f in manifest["files"] if f["path"].endswith(".pmtiles")}
for name in ("imagery.pmtiles", "topo.pmtiles"):
    src = os.path.join(tiles, name)
    if name not in listed:
        sys.exit(f"{name} is not in {tiles}/manifest.json")
    h = hashlib.sha256()
    with open(src, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    if h.hexdigest() != listed[name]["sha256"]:
        sys.exit(f"{name} does not match its manifest checksum")
    shutil.copyfile(src, os.path.join(out, name))
    print(f"  {name}: checksum ok")
PY
echo "site ready in $site"
