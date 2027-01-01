# Windows installation identity

Settings offers one click and a UAC prompt on a signed, registered x64
installation with a protected helper. Unsupported installations keep the
manual guidance. The two installers share a machine directory.

## State and ownership

The manual installer writes one HKLM record after checking TSF registration.
It names the channel, version and directory and fingerprints the engine,
Settings and TSF DLL. Inno owns its AppId uninstall entry and TSF owns the
COM registration. These duplicate facts can disagree after a failed install.
Only agreement permits channel guidance. The record gives no authority to
install or restore a package under the [signed index](../rules/update-index.md).

```mermaid
stateDiagram-v2
    [*] --> Inspect
    Inspect --> Unknown: missing or conflicting evidence
    Inspect --> Setup: Setup record and matching Inno registration
    Inspect --> Zip: ZIP record without Inno registration
    Zip --> Preparing: click and authorization
    Setup --> Preparing: click and authorization
    Preparing --> Applying: gated and idle
    Applying --> Checking: installer exit
    Applying --> Restoring: definite failure
    Checking --> Restoring: failed probe
    Restoring --> Repair: uncertain state
    Repair --> Restoring: explicit authorized recovery
    Restoring --> Idle: prior healthy
    Checking --> Idle: updated
```

| State | Event | Effect |
|---|---|---|
| Initial | No offer or lookup failure | No inspection or notice. |
| Initial | A newer stable release | Inspect this running Settings installation once per check. |
| Inspect | Read error, changed file, mismatched registration or unsupported location | Unknown, keep the official link. |
| Inspect | All facts agree | Setup or Zip. Offer only if the protected worker, identity, key and exact release assets are available. |
| Any terminal state | Read status again | Same guidance until a fresh [update check](settings-update.md) or closure. |

Inspection is synchronous on the discovery worker. No installer runs and no
lease survives it. Concurrent changes can invalidate the result. Only the worker can advance to Applying under the [upgrade contract](ime-update.md).

1. A missing or damaged Setup key never qualifies a Setup record as ZIP.
2. A failed registration cannot publish new identity. An interrupted manual
   copy can leave mixed files. Treat mismatches as unknown and repair using
   the original installer. This provides no rollback of manual copies.
3. The installers leave clients running. Finish edits and close Kaeru and
   applications using the DLL before retrying a blocked manual installation.

On Windows 11 the Setup reinstall after a legacy uninstall passed TSF
registration and a conversion via the installed server. ZIP uses the same
preflight, tested separately on disposable NTFS directories. Denied elevation,
multiple sessions and registration failure still need native verification.

## Manual installation after a legacy uninstall

A legacy uninstall can leave an administrator-owned folder inheriting Users
write access from ProgramData. For a manual Setup or ZIP install with no
installation record, Inno entry, TSF registration or core binaries, move that
folder intact to a unique sibling (`KaeruIME.legacy-<guid>`) before creating a
protected installation directory. Never copy back or execute its contents.
Refuse linked roots, unexpected owners, other write grants and pending updates.
If a move fails, stop before copying. If creation fails, keep the backup.
Updates and registered installations still require protected paths. Setup
distinguishes a pending update (20), an unsafe destination (21), a failed
backup (22) and a busy file (23) before copying.

## Replacement under a machine lease

The installers provision a versioned copy of Settings under Program Files
and a machine installation ID. The worker runs there under the desktop account.
It obtains the original signed package on the initial click if the installer
left no signed receipt. A recorded package must be available locally for all
subsequent updates. Publish the receipt and protected hard links to the
verified package, index and signature together before reopening admission.
A damaged cache stops the next update. UAC starts the same installed copy with a one-time pipe
name and worker PID. Each side checks the other process before transferring
bounded bytes. No caller paths cross this boundary.

The authorized helper owns one named machine job with all its installers.
Console probes and installers run without opening a terminal. The installer
uses a fixed system search path and executable extensions so PowerShell can
resolve `icacls` during both installation and rollback.
A surviving child prevents a second job entering after a crash. The helper
checks the machine registration and ACLs, imports both packages, re-verifies
publisher, channel, version and hashes, and publishes a protected pending
directory before draining clients. A second logged-in session blocks the
update, including a disconnected desktop. The initiating Settings process
stays open until the engine and DLL can be replaced. If either remains
busy, revoke the gate, resume the engine and keep the original window. The original worker remains unelevated, probes in isolation and
owns the only relaunch. Duplicate requests fail closed. A disconnected probe
cannot authorize a commit. Unknown outcomes leave the gate closed.

