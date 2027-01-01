#!/usr/bin/env bash
# Build KaeruEngineFFI.xcframework from crates/kaeru-engine-ffi and verify iOS Simulator
# Swift compilation of KaeruEngineKit + KeyboardViewController.
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"
OUT_DIR="${1:-$REPO_ROOT/target/ios-xcframework}"
HEADER_DIR="$REPO_ROOT/crates/kaeru-engine-ffi/include"

if [[ "$(uname -s)" != "Darwin" ]]; then
    echo "ERROR: build-ios-xcframework.sh requires macOS with Xcode installed (got $(uname -s))." >&2
    exit 1
fi

INSTALLED_TARGETS="$(rustup target list --installed)"
TARGETS=()
if echo "$INSTALLED_TARGETS" | grep -qx "aarch64-apple-ios-sim"; then
    TARGETS+=("aarch64-apple-ios-sim")
fi
if echo "$INSTALLED_TARGETS" | grep -qx "aarch64-apple-ios"; then
    TARGETS+=("aarch64-apple-ios")
fi

if [[ "${#TARGETS[@]}" -eq 0 ]]; then
    echo "ERROR: no iOS Rust target installed. Run: rustup target add aarch64-apple-ios-sim aarch64-apple-ios" >&2
    exit 1
fi

echo "==> Building kaeru-engine-ffi for targets: ${TARGETS[*]}"
XC_ARGS=()
for t in "${TARGETS[@]}"; do
    cargo build --release --manifest-path "$REPO_ROOT/Cargo.toml" -p kaeru-engine-ffi --target "$t"
    LIB_PATH="$REPO_ROOT/target/$t/release/libkaeru_engine_ffi.a"
    if [[ ! -f "$LIB_PATH" ]]; then
        echo "ERROR: expected static library not found at $LIB_PATH" >&2
        exit 1
    fi
    XC_ARGS+=(-library "$LIB_PATH" -headers "$HEADER_DIR")
done

mkdir -p "$OUT_DIR"
XCFRAMEWORK="$OUT_DIR/KaeruEngineFFI.xcframework"
SWIFT_OUT="$OUT_DIR/ios-sim-verify"
rm -rf "$XCFRAMEWORK" "$SWIFT_OUT"
echo "==> Packaging $XCFRAMEWORK"
xcodebuild -create-xcframework "${XC_ARGS[@]}" -output "$XCFRAMEWORK"

# Verify Swift compilation of KaeruEngineKit + KeyboardViewController against iPhoneSimulator SDK
if echo "${TARGETS[*]}" | grep -q "aarch64-apple-ios-sim"; then
    SDK_PATH="$(xcrun --sdk iphonesimulator --show-sdk-path)"
    mkdir -p "$SWIFT_OUT"

    echo "==> Verifying KaeruEngineKit Swift module for arm64-apple-ios16.0-simulator"
    xcrun --sdk iphonesimulator swiftc \
        -target arm64-apple-ios16.0-simulator \
        -sdk "$SDK_PATH" \
        -I "$HEADER_DIR" \
        -module-name KaeruEngineKit \
        -emit-module -emit-module-path "$SWIFT_OUT/KaeruEngineKit.swiftmodule" \
        -emit-object -o "$SWIFT_OUT/KaeruEngineKit.o" \
        "$SCRIPT_DIR/KaeruEngineKit/Sources/KaeruEngineKit/KaeruEngine.swift"

    echo "==> Verifying KeyboardViewController.swift against UIKit + KaeruEngineKit (iphonesimulator)"
    xcrun --sdk iphonesimulator swiftc \
        -target arm64-apple-ios16.0-simulator \
        -sdk "$SDK_PATH" \
        -I "$HEADER_DIR" \
        -I "$SWIFT_OUT" \
        -module-name KaeruKeyboardExtension \
        -emit-object -o "$SWIFT_OUT/KeyboardViewController.o" \
        "$SCRIPT_DIR/KaeruKeyboardExtension/KeyboardViewController.swift"

    echo "==> PASS: XCFramework + iOS Simulator Swift verification succeeded ($XCFRAMEWORK)"
fi
