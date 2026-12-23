# IME upgrade after a click (proposed)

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
extra download and version disclosure beside the update preference.
Startup discovery still uses the [existing request](settings-update.md).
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
| Offered | Valid click with exclusive lock | Preparing. Pin the offer, start one updater and record intent before downloading. A stale offer or failed lock starts nothing. |
| Preparing | Verified target, compatible previous package, free space and authorization when needed | Waiting. Keep both versions, close network handles, close admission and start a bounded readiness handshake. Permission alone never licenses unverified bytes. |
| Waiting | Every affected session has flushed writes, has no preedit and holds a readiness lease | Applying. Prevent new composition on the retiring engine, recheck the installed version, durably record rollback intent before the first change. Release Settings for replacement. |
| Preparing or Waiting | Failure, busy deadline or lost lease | Stopped. Abort preparation, release leases, report cause and retry action. The installed version remains untouched. |
| Applying | Authorized installation finishes | Checking. Probe the target IME and Settings with an isolated temporary profile in the user's session. Keep old files and recovery inputs. |
| Checking | Target version confirmed across package, engine and Settings, isolated known conversion succeeds | Updated. Commit durably, release leases, reopen admission and start normal processes. Retain recovery material for the now-current version. |
| Applying or Checking | Failure, including partial application | Restoring. Reconcile installer status first. Restore the recorded prior installation and registration, then verify old startup and conversion. |
| Restoring | Old version verified | Stopped. Resume input and report the original failure and recovery. |
| Restoring | Recovery fails or cannot determine package state | Repair. Preserve evidence and recovery inputs, block new updates and show a specific repair action. |
| Repair | Explicit authorized recovery | Restoring. Resume the same transaction after rechecking recovery material. |
| Any active phase | UI closes | Updater continues independently. A reopened view reads durable progress. |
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

## Why this shape

| Ground | Kind | Ref | Reconsider when |
|---|---|---|---|
| Keep the user's install method and require a click | Requirement | [#37](https://github.com/yuru-lab/kaeru-ime/issues/37) | The supported channels change |
| The updating process must survive replacing Settings | Installer behavior | [Windows Setup](https://github.com/yuru-lab/kaeru-ime/blob/d554b95ea48d697559a5ee5c4ee861dadd629480/platforms/windows/installer/kaeru-ime.iss#L107-L132) | The OS provides an atomic whole-IME replacement |
| Package verification precedes publication, local activation still needs evidence | Release policy | [Release verification](release-quality.md) | Distribution supplies equivalent installation and rollback guarantees |
| Linux can acquire its original package only after an explicit click when it was not retained | Owner decision | [#41](https://github.com/yuru-lab/kaeru-ime/issues/41#issuecomment-7964829514) | Both installers provide verified recovery bytes |
