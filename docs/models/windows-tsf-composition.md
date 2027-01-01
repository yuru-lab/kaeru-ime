# Windows TSF Composition & Commit Lifecycle — state model

When a user types Japanese with Live Conversion on Windows, `kaeru_tsf.dll` maintains an inline TSF composition inside the host application while talking asynchronously to `kaeru-ime.exe tsf-server` over a Named Pipe. Pressing `Enter` must reliably finalize and commit the active composition (never leaking a newline into the host application while leaving uncommitted underlined text on screen), even if the host refuses a synchronous TSF edit lock (`TF_E_SYNCHRONOUS`), a `WM_TIMER` poll races with typing, or the pipe times out, disconnects, or returns a non-action envelope.

Only the first pending edit requests a TSF write lock. Until its callback drains the queue, subsequent commits join it in order, even if a new synchronous lock might succeed. Only the latest uncommitted rendering is needed. The callback checks the target and scope before each write, then validates deferred edits against the controller. A new context, lost lock request or terminated composition retires the old queue. The controller owns delivery IDs and learning authorization. The native queue owns only the ordered host writes.

This seam is owned by `platforms/windows/kaeru-tsf/src/client_state.rs` (pure state-machine & wire-response policy), `platforms/windows/kaeru-tsf/src/text_service.rs` (TSF COM callbacks and `ITfEditSession` execution), and `platforms/windows/kaeru-tsf/src/pipe_client.rs` (background Named Pipe worker).

## Where the state lives

| Fact | Owner (path, field) | Written by | Read by | Duplicate? |
|---|---|---|---|---|
| Active TSF composition handle | `platforms/windows/kaeru-tsf/src/text_service.rs`, `InnerState.composition` | `KaeruEditSession::DoEditSession`, `ClearGhostEditSession::DoEditSession`, `OnCompositionTerminated`, `OnSetFocus`, `Deactivate` | `OnTestKeyDown`, `OnKeyDown`, `dispatch_pipe_cmd`, `KaeruEditSession` | No (TSF client owns COM handle) |
| Whether active composition is pure-ghost | `platforms/windows/kaeru-tsf/src/text_service.rs`, `InnerState.pure_ghost_composition` | `KaeruEditSession::DoEditSession`, `ClearGhostEditSession::DoEditSession`, `OnCompositionTerminated`, `Deactivate` | `OnTestKeyDown`, `OnKeyDown`, `dispatch_pipe_cmd`, `OnEndEdit` | No |
| Last rendered preedit text (for local commit fallback) | `platforms/windows/kaeru-tsf/src/text_service.rs`, `InnerState.last_preedit` | `KaeruEditSession::DoEditSession`, `ClearGhostEditSession::DoEditSession`, `OnCompositionTerminated`, `OnSetFocus`, `Deactivate` | `OnKeyDown` (local recovery), `KaeruEditSession` (diff check) | No |
| Cached input mode (`Idle` / `ZeroQuery` / `Composing` / `Converting`) | `platforms/windows/kaeru-tsf/src/text_service.rs`, `InnerState.mode_kind` | `apply_action_with_context`, `dispatch_pipe_cmd` (via `reconcile_poll_action`), `OnKeyDown` unhandled branch (via `reconcile_poll_action`), `OnTestKeyDown` (`ZeroQueryDismiss`), `OnEndEdit`, `OnCompositionTerminated`, `OnSetFocus`, `Deactivate` | `OnTestKeyDown`, `OnKeyDown` (idle check & commit timeout) | **DUPLICATE** of server `ContextState.mode` (`src/ibus/controller.rs`); can temporarily disagree after a timed-out IPC, server restart, or multi-window focus switch. Reconciled by `reconcile_poll_action` and overridden by `has_active_composition` on `Enter`/`Escape`. |
| Cached direct ASCII mode flag | `platforms/windows/kaeru-tsf/src/text_service.rs`, `InnerState.direct_mode` | `apply_action_with_context`, `dispatch_pipe_cmd` (only when `handled` or no active composition), `OnKeyDown` unhandled branch | `OnTestKeyDown`, `OnKeyDown`, `OnSetFocus`, `KaeruLangBarButton` | **DUPLICATE** of server `ContextState.direct_mode`; reconciled on every handled action. |
| Foreground eligibility and serial | `UiFocus` | Activation, Kaeru profile notifications, thread focus notifications and deactivation | Key, popup, poll and keyboard open/close paths | TSF owns the profile and focus. The serial invalidates old UI work even when both return. |
| Latest direct English reply | `CandidateUi.english_reply` | `OnTestKeyDown` replaces the receiver on each native key. Focus, context, mode and key changes discard it. | `poll_english_reply` on the popup timer | No |
| Japanese preedit poll | `CandidatePopup` holds the current Win32 timer registration and Rust `poll_id` | `update_poll_timer` and `cancel_poll` | `take_poll` matches the registration before sending the original ID | The Rust [preedit FSM](japanese-preedit.md) owns the deadline |
| Pending edit identity | `InnerState.generation` | Context change and each new render | `KaeruEditSession::DoEditSession` | A queued edit captures both counters |
| In-flight internal edit guard depth & timestamp | `platforms/windows/kaeru-tsf/src/text_service.rs`, `InnerState.internal_edit_depth`, `last_internal_edit_at` | `InternalEditGuard` (held across both `RequestEditSession` and inside `DoEditSession`) | `ITfTextEditSink::OnEndEdit` | No |
| Deferred server reset flag | `platforms/windows/kaeru-tsf/src/text_service.rs`, `InnerState.pending_reset` | `OnKeyDown` (`ApplyLocalRecovery` & synchronous flush), `OnCompositionTerminated`, `OnSetFocus`, `OnEndEdit`, `OnTestKeyDown` (`ZeroQueryDismiss`), `Deactivate` | `OnKeyDown` (flushes `reset` synchronously before `set_surrounding_text`/`ime_key_event`) | No |
| Pending host writes | `InnerState.edits` in `text_service.rs` | `EditQueue` in `client_state.rs` | `KaeruEditSession` and `commit_requires_existing_composition` | No |
| Named Pipe connection & retry cooldown | `platforms/windows/kaeru-tsf/src/pipe_client.rs`, `PipeClient.connected`, `cooldown_until_ms` | Background `kaeru-tsf-ipc` worker thread (`WorkerState`) | `OnTestKeyDown` (`can_attempt_io`), `PipeClient::send_*` | No |

