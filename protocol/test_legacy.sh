#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

# Build exact v1 sources without changing the working tree.
baseline=bbd178b
fixtures=$(mktemp -d)
trap 'rm -rf "$fixtures"' EXIT
mkdir -p "$fixtures/v1" "$fixtures/swift-cache"
git archive "$baseline" | tar -xf - -C "$fixtures/v1"

build_swift_fixture() (
  cd "$1"
  xcrun swiftc -target "$(uname -m)-apple-macosx12.0" \
    -module-cache-path "$fixtures/swift-cache" -parse-as-library \
    macos/Sources/{Identity,Transport,Pairing,Session,Discovery}.swift protocol/Interop.swift -o "$2"
)
build_swift_fixture "$fixtures/v1" "$fixtures/legacy-swift"
build_swift_fixture "$PWD" "$fixtures/current-swift"

# Only the current side offers v2 as well as v1 in each run.
env SWIFT_FIXTURE="$fixtures/legacy-swift" RUST_OFFER_INPUT_V2=1 SWIFT_OFFER_INPUT_V2=0 \
  cargo test --locked -p mouse-keyboard-core native_interop -- --ignored --nocapture
(
  cd "$fixtures/v1"
  env SWIFT_FIXTURE="$fixtures/current-swift" RUST_OFFER_INPUT_V2=0 SWIFT_OFFER_INPUT_V2=1 \
    cargo test --locked -p mouse-keyboard-core native_interop -- --ignored --nocapture
)
