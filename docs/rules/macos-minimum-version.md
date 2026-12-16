# macOS minimum version

Every Mach-O file shipped in `KaeruIME.app` (the Swift IMK host `KaeruIME`, the Rust
binaries `kaeru-ime` and `kaeru-settings`, the embedded `Kaeru Settings.app`, and the
`libllama` / `libggml` dylibs in `Contents/Frameworks`) declares a minimum macOS no newer
than the floor the Homebrew cask promises.

## What must hold

- **One floor.** `MACOS_MIN` in
  [platforms/macos/build-macos.sh](../../platforms/macos/build-macos.sh) is the floor. It
  equals the cask's `depends_on macos:` in
  [scripts/release/generate-homebrew-cask.sh](../../scripts/release/generate-homebrew-cask.sh)
  and the macOS line of the install section in `README.md` / `README.en.md`. Changing one
  changes all three in the same PR.
- **Every compiler targets the floor.** `build-macos.sh` exports
  `MACOSX_DEPLOYMENT_TARGET` for cargo/rustc/cc and passes `-target <arch>-apple-macos<floor>`
  to `swiftc`. llama.cpp is built outside the script, so wherever it is built (by hand or
  in a release job) it gets `-DCMAKE_OSX_DEPLOYMENT_TARGET=<floor>`.
- **A bundle that breaks the floor is never packaged.** `build-macos.sh` stops with a
  non-zero exit before signing, listing every offending file.

## Why

dyld refuses to launch a binary whose minimum macOS is newer than the running OS. When
that binary is the IME host, the input source still appears after install, but nothing
types: the v0.1.0 release built `KaeruIME` and the llama.cpp dylibs on a newer Mac with no
deployment target, so they required macOS 27.3 while the cask promised Sonoma
([issue #4](https://github.com/yuru-lab/kaeru-ime/issues/4)). Nothing failed at build,
package or install time, so only a check on the built bundle catches it.

## What checks it

- [platforms/macos/check-macos-min.py](../../platforms/macos/check-macos-min.py), run by
  `build-macos.sh` over the built bundle: reads `LC_BUILD_VERSION` (or the legacy
  `LC_VERSION_MIN_MACOSX`) of every thin and fat Mach-O slice, and fails on any slice newer
  than the floor or with no minimum-OS load command.
- [tests/test_check_macos_min.py](../../tests/test_check_macos_min.py), run by
  `scripts/run-all-tests.sh`: synthesized Mach-O files prove the checker passes the floor,
  fails a newer slice (thin, fat and legacy), skips symlinks and non-Mach-O files, and exits
  2 on usage errors.

## Why this shape

| # | Ground | Kind | Ref | Overturned if |
|---|---|---|---|---|
| G1 | dyld will not launch an image whose minimum macOS is newer than the running OS; the v0.1.0 bundle installed but did not type on the owner's Mac. | platform limit | [issue #4](https://github.com/yuru-lab/kaeru-ime/issues/4) | macOS loads newer-minimum binaries (it does not today). |
| G2 | The cask promises Sonoma: `depends_on macos: :sonoma`. | requirement | [scripts/release/generate-homebrew-cask.sh#L32](https://github.com/yuru-lab/kaeru-ime/blob/bbec46f9a5187112846bf37d6c93251686d892f3/scripts/release/generate-homebrew-cask.sh#L32) | The cask's floor changes; then `MACOS_MIN` and the READMEs change with it. |
| G3 | `swiftc` and CMake default the deployment target to the build Mac's own OS: in the v0.1.0 bundle `KaeruIME`, `libllama.0.9.0.dylib` and every `libggml-*.0.29.0.dylib` were minos 27.3.0, while the Rust binaries (rustc's own default) were 11.0.0. | measurement | `python3 platforms/macos/check-macos-min.py 14.0 KaeruIME.app` on the extracted v0.1.0 `kaeru-ime-macos-arm64.tar.gz` (exit 1, 7 offenders); [issue #4](https://github.com/yuru-lab/kaeru-ime/issues/4) | The toolchains stop defaulting to the host OS. |
| G4 | Every path to a shipped bundle runs `build-macos.sh`: `release.yml` calls it, and [scripts/release/package-macos.sh](../../scripts/release/package-macos.sh) (used by `release.yml` and `./kaeru.sh package`) always rebuilds through it instead of reusing an existing `dist/KaeruIME.app`; v0.1.0 was built locally, not by `release.yml`. | rule | [.github/workflows/release.yml#L149-L150](https://github.com/yuru-lab/kaeru-ime/blob/bbec46f9a5187112846bf37d6c93251686d892f3/.github/workflows/release.yml#L149-L150), [kaeru.sh#L116-L121](https://github.com/yuru-lab/kaeru-ime/blob/bbec46f9a5187112846bf37d6c93251686d892f3/kaeru.sh#L116-L121) | A release path packages a bundle without `build-macos.sh`. |

**Ruled out**
- Checking only in CI or after packaging: G4 (releases are also built locally).
- An environment-variable override of the floor: G2 (one floor, set by the cask).