| State | Event | Effect |
|---|---|---|
| Preparing | No lease, UAC refusal, mismatched ownership, invalid pair, corrupt archive or failed preflight | Stop before starting any installer. |
| Preparing | Both packages copied and independently verified in private storage, matching installation | Record the plan and exact package fingerprints before Applying. |
| Applying | Successful installer exit | Check registration and isolated startup and conversion. |
| Applying or checking | Definite failure | Restore only the exact prior package under the same lease and verify it. |
| Applying or restoring | Installer still running after five minutes, unknown child state or interruption | Repair. Leave the installer running, keep the journal and refuse another installation until the child has exited. |
| Restoring | Changed recovery evidence, failed registration or failed health check | Repair. Keep admission closed. |
| Checking or restoring | Healthy | Durably record the terminal version before requesting a single restart. Restart failure cannot repeat an install. |
| Any existing transaction | Repeated request | Reject without launching a second process. |

While the gate is closed, the [pipe server](../../src/tsf_server.rs) refuses new
connections and lets connected clients finish. A wake-up connection unblocks
the accept loop after clients leave. The server can retire only after commits,
learning and statistics have drained. The original desktop account probes the
installed engine with its model and lexicon in a disposable profile. After a
verified update or restoration, the [worker](../../apps/kaeru-settings/src-tauri/src/updates/windows/restart.rs)
starts the registered server once, checks the new pipe against that process and
reopens Settings. A failed restart requires repair.

Only verified restoration can replace a missing core file. In-use binaries
and reparse points block both modes. The installed launcher and server check
the gate before loading preferences, including on watchdog restart. A read-only
launcher query selects the same model and lexicon for isolated conversion.
Publish a protected receipt alongside the retained directory before opening
the gate. Resume incomplete publication from the terminal journal. A missing
directory with a surviving receipt cannot authorize bootstrap.

Setup uses a silent update mode. ZIP validates archive members (rejecting any legacy `llama.dll` or `ggml*.dll` native libraries and requiring `0.4.0+` Pure Rust v2 packages) before using a
dedicated script mode. Both skip normal launches, model operations, language
preferences and per-user setup. Target health checks require a protected
`kaeru-updater.exe` matching installed `kaeru-settings.exe`.
For `0.4.0+` in-place upgrades, both Setup (`[InstallDelete]`) and ZIP
(`install-tsf.ps1 -UpdateOnly`) installers remove any stale root-level
`llama.dll` and `ggml*.dll` from `C:\ProgramData\KaeruIME`, and
`start-kaeru-server.ps1` emits `lexicon` (plus optional `model_dir`) for
`-ProbeAssets` and starts serving `\\.\pipe\kaeru-ime-v2` within 45 seconds even
before `kaeru-v2-20m` is downloaded. Pure Rust v2 targets verify the `KRUVOC01`
header on `vocab_trie.klex` (without validating full lexicon contents) plus
`--model-dir` when `kaeru-v2-20m` is present, or an isolated lexical conversion
probe (`--demo-rules`, `nihongo` → `日本語`) before the new model is downloaded. A busy DLL blocks the update. Never assume an
installer has stopped after a communication failure. If a crash leaves the gate closed, run the original version's
`C:\Program Files\KaeruIME Updater\<version>\kaeru-updater.exe --kaeru-windows-recover`
(or `C:\Program Files\KaeruIME Updater\<version>\worker.exe --kaeru-windows-recover`
when recovering an interrupted upgrade from a version below `0.4.0`)
as the desktop user. Authorization is required. Recovery derives its plan
only from the gate. Before mutation the old installation is checked.
After recorded intent the job, both signed indexes and exact journal
must agree.
A terminal decision is rechecked before admission. An incomplete switch
restores the recorded prior package, including repeated restoration after
interruption. An ambiguous installer or changed journal requires repair.

Run `cargo test -p kaeru-settings --lib updates::windows` and
`python3 -m unittest discover -s tests -p test_windows_installers.py`.
On Linux and Windows the late failure test starts disposable executables, checks the restored
machine record and verifies a single restart. Windows also exercises pipe
ownership and exclusive access to disposable files. Actual UAC, cross-session
admission, native TSF conversion and recovery after reboot remain unverified.

Setup uses Windows PowerShell 5.1 system modules for preflight and registration.
Inheriting a PowerShell 7 module path can break Get-Acl before any files are copied.

## Why this shape

| Ground | Kind | Ref | Reconsider when |
|---|---|---|---|
| Legacy uninstall can leave a writable installation root | Windows 11 reproduction | [#64](https://github.com/yuru-lab/kaeru-ime/issues/64) | Legacy installs no longer share this path |
| Both channels use the same location | Requirement | [#42](https://github.com/yuru-lab/kaeru-ime/issues/42) | Channels have separate installation roots |
| Activation requires a verified recovery path | Rule | [Upgrade model](ime-update.md) | Native upgrade and recovery probes pass |
