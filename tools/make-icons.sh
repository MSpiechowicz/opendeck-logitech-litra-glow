#!/bin/sh
# Writes every icon SVG from the plugin binary (render.rs, so they always match the
# live keys), renders them to PNG (1x = 144 px, 2x = 288 px) and writes the store icon
# (docs/store-icon.png, 288 px) used for the OpenAction plugin catalogue.
# Needs rsvg-convert (librsvg).
set -e
cd "$(dirname "$0")/.."
SRC="$(ls -d *.sdPlugin | head -n1)"
cargo run --release --quiet -- --icons "$SRC"
for svg in "$SRC"/icon.svg "$SRC"/icons/*.svg; do
  base="${svg%.svg}"
  rsvg-convert -w 144 -h 144 "$svg" -o "$base.png"
  rsvg-convert -w 288 -h 288 "$svg" -o "$base@2x.png"
done
mkdir -p docs
cp "$SRC/icon@2x.png" docs/store-icon.png
echo "icons rendered for $SRC"