## States and events

```
Client Composition State:
  Idle                      // composition == None, mode_kind in {Idle, ZeroQuery}
  GhostOnly                 // composition == Some && pure_ghost_composition == true
  ActiveComposition(mode)   // composition == Some && pure_ghost_composition == false;
                            // mode in {Composing, Converting} (or drifted Idle/ZeroQuery before reconciliation)
  AsyncCommitPending        // ActiveComposition where a commit/cancel ITfEditSession was queued with TF_ES_ASYNCDONTCARE
  Deactivated               // ITfTextInputProcessor::Deactivate completed

Events:
  TestKey(key, mods, can_io)           // ITfKeyEventSink::OnTestKeyDown
  KeyDown(key, mods)                   // ITfKeyEventSink::OnKeyDown
  IpcAction(action)                    // Validated IbusAction from tsf-server (parse_action_response == Ok)
  IpcInvalidOrNone                     // Timeout, disconnect, cooldown, queue-full, or non-action JSON envelope
  PollTimer                            // Win32 WM_TIMER -> {"type":"poll"}
  SyncEditOk                           // ITfContext::RequestEditSession(TF_ES_SYNC) returned Ok(hr) with hr >= 0
  SyncEditDeferred                     // RequestEditSession(TF_ES_SYNC) returned Err(_) or Ok(hr) with hr < 0 (e.g. TF_E_SYNCHRONOUS)
  AsyncEditRan                         // Queued TF_ES_ASYNCDONTCARE DoEditSession executed by TSF
  EndEdit(sel_changed)                 // ITfTextEditSink::OnEndEdit
  CompositionTerminated                // ITfCompositionSink::OnCompositionTerminated
  FocusChange                          // ITfThreadMgrEventSink::OnSetFocus
  Deactivate                           // ITfTextInputProcessor::Deactivate
```

### Profile and UI thread focus

Windows selects the keyboard profile. Kaeru observes the selection and thread focus independently of the document. These transitions apply across all composition states. A document change, scope restriction or termination still follows the composition table below.

