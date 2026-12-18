#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

bash macos/build.sh
export SWIFT_CLIPBOARD_FIXTURE="$(swift build --package-path macos -c release --show-bin-path)/MouseKeyboard"
cargo test --locked -p mouse-keyboard-core native_clipboard_interop -- --ignored --nocapture
