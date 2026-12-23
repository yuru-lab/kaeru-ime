# Debian package configuration during an IME update

Installing Kaeru for the first time sets up a local model and desktop
registration. Replacing the package must leave input sessions and models
alone, even when dpkg repeats configuration after an interruption. The
[IME transaction](ime-update.md) owns authorization, readiness and recovery.

## Package state

dpkg owns the installed version, architecture, paths and configuration
status. The package includes the IBus XML. No hook launches Kaeru to
regenerate it. Each configure selects the target layout from the local
keyboard settings so a build host cannot impose its keymap. During configuration, dpkg's postinst publishes a root-owned
directory at `/var/lib/kaeru-ime` by rename. It holds a random installation
UUID (`install-id`), a file for shared client locks (`leases`) and the
original inode number (`leases.inode`). Clients can read these files.
Only root can change them. No package payload replaces this directory.
The application validates the installed package, paths and lease metadata.
It checks for a pending transaction before and after acquiring the shared
lock. Linux open-file-description locks require a writable descriptor for
exclusive access, so read-only clients cannot exclude other users. The identity by itself cannot authorize a change.

```mermaid
stateDiagram-v2
    [*] --> Absent
    Absent --> Recorded: configure publishes complete directory
    Absent --> Absent: interrupted before rename
    Recorded --> Recorded: configure again or replace package
    Recorded --> Removed: explicit removal
    Removed --> Recorded: reinstall and restore setup
    Removed --> Absent: purge without recovery data
    Recorded --> Damaged: identity or lease invalid
    Damaged --> Damaged: configure again
    Recorded --> Absent: purge with only generated metadata
    Damaged --> Absent: purge with only generated metadata
```

| State | Hook or event | Effect |
|---|---|---|
| Absent | Configure | Publish the identity and lease together. Only a first installation with no previously configured version may then run model and desktop setup. |
| Absent | Failure before publication | Configuration fails. A retry starts anew. No desktop or model work has started. |
| Recorded or damaged | Configure, including retries and rollback | Preserve the directory and return. A damaged record cannot establish eligibility. |
| Any | Abort or replacement callbacks, including postrm from a managed version | No side effects. dpkg decides the next package status. |
| Removed | Reinstall | Consume the removal marker before restoring first-install setup. |
| Any | Explicit removal or purge | Removal preserves the records and marks the desktop registration as removed. Purge retires only the generated metadata when no additional recovery material is present. |
| Any | Interruption after publication | dpkg may need to finish configuration. The next configure skips setup even without a version argument. |

## Invariants and checks

1. The lease inode and installation identity survive replacement and
   restoration. The package manager serializes its synchronous callbacks.
2. Only reinstallation after explicit removal replays initial setup.
   A first install interrupted during setup may require manual input source
   selection. The regular IBus launcher can obtain a missing model on first use.
3. A failed or interrupted package operation is never proof of success.
   Inspect dpkg status and verify the running product as in the transaction model.

Run `python3 tests/test_deb_update.py` as an unprivileged Debian or Ubuntu
user. The test uses synthetic payloads, a private dpkg root, redirected
hook paths and desktop stand-ins. OS authorization, full desktop sessions
and reboot recovery remain unverified by this package test.

## Why this shape

| Ground | Kind | Ref | Reconsider when |
|---|---|---|---|
| A deb update must preserve active input and support restoration | Requirement | [#49](https://github.com/yuru-lab/kaeru-ime/issues/49) | The installation method changes |
| Release verification expects a system model on a clean install | Rule | [Linux quality checks](https://github.com/yuru-lab/kaeru-ime/blob/8511c1bbf11ed130e6535e68c35790ff2b55f522/.github/workflows/release.yml#L73-L86) | The release check supplies its own model |
