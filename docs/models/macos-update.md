# macOS installation before update activation

The [macOS slice](../plans/37-one-click-update.md#acceptance-tests-and-slices)
starts with manual installation. Both the archive and Cask install the same
two bundles. Repeat installations leave input source choices and personal
files alone. Quit Settings and finish input before installing, then log out
and back in to load the new processes. Settings still links to the release.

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

## Why this shape

| Ground | Kind | Ref | Reconsider when |
|---|---|---|---|
| Both channels share destination paths | Requirement | [#43](https://github.com/yuru-lab/kaeru-ime/issues/43) | Homebrew installs to separate paths |
| Engine and Settings need compatible signing requirements | Rule | [Personal vault](personal-vault.md) | Credentials are independent of code identity |
