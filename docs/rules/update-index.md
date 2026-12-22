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

## Offline release procedure (owner)

1. Use a trusted, clean checkout of the exact reviewed release revision on a
   disconnected Linux or macOS host with Python 3.10+, Bash and OpenSSL 3+.
   Confirm the [quality checks](../models/release-quality.md) passed for this
   revision. Transfer the five packages and their five checksum files into
   `release-assets/` from that build, checking their provenance independently.
   Keep the inputs read-only. Adjacent checksums alone do not prove origin.
2. From the checkout root, set `VERSION` to the Cargo version without the tag
   prefix and `EXPIRES_UNIX` to a future UTC timestamp in seconds. Start with
   no `update-assets/` directory. Stop on any failure and use a new workspace
   for a retry. Review the resulting tag, expiry, six names, sizes, digests
   and Cask contents including its archive digest before signing.

   ```sh
   VERSION="$VERSION" python3 scripts/release_assets.py index --expires-unix "$EXPIRES_UNIX"
   ```

3. Only the owner signs. Keep the private key offline and outside the checkout.
   Use [OpenSSL pkeyutl](https://docs.openssl.org/3.5/man1/openssl-pkeyutl/)
   with Ed25519 over the original bytes, including the final LF. The variables
   below name files. The trusted public PEM must correspond to the 32 raw
   public key bytes pinned for [ring](https://docs.rs/ring/0.17.14/ring/signature/index.html)
   in the updater build. Check that binding independently before enabling updates.

   ```sh
   openssl pkeyutl -sign -rawin -inkey "$OFFLINE_KEY" \
     -in update-assets/update-index.json -out update-assets/update-index.sig
   openssl pkeyutl -verify -rawin -pubin -inkey "$TRUSTED_PUBLIC_PEM" \
     -in update-assets/update-index.json -sigfile update-assets/update-index.sig
   ```

4. Require successful verification (exit status zero). Transfer only the three
   public files in `update-assets/`. Re-run the verification command on the
   publication host against the independently trusted public key. Attach those
   files unchanged to the matching release alongside the original packages.
   Publish the same `kaeru-ime.rb` bytes to the official tap. Check the published
   signature, payloads and tap against the reviewed originals. Leave updates
   unavailable if evidence is missing or stale. These are separate owner actions.

## Regression checks

Run `python3 -m unittest discover -s tests -p 'test_release*.py'` and
`cargo test -p kaeru-settings --lib update_index` after the Settings frontend
build. Both use the same synthetic release. Test package contents are their
basenames, the Cask is data only, and Rust generates ephemeral test signatures.

## Why this shape

| Ground | Kind | Ref | Reconsider when |
|---|---|---|---|
| A single offline signature covers every distribution channel and recipe | Approved design | [#37](https://github.com/yuru-lab/kaeru-ime/issues/37) | Distribution changes the package set |
| Recovery outlives offer expiry but cannot select an arbitrary downgrade | Safety invariant | [#40](https://github.com/yuru-lab/kaeru-ime/issues/40) | The OS enforces equivalent rollback rules |
