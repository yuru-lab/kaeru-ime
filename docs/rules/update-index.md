# Authenticating a Kaeru update

A release carries an exact byte sequence named `update-index.json` and a detached
64-byte Ed25519 signature named `update-index.sig`. Verify the unmodified file
against the publisher's pinned public key before parsing it. The public key is
a build input from the owner. Never accept a trust key from the download or UI.

## Format and checks

The [fixture](../../tests/fixtures/update-index.json) shows schema 1. A UTF-8 JSON
object up to 16 KiB binds `yuru-lab/kaeru-ime`, a stable `vMAJOR.MINOR.PATCH` tag,
an exclusive Unix expiry in seconds and six artifacts. Each has a fixed OS,
architecture, channel and basename, a positive byte size (at most 4 GiB per
package, 1 MiB for the recipe) and a lowercase SHA-256 digest. Require each
entry exactly once. Homebrew needs both the signed macOS archive entry and
the exact bytes of the generated Cask. Do not evaluate Ruby during verification.

Require a fresh offer for the exact displayed tag above the installed version.
Bootstrap requires the fresh index for the installed version itself. Validate
the selected files before issuing a receipt. Record installation identity,
channel, version and the digest of the signed index, which covers every artifact.

Only the [updater](../models/ime-update.md) may supply the trusted clock, installed
version, channel, installation identity, pinned key and protected pre-change
receipt. During recovery require that same installation, channel, version and
index digest. Recheck the signature and files even after expiry. A different
signed build cannot substitute for the recorded one. The caller must protect
the receipt before mutation, permit recovery only for the active transaction,
recheck the staged bytes at the privilege boundary and retire recovery authority
after commit or verified restoration. The verifier does no installation or storage.

## Release signing

The publication job requires `yuru-lab/kaeru-ime` on main and `yuru-lab` as
both the original [Release](../../.github/workflows/release.yml) dispatcher
and the triggering actor, including reruns. Only trusted editors may change
workflows that can access repository secrets.
The reviewed workflow pins the raw Ed25519 public key as 64 hex characters
in `KAERU_UPDATE_PUBLIC_KEY` for all three builds. A trial with `publish=false`
stops before production update signing. Apple signing and notarization remain
independent.

After all three builds and their quality reports pass, the publication job
checks the five packages and their checksum files, then generates the Cask
and index. The index expires after 365 days. A first update after that window
requires reinstalling a current package if no fresh bootstrap index exists.

Only the signing step receives the Actions secret `KAERU_UPDATE_SIGNING_KEY`
(Ed25519 PKCS#8 PEM). OpenSSL 3 signs the exact index bytes including the final
LF, then verifies the result with the build pin. A missing or mismatched key
blocks publication. Restrict workflow edits and repository write access to
trusted maintainers. Deleting or replacing the key breaks continuity for
installed clients. Plan a migration before changing the pin.

Create a new release with the ten original files and the three public files
in `update-assets/`. The owner copies the exact published `kaeru-ime.rb` to the
official tap. Until it matches, Homebrew updates stop before replacement.

## Regression checks

Run `python3 -m unittest discover -s tests -p 'test_release*.py'` and
`cargo test -p kaeru-settings --lib update_index` after the Settings frontend
build. Both use the same synthetic release. Test package contents are their
basenames, the Cask is data only, and Rust generates ephemeral test signatures.

## Why this shape

| Ground | Kind | Ref | Reconsider when |
|---|---|---|---|
| A single signature covers every distribution channel and recipe | Approved design | [#37](https://github.com/yuru-lab/kaeru-ime/issues/37) | Distribution changes the package set |
| Recovery outlives offer expiry but cannot select an arbitrary downgrade | Safety invariant | [#40](https://github.com/yuru-lab/kaeru-ime/issues/40) | The OS enforces equivalent rollback rules |
