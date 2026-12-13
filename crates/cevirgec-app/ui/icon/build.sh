#!/bin/sh
# Renders the app icon from cevirgec.svg (needs ImageMagick 6 or 7):
#   cevirgec-256.png  window and taskbar icon (ui/app.slint)
#   cevirgec.ico      Windows exe icon, 16 to 256 px (build.rs)
#   ../../../cevirgec-android/res/  Android launcher icon (adaptive, API 26+)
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

# Android: an adaptive icon. The phone's launcher draws the shape (circle,
# rounded square...), so the drawing goes without its rounded square, on a
# plain background of the same green. The layer is 108 dp; only the middle
# 66 dp circle is sure to show, so the 512 drawing is shrunk to 66 dp
# (512 * 108 / 66 = 838 units, drawing moved in by (838 - 512) / 2 = 163).
res=../../../cevirgec-android/res
drawing=$(sed -e 's|^<svg[^>]*>||' -e 's|</svg>$||' \
  -e 's|<rect width="512" height="512" rx="112" fill="#2F6F6A"/>||' cevirgec.svg)
printf '<svg xmlns="http://www.w3.org/2000/svg" width="838" height="838" viewBox="0 0 838 838" stroke="none"><g transform="translate(163 163)">%s</g></svg>' \
  "$drawing" > "$tmp/foreground.svg"
convert -background none -density 288 "$tmp/foreground.svg" -resize 1728x1728 "$tmp/foreground.png"
# 108 dp at each screen density (1 dp = 1, 1.5, 2, 3, 4 px).
for density in mdpi:108 hdpi:162 xhdpi:216 xxhdpi:324 xxxhdpi:432; do
  mkdir -p "$res/mipmap-${density%%:*}"
  convert "$tmp/foreground.png" -resize "${density#*:}x${density#*:}" \
    "$res/mipmap-${density%%:*}/ic_launcher_foreground.png"
done

