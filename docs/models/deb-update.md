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

## Protected transaction

The package declares the OpenMP runtime for conversion, Python for the
isolated conversion probe and pkexec for administrator consent. It installs
a fixed root-owned copy of Settings as
`/usr/lib/kaeru-ime/kaeru-deb-update`. It has no setuid bit. Only the
authorized pkexec process with an installed desktop worker as its parent
can enter the transaction. Match the invoking UID, executable and operation
before reading the package stream. No desktop path or command line can select
a file to run as root. Without the publisher key the package stays manual.
The desktop process sends bounded bytes over pipes and runs the isolated
probes. Only the helper can create the protected transaction directory.

| State | Event | Work and result |
|---|---|---|
| Preparing | Authorized process with matching installation | Receive only the plan and the six expected files. Reverify both signatures, exact packages, space and package status before publishing the gate. For `0.4.0+` Pure Rust targets, allow removing only `/usr/lib/kaeru-ime/lib/lib{llama,ggml}*.so*`, `/usr/share/kaeru-ime/lexicon/knowledge.kgraph` and `/usr/share/doc/kaeru-ime/*`, and allow adding new files only under Kaeru's managed `/usr/{lib,share,share/doc}/kaeru-ime/` subtrees when absent on disk. |
| Preparing | Rejected request or broken connection | Discard incomplete staging. No package operation. |
| Waiting | Pending directory published | Refuse new clients. Each running daemon flushes its own input at idle and re-enters the launcher in its own session. A competing lease stops the switch on timeout. |
| Waiting | Exclusive lease, successful preflight | Persist intent before calling dpkg for exactly the new deb. |
| Applying | dpkg exits, package status and isolated user probe pass | Preserve the verified target and reopen admission by rename. The desktop process relaunches Settings. |
| Applying | Failure or authorized restart with intent | Check package status. Restore only the protected prior package and verify the original installation and probe. |
| Waiting | Restart without intent or readiness timeout | Reopen admission without mutating packages. |
| Restoring | Recovery check fails, installer state uncertain or probe unavailable | Leave the gate and evidence intact for repair. |
| Any | Duplicate writer or different identity | Reject the operation. The first writer owns its journal through the final decision. |

The helper holds an OFD write lock on dpkg’s frontend lock and checks
the database lock for a surviving dpkg before mutation or recovery.
The protected plan and both signed indexes are bound by a SHA-256 record.
A rename of `pending` to `retained` publishes the terminal decision.
Only the committed package, signature, index and installation-bound
receipt need desktop read access. The helper seals the selected side and its
index digest before publication. It can retire the previous cache while the
complete new transaction still closes admission. A persistent marker prevents
a missing cache being treated as a fresh installation. Damaged evidence stops
the update before any new download. Expiry never authorizes a new offer or
first acquisition. Recovery can use the exact pair captured by the journal.

Before publication the helper copies its verified executable out of dpkg's
replacement path, checks that the destination is executable and durably
publishes it with the gate. Only the recovery binary is executable by
desktop users inside pending. Both package directories and the plan stay
private during replacement. Each desktop probe must acknowledge its own
version within three minutes. A late target reply cannot confirm restoration.
A failed target acknowledgement triggers restoration. An unconfirmed prior
startup leaves the gate closed until a new authorized recovery.

Retirement remembers whether Kaeru was the selected IBus engine in that
session. After re-registration, restore the selection asynchronously only
if no engine is selected. Never replace another input method chosen during
the update. Verify a new client's first conversion without reselecting Kaeru.

On restart, opening Settings with a pending transaction requests fresh OS
authorization before reopening the installed program. An operator can also
run `/var/lib/kaeru-ime/pending/recover --kaeru-deb-recover` even if dpkg
interrupted the replacement of Settings. Only that surviving binary can
request elevated recovery. On success it reopens installed Settings.
No package or path arguments
are accepted. A duplicate request cannot pass the writer lock. An absent or
unavailable helper requires administrator repair. Desktop authorization,
several simultaneous users and recovery across a physical reboot remain
unverified until exercised in disposable desktop sessions.

Run `cargo test -p kaeru-settings --lib updates::deb` on amd64 Ubuntu or
Debian to check the frame limits, package identities and real isolated
dpkg transactions including successful restoration and denied recovery.
The fixture supplies simulated probe and verification results.

## Why this shape

| Ground | Kind | Ref | Reconsider when |
|---|---|---|---|
| A deb update must preserve active input and support restoration | Requirement | [#49](https://github.com/yuru-lab/kaeru-ime/issues/49) | The installation method changes |
| Release verification expects a system model on a clean install | Rule | [Linux quality checks](https://github.com/yuru-lab/kaeru-ime/blob/8511c1bbf11ed130e6535e68c35790ff2b55f522/.github/workflows/release.yml#L73-L86) | The release check supplies its own model |
