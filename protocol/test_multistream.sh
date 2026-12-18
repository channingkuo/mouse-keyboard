#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

mkdir -p target
xcrun swiftc -target "$(uname -m)-apple-macosx12.0" \
  -module-cache-path target/release/swift-cache -parse-as-library \
  macos/Sources/Identity.swift protocol/Multistream.swift -o target/multistream
export SWIFT_MULTISTREAM_FIXTURE="$PWD/target/multistream"
cargo test --locked -p mouse-keyboard-core native_multistream -- --ignored --nocapture --test-threads=1
