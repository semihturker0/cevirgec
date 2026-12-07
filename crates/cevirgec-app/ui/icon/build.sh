#!/bin/sh
# Renders the app icon from cevirgec.svg (needs ImageMagick 6 or 7):
#   cevirgec-256.png  window and taskbar icon (ui/app.slint)
#   cevirgec.ico      Windows exe icon, 16 to 256 px (build.rs)
# The outputs are committed, so building the app does not need ImageMagick.
set -eu
cd "$(dirname "$0")"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
# Render large once, then scale down: small sizes stay sharp and even.
convert -background none -density 384 cevirgec.svg -resize 1024x1024 "$tmp/1024.png"
for size in 16 24 32 48 64 128 256; do
  convert "$tmp/1024.png" -resize "${size}x${size}" "$tmp/$size.png"
done
cp "$tmp/256.png" cevirgec-256.png
convert "$tmp/16.png" "$tmp/24.png" "$tmp/32.png" "$tmp/48.png" "$tmp/64.png" "$tmp/128.png" "$tmp/256.png" cevirgec.ico
