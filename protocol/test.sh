#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
mkdir -p target
xcrun swiftc -target "$(uname -m)-apple-macosx12.0" -module-cache-path target/release/swift-cache -parse-as-library macos/Sources/{Identity,Transport,Pairing,Session,Discovery}.swift protocol/Interop.swift -o target/interop
export SWIFT_FIXTURE="$PWD/target/interop"
cargo test --locked -p mouse-keyboard-core native_interop -- --ignored --nocapture
xcrun swiftc -target "$(uname -m)-apple-macosx12.0" -module-cache-path target/release/swift-cache -parse-as-library macos/Sources/{Identity,Transport,Pairing,Session}.swift protocol/NativeLoop.swift -o target/native-loop
target/native-loop
