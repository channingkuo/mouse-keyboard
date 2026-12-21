#!/usr/bin/env bash
set -euo pipefail

source_dir="$(cd "$(dirname "$0")" && pwd)"
output="${1:?Usage: build.sh OUTPUT_DIRECTORY}"
mkdir -p "$output"
output="$(cd "$output" && pwd)"
app="$output/ClipboardProviderProbe.app"
extension="$app/Contents/PlugIns/ClipboardProvider.appex"
mkdir -p "$app/Contents/MacOS" "$extension/Contents/MacOS"

python3 - "$app" "$extension" <<'PY'
import plistlib
import sys
from pathlib import Path

bundle_id = "io.github.channingkuo.mk-file-provider-probe"
app, extension = map(Path, sys.argv[1:])
common = dict(CFBundleVersion="1", CFBundleShortVersionString="1.0", LSMinimumSystemVersion="12.0")
for bundle, name, identifier, kind, additional in [
    (app, "ClipboardProviderProbe", bundle_id, "APPL", {"LSUIElement": True}),
    (extension, "ClipboardProvider", bundle_id + ".provider", "XPC!", {
        "NSExtension": {
            "NSExtensionPointIdentifier": "com.apple.fileprovider-nonui",
            "NSExtensionPrincipalClass": "FileProviderProbe",
            "NSExtensionFileProviderSupportsEnumeration": True,
        }
    }),
]:
    info = dict(common, CFBundleName=name, CFBundleExecutable=name,
                CFBundleIdentifier=identifier, CFBundlePackageType=kind, **additional)
    (bundle / "Contents" / "Info.plist").write_bytes(plistlib.dumps(info))
PY

target="$(uname -m)-apple-macosx12.0"
xcrun swiftc -target "$target" -parse-as-library -warnings-as-errors -module-cache-path "$output/module-cache" \
  "$source_dir/Host.swift" -o "$app/Contents/MacOS/ClipboardProviderProbe"
xcrun swiftc -target "$target" -parse-as-library -warnings-as-errors -module-cache-path "$output/module-cache" \
  "$source_dir/Provider.swift" -Xlinker -e -Xlinker _NSExtensionMain \
  -o "$extension/Contents/MacOS/ClipboardProvider"
identity="${PROBE_SIGNING_IDENTITY:--}"
codesign --force --sign "$identity" --entitlements "$source_dir/Provider.entitlements" "$extension"
codesign --force --sign "$identity" "$app"
printf '%s\n' "$app"
