# Settings update notice

Settings checks GitHub once on launch by default. On every OS a newer stable
release shows just the new version announcement and **アップデート**. The link
opens the official release page. Its tooltip and accessible description say where it leads.
The check never blocks editing or installs anything.

See the [notice](../images/settings-update.png) and [preference](../images/settings-update-preference.png)
captured with simulated release data and an example version.

## Where the state lives

| Fact | Owner | Written by | Read by |
|---|---|---|---|
| Preference | `src/config.rs` UserConfig.check_for_updates | Settings save | Startup and the Settings command |
| Attempt consumed | Settings Rust command, process-local flag | First call with readable settings | Subsequent calls |
| Result | `apps/kaeru-settings/src/main.ts` | Startup promise | Settings view |

The view holds a snapshot of the preference. Rust checks the saved value again before
network access. Missing fields default to on. Storage errors do not authorize a request.

## States and events

Each Settings window starts in Loading. Its single startup promise identifies the reply.
Events are startup, reply (including failure or timeout), preference change, refresh,
link activation and disposal (lock or close). A new process starts afresh.

## Diagram

```mermaid
stateDiagram-v2
  [*] --> Loading
  Loading --> Checking: enabled
  Loading --> Quiet: disabled
  Checking --> Notice: newer stable and enabled
  Checking --> Quiet: other result
  Notice --> Opening: activate link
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
| Loading | Startup reads off | Quiet | No check |
| Loading | Startup reads on | Checking | Start command. Repeated calls, disabled or inaccessible settings cannot send a request |
| Checking | Reply has a newer stable version and the preference is still on | Notice | Insert notice without rebuilding the form |
| Checking | Other reply, including timeout, invalid response or failure | Quiet | No version claim |
| Notice | Activate link | Opening | Ask the OS to open the fixed release page once. Show a spinner inside the same button without moving the surrounding settings while launch is pending. |
| Opening | Duplicate activation or navigation | Opening | Keep the link disabled across renders. |
| Opening | Launch finishes | Notice | Enable the link again. Report launch errors. |
| Opening | Save or refresh reads off | Quiet | Discard the notice and any late result. |
| Notice | Save or refresh reads off | Quiet | Remove notice |
| Checking, Notice, Opening, Quiet | Other save or refresh | Same | No new check |
| Any live state | Lock or close | Closed | Discard view |
| Closed | Late reply | Closed | No live view to update |

Other pairs are impossible. Startup runs once per document, only its promise can settle
once, controls require a loaded view, and only the notice provides a link.

## Invariants

1. Only Settings can make this request. The resident IME and dictionary updates never start it.
2. A fresh client sends a GET to `https://api.github.com/repos/yuru-lab/kaeru-ime/releases/latest`
   with a fixed user agent, no body or personal fields, no redirects or automatic retries.
   GitHub sees normal network metadata including the source IP.
3. Only a newer stable tag can appear. The browser target is always
   `https://github.com/yuru-lab/kaeru-ime/releases/latest`. Response URLs are ignored.

## Alive at each edge

The Rust blocking pool owns the request from startup until completion or the HTTP
deadline. Saving off or disposing cannot recall a sent request. A reply while off or
closed is discarded. Opening the page hands browsing to the OS.

## Guards

| Bad state | Prevention | Level |
|---|---|---|
| Repeat or disabled check | Startup and restart scenarios with mocked IPC | 3 |
| False notification | Release response table, including invalid and pre-release cases | 3 |
| Server controls browser target | Argument-free command with a constant destination | 1 |

Network and UI event order depend on external input, so types alone cannot verify them.

## Why this shape

| Ground | Kind | Ref | Overturned if |
|---|---|---|---|
| A launch checks once, users choose how to update | Requirement | [#11](https://github.com/yuru-lab/kaeru-ime/issues/11) | Automatic installation or periodic checks are requested |
| The root package determines the release tag | Rule | [release verification](https://github.com/yuru-lab/kaeru-ime/blob/dfc9e1174347ccdb3f88693c71b0bc5471629647/scripts/release_assets.py#L124-L127) | Settings ships independently |
