# IME upgrade after a click

Settings offers a stable version. Only an explicit click can start an upgrade.
Users can continue typing during download and verification. A failed installation
must report whether the old version is working or recovery is needed.

## Where the state lives

| Fact | Owner and writer | Readers |
|---|---|---|
| Offer token, exact version and installation identity | Settings backend, after successful discovery | Settings view and updater |
| Transaction ID, phase, versions, channel and recovery references | Independent updater under the installation lock, in a durable journal outside replaceable files | Progress view, updater on restart |
| Active composition and outstanding writes | Each running frontend and resident controller | Local readiness handshake, returning only busy or ready |
| Installed and running versions | Package registration, installed files, Settings and IME processes | Updater health check |

The UI is a disposable view. Never persist typed text, user paths from IPC or
credentials in the journal. Use protected storage for machine-wide installs.

A stable launcher and the platform entry points check a persistent admission
gate before loading replaceable code or accepting a new composition. Close it
under the installation lock before enumerating sessions. An arriving client
must either join the roster before closure or wait outside the installation.
While closed, permit only existing edits to finish, the independent progress
view and transaction-bound health probes. On reboot reconcile the journal
before admitting clients. Keep the gate closed through recovery and Repair.
A verified commit, verified restoration or safe pre-mutation stop reopens it.
If the platform cannot enforce admission, do not offer the upgrade.

## Linux recovery material

