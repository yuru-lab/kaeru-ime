# One click to update a Linux installation

**Goal** — [#41](https://github.com/yuru-lab/kaeru-ime/issues/41) delivers the
Linux part of [#37](37-one-click-update.md). Keep “全 3 OS を対象にし、既存の導入方法を維持する”.
Start only on **アップデート**. Keep OS consent. No terminal, browser or second app
confirmation on the successful path.

## First click

The owner chose [“初回の更新クリック後に現行版も取得する”](https://github.com/yuru-lab/kaeru-ime/issues/41#issuecomment-7964829514).
The first updater-capable install records identity and channel. It need not
contain a copy of its own finished package or the index signed after packaging.
Requiring the installer to receive those files separately would exclude users
who installed a single deb or unpacked a tarball.

Open the [preview](37-update.html#linux-deb), select a Linux channel and toggle
**初回**. [Example capture](41-ui/first.png). Downloads, restart and failures are simulated.

1. Keep the existing opt-out and single startup request. Use its release asset
   metadata to check sizes internally and detect missing or ambiguous assets.
   Never follow response URLs. Require a pinned key, a supported local
   installation and a usable recovery mechanism. Without them explain why
   and keep the official link. An offer authorizes preparation only.
2. Show only the new version announcement and **アップデート** for both
   channels on every offer. Explain the extra download and version sent to
   GitHub in the [update instructions](../../README.md#アップデート). OS consent follows the click on deb.
   The backend issues a single-use offer bound to
   that screen, exact tag, install identity and channel. Invalidate on disable,
   disposal before acceptance, supersession, expiry or changed ownership.
3. After activation under the lock, request only versioned official assets.
   For the first upgrade fetch the installed version's index and signature,
   verify freshness and download the exact signed package. Then obtain the
   new version with the same checks and require a strictly newer tag and
   signed size matching the offer. Use [#40](../rules/update-index.md) and the download limits in
   [#37](37-one-click-update.md#design-and-inventory). Show a spinner with measured progress per file.
4. If either verification fails, keep the installed version running. Explain
   whether retry or a fresh installation from the official release is needed.
   An expired installed release cannot establish its first receipt. On later
   updates keep the verified current package locally and fetch only the new
   release. Missing or corrupt retained material blocks the upgrade.

## Implementation and acceptance

Use the [transaction model](../models/ime-update.md) for both channels.
Each delivery includes a complete path with tests and a reversible rollout.

### 1. Per-user archive and shared Settings flow

- Extend `apps/kaeru-settings/src/main.ts`, its styles, `tests/updates.html`
  and the Rust `updates` commands. Accept a backend offer identifier only.
  Preserve edits. Keep the official link for ineligible installations.
  Reconnect to the active transaction
  on reopen. Keep unsupported channels on their existing notification path.
- Package an independent updater and stable admission and recovery entry
  points through `scripts/release/package-linux.sh` and
  `platforms/linux/install-ibus.sh`. Cover the desktop entry, Settings,
  `kaeru-ibus.sh`, the IME binary and direct starts. Keep the launcher,
  protected journal and prior package outside the replaceable generation.
  Reject a standalone Settings copy, dev build or mismatched IBus registration.
- For archive installs run as the installing user. Require a private, owned
  XDG installation. Stage on the destination filesystem. Validate archive
  members and size before extraction, including library links. Reject escaping
  links, devices, traversal and conflicting paths. Switch only managed files
  with a durable generation change. Preserve models and user data outside it.
- Coordinate `src/ibus/linux_ffi.rs`, `controller.rs`, Settings edits and
  pending learning writes. Hold admission through the isolated health probe.
  Automatically restart Kaeru IME and Settings in the original session. Never forcibly commit text,
  kill other clients or restart the whole IBus bus.
- Demonstrate the acceptance matrix below in a disposable XDG installation.
  A failed update reactivates the recorded generation after verification.

### 2. Machine-wide deb, after 1

Reuse the proven flow. Isolate this delivery because it adds a privileged
operation affecting other users. A rejected or rolled-back deb change must
leave archive updates usable.

- In `scripts/release/build-linux-deb.sh` package a fixed, root-owned helper
  and persistent recovery entry point. Confirm the resolved Settings path,
  architecture, version, dpkg ownership and registration. Suppress model
  downloads, normal launches and session changes in upgrade and rollback
  hooks, including interrupted configuration.
- Authenticate with OS consent before privileged work. The unprivileged
  downloader hands off bounded bytes. The helper independently checks the
  caller, trusted installation, package identity, pinned signature, version,
  freshness, contents and planned operation in root-only staging. Never trust
  user receipts, execute user paths as root or accept arbitrary arguments.
  Keep the network and user-session probes outside the privileged process.
- Serialize machine-wide under one installation lock. Require readiness across
  affected sessions or stop. Keep the exact local deb and registration for
  recovery, use the package manager for this package only, and reject
  unrelated changes. Confirm installer exit and package status after a crash
  before any retry. Return to the original desktop user for health probes.
- Prove the same matrix in a disposable Debian or Ubuntu installation plus
  permission denial, altered staging, two users, package manager contention,
  interrupted configuration and reboot. Delete this working plan, its index
  entry and capture when both deliveries pass. Keep #37's shared preview
  through the final platform delivery.

## Acceptance matrix

Use signed test releases N and N+1 with distinct versioned binaries. Reuse
`tests/test_ibus_e2e.py` for isolated client checks. Run each row on both
channels and verify synthetic dictionary, preferences, learning, history
and model contents before and after. No production keys or publication.

| Scenario | Required evidence |
|---|---|
| Off, on, ineligible, repeated clicks | Zero requests when off. One metadata request on launch when on. Zero package requests before activation. No transaction for an invalid offer, one for two racing clicks. |
| First and subsequent updates | Only the new version announcement and update button appear. One click plus OS consent if required. First fetches N and N+1, next fetches only N+2. Confirm package, running engine and Settings versions, and conversion in a fresh IBus client. |
| Successful update and relaunch failure | Keep the spinner through checks and restart. Relaunch Kaeru automatically once, without another click. Clear success automatically. If relaunch fails after commit, show how to reopen Kaeru without reinstalling. |
| Missing, expired or substituted bytes, downgrade, interrupted download, low space | No mutation. No expiry exception for first acquisition. No arbitrary recovery target. |
| Retry after interrupted first download or verified restoration | Issue a fresh single-use offer before enabling retry. Require a new click before downloading either package. After verified restoration reuse the retained package and fetch only the target. |
| Composition, unsaved edits, pending writes, late client, lost lease | Wait or stop before mutation. No lost input. No entry while admission is closed. |
| Close Settings, interrupt at each journal or package boundary, reboot | Independent progress, single writer, safe stop before mutation or verified restoration after it. |
| New startup or conversion fails, old startup also fails | Test both successful restoration and Repair. Never claim success or reopen admission until a verified terminal result. |

These paths are **unverified** until exercised with real builds and OS sessions.
The owner provisions the public key and publishes signed releases separately.
No changes to release workflows, tap, Windows or macOS activation are included.

## Why this shape

| Ground | Kind | Ref | Reconsider when |
|---|---|---|---|
| The installer discards its download directory | Implementation | [install.sh](https://github.com/yuru-lab/kaeru-ime/blob/dfc9e1174347ccdb3f88693c71b0bc5471629647/install.sh#L36-L37) | Both methods supply authenticated originals |
| No original package or detached index was present in either test tree | Measurement | [Isolated packaging probe](https://github.com/yuru-lab/kaeru-ime/issues/41#issuecomment-7964798345) | Packaging retains recovery inputs |
| A deb hook can fetch a model and affect a desktop session | Implementation | [postinst](https://github.com/yuru-lab/kaeru-ime/blob/20335609464ad5fd45fa029bfa14f331173644bb/scripts/release/build-linux-deb.sh#L144-L162) | Package lifecycle is isolated from user sessions |
