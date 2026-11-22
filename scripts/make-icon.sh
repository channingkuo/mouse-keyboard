#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
# ImageMagick draws the original screen-and-pointer artwork on a 512px canvas.
magick -size 512x512 xc:none -draw "
 fill '#142238' roundrectangle 24,24 488,488 106,106
 fill '#233C60' roundrectangle 42,42 470,470 90,90
 fill '#7EABFF' roundrectangle 88,132 317,294 21,21
 fill '#263F68' roundrectangle 104,148 301,270 11,11
 fill '#7EABFF' roundrectangle 177,293 229,312 3,3
 fill '#7EABFF' roundrectangle 154,311 252,320 4,4
 fill '#18283F' roundrectangle 199,204 430,372 27,27
 fill '#ECF4FF' roundrectangle 206,211 424,365 21,21
 fill '#456DD0' roundrectangle 221,226 409,342 11,11
 fill '#ECF4FF' roundrectangle 294,365 336,385 3,3
 fill '#ECF4FF' roundrectangle 273,383 356,392 4,4
 stroke '#24436D' stroke-width 6 stroke-linejoin round fill '#FFFFFF'
 polygon 272,249 272,318 289,303 307,332 322,324 305,296 331,292
" -strip assets/app-icon.png
magick assets/app-icon.png -define icon:auto-resize=256,128,64,48,32,24,16 assets/app-icon.ico
magick assets/app-icon.png -resize 32x32 -depth 8 rgba:assets/tray.rgba
# A single-color macOS status item is recolored by the OS for light/dark menus.
magick -size 128x128 xc:none -draw "
 stroke black stroke-width 6 stroke-linecap round fill none
 roundrectangle 10,29 72,72 7,7 line 31,81 55,81
 fill black roundrectangle 55,52 118,96 7,7 line 76,105 98,105
" -resize 32x32 -depth 8 rgba:assets/tray-template.rgba
magick -size 32x32 -depth 8 rgba:assets/tray-template.rgba -strip assets/tray-template.png
