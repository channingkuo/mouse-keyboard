#!/usr/bin/env bash
set -euo pipefail
version=${1:?version required}
arch=${2:?architecture required}
binary=${3:-macos/.build/release/MouseKeyboard}
[[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]
[[ "$arch" == arm64 || "$arch" == x86_64 ]]
[[ "$(lipo -archs "$binary")" == "$arch" ]]

minimum=$(xcrun vtool -show-build "$binary" | awk '$1 == "minos" {print $2}')
[[ "$minimum" =~ ^[0-9]+\.[0-9]+(\.[0-9]+)?$ ]]

update_key=${MKB_UPDATE_PUBLIC_KEY:-}
[[ -z "$update_key" || "$update_key" =~ ^[0-9a-f]{64}$ ]]

stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
app="$stage/volume/Mouse Keyboard.app"
mkdir -p "$app/Contents/"{MacOS,Resources} "$stage/AppIcon.iconset" dist
install -m 755 "$binary" "$app/Contents/MacOS/mouse-keyboard"
cp LICENSE "$app/Contents/Resources/"
for points in 16 32 128 256 512; do
    sips -z "$points" "$points" assets/app-icon.png --out "$stage/AppIcon.iconset/icon_${points}x${points}.png" >/dev/null
    retina=$((points * 2))
    sips -z "$retina" "$retina" assets/app-icon.png --out "$stage/AppIcon.iconset/icon_${points}x${points}@2x.png" >/dev/null
done
iconutil -c icns "$stage/AppIcon.iconset" -o "$app/Contents/Resources/AppIcon.icns"
cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "https://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
    <key>CFBundleIdentifier</key><string>io.github.channingkuo.mouse-keyboard</string>
    <key>CFBundleName</key><string>Mouse Keyboard</string>
    <key>CFBundleExecutable</key><string>mouse-keyboard</string>
    <key>CFBundleIconFile</key><string>AppIcon</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleShortVersionString</key><string>$version</string>
    <key>CFBundleVersion</key><string>$version</string>
    <key>NSHumanReadableCopyright</key><string>© 2026 ChanningKuo</string>
    <key>MouseKeyboardUpdateKey</key><string>$update_key</string>
    <key>MouseKeyboardAuthor</key><string>ChanningKuo</string>
    <key>LSMinimumSystemVersion</key><string>$minimum</string>
    <key>LSUIElement</key><true/>
    <key>NSLocalNetworkUsageDescription</key><string>Discover and connect to your paired devices on the local network.</string>
    <key>NSHighResolutionCapable</key><true/>
</dict></plist>
PLIST
plutil -lint "$app/Contents/Info.plist"
codesign --force --sign - "$app"
codesign --verify --strict "$app"
if [[ "$(uname -m)" == "$arch" ]]; then
    "$app/Contents/MacOS/mouse-keyboard" --self-test
else
    echo "Cross-packaging $arch (minimum macOS $minimum), runtime test requires a matching host."
fi
ln -s /Applications "$stage/volume/Applications"
output="dist/mouse-keyboard-v${version}-macos-${arch}.dmg"
hdiutil create -volname "Mouse Keyboard" -srcfolder "$stage/volume" -format UDZO -ov "$output"
hdiutil verify "$output"
