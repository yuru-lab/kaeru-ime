# Settings update notice

Settings checks GitHub once on launch by default. On every OS a newer stable
release normally shows just the new version announcement and **アップデート**.
On eligible installations the button starts the [IME update](ime-update.md)
using the original channel. Linux supports archives and deb, Windows supports
Setup and ZIP, and macOS supports direct archives and the official Homebrew Cask.
The preference explains that the first click can download two versions and send
the installed version to GitHub. Without a trusted key or a supported installation,
keep the official release link, with its destination in the tooltip and
accessible description.
Discovery never installs anything.

See the [notice](../images/settings-update.png), [progress](../images/settings-archive-progress.png) and [preference](../images/settings-update-preference.png)
captured with simulated release data and an example version.

## Where the state lives

| Fact | Owner | Written by | Read by |
|---|---|---|---|
| Preference | `src/config.rs` UserConfig.check_for_updates | Settings save | Startup and the Settings command |
| Attempt consumed | Settings Rust command, process-local flag | First call with readable settings | Subsequent calls |
| Latest version | `apps/kaeru-settings/src/main.ts` | Startup promise | Settings view |
| Offer and progress | [Updater and backend](ime-update.md) | Local status replies, one outstanding request per view | Settings view |
| Unsubmitted edits, operations in flight, input freeze | Settings view | Form controls and command handlers | Readiness check |

The view holds a snapshot of the preference. Rust checks the saved value again before
network access. Missing fields default to on. Storage errors do not authorize a request.

## States and events

Each Settings window starts in Loading. Its single startup promise identifies the reply.
Events are startup, reply (including failure or timeout), preference change, refresh,
activation, local status, readiness, dismissal and disposal (lock or close).
After loading settings, a new process reads local status before discovery,
even with discovery disabled. A second window that predates the transaction
keeps its own lease and can prevent replacement until closed.

## Diagram

```mermaid
stateDiagram-v2
  [*] --> Loading
  Loading --> Active: rejoin
  Loading --> Result: terminal status
  Loading --> Checking: idle and enabled
  Loading --> Quiet: disabled
  Checking --> Notice: newer stable and enabled
  Checking --> Quiet: other result
  Notice --> Opening: activate link
  Notice --> Active: accept offer
  Active --> Frozen: ready or rejoin during replacement
  Active --> Result: failure
  Frozen --> Result: verified terminal status
  Result --> Quiet: dismiss success
  Result --> Active: accept fresh retry
  Result --> Closed: disposal
  Active --> Closed: disposal
  Frozen --> Closed: disposal
  Opening --> Notice: launched or failed
  Opening --> Quiet: disabled
  Notice --> Quiet: disabled
  Loading --> Closed: disposal
  Checking --> Closed: disposal
  Notice --> Closed: disposal
  Opening --> Closed: disposal
  Quiet --> Closed: disposal
  Closed --> [*]
```

## Transitions

| From | Event and guard | To | Effect |
|---|---|---|---|
| Loading | Local transaction active or terminal | Active, Frozen or Result | Resume progress or show the result. Skip discovery and automatic dictionary updates. |
| Loading | Status read fails | Result | Report the error and skip discovery and automatic dictionary updates. |
| Loading | Idle and startup reads off | Quiet | No check |
| Loading | Idle and startup reads on | Checking | Start command. Repeated calls, disabled or inaccessible settings cannot send a request |
| Checking | Reply has a newer stable version and the preference is still on | Notice | Read the local offer. Show the button, an official link, or the reason and link if unavailable. Leave the form intact. |
| Notice or Result | Activate an enabled offer or retry | Active | Remove the action synchronously. Send only the single-use token. A rejected start reports the cause. |
| Active | Preparing or waiting with a draft, composition, dialog, save or refresh pending | Active | Show progress. Let users finish edits. Show percentages only for measured downloads. |
| Active | Waiting and idle | Frozen | Block edits, navigation and refresh before sending readiness once. |
| Active or Frozen | Applying, restarting or restoring | Frozen | Keep controls inert and show progress. |
| Frozen | Further waiting or interrupted status or readiness reply | Frozen | Keep polling local status without releasing the freeze or sending readiness again. |
| Active or Frozen | Backend reports error | Result | Restore controls and show the reason. Retry requires a fresh offer and another click. Otherwise keep the official link. |
| Result | Successful relaunch | Quiet | Briefly confirm success, then collapse the notice automatically. |
| Active, Frozen or Result | Discovery preference changed | Same | Disabling discovery cannot cancel a started transaction. Suppress further offers. |
| Checking | Other reply, including timeout, invalid response or failure | Quiet | No version claim |
| Notice or Result | Activate link | Opening | Ask the OS to open the fixed release page once. Show a spinner inside the same button without moving the surrounding settings while launch is pending. |
| Opening | Duplicate activation or navigation | Opening | Keep the link disabled across renders. |
| Opening | Launch finishes | Prior notice or result | Enable the link again. Report launch errors. |
| Opening | Save or refresh reads off | Quiet | Discard the notice and any late result. |
| Notice | Save or refresh reads off | Quiet | Remove notice |
| Checking, Notice, Opening, Quiet | Other save or refresh | Same | No new check |
| Any live state | Lock or close | Closed | Discard view |
| Closed | Late reply | Closed | No live view to update |

Other pairs are impossible. Startup runs once per document, only its promise can settle
once and controls require a loaded view. Progress follows one chain of local
requests. Repeated activation while active has no effect. Navigation and
refresh never start another transaction.

## Invariants

1. Only Settings can make this request. The resident IME and dictionary updates never start it.
2. A fresh client sends a GET to `https://api.github.com/repos/yuru-lab/kaeru-ime/releases/latest`
   with a fixed user agent, no body or personal fields, no redirects or automatic retries.
   GitHub sees normal network metadata including the source IP.
3. Only a newer stable tag can be offered. The browser target is always
   `https://github.com/yuru-lab/kaeru-ime/releases/latest`. Response URLs are ignored.
4. Readiness is sent at most once per transaction and only after all edits
   are resolved. An IPC interruption cannot establish a safe terminal state.

## Alive at each edge

The Rust blocking pool owns the request from startup until completion or the HTTP
deadline. Saving off or disposing cannot recall a sent request. A reply while off or
closed is discarded. Opening the page hands browsing to the OS. The updater
outlives a closed Settings view and owns the readiness deadline. Only an active
view schedules local status reads. A new view reconnects without a click.

## Guards

| Bad state | Prevention | Level |
|---|---|---|
| Repeat or disabled check | Startup and restart scenarios with mocked IPC | 3 |
| False notification | Release response table, including invalid and pre-release cases | 3 |
| Double activation, premature readiness, writes after freeze | Synthetic IPC and pending-edit scenarios in `apps/kaeru-settings/tests/updates.html` | 3 |
| Server controls browser target | Argument-free command with a constant destination | 1 |

Network and UI event order depend on external input, so types alone cannot verify them.

## Why this shape

| Ground | Kind | Ref | Overturned if |
|---|---|---|---|
| A launch checks once, users choose how to update | Requirement | [#11](https://github.com/yuru-lab/kaeru-ime/issues/11) | Automatic installation or periodic checks are requested |
| One click must preserve the installation channel and restart Settings | Requirement | [#37](https://github.com/yuru-lab/kaeru-ime/issues/37) | The installation no longer replaces Settings |
| The root package determines the release tag | Rule | [release verification](https://github.com/yuru-lab/kaeru-ime/blob/dfc9e1174347ccdb3f88693c71b0bc5471629647/scripts/release_assets.py#L124-L127) | Settings ships independently |
