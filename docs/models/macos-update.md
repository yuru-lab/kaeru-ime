# macOS installation, activation and recovery

The [macOS slice](../plans/37-one-click-update.md#acceptance-tests-and-slices)
starts with manual installation. Both the archive and Cask install the same
two bundles. Repeat installations leave input source choices and personal
files alone. The installed launcher prefers the packaged lexicon and library,
keeping the Application Support copies intact. For a manual installation,
quit Settings and finish input first. Log out and back in to load the new
processes. Both update paths require a pinned publisher key, a
signed release, Python 3, the packaged lexicon and framework, the local
large Q5_K_M model and the matching lease file and installation receipt.
An ineligible installation keeps the official release link.

## State and work

The [installer](../../platforms/macos/install-macos.sh) owns private staging
directories beside the two destinations. Exclusive directory creation in
Input Methods excludes other installers and the uninstaller. The receipt
beside the IME records the channel and bundle version. For Homebrew it also
records the archive checksum declared by the recipe. These are local
observations and confer no authority to install or restore anything.
The Cask supplies the version and checksum. Check the staging path and
compare the declared version, archive checksum and download URL with the
local yuru-lab tap as text. This only detects inconsistencies. Neither the
local files nor the command arguments authenticate the publisher.
An existing unmarked pair can be manually reinstalled from the archive
when no standard Cask installation is visible. It cannot establish its
channel for automatic updates. Uninstall creates the same lock even when
Input Methods is absent. Before stopping any process or removing files it
rejects malformed receipts and checks for a Caskroom installation, including
the configured Homebrew prefix. Only the matching Homebrew hook can remove
a recorded Cask.

```mermaid
stateDiagram-v2
    [*] --> Idle
    Idle --> Preparing: lock
    Preparing --> Applying: staged and checked
    Preparing --> Idle: rejected
    Applying --> Idle: publish receipt
    Applying --> Restoring: failure
    Restoring --> Idle: restored
    Restoring --> Repair: blocked
    Preparing --> Repair: interrupted
    Applying --> Repair: interrupted
    Restoring --> Repair: interrupted
```

| State | Event | Result and work still alive |
|---|---|---|
| Idle | Manual install | Acquire the lock. A competing invocation exits without writing. |
| Preparing | Both copies and checks succeed | Applying. Retain each previous bundle beside its destination before moving the new one into place. A fresh source-only build may omit Settings. |
| Preparing | Error or trapped signal | Discard only this run's staging. Keep original bundles. |
| Applying | Both checks pass in place and first-install asset setup succeeds | Publish the receipt. On first install attempt registration and mode enablement. Release staging and lock. |
| Applying | Failure before publication | Restoring. Move replacements back and restore the prior pair. A first install leaves no pair or receipt, so retry resumes asset setup and registration. Keep any assets already copied. |
| Restoring | Success or failure | Release the lock on success. On failure keep backups and block another install. |
| Any active state | Untrappable interruption | Repair. Leave the lock and staging for inspection. No automatic retry. |
| Repair | Another invocation | Refuse. Close Kaeru, back up both directories and the receipt, restore the previous pair from staging if installation was incomplete, verify both bundles, then move staging aside before retrying. |

Steps are synchronous. Only the lock owner accepts command results, so late
callbacks, unrelated completions and deadlines have no transition. Existing
clients can remain alive. This does not enforce admission during replacement.

## Invariants and guards

1. Never replace a recorded installation from a different channel.
2. Stage beside each destination. Check the two versions, signatures and
   continuity of the Keychain requirements before replacing either bundle.
3. On failure keep the prior receipt and either restore or retain previous
   files. Never remove quarantine or rewrite enabled modes on replacement.

[Fault injection](../../tests/test_macos_install.py) covers these transitions
at level 3. Shell commands cannot encode filesystem failures in types.
These guarantees cover a single invocation. A Homebrew uninstall hook
can remove the prior pair before the installer starts, in which case the
installer sees a fresh installation. Native Homebrew sequencing, signed recipe and archive
retention, crash recovery, Keychain access, input registration and conversion
are unverified. [Automatic activation](ime-update.md) requires all of them,
including independent verification of the official tap and installed Cask
receipt against the [signed index](../rules/update-index.md).

## Activation under the Settings worker

The [worker](../../apps/kaeru-settings/src-tauri/src/updates/macos.rs)
and [coordinator](../../apps/kaeru-settings/src-tauri/src/updates/macos/apply.py)
cover verified archive and Homebrew installations on Apple Silicon. The Settings process
and IMK server hold shared leases on the installed client file. The package installer records the lease device and inode. Both clients
and the worker check this identity. The installer lock excludes manual removal. A pending record blocks new starts, including
after an interruption. A running client holds its lease until it has finished.
The worker cannot force a client to release it. A lock conflict aborts before
replacement.
On the first click the worker obtains both signed releases. During extraction
it merges AppleDouble metadata for regular files and discards the sidecars
of deferred framework links so macOS cannot create files at those link paths.
It copies the verified standalone Settings executable to the private recovery directory
before closing admission. The runner accepts only `--kaeru-mac-recover`
and cannot issue a new offer. A committed receipt includes the exact index
hash. Missing or inconsistent retained material stops later updates.
Homebrew also records its archive hash. A missing index hash means bootstrap.
The protected record and both verified archives include the signed recipes on
that channel. The channel cannot change during recovery.

| Phase | Event | Result and work alive |
|---|---|---|
| Preparing | Both signed packages verified | Acquire installer lock. Compare installed files with the prior archive, check both versions, signatures and Keychain requirements and probe the old installation. Keep both signed inputs under the private recovery directory. |
| Preparing | Any error | Leave the installed pair alone. Discard only this invocation's staging. |
| Waiting | Pending record published | Exclude new Settings and IMK starts. Wait up to 20 seconds for the exclusive lease. On timeout remove pending and reopen IMK. |
| Applying | Final package checks pass | Rename both bundles, keeping originals beside their destinations. Probe the installed target with isolated profiles (using `--llama-dylib` when `Contents/Frameworks/libllama.dylib` is present; for `0.4.0+` Pure Rust v2 targets with no `libllama.dylib` or `libggml*.dylib`, verifying the `KRUVOC01` header on `vocab_trie.klex` — without validating full lexicon contents — plus `--model-dir` when `models/kaeru-v2-20m/{explorer.k3,charlm.kclm}` exists or `--lexical-only` before the new model is downloaded). |
| Checking | Version, launch and neural (or pre-download lexical) checks pass | Publish the new receipt, then release the gate. Request launch of the input method. Wait for a fresh challenge response from the expected bundle version after IMK and engine startup (`0.4.0+` must still answer this handshake within 45 seconds before the new model is downloaded; Homebrew upgrades also require `kaeru-ime.rb.in` to keep the same template structure). On timeout keep the old Settings view blocked for repair. Otherwise relaunch Settings. |
| Applying or Checking | Error before receipt publication | Restore both prior bundles. Recheck the original signed bytes and probe again. Release the gate and reopen IMK only on success. |
| Restoring | Restoration or verification failed | Repair. Keep both staging directories, pending marker and recovery files. |
| Restoring | Original pair verified | Release the gate. Reopen Settings on the prior version only after the IMK host answers the startup challenge. A failed restart requires repair. |
| Any active phase | Abrupt interruption | Preserve installer state. A pending record blocks ordinary startup. Do not infer success from installed paths. |

An atomic rename publishes the fully written pending record. The pending record binds the original lease identity, token, prior receipt,
target version, both index hashes and recovery binary. The receipt rename is
the commit decision for direct installs. Homebrew also records its successful
upgrade under the child lock after receiving the host health verdict. If the
coordinator disappears before publishing the receipt, an exact child success
record, the matching verdict and verified target Caskroom allow recovery to
finish the local commit after probing the target pair again. An active child
or an uncertain result keeps the gate closed. Recovery takes the same exclusive client lock, rechecks
the signed archives against these hashes even after expiration and verifies
the files at every occupied location before moving either bundle.
A prior receipt restores the prior pair. A target receipt keeps the target.
A repeated interruption during restoration replays the same decision.
An ambiguous or damaged path keeps the gate closed for manual repair.
Run the following from the original desktop account if a crash left Settings
unavailable. Never remove the backup directories during an unresolved update.

```sh
"$HOME/Library/Input Methods/.kaeru-recovery/runner" --kaeru-mac-recover
```

The transaction token identifies pending work. Commands run synchronously
with no late callbacks. External command timeouts abort the current phase.
The [tests](../../tests/test_macos_update.py) interrupt each of the five
renames in a disposable home with synthetic packages. Native admission, crash recovery
by a surviving launcher, Keychain access and registration remain unverified.

## Homebrew transaction

Only the standard Apple Silicon prefix is supported. Homebrew owns Caskroom,
the installed receipt and its metadata. Kaeru owns its private locks and the
application receipt. Its generated recipe and the exact staged installer scripts
must match the signed release. A missing hook, unknown metadata, a different
remote, an untrusted tap or a lagging recipe disallows activation.

| State | Event | Effect |
|---|---|---|
| Preparing | Matching official tap, installed metadata and verified prior hooks | Keep each signed recipe and archive. Validate both templates as data before passing them to Homebrew. |
| Applying | Exclusive lease and matching transaction | Use the local Homebrew Cask upgrade operation as the desktop user. Disable networking, analytics, updates and cleanup. Supply the exact recipe contents and archive. No mutable tap file is evaluated. |
| Applying | Old uninstall hook | Defer removal for this transaction only. The new install hook swaps the staged pair and waits for a bounded verification reply. |
| Checking | Worker health checks pass | Confirm to Homebrew. Require successful exit and matching new Caskroom metadata and hooks before publishing the local receipt. |
| Checking | Probe fails | Reject the hook. Homebrew restores its prior installation record. Restore the bundle pair only after confirming the old Caskroom state. |
| Active | Timeout, uncertain child state, interruption or mismatched records | Preserve the pending gate, receipts and backups. Recovery verifies the surviving Homebrew version before selecting a generation. Reject ambiguous states. |

Homebrew strips custom environment variables when launching `brew ruby`.
Pass the transaction ID and both signed recipe digests as arguments. The Ruby
worker checks them before exporting the transaction ID to Cask hooks. Start the
transaction through Homebrew’s own sandbox with network denied and limited write
paths. The installed `brew ruby` launcher runs before isolation and may provision
its runtime. Require inherited isolation before loading either recipe. A second macOS
sandbox around the extractor fails on Apple Silicon. An unavailable or
incompatible Homebrew API stops the upgrade. The generated recipe template
is shared with the publisher. Earlier releases without transaction-aware hooks
require manual installation. Native sandboxing, Caskroom transitions and
signed desktop recovery require validation on a disposable macOS account.

## Why this shape

| Ground | Kind | Ref | Reconsider when |
|---|---|---|---|
| Both channels share destination paths | Requirement | [#43](https://github.com/yuru-lab/kaeru-ime/issues/43) | Homebrew installs to separate paths |
| Engine and Settings need compatible signing requirements | Rule | [Personal vault](personal-vault.md) | Credentials are independent of code identity |
