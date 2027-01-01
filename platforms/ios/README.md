# Kaeru IME for iOS (`KaeruEngineKit` + Keyboard Extension Prototype)

100% local, offline Japanese AI Keyboard Extension powered by `crates/kaeru-engine-ffi` (Pure Rust v2: `explorer.k3` + `charlm.kclm`, zero network access, `RequestsOpenAccess = false`).

## Structure
- `KaeruEngineKit/` — Swift Package wrapping the C-ABI (`crates/kaeru-engine-ffi/include/kaeru_engine_ffi.h`) via `CKaeruEngine`.
- `KaeruKeyboardExtension/` — `UIInputViewController` prototype with:
  - Non-blocking UI-thread cancellation (`engine.cancel()` before every keystroke)
  - Automatic Jetsam memory release (`engine.handleMemoryWarning()` on `didReceiveMemoryWarning()`, `viewWillDisappear`, and 60s idle timer)
  - Automatic secure-field privacy isolation (`textDocumentProxy.isSecureTextEntry` bypasses preedit/engine/commit completely and forwards keystrokes directly)
- `build-ios-xcframework.sh` — builds `libkaeru_engine_ffi.a` for `aarch64-apple-ios-sim` / `aarch64-apple-ios`, packages `KaeruEngineFFI.xcframework`, and verifies Swift compilation against `iphonesimulator` SDK.

## Building & Verifying (macOS with Xcode)
1. Build a `<= 48 MiB` mobile asset pack from your desktop lexicons and Pure Rust v2 models:
   ```bash
   python3 tools/build_mobile_pack.py \
     --lexicon-dir /path/to/lexicon \
     --model-dir /path/to/model \
     --out-dir /tmp/kaeru-mobile-pack
   ```
2. Build `KaeruEngineFFI.xcframework` and verify iOS Simulator Swift compilation:
   ```bash
   rustup target add aarch64-apple-ios-sim
   ./platforms/ios/build-ios-xcframework.sh
   ```
3. Run `KaeruEngineKit` Swift tests on macOS against the mobile pack:
   ```bash
   cargo build --release -p kaeru-engine-ffi
   KAERU_MOBILE_PACK_DIR=/tmp/kaeru-mobile-pack swift test \
     --package-path platforms/ios/KaeruEngineKit \
     -Xlinker -L"$(pwd)/target/release" \
     -Xlinker -lkaeru_engine_ffi
   ```