The installer records a stable installation identity, ownership, channel and
the initial installed version. This record grants no authority to restore.
Use the same two-item offer on first and subsequent updates. Document the
extra download and version disclosure in the [update instructions](../../README.md#アップデート).
Startup and manual discovery use the [same request](settings-update.md).
Only an accepted click can send the installed version to GitHub.

During Preparing the independent updater owns the recovery files. Under the
installation lock distinguish the following cases before entering Waiting.

| Evidence | Action | Failure |
|---|---|---|
| First install, no committed package receipt yet | Fetch the exact installed version on click. Require a fresh [Bootstrap](../rules/update-index.md) signature and complete bytes. Compare the signed package's managed files and registration to the actual installation. | Stop before mutation on mismatch, expiry or missing material. Keep the official link. |
| Committed package receipt | Revalidate the retained index, signature and package against the protected record and current installation. No network request for the installed version. | Missing or corrupt retained material stops the upgrade. Never reinterpret a broken record as a first install. |
| Unknown identity, absent installation record or unsupported channel | Do not offer an upgrade. | Show the reason and official link. |

Persist the current package, signed index, signature and receipt together before
mutation. Tie restoration authority to the active transaction only. Preflight
may validate retained material without authorizing a downgrade. Recheck under
the final privilege boundary immediately before a change. Require freshness
for a new offer and first acquisition. Only retained evidence with an exact
protected match may survive expiry. A retry after an aborted first preparation
requires another explicit click before requesting the installed package again.

On verified commit atomically promote the staged target to the retained
version with the terminal journal decision. On verified restoration keep the
prior set. Never drop the only recoverable set while the result is uncertain.
On restart reconcile this decision before new offers or any personal data use.

## States and events

A transaction belongs to one installation. Events are click, prepared, allowed,
idle, applied, healthy, restored, failure, interruption and restart. Each reply
carries the transaction ID. Failure includes timeout, refusal and cancellation.

```mermaid
stateDiagram-v2
    [*] --> Offered
    Offered --> Preparing: click
    Preparing --> Waiting: prepared and authorized
    Waiting --> Applying: all sessions idle
    Preparing --> Stopped: failure
    Waiting --> Stopped: failure
    Applying --> Checking: applied
    Checking --> Updated: healthy
    Applying --> Restoring: failure
    Checking --> Restoring: failure
    Restoring --> Stopped: restored
    Restoring --> Repair: failure
    Repair --> Restoring: authorized recovery
```

## Transitions and work alive at each edge

| State | Event or guard | Next and effects |
|---|---|---|
| Offered | Click with an unexpired token (900 seconds) and exclusive lock | Preparing. Pin the offer, start one updater and record intent before downloading. A stale offer or failed lock starts nothing. |
| Preparing | Verified target, compatible previous package, free space and authorization when needed | Waiting. Keep both versions, close network handles, close admission and start a bounded readiness handshake. Permission alone never licenses unverified bytes. |
| Waiting | Every affected session has flushed writes, has no preedit and holds a readiness lease | Applying. Prevent new composition on the retiring engine, recheck the installed version, durably record rollback intent before the first change. Release Settings for replacement. |
| Preparing or Waiting | Failure, busy deadline or lost lease | Stopped. Abort preparation, release leases, report cause and retry action. The installed version remains untouched. |
| Applying | Authorized installation finishes | Checking. Probe the target IME and Settings with an isolated temporary profile in the user's session. Keep old files and recovery inputs. |
| Checking | Target version confirmed across package, engine and Settings, isolated known conversion succeeds | Updated. Commit durably, release leases, reopen admission and start normal processes. Retain recovery material for the now-current version. |
| Applying or Checking | Failure, including partial application | Restoring. Reconcile installer status first. Restore the recorded prior installation and registration, then verify old startup and conversion. |
| Restoring | Old version verified | Stopped. Resume input and report the original failure and recovery. |
| Restoring | Recovery fails or cannot determine package state | Repair. Preserve evidence and recovery inputs, block new updates and show a specific repair action. |
| Repair | Explicit authorized recovery | Restoring. Resume the same transaction after rechecking recovery material. |
| Offered or active | Initiating view closes or reloads | Follow [view disposal](#view-disposal) for the current channel and handoff. |
| Any active phase | Updater interrupted, then restarted | Reacquire the lock via a surviving recovery entry point. Before mutation stop safely. From Applying or Checking reconcile the installer and restore unless committed. From Restoring resume idempotently. Never run two installers. |
| Any state | Duplicate click, stale reply or unexpected event | Ignore without side effects. A new check after a terminal result creates a distinct offer. |

After durable commit, automatically relaunch Kaeru IME and Settings once in
the original desktop session. Preserve edits, respect an explicitly closed
window and never restart the OS or unrelated apps. Show a spinner until the
new processes are ready, then briefly confirm success and clear the notice.
If relaunch fails, explain how to reopen Kaeru. Never repeat the update or
use a consumed recovery receipt.

During replacement and checking, neither installers nor probe processes may
write user data, accept edits, run startup migrations or trigger background
updates. Use synthetic fixtures for probes, including restoration probes.
An incompatible data migration is outside this transaction and blocks the offer.
Test a late check failure and prove the old version can read the unchanged data.

The installer may outlive its caller. Preserve a protected recovery launcher
outside the replaced paths before entering Applying. If a worker dies, release
pre-mutation leases on disconnect. After mutation the launcher owns recovery.
A deadline never implies that an installer has stopped. Wait for the OS transaction
to finish or enter Repair. Retire only updater-owned temporary files.

### View disposal

| Owner and phase | Effect of losing the initiating view |
|---|---|
| Both channels, before start | [Discard the unused offer](../../apps/kaeru-settings/src-tauri/src/updates.rs). A stale click cannot start a worker. |
| Native worker, readiness pipe still held by the view | [Close the pipe](../../apps/kaeru-settings/src-tauri/src/updates/native.rs). Preparation cannot advance to installation. A new view cannot acknowledge for its predecessor. |
| Native worker, readiness received | The worker proceeds with installation checks. Closing the view alone cannot cancel the transaction. |
| Linux archive, child started | The child runs independently. It can switch only after acquiring the exclusive lease before the deadline. A new view reads local status. |

The native worker requires the complete transaction token. A failed write,
disconnect before receipt or readiness timeout cannot grant permission to
install. Disabling automatic checks only withdraws unused automatic offers.
An interrupted worker follows the recovery rules above.

## Invariants and guards

1. One authorized activation, one installation, one verified target. The UI cannot
   supply installer parameters. Test duplicate clicks, two sessions, late joins, reboot during Applying and stale
   callbacks at every phase (levels 1 and 3).
2. No installation before publisher, channel, version, architecture and integrity
   checks pass at the final privilege boundary. Reject expired or older offers.
   Recovery can use an expired offer only for the exact former version and
   digests sealed before mutation, subject to the same signature and identity
   checks. Test this after interruption, a substituted older signed build,
   partial downloads, path replacement and missing recovery bytes (level 3).
3. No forced commit, lost writes, data deletion or automatic migration between
   package managers. Test active composition, unsaved edits, permission denial,
   loss of a session and low disk space (level 3).
4. Only Checking can declare success. Interrupt at every journal write and package
   boundary. Prove recovery after restart, including a failed rollback (level 3).

OS installers and external processes can fail between writes. Types alone cannot
prove these properties. Recovery after a machine crash, existing client DLL behavior
and multi-user readiness remain unverified until exercised in disposable OS sessions.

## Native package worker

Native package updates use an isolated Settings process.
Only a locally attested installation with a recovery route may offer it.
A package record alone is insufficient. The OS adapter must confirm
eligibility before discovery, before download and again at the handoff.

| State | Trigger | Action |
|---|---|---|
| Manual | Missing key, unsupported install, missing native prerequisite | Keep the official update link. Never invoke an installer. |
| Offered | Discovery supplies the exact stable version and unique assets | Bind a short-lived token to this installation and sizes. Retire on recheck or view reload. Automatic opt-out discards automatic offers only. A stale click cannot consume a replacement offer. |
| Preparing | Click with that token | Consume once. Pass the immutable plan over a private pipe. Fetch signed rollback material and the exact target into private staging. No URL, command or path comes from the UI. |
| Waiting | Both versions verified | Keep edits available until clean. Freeze the initiating view and release its lease before acknowledging. Apply the [view disposal rules](#view-disposal). |
| Applying | Worker receives acknowledgement | Recheck both versions and the installation. The OS adapter independently authorizes the operation, drains other clients and owns installation and recovery through the terminal decision. |
| Restarting | The OS adapter verifies activation and restarts the IME | On Windows a separate versioned worker requests exit only after OS consent and takes responsibility for relaunch in the original session. Elsewhere relaunch an open Settings window once at its original path. Suppress another discovery on the first page. |
| Error | Preparation stopped or the old installation is healthy | Restore admission before edits. A new offer requires a fresh launch. |
| Repair | Uncertain outcome after handoff or failed admission | Keep edits blocked and the official recovery link available. |

A private download directory is never privileged staging. Machine installers
must independently establish current package identity and version, lock the
installation, import bounded bytes into protected storage and repeat signature
verification. A platform without these guarantees stays on manual updates.
The initial bootstrap requires fresh signatures for both versions. A retained
installation must never silently revert to bootstrap. The protected receipt
and cached directory must either both be present or both be absent. Recheck
the retained index hash, version, identity and channel before using it.
Only a protected pending transaction with a matching seal over the plan
and both signed indexes may recover when the offer has expired. Recovery
can verify the installed target or restore the prior version. It cannot
authorize a fresh installation of the target.

The [Windows worker](windows-update.md#replacement-under-a-machine-lease)
owns server retirement and restart in the original desktop session.

## Linux archive implementation contract

A private per-user XDG installation keeps `.update/runner` for recovery,
`.update/state` for committed identity and receipt, and `current` for the
active release tree. A transaction inherits an exclusive lock on `.update/lock`.
Only the initiating Settings view may accept its expiring, single-use offer.
The child publishes a small
status record keyed by the transaction token. No keyboard or configuration data
goes into it. Direct IME and Settings starts hold shared leases. Before
switching, persist `.update/pending` with the exact recovery generation and
target, drain leases, then hold the exclusive lease through verification.
Settings releases its lease only when the view is frozen and clean. The IBus
daemon retires at idle and re-enters through the stable launcher after the gate.
If another window remains busy the deadline cancels the change.

A single atomic rename switches the symlink. Before the state commit, an
interruption with a changed link requires verified rollback. After it, only
the committed generation may be admitted. Never infer commit from the symlink.
Recovery under the same lock is mandatory at launch while pending exists.
Reopen ordinary input only after a verified outcome. An explicitly closed
Settings window remains closed. A live view automatically re-execs Settings
after the change. Recovering a completed transaction never triggers an update.

### Enabling the Linux archive channel

Build Settings with `KAERU_UPDATE_PUBLIC_KEY` set to the owner’s 32-byte
Ed25519 public key encoded as 64 hex characters. The [signature
procedure](../rules/update-index.md) applies to both releases. Never supply
private material. Packaging marks an archive only if its Settings binary
reports a pinned key. Fresh installs of marked archives use the managed layout.
An older manual install stays manual. A missing key leaves the ordinary
notification path intact. The [deb](deb-update.md), [macOS](macos-update.md)
and [Windows](windows-update.md) workers have separate admission and recovery
rules. Each distribution needs native acceptance evidence before release.

Managed Linux archive updates require x86-64 Linux, a matching registered IBus
component, Python 3, GNU timeout, a graphical session, and the bundled lexicon
(`vocab_trie.klex`). When the Pure Rust v2 model pack (`models/kaeru-v2-20m`)
is installed, the probe verifies neural conversion; before it is downloaded
(e.g., on a `v0.3.6 -> v0.4.0` upgrade), the probe verifies isolated lexical
conversion. Without these prerequisites or unique release assets, use the
official page. The isolated installer option `--no-system-ibus` deliberately
omits system registration.

The stable launcher checks the gate before reading configuration. The runner
accepts only recovery. Installation records bind the leases and update lock to
their original inodes. Waiting is durable before requesting retirement. A crash
before Applying can release that gate without obtaining a lease from a busy
view. During Applying, reserve room for both probes, release the target share
before switching, and keep rollback workspace until the decision. The isolated
Settings probe uses a synthetic profile and signals readiness only after
rendering. A separate engine probe verifies that no legacy C++ inference
shared libraries are packaged, checks the `KRUVOC01` header on `vocab_trie.klex`
(without validating full lexicon contents), and runs neural verification when
`models/kaeru-v2-20m/{explorer.k3,charlm.kclm}` is already present, or an
isolated `--lexical-only` conversion probe (`--demo-rules`, `nihongo` → `日本語`)
before the new model is downloaded. A running IBus daemon re-enters
the launcher on retirement. Settings checks its generation marker on relaunch.
Idle installations stay idle until the next IBus launch.

If recovery is blocked, stop Kaeru and close Settings. Keep the entire
`$XDG_DATA_HOME/kaeru-ime` directory (default `~/.local/share/kaeru-ime`)
as a backup by moving it to an unused sibling location. Keep the separate
configuration directory and system keyring intact. Install a verified archive
into the now vacant path. Restore needed personal files and models from that
backup, leaving the fresh launchers, registration, release trees, lock records
and update state intact. The uninstall script deletes the data directory and
must be avoided during repair.

### Isolated checks

- `cargo test --workspace` covers signed staging, gate failures, interrupted
  activation, invalid rollback evidence, and client leases.
- Run `/usr/bin/python3 tests/test_ibus_admission.py target/debug/kaeru-ime`
  after a workspace build. It uses a private IBus session and demo engine.
- For the optional desktop check set `KAERU_TEST_TREE` to an unpacked initial
  release tree, `KAERU_TEST_NEXT_BIN` to a directory holding the newer pair
  of executables, and `KAERU_NEURAL_MODEL_DIR` to the unpacked `kaeru-v2-20m`
  model directory. Use absolute paths and two builds with the same test public key. Run
  `dbus-run-session -- xvfb-run -a cargo test -p kaeru-settings --lib signed_desktop_switch -- --ignored`.
  It signs test archives with a transient test key and exercises the switch,
  native Settings rendering and neural conversion in disposable storage.
  This does not contact GitHub or replace a system installation.

## Why this shape

| Ground | Kind | Ref | Reconsider when |
|---|---|---|---|
| Keep the user's install method and require a click | Requirement | [#37](https://github.com/yuru-lab/kaeru-ime/issues/37) | The supported channels change |
| The updating process must survive replacing Settings | Installer behavior | [Windows Setup](https://github.com/yuru-lab/kaeru-ime/blob/5c1ec2369105dd8ffbb2aaca97162266764c9bdc/platforms/windows/scripts/install-identity.ps1#L131-L145) | The OS provides an atomic whole-IME replacement |
| Package verification precedes publication, local activation still needs evidence | Release policy | [Release verification](release-quality.md) | Distribution supplies equivalent installation and rollback guarantees |
| Linux can acquire its original package only after an explicit click when it was not retained | Owner decision | [#41](https://github.com/yuru-lab/kaeru-ime/issues/41#issuecomment-7964829514) | Both installers provide verified recovery bytes |
| View disposal before readiness must not authorize native replacement | Guard | [Pipe lifetime test](../../apps/kaeru-settings/src-tauri/src/updates/native/tests.rs), [archive lease tests](../../apps/kaeru-settings/src-tauri/src/updates/linux/tests.rs) | Handoff transport changes |