```mermaid
stateDiagram-v2
  [*] --> Suspended
  Suspended --> Foreground: Kaeru active and thread focused
  Foreground --> Suspended: Either lost or service stopped
  Suspended --> Suspended: Only one condition holds
```

| From | Event | Effect |
|---|---|---|
| Inactive service | Activate | Subscribe to document, profile, thread and key events. Start with Kaeru active and the result of `IsThreadFocus`. On failure unwind subscriptions. |
| Either | Kaeru profile or thread focus notification | Update only the reported condition. Losing foreground retires the UI serial, cancels the timer, drops the pending English reply and hides the popup. Keep the same document, composition, queued input and commits. Retire deferred poll renders. |
| Either | Other profile, language-only or duplicate notification | No change. |
| Suspended | Key, timer, click, paging, language-bar mode request or open/close write | Pass keys through and skip UI work. An already queued edit still checks its document, scope and authorization. |
| Foreground | UI request or late result | Require the same foreground serial and eligible context. Clicks and wheel events must postdate the visible page’s first paint. Resume with fresh input, without replaying a dismissed popup or timer. |
| Either | Deactivate | Retire foreground before removing all subscriptions. The ordinary teardown below applies. |

## Diagram

```mermaid
stateDiagram-v2
  [*] --> Idle
  Idle --> ActiveComposition: IpcAction(visible non-ghost preedit)
  Idle --> GhostOnly: IpcAction(pure-ghost preedit)
  GhostOnly --> Idle: ZeroQueryDismiss / EndEdit / ClearGhost
  GhostOnly --> ActiveComposition: IpcAction(visible non-ghost preedit)
  ActiveComposition --> ActiveComposition: IpcAction(handled preedit update) / PollTimer(!handled)
  ActiveComposition --> Idle: KeyDown(Enter/Escape) + SyncEditOk
  ActiveComposition --> AsyncCommitPending: KeyDown(Enter/Escape) + SyncEditDeferred
  AsyncCommitPending --> Idle: AsyncEditRan
  AsyncCommitPending --> AsyncCommitPending: KeyDown(Enter/Escape) [only_if_composing=true, no double insert]
  ActiveComposition --> Idle: CompositionTerminated / FocusChange
  AsyncCommitPending --> Idle: CompositionTerminated / FocusChange
  Idle --> Deactivated: Deactivate
  GhostOnly --> Deactivated: Deactivate
  ActiveComposition --> Deactivated: Deactivate
  AsyncCommitPending --> Deactivated: Deactivate
  Deactivated --> [*]
```

## Transitions

