# Windows installation identity

When a new release is found, Settings directs users to the same manual
installer or explains that the installation cannot be identified. It never
offers automatic replacement. The two installers share a machine directory.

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
```

| State | Event | Effect |
|---|---|---|
| Initial | No offer or lookup failure | No inspection or notice. |
| Initial | A newer stable release | Inspect this running Settings installation once. |
| Inspect | Read error, changed file, mismatched registration or unsupported location | Unknown, keep the official link. |
| Inspect | All facts agree | Setup or Zip. Keep the official link and name the matching method. |
| Any terminal state | Read status again | Same guidance. Closing Settings drops it. |

Inspection is synchronous on the discovery worker. No installer runs and no
lease survives it. Concurrent changes can invalidate the result. No transition
to Applying exists here. The [upgrade contract](ime-update.md) still requires
protected staging, admission control, recovery and fresh conversion probes.

1. A missing or damaged Setup key never qualifies a Setup record as ZIP.
2. A failed registration cannot publish new identity. An interrupted manual
   copy can leave mixed files. Treat mismatches as unknown and repair using
   the original installer. This provides no rollback of manual copies.
3. The installers leave clients running. Finish edits and close Kaeru and
   applications using the DLL before retrying a blocked manual installation.

Native installer behavior is unverified. On separate disposable Windows 11
machines install each distribution and check the notice, then exercise a
locked DLL, denied elevation, conflicting registration and registration
failure. Compare the prior machine record and running clients on rejection.

## Replacement under a machine lease

The isolated test coordinator requires a protected, transaction-specific directory,
exclusive admission across sessions, authorization, and independent health
and restart operations in the original user's session. No installer currently
provisions this boundary. The coordinator is compiled only for tests. Settings
retains manual guidance. Installer launch, health and verification capabilities
are injected by the harness. These tests exercise the following transitions.

| State | Event | Effect |
|---|---|---|
| Preparing | No lease, UAC refusal, mismatched ownership, invalid pair, corrupt archive or failed preflight | Stop before starting any installer. |
| Preparing | Both packages copied and independently verified in private storage, matching installation | Record the plan and exact package fingerprints before Applying. |
| Applying | Successful installer exit | Check registration and isolated startup and conversion. |
| Applying or checking | Definite failure | Restore only the exact prior package under the same lease and verify it. |
| Applying or restoring | Unknown child state or interruption | Repair. Keep the journal, refuse concurrent installation and reconcile the child first. |
| Restoring | Changed recovery evidence, failed registration or failed health check | Repair. Keep admission closed. |
| Checking or restoring | Healthy | Durably record the terminal version before requesting a single restart. Restart failure cannot repeat an install. |
| Any existing transaction | Repeated request | Reject without launching a second process. |

Setup uses a silent update mode. ZIP validates archive members before using a
dedicated script mode. Both skip normal launches, model operations, language
preferences and per-user setup. A busy DLL blocks the update. Never assume an
installer has stopped after a communication failure. The journal is retained
for repair, with no automatic recovery from an unknown process state.

Run `cargo test -p kaeru-settings --lib updates::windows` and
`python3 -m unittest discover -s tests -p test_windows_installers.py`.
On Linux and Windows the late failure test starts disposable executables, checks the restored
machine record and verifies a single restart. Actual UAC, cross-session
admission, native TSF conversion and recovery after reboot remain unverified.

## Why this shape

| Ground | Kind | Ref | Reconsider when |
|---|---|---|---|
| Both channels use the same location | Requirement | [#42](https://github.com/yuru-lab/kaeru-ime/issues/42) | Channels have separate installation roots |
| Activation requires a verified recovery path | Rule | [Upgrade model](ime-update.md) | Native upgrade and recovery probes pass |
