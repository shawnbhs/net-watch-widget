#!/usr/bin/env bash
# No app icon exists in the repo; draws a simple one with ImageMagick. Replace icons/*.png with real art when available.
set -e; cd "$(dirname "$0")/icons"
for s in 64 128 256; do
convert -size 256x256 xc:none -fill '#0f2a44' -draw 'roundrectangle 8,8 247,247 48,48' -stroke '#f5a623' -strokewidth 14 -fill none -draw 'arc 56,56 200,200 200,340' -draw 'arc 88,88 168,168 200,340' -fill '#f5a623' -stroke none -draw 'circle 128,176 128,188' -resize ${s}x${s} net-watch-$s.png
done