| From | Event (sent by) | Guard | To | Effects | Notes |
|---|---|---|---|---|---|
| `Idle` / `GhostOnly` | Direct English printable character, space or editing key | no composition or shortcut | `Idle` / `GhostOnly` | Return FALSE in OnTestKeyDown. The application owns the key. Queue a prediction request only for eligible fields. The worker restores direct mode after reconnect and clears partial words after a dropped key. The popup timer reads only the latest reply. Focus changes, mode changes and handled keys discard pending replies. | Only a visible completion can capture Tab or Escape in direct mode. |
| `Idle` / `GhostOnly` | Tab accepts a completion without an inline composition | commit allowed without a composition | `Idle` / `GhostOnly` | Replace the current selection with ITfRange::SetText, collapse to its end and set the caret. Reacquire the selection for each commit. | Repeated Tab commits append once each. |
| `Idle` | `TestKey` (TSF) | `InputKeyFsm` = `PassThrough` (and not Direct English) | `Idle` | return `FALSE`; set `pending_clear_idle_context` if requested | `Enter` while `Idle` passes through as newline |
| `Idle` | `TestKey` (TSF) | `InputKeyFsm` = `ZeroQueryDismiss(pass_through=true)` | `Idle` | set `mode_kind=Idle`, hide popup, kill poll timer, fire-and-forget `reset`, return `FALSE` | — |
| `Idle` | `TestKey` (TSF) | other `InputCommand` or Direct English Tab/Escape | `Idle` | return `can_io` | Zero IPC in `OnTestKeyDown` |
| `Idle` | `KeyDown` (TSF) | any | `Idle` / `GhostOnly` / `ActiveComposition` | kill poll timer; flush `pending_focus_in` and `pending_reset` (synchronously clearing `pending_reset` only on server reply); send `set_surrounding_text` ack if needed; send `ime_key_event` (`DEFAULT_IO_TIMEOUT_MS`); apply `IpcAction` if handled/commit | `IpcInvalidOrNone` returns `FALSE` |
| `Idle` | `PollTimer` (Win32) | — | `Idle` / `GhostOnly` | send `poll`; update `mode_kind` via `reconcile_poll_action`; apply if `handled`, else update poll timer | — |
| `Idle` | `EndEdit` (TSF) | `sel_changed && ZeroQuery && !internal_edit` | `Idle` | set `mode_kind=Idle`, hide popup, kill poll timer, fire-and-forget `reset` | — |
| `Idle` | `CompositionTerminated` / `FocusChange` (TSF) | — | `Idle` | clear composition/preedit, hide popup, kill poll timer | — |
| `Idle` | `Deactivate` (TSF) | — | `Deactivated` | unadvise sinks, kill timer, hide popup, fire-and-forget `focus_out`, disconnect pipe | — |
| `GhostOnly` | `TestKey` (TSF) | `ZeroQueryDismiss(pass_through=true)` | `Idle` | hide popup, kill timer, `reset`, `clear_pure_ghost_composition` (with sync->async fallback), return `FALSE` | Pure-ghost does NOT activate the non-ghost `Enter`/`Escape` guard |
| `GhostOnly` | `TestKey` (TSF) | other | `GhostOnly` | delegate to `InputKeyFsm` + `can_io` | — |
| `GhostOnly` | `KeyDown` (TSF) | any | `Idle` / `GhostOnly` / `ActiveComposition` | kill poll timer; send `ime_key_event`; on `handled` apply action; on `dismiss_ui` clear pure ghost | `IpcInvalidOrNone` returns `FALSE` |
| `GhostOnly` | `PollTimer` / `EndEdit` / `CompositionTerminated` / `FocusChange` | — | `Idle` / `GhostOnly` | clear ghost composition via `ClearGhostEditSession` (sync->async fallback, `InternalEditGuard` held inside `DoEditSession`) | — |
| `GhostOnly` | `Deactivate` (TSF) | — | `Deactivated` | unadvise sinks, kill timer, disconnect pipe | — |
| `ActiveComposition` | `TestKey` (TSF) | `key in {Enter, Escape}` and `!ctrl && !alt && !super_or_meta && !is_release` | `ActiveComposition` | return `TRUE` unconditionally | Overrides drifted `mode_kind` and pipe cooldown (`!can_io`) so `Enter` never leaks a newline |
| `ActiveComposition` | `TestKey` (TSF) | any other key/modifier (e.g. `Ctrl+Enter`, `Alt+Enter`, chars) | `ActiveComposition` | delegate to `InputKeyFsm` + `can_io` | Preserves `Ctrl+Enter` partial commit and host shortcuts |
| `ActiveComposition` | `KeyDown(Enter)` (TSF) | `!ctrl && !alt && !super_or_meta` | `Idle` or `AsyncCommitPending` | kill poll timer immediately; flush `pending_reset` if armed; send `ime_key_event` with `COMMIT_IO_TIMEOUT_MS`; on `IpcAction(handled)` apply server commit (`only_if_composing=true` via `commit_requires_existing_composition`); on `IpcInvalidOrNone` or `!handled && commit_text.is_none()` synthesize local commit (`commit_text=Some(last_preedit)`, `only_if_composing=true`, `mode=Idle`), send fire-and-forget `reset` (arming `pending_reset=true` whenever `!sent`), return `TRUE` | Never returns `FALSE` for bare/`Shift+Enter` while non-ghost composition is active |
| `ActiveComposition` | `KeyDown(Escape)` (TSF) | `!ctrl && !alt && !super_or_meta` | `Idle` or `AsyncCommitPending` | kill poll timer; flush `pending_reset` if armed; send `ime_key_event`; on `IpcAction(handled)` apply; on `IpcInvalidOrNone` or `!handled && commit_text.is_none()` synthesize local cancel (`commit_text=None`, `preedit.visible=false`, `only_if_composing=true`, `mode=Idle`), send fire-and-forget `reset` (arming `pending_reset=true` whenever `!sent`), return `TRUE` | Never leaves composition stuck on Escape |
| `ActiveComposition` | `KeyDown(other)` (TSF) | — | `ActiveComposition` or `Idle` | kill poll timer; send `ime_key_event` (`DEFAULT_IO_TIMEOUT_MS`); on `IpcAction(handled)` apply; on `IpcAction(!handled, commit_text=Some)` apply and return `FALSE`; on unhandled non-commit keep `mode_kind` guarded by `reconcile_poll_action` | — |
| `ActiveComposition` | `PollTimer` (Win32) | `IpcAction(handled)` | `ActiveComposition` or `Idle` | apply via `apply_action_with_context` (reconciles both `mode_kind` and `composition`) | — |
| `ActiveComposition` | `PollTimer` (Win32) | `IpcAction(!handled)` or `IpcInvalidOrNone` | `ActiveComposition` | `reconcile_poll_action` refuses `Idle`/`ZeroQuery` downgrade; only update poll timer | Prevents silent `mode_kind` drift while composition stays open |
| `ActiveComposition` | `SyncEditOk` (TSF) | commit/cancel action | `Idle` | `DoEditSession` already took `composition`, set text, cleared display attrs, called `EndComposition`, updated `last_internal_edit_at` | — |
| `ActiveComposition` | `SyncEditDeferred` (TSF) | `RequestEditSession(SYNC)` returned `Err` or `Ok(hr < 0)` (e.g. `TF_E_SYNCHRONOUS`) | `AsyncCommitPending` (for commit/cancel) or `ActiveComposition` (for preedit update) | immediately retry `RequestEditSession(..., TF_ES_ASYNCDONTCARE | TF_ES_READWRITE)` | Closes silent drop on `Ok(TF_E_SYNCHRONOUS)` |
| `ActiveComposition` | `EndEdit` (TSF) | — | `ActiveComposition` | ignored (`mode_kind` is not `ZeroQuery`, and `InternalEditGuard` covers internal edits) | — |
| `ActiveComposition` | `CompositionTerminated` / `FocusChange` (TSF) | — | `Idle` | clear `composition`, `edits`, `last_preedit`, `mode_kind=Idle`, hide popup, kill poll timer, send `reset` / `focus_*` (arming `pending_reset=true` if disconnected or `focus_in` cannot clear server `Composing`) | Prevents stale server `Composing` across reconnects |
| `ActiveComposition` | `Deactivate` (TSF) | — | `Deactivated` | clear state (`composition`, `edits`, `pending_reset`), kill timer, disconnect pipe | — |
| `AsyncCommitPending` | Another write | Same context | `AsyncCommitPending` | Append a commit or replace a pending preedit on input. While a write lock is outstanding, a poll without a commit or deletion can refresh the popup and timer without an inline edit. Keep the queued input and its generation. | Prevents a synchronous write overtaking a deferred one |
| `AsyncCommitPending` | `AsyncEditRan` (TSF) | — | Latest surviving edit | `KaeruEditSession::DoEditSession` acquires `InternalEditGuard`, takes `composition`, consumes the first edit, sets committed text, clears attrs, moves caret to end, calls `EndComposition` | `InternalEditGuard` suppresses self-triggered `OnEndEdit` |
| `AsyncCommitPending` | `TestKey(Enter/Escape)` (TSF) | `!ctrl && !alt && !super_or_meta` | `AsyncCommitPending` | `composition.is_some()` is still true -> returns `TRUE` | Prevents newline leak before async edit runs |
| `AsyncCommitPending` | `KeyDown(Enter/Escape)` (TSF) | `!ctrl && !alt && !super_or_meta` | `AsyncCommitPending` | local recovery queues session with `only_if_composing=true`; when it runs after the first async commit took `composition`, `only_if_composing=true` skips insertion at the selection so text is never duplicated (while a rapid subsequent `Idle` literal commit sees a pending commit and keeps `only_if_composing=false` so it still inserts after the commit) | Eliminates double-commit race without blocking rapid `Idle` literals |
| `AsyncCommitPending` | `PollTimer` / `EndEdit` | — | `AsyncCommitPending` | `reconcile_poll_action` / `InternalEditGuard` keep state safe until `AsyncEditRan` | — |
| `AsyncCommitPending` | `CompositionTerminated` / `FocusChange` / `Deactivate` | — | `Idle` / `Deactivated` | clears `composition` and `edits`; because both server and local composition commits set `only_if_composing=true` via `commit_requires_existing_composition`, any late queued `DoEditSession` sees `st.composition.take() == None` and skips insertion at the selection | Safe no-op on late async edit (never duplicates text) |
| `Deactivated` | any | — | `Deactivated` | sinks are unadvised and pipe worker is shut down; impossible by construction unless TSF invokes a stale COM ref, in which case `active_context == None` and `pipe` is disconnected so handlers return `Ok(false)` / `Ok(())` | — |

