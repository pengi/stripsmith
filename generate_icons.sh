#!/usr/bin/env bash
# Regenerates the stripsmith icons from the VectorCraft source document.
#
# Outputs (in assets/icon/):
#   stripsmith.svg
#   stripsmith-16.png ... stripsmith-1024.png
#   stripsmith.ico  (16, 24, 32, 48, 64, 128, 256)
#
# stripsmith-icon-original.png is the untouched reference and is never read
# or written by this script.
#
# Requirements: vectorcraft-cli (SVG + PNG exports) and ImageMagick `convert`
# (ICO packing; vectorcraft-cli cannot write .ico).

set -euo pipefail

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
icon_dir="$repo_root/assets/icon"
src="$icon_dir/stripsmith-icon.vectorcraft"

if [[ ! -f "$src" ]]; then
    echo "[missing source] $src" >&2
    exit 1
fi
if ! command -v vectorcraft-cli >/dev/null 2>&1; then
    echo "[missing dependency] vectorcraft-cli not in PATH" >&2
    exit 1
fi
if ! command -v convert >/dev/null 2>&1; then
    echo "[missing dependency] ImageMagick convert not in PATH" >&2
    exit 1
fi

png_sizes=(16 32 48 64 128 256 512 1024)
ico_sizes=(16 24 32 48 64 128 256)

echo "Source: $src"

# SVG: full document, vector.
vectorcraft-cli convert "$src" "$icon_dir/stripsmith.svg"

# PNGs: raster of the artboard at each size, transparent background.
for size in "${png_sizes[@]}"; do
    vectorcraft-cli convert "$src" "$icon_dir/stripsmith-$size.png" \
        --width "$size" --background transparent >/dev/null
    echo "  stripsmith-$size.png"
done

# ICO: packed from the 1024 px raster; auto-resize picks the Windows sizes.
ico_list="$(printf '%s,' "${ico_sizes[@]}")"
ico_list="${ico_list%,}"
convert "$icon_dir/stripsmith-1024.png" \
    -define icon:auto-resize="$ico_list" \
    "$icon_dir/stripsmith.ico"
echo "  stripsmith.ico (${ico_sizes[*]})"

echo "Done."