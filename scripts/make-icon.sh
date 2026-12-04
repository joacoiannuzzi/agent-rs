#!/bin/sh
# Renders assets/icon.svg into the files the app uses, which are checked in so
# builds need no SVG renderer: assets/icon.icns for the macOS bundle and
# assets/icon.png (256 px) for the window icon.
# Needs rsvg-convert (brew install librsvg) and macOS's iconutil.
# Usage: scripts/make-icon.sh
set -eu

cd "$(dirname "$0")/.."

for tool in rsvg-convert iconutil; do
    if ! command -v "$tool" >/dev/null 2>&1; then
        echo "make-icon.sh needs $tool" >&2
        exit 1
    fi
done

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
set_dir="$work/icon.iconset"
mkdir "$set_dir"

for size in 16 32 128 256 512; do
    rsvg-convert -w "$size" -h "$size" assets/icon.svg -o "$set_dir/icon_${size}x${size}.png"
    double=$((size * 2))
    rsvg-convert -w "$double" -h "$double" assets/icon.svg -o "$set_dir/icon_${size}x${size}@2x.png"
done

iconutil --convert icns "$set_dir" --output assets/icon.icns
cp "$set_dir/icon_256x256.png" assets/icon.png
echo "Wrote assets/icon.icns and assets/icon.png"