## Invariants

1. **No leaked newline on active composition**: While in the foreground, whenever `composition.is_some() && !pure_ghost_composition`, pressing bare `Enter` or `Shift+Enter` (`!ctrl && !alt && !super_or_meta`) ALWAYS returns `TRUE` from `OnTestKeyDown` and `TRUE` from `OnKeyDown`, and schedules/executes a composition-ending commit edit session.
2. **No silent edit drop on `TF_E_SYNCHRONOUS`**: Every read-write `RequestEditSession(..., TF_ES_SYNC | TF_ES_READWRITE)` inspects both outer `Result` and inner `HRESULT` (`needs_async_edit_session`) and retries with `TF_ES_ASYNCDONTCARE | TF_ES_READWRITE` whenever either fails.
3. **No `mode_kind` downgrade on unhandled poll**: A `!action.handled` response NEVER transitions `mode_kind` to `Idle` or `ZeroQuery` while `composition.is_some() && !pure_ghost_composition`.
4. **Strict action wire framing**: Non-action server JSON envelopes (`{"type":"error",...}`, `{"type":"surrounding_ok"}`, `{"type":"shutdown"}`, or objects lacking boolean `"handled"`) are NEVER deserialized as `IbusAction`.
5. **No duplicate commit on queued async sessions (server or local)**: Both locally synthesized commit sessions and server commit sessions scheduled against an active non-ghost composition (`commit_requires_existing_composition`) set `only_if_composing = true` and only commit into an existing `ITfComposition` (skipping insertion at the selection if `OnCompositionTerminated`, `OnSetFocus`, `Deactivate`, or an earlier commit already cleared `composition`), while `edits` ensures rapid subsequent `Idle` literal commits still insert cleanly.
6. **Async edit self-suppression**: `InternalEditGuard` is held inside both `KaeruEditSession::DoEditSession` and `ClearGhostEditSession::DoEditSession`, so deferred async commits/ghost clears never cause `OnEndEdit` to mistake Kaeru's own `SetSelection` for a user caret move.
7. **No stale server `Composing` after disconnected recovery/termination**: Whenever a fire-and-forget `reset` cannot be queued on a connected pipe (timeout, disconnect, cooldown, or full queue), `pending_reset` is armed (`next_pending_reset_after_notify`) and flushed synchronously at the start of `OnKeyDown` before surrounding-text sync or key dispatch, clearing only when `tsf-server` returns a valid response (`next_pending_reset_after_flush`).
8. A suspended service cannot show candidates, start a poll or write the keyboard open/close compartment.

