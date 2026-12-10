#!/bin/sh
# Packages the plugin into dist/<Name without spaces>.zip, ready for OpenDeck: Plugins -> Install
# from file (the zip must contain the .sdPlugin folder at its root — that is what
# OpenDeck's zip extractor looks for). The version comes from manifest.json.
#
# First it builds the plugin binary for this machine and puts it in
# <plugin>/<target>/bin/. CI builds every target itself and sets SKIP_BUILD=1.
set -e
cd "$(dirname "$0")"
SRC="$(ls -d *.sdPlugin | head -n1)"
if [ -z "$SKIP_BUILD" ]; then
  cargo build --release --locked
  TARGET="$(rustc -vV | sed -n 's/^host: //p')"
  mkdir -p "$SRC/$TARGET/bin"
  cp target/release/logitech-litra-glow "$SRC/$TARGET/bin/logitech-litra-glow"
fi
NAME="$(python3 -c "import json,sys; print(json.load(open(sys.argv[1]))['Name'].replace(' ', ''))" "$SRC/manifest.json")"
OUT="dist/$NAME.zip"
mkdir -p dist
python3 - "$SRC" "$OUT" << 'PY'
import os, sys, zipfile
src, out = sys.argv[1], sys.argv[2]
with zipfile.ZipFile(out, "w", zipfile.ZIP_DEFLATED) as z:
    for root, dirs, files in os.walk(src):
        dirs.sort(); files.sort()
        for name in dirs:
            zi = zipfile.ZipInfo(os.path.join(root, name) + "/", date_time=(2026, 1, 1, 0, 0, 0))
            zi.external_attr = (0o755 << 16) | 0x10  # unix dir + MS-DOS dir bit
            z.writestr(zi, b"")
        for name in files:
            p = os.path.join(root, name)
            zi = zipfile.ZipInfo(p, date_time=(2026, 1, 1, 0, 0, 0))
            zi.external_attr = (0o755 if os.access(p, os.X_OK) else 0o644) << 16
            zi.compress_type = zipfile.ZIP_DEFLATED
            with open(p, "rb") as fh:
                z.writestr(zi, fh.read())
print("wrote", out)
PY
