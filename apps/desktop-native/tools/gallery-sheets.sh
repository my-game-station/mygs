#!/bin/bash
# Joins the pictures of the gallery (src/gallery.rs) in sheets, the names under them.
# Usage: tools/gallery-sheets.sh <gallery dir> [area]
set -euo pipefail
cd "$1" >/dev/null
mkdir -p sheets
for area in ${2:-$(find . -mindepth 1 -maxdepth 1 -type d ! -name sheets -printf '%f\n' | sort)}; do
  rm -f "sheets/$area"-[0-9]*.png
  # A strip is wide already: one in a row, two on a sheet.
  if [ "$area" = transitions ]; then tile=1x2 size=2000x; else tile=3x2 size=1000x; fi
  # Without PNG24 a sheet may get 256 colours, which looks like faults that no picture has.
  find "$area" -name '*.png' | sort | montage @- -label '%t' -tile "$tile" \
    -geometry "$size+12+12" -background '#777' -pointsize 22 "PNG24:sheets/$area-%02d.png"
done