Context push, pop and document focus changes invalidate queued renders and cancel popup callbacks. Dispatch checks context identity and input eligibility before sending a popup request and before applying the reply. Polls and candidate clicks never open a new pipe connection.

## Alive at each edge

| Transition | Still running | Owner | Ended by | If it finishes late |
|---|---|---|---|---|
| `KeyDown` -> `PipeClient::send_request_with_timeout` | Background `kaeru-tsf-ipc` worker reading/writing Named Pipe (`OVERLAPPED`) | `PipeClient` (holds `DllObjectGuard`) | Server reply before `timeout_ms`, or `CancelIoEx` + `disconnect()` on timeout | UI thread already returned `None` after `timeout_ms + 25ms`, ran local recovery, and armed `pending_reset = true` (since worker disconnected on timeout); worker closes stale pipe handle so late server bytes are never read, and the next `OnKeyDown` flushes `reset` synchronously after reconnect |
| Foreground lost | An English prediction can still finish on the pipe worker | The worker owns the sender | Completion or disconnect | The receiver is gone. Ignore results from an earlier foreground serial. |
| `update_poll_timer` | One Win32 timer registration for the action | `CandidatePopup` | Key, replacement, focus change, termination, deactivation or timer delivery | Ignore stale registration numbers. Report a failed registration via `timer_failed` with the original `poll_id`. A pending response re-arms the timer without repainting. |
| `SyncEditDeferred` -> `RequestEditSession(TF_ES_ASYNCDONTCARE)` | Queued COM edit | TSF context | `DoEditSession` | Reject obsolete preedit renders. A queued commit survives a newer render for the same eligible context. A queued poll render requires its original foreground serial. A context change invalidates both, even on return to the original context. |

