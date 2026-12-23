# Update the installed IME from Settings in one click

**Goal** — [#37](https://github.com/yuru-lab/kaeru-ime/issues/37) asks for
「アップデートボタンが出てきてワンポチで切り替わるようにしたい」 and
「全 3 OS を対象にし、既存の導入方法を維持する」. One click starts the upgrade
on the current channel. Keep OS authorization prompts. No terminal, file picker,
installer wizard or browser on the successful path.

## User experience

Open [the interactive preview](37-update.html) in a browser from a checkout.
Choose an installation channel and scenario in the footer, then press
**アップデート**. Try **0.2.10 への更新を再試行** after a simulated failure. **最初から** resets
the demo. Versions, timing, composition and restart are simulated.
The preview controls are outside the proposed app.
No installer, personal data, network or OS authorization is involved.

Extend [the Settings notice](https://github.com/yuru-lab/kaeru-ime/pull/33).
Every eligible offer has just **Kaeru IME 0.2.10 が利用できます** and
**アップデート**, including first use and installs requiring OS authorization.
Keep the installed version, byte counts and release notes out of the banner.
After the click, replace the button with a spinner and a short status. Show
a [percentage](37-ui/download.png) only for measured downloads. Request OS
consent when required. If composing, wait for the user to finish or cancel.
After verification, installation and a successful startup check, automatically
[restart Kaeru IME and Settings](37-ui/restart.png) in the same session.
[Confirm success](37-ui/done.png) briefly and clear the notice automatically.
Reserve space for two lines throughout so the settings below stay in place.
Collapse the notice smoothly unless reduced motion is enabled.
No second app confirmation, OS reboot or forced input commit.
On Windows, explain that applications still using the old DLL must reopen to pick
up the change. Never close another application.

The existing startup preference controls discovery. Leave it on by default and
honor opt-out. The resident IME stays offline. No updater polling, silent install,
change of channel, data reset, downgrade button or separate model upgrade.
If the release is missing verification material or the installation is ambiguous,
show why the button is unavailable and keep the official page link.

## Delivery decision

**Recommend a signed release index for all five packages.** The owner supplies a
public verification key for the first updater-capable build and signs the index
after release checks, outside the app. Use an established signature verifier.
Keep private keys out of this repository. This can start with offline signing.
Publishing the index, changing CI, and updating the tap remain owner actions.
[OS signing and notarization](https://github.com/yuru-lab/kaeru-ime/issues/10)
are separate. Preserve OS checks and leave a channel disabled if platform policy
prevents activation. A checksum next to a replaceable download cannot establish
publisher identity on its own.

The first updater-enabled version must be installed by the existing method.
It records its channel. On [Linux](../models/ime-update.md#linux-recovery-material),
first acquire verified recovery material after the first update click.
Other platforms retain verified recovery material on installation.
Never infer ownership from the presence of a package manager. Only apply an
upgrade when both the target and recovery path are available on that machine.

## Design and inventory

Keep the notification and opt-out in `apps/kaeru-settings/src/main.ts` and
`src/config.rs`. After explicit activation, a local updater independent of the
replaceable Settings process owns the [transition](../models/ime-update.md).
The webview can request only the offer issued to it. It cannot specify a URL,
destination, executable, command line, install method or arbitrary version.
Do not run the remote one-line installer, or update the Tauri shell in isolation.

At discovery use only the existing release metadata. On click bind the signed
index to the exact stable tag shown, repository, OS, architecture, channel,
asset name, byte count and SHA-256. Limit metadata, download size and time.
For new offers reject duplicate entries, mismatched or expired metadata and
non-increasing versions. Construct only versioned official asset URLs. Restrict HTTPS redirects
to approved GitHub asset hosts. Send no user data or local settings. On Linux,
the first update requests the installed release by version only after activation.
Verify before unpacking. Reject traversal, escaping links and special files. Bound
expanded size. Revalidate from protected staging before any privileged change.

| Existing installation | Identification and replacement boundary |
|---|---|
| macOS arm64, Homebrew | Require the official tap and matching cask receipt. Use Homebrew as the user, with the exact reviewed recipe and its archive pinned to the offer. Suppress unrelated upgrades and cleanup. Require a usable previous recipe and archive. If the tap lags or cannot be pinned, wait. Never overwrite a managed install by hand. |
| macOS arm64, direct archive | Stage the input method, Settings bundle and bundled lexicon on the destination volumes. Preserve previous bundles and registration until verified. Replace the delete-first path in `platforms/macos/install-macos.sh` for upgrades. Re-register and start the input method. |
| Windows x64, Setup | Match the Inno AppId and registered location. Use the verified versioned Setup with OS elevation, unattended UI and no forced reboot. Replace process-name kills in the upgrade path. Retain the previous installer and restore registration on failure. |
| Windows x64, ZIP | Require the ZIP installer receipt and matching TSF registration. No Setup registration at this location. Stage ZIP contents and update the registered DLL, server and Settings together. Keep the loaded DLL copy until released. Never return success based only on a script exit code. |
| Linux amd64, deb | Match package ownership of the resolved Settings binary. Use OS authorization and the package manager for exactly the verified local deb. Check the planned transaction for unrelated changes. Retain the previous deb, verify package state and restart Kaeru in the user's IBus session. |
| Linux x64, archive | Match the user installation under the XDG data directory. Swap only packaged files. Preserve user models, configuration and learning. Reuse the existing component registration if valid. Avoid system writes unless required and explicitly authorized. |

The bootstrap installers write a channel receipt outside personal data and validate
its location and ownership on use. A user-writable receipt never grants authority.
For privileged methods use a protected, preinstalled updater with fixed operations,
OS-controlled elevation and private staging. Recheck ownership, version, signature
and bytes at that boundary. Do not run code from a writable user directory as admin.
Keep the original desktop user for per-user data and restarts.

Before mutation the updater binds the installed version, channel, package digest
and any cask recipe digest to the protected transaction. For recovery only, accept
exactly that prior version even if the old offer has expired. Authenticate its
signed index and match the installation, recipe and bytes again at the privilege
boundary. Never accept a different signed downgrade or take a recovery target
from the UI. Consume this authority on commit or verified restoration.

Require stable entry points on every channel to [hold new launches](../models/ime-update.md)
while draining existing input and recovering interrupted changes. Probe the new
Settings and IME using isolated profiles before allowing normal startup. Installer
hooks must defer normal launches, data migrations and model downloads. In
particular, adapt the Windows post-install actions, the Debian postinst and
the Homebrew install and uninstall hooks before enabling those channels.

## Evidence and limits

At `dfc9e11`, [publication](https://github.com/yuru-lab/kaeru-ime/blob/dfc9e1174347ccdb3f88693c71b0bc5471629647/.github/workflows/release.yml#L384-L394)
checks five packages and checksums. The public v0.2.0 release lists five packages
and five checksum files. [Homebrew](https://github.com/yuru-lab/kaeru-ime/blob/dfc9e1174347ccdb3f88693c71b0bc5471629647/scripts/release/generate-homebrew-cask.sh#L27-L48)
delegates to the [macOS installer](https://github.com/yuru-lab/kaeru-ime/blob/d554b95ea48d697559a5ee5c4ee861dadd629480/platforms/macos/install-macos.sh#L42-L61).
[Setup](https://github.com/yuru-lab/kaeru-ime/blob/d554b95ea48d697559a5ee5c4ee861dadd629480/platforms/windows/installer/kaeru-ime.iss#L19-L43)
and [ZIP](https://github.com/yuru-lab/kaeru-ime/blob/d554b95ea48d697559a5ee5c4ee861dadd629480/platforms/windows/scripts/install-tsf.ps1#L8-L14)
share a directory. Linux has separate [package](https://github.com/yuru-lab/kaeru-ime/blob/d554b95ea48d697559a5ee5c4ee861dadd629480/scripts/release/build-linux-deb.sh#L35-L37)
and [archive](https://github.com/yuru-lab/kaeru-ime/blob/d554b95ea48d697559a5ee5c4ee861dadd629480/platforms/linux/install-ibus.sh#L19-L30) locations.
Exact Homebrew pinning and rollback, privilege prompts, locked files, multi-session
coordination and desktop reactivation are unverified until exercised on each OS.

## Acceptance tests and slices

Use disposable installations with synthetic data and signed test fixtures.
Today there is no action to upgrade or recover. For each channel prove one activation
from N to N+1, no second action beyond OS consent, the new executable and Settings
version, and a real conversion in a fresh client. Compare preferences, dictionary,
learning and models before and after. Fault-inject every failure in the state model.
A channel ships only after both the upgrade and recovery tests pass.

1. **Verified packages and recovery inputs.** Define the index, offline signing
   procedure, receipts and negative fixtures in the release tooling. Verify all five
   outputs and the Homebrew recipe. No production signing in tests.
2. **First complete upgrade on Linux.** After 1 and the notification feature, implement
   the shared Settings action, handoff, recovery and Linux deb and archive paths.
   Deliver the user and privileged boundaries separately under #41.
3. **Windows Setup and ZIP.** Reuse the transaction from 2. Verify UAC refusal,
   TSF registration, a loaded old DLL and a fresh client after upgrade and recovery.
4. **macOS direct and Homebrew.** Reuse the transaction from 2 independently of 3.
   Test tap lag, signing policy, input sources and recovery. The last platform PR
   removes this plan, its preview and captures, and keeps the model and usage docs current.

## Open decision

Approve the signed-index bootstrap and the requirement to retain one recoverable
version, at the cost of extra local disk space. The alternative is to keep manual
installation wherever publisher verification or recovery is missing.
