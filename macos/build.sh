#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
swift build --package-path macos -c release
binary="$(swift build --package-path macos -c release --show-bin-path)/MouseKeyboard"
"$binary" --self-test
"$binary" --update-self-test