## Guards

| Bad state | Prevented by | Level (1–5) |
|---|---|---|
| A late popup or open/close update after a profile switch or Alt+Tab | `UiFocus` checks both conditions and the current serial. TSF may deliver either notification first. | 3 |
| `Ok(TF_E_SYNCHRONOUS)` drops commit edit session | `needs_async_edit_session` checks `matches!(res, Ok(hr) if hr >= 0)` in `platforms/windows/kaeru-tsf/src/client_state.rs`, wired into `request_readwrite_edit_session`; unit + mutation tested | 4 (cannot enforce TSF COM return semantics at level 1 without mocking COM) |
| `OnTestKeyDown` passes `Enter`/`Escape` through while composition is open | `decide_test_key_down` prioritizes `has_active_composition` over `mode_kind` and `can_attempt_io`; exhaustive mode × key × modifier × `can_io` transition-table tests | 3 + 4 |
| `OnKeyDown` leaks `Enter` newline on IPC timeout/disconnect/desync | `resolve_key_down_outcome` returns `KeyDownOutcome::ApplyLocalRecovery` with `commit_text: Some(last_preedit)` and `consumed = true`; transition-table + mutation tests | 3 + 4 |
| `WM_TIMER` `!handled` poll downgrades `mode_kind` to `Idle` while composition is open | `reconcile_poll_action` refuses `Idle`/`ZeroQuery` downgrade when `!handled && has_active_composition`; transition-table + mutation tests | 3 + 4 |
| Server error / `surrounding_ok` / `shutdown` parsed as `IbusAction::default()` | `parse_action_response` requires a JSON object without `"type"` and with boolean `"handled"`; negative envelope tests + mutation tests | 3 + 4 |
| Double text insertion if a deferred async server or local commit runs after `composition` was cleared | `commit_requires_existing_composition` + `EditQueue::has_commit` set `PendingEdit.only_if_composing = true` for active-composition commits without suppressing rapid subsequent `Idle` literals. Covered by the queue order test | 3 + 4 |
| Stale server `ContextMode::Composing` resurrects committed/cancelled text after pipe timeout/disconnect | `pending_reset` armed by `next_pending_reset_after_notify` whenever `send_fire_and_forget_if_connected` returns `false`, flushed synchronously in `OnKeyDown` via `next_pending_reset_after_flush`; unit + mutation tested | 3 + 4 |

## Unknown

- Exact timing and frequency of `TF_E_SYNCHRONOUS` locks across specific Windows 11 host applications (WinUI 3 Notepad, Chromium/Edge, Electron/VS Code, Microsoft Word, RichEdit) and live visual verification of pressing `Enter` mid-live-conversion on Windows 11 cannot be executed on this Linux development host. Settled by running the built `kaeru_tsf.dll` + `kaeru-ime.exe tsf-server` on Windows 11 with Live Conversion enabled in Notepad, Chrome, and VS Code.

Windows 11 event ordering is unverified. Switch to another IME with Japanese candidates open and with English predictions pending. Also Alt+Tab away during composition. Check that the popup stays hidden, polling stops, and the other profile’s open/close value stays unchanged. Return in both orders, confirm new input works, and verify a deferred commit in the same document appears once.

Manual regression check on Windows Chrome: accept two consecutive predictions with Tab, check both appear once and the caret follows them. Switch to A and type `abc XYZ 123`, use Backspace, then accept a visible English completion with Tab. Check that ordinary typing also works when suggestions are disabled.

## Why this shape

Two Chrome crashes during chained Tab completion reached Windows text input from the no-composition `InsertTextAtSelection(TF_IAS_NOQUERY)` call. Using the selection range shares the same edit path as composition commits. Direct English needs native key delivery even if the prediction worker is busy.

