# Windows taskbar conversion setting

The Kaeru menu shows the saved live conversion preference. It does not switch the
input mode. Private and sensitive fields retain the [input restrictions](input-privacy.md).
The settings shortcut remains available if the preference cannot be read.

## State and events

[Settings](../../apps/kaeru-settings/src-tauri/src/lib.rs) owns the preference in
[encrypted settings](personal-vault.md). The [language bar](../../platforms/windows/kaeru-tsf/src/langbar.rs)
has a disposable copy for one menu only. A concurrent edit can make it stale.
The resident controller reloads saved changes on subsequent input. No preference
write goes through the shared input pipe.

```mermaid
stateDiagram-v2
    [*] --> Reading
    Reading --> Open: value or unavailable
    Open --> Saving: select enabled item
    Open --> Closed: dismiss or other action
    Saving --> Closed: result or timeout
    Closed --> [*]
```

On focus or the next periodic refresh, Settings reconciles the conversion radio
buttons even when a radio or drop-down retains keyboard focus. In-flight saves and unsaved
text or numeric edits keep their existing refresh guards.

The sibling `kaeru-settings.exe` accepts one of `--live-conversion-read`,
`--live-conversion-on` and `--live-conversion-off`. Exit 10 means off and 11 means on.
An unexpected status or a result that disagrees with the target is a failure.
This is a local command available to processes with the same access to the vault.
It cannot establish that a user clicked the menu.

Each menu opening starts a fresh interaction. Each helper call has its own reply
channel. The TSF callback waits for at most 500 ms for a reply and holds no mutable host state
while showing the menu.

| State | Event | Next state and work |
|---|---|---|
| Reading | Settings reports off or on | Open with the corresponding check |
| Reading | Launch or read failure, unexpected exit or timeout | Open with conversion disabled and a hint to check Settings |
| Open | Popup cannot acquire foreground | Closed. Destroy the temporary owner without tracking a menu |
| Open | Choose live conversion with known value | Saving. Request the opposite of the displayed value once |
| Open | Dismiss, other choice or unavailable value | Closed. Only run the selected mode or settings action, if any |
| Saving | Settings reads the expected value and saves successfully | Closed. Reopen to read again |
| Saving | Stale value, storage error, launch failure, unexpected exit or timeout | Closed. Report uncertainty and direct the user to check Settings |
| Any | Host closes or callback ends | Discard the snapshot. A started Settings process can finish independently |
| Closed or Open after timeout | Late result | The receiver is gone. No UI update or retry |

Selection requires an open menu. Other result events cannot reach a different
invocation through its private channel. The preference worker and launch worker each occupy one slot.
A timed-out worker keeps its slot. The next call and DLL unload check can release
it only after Windows signals that the thread has exited. A busy slot rejects
another call of the same kind. The shortcut can still run during a stuck read.
A timed-out save can still commit. Never kill a writer midway or claim rollback.

## Invariants and guards

1. Only the explicit target can be saved. Missing values cannot be inverted (level 1,
   optional boolean). A later click cannot toggle a concurrent edit back.
2. Settings checks the previous snapshot under the vault lock. A stale save must
   leave unrelated fields intact (level 3, concurrent-edit tests).
3. The host receives only the helper's exit status. Read and save use fixed arguments
   and distinct results for on, off and failure. No config path or input text travels
   in the arguments. The helper runs with the caller's permissions.

Windows 11 taskbar routing, sandboxed host launch permissions and cold start latency
are unverified. Test both directions in an already running app, then compare a newly
opened app after an upgrade. Verify the separate Windows Options entry opens Settings.

## macOS input menu

The [InputMethodKit menu](../../platforms/macos/KaeruIME/KaeruInputController.swift)
uses the same Settings arguments, exit codes and 500 ms deadline with the executable
inside the bundled `Kaeru Settings.app`. The deadline includes launch time.
One request can run at a time across controllers.
Opening the menu reads the preference. An unavailable read disables the item.
A click requests the opposite of the displayed checkmark. Only a confirmed save
changes the checkmark. On failure the item shows an unavailable hint and no
checkmark until the next successful read. A timeout leaves the helper free to
finish. Its result cannot update another menu. The engine picks up the saved value on subsequent input.

## Why this shape

[Input IPC cannot change settings](../plans/security-hardening.md). A short-lived
Settings invocation keeps the existing [writer and conflict check](../../src/config.rs)
outside arbitrary TSF hosts. [Button callbacks](https://learn.microsoft.com/en-us/windows/win32/tsf/language-bar)
and menu callbacks are distinct, so the right mouse button needs an explicit path.
[TrackPopupMenu](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-trackpopupmenu#remarks)
requires a foreground owner for outside-click dismissal and a queued message for
the next invocation. Check both by dismissing and immediately reopening the menu.