| # | Ground | Kind | Ref | Overturned if |
|---|---|---|---|---|
| G1 | In `windows` 0.58, `ITfContext::RequestEditSession` returns `WinResult<HRESULT>` (`phrSession`), so a host refusing a synchronous lock returns `Ok(TF_E_SYNCHRONOUS)` (`0x80040208`) rather than `Err`; checking only `.is_err()` silently skips the `TF_ES_ASYNCDONTCARE` fallback and leaves the composition uncommitted. | platform limit | [platforms/windows/kaeru-tsf/src/client_state.rs#L121-L129](https://github.com/yuru-lab/kaeru-ime/blob/00871bd2aa880e9acc33d2a365b2e37c05f866f4/platforms/windows/kaeru-tsf/src/client_state.rs#L121-L129) | `windows` crate changes `RequestEditSession` to map failing `phrSession` HRESULTs into `Err`. |
| G2 | An explicit conversion can outlast the short poll timeout. Enter uses the longer commit timeout and local recovery. A new pipe connection gets a separate context namespace and disconnect drops the old contexts. | platform limit | [connection lifetime](https://github.com/yuru-lab/kaeru-ime/blob/00871bd2aa880e9acc33d2a365b2e37c05f866f4/src/tsf_server.rs#L233-L297), [scope](https://github.com/yuru-lab/kaeru-ime/blob/00871bd2aa880e9acc33d2a365b2e37c05f866f4/src/ibus/mod.rs#L10-L39), [client recovery](https://github.com/yuru-lab/kaeru-ime/blob/00871bd2aa880e9acc33d2a365b2e37c05f866f4/platforms/windows/kaeru-tsf/src/client_state.rs#L275-L342) | An explicit conversion can no longer block the client. |
| G3 | `handle_stdio_command_json` and `tsf_server.rs` emit non-action JSON envelopes (`{"type":"surrounding_ok"}`, `{"type":"error",...}`, `{"type":"shutdown"}`), which `serde_json::from_str::<IbusAction>` silently accepts as `IbusAction::default()` (`handled: false, mode: Idle`) because all `IbusAction` fields have `#[serde(default)]`. | rule | [src/ibus/stdio.rs#L236-L241](https://github.com/yuru-lab/kaeru-ime/blob/00871bd2aa880e9acc33d2a365b2e37c05f866f4/src/ibus/stdio.rs#L236-L241), [src/tsf_server.rs#L274-L284](https://github.com/yuru-lab/kaeru-ime/blob/00871bd2aa880e9acc33d2a365b2e37c05f866f4/src/tsf_server.rs#L274-L284) | The wire protocol wraps every server response in a single tagged enum on both server and all clients. |
| G4 | Extracting pure TSF client policy into an OS-agnostic `client_state` module lets Linux CI and local development run unit, transition-table, and mutation tests against the exact decision logic compiled into `kaeru_tsf.dll` without requiring a Windows host. | requirement | [platforms/windows/kaeru-tsf/src/lib.rs#L1-L18](https://github.com/yuru-lab/kaeru-ime/blob/00871bd2aa880e9acc33d2a365b2e37c05f866f4/platforms/windows/kaeru-tsf/src/lib.rs#L1-L18) | All CI and development runs execute natively on Windows with automated TSF host harnesses. |
| G5 | TSF separately reports activation of a specific profile and UI focus of a thread. | platform limit | [OnActivated](https://learn.microsoft.com/en-us/windows/win32/api/msctf/nf-msctf-itfactivelanguageprofilenotifysink-onactivated), [ITfThreadFocusSink](https://learn.microsoft.com/en-us/windows/win32/api/msctf/nn-msctf-itfthreadfocussink), [IsThreadFocus](https://learn.microsoft.com/en-us/windows/win32/api/msctf/nf-msctf-itfthreadmgr-isthreadfocus) | TSF provides a single lifecycle event covering both conditions. |

**Ruled out**
- Blocking indefinitely on the Named Pipe inside `OnKeyDown` until `tsf-server` responds: ruled out by `docs/architecture/overview.md` G1 (a stalled server must never freeze Windows host apps).
- Performing IPC inside `OnTestKeyDown` to verify server mode: ruled out by `docs/architecture/overview.md` G1 (`OnTestKeyDown` must remain zero-I/O and `<1µs`).
- Dropping `#[serde(default)]` from `IbusAction` alone without rejecting `"type"` envelopes: still fragile to partial payloads and requires separate handling for `set_surrounding_text` acks (G3).
