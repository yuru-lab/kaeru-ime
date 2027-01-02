# State models

One file per seam that starts or abandons async work, retries, has a lifecycle, or owns a
shared resource. Each follows the model template in the groundwork plugin's `guides/state-model.md`: where the
state lives, states and events, diagram, complete transition table, invariants, work alive
at each edge, guards with their level, and *Why this shape*.

| Model | Seam | Status |
|---|---|---|
| [windows-tsf-composition.md](windows-tsf-composition.md) | Windows TSF composition, edit-session fallback, poll reconciliation, and Enter/Escape commit recovery (`platforms/windows/kaeru-tsf/`) | Current |
| [windows-live-conversion.md](windows-live-conversion.md) | Taskbar preference and Settings handoff | Current |
| [windows-update.md](windows-update.md) | Setup and ZIP registration and Settings guidance | Implemented in part |
| [diagnostics-self-test.md](diagnostics-self-test.md) | The launch self-test run by "診断情報をコピー" in Kaeru Settings (`apps/kaeru-settings/src-tauri`) | Design, not built |
| [diagnostic-log.md](diagnostic-log.md) | Resident diagnostic file lifecycle and retention | Current |
| [release-quality.md](release-quality.md) | Packaged engine verification and release publication | Current |
| [deb-update.md](deb-update.md) | Package configuration and shared admission | Implemented in part |
| [settings-update.md](settings-update.md) | Settings launch and stable release notice | Current |
| [japanese-preedit.md](japanese-preedit.md) | Japanese typing, prediction and live preview scheduling across the Rust controller and OS timers | Current |
| [converting-lookup.md](converting-lookup.md) | Converting-mode progressive candidate lookup presentation (`Hidden` → `Compact` 5 → `Expanded` 8) across Linux, macOS, and Windows | Current |
| [input-privacy.md](input-privacy.md) | Input permissions, session revocation and commit acknowledgements | Implemented in part |
| [settings-editing.md](settings-editing.md) | User dictionary and writing style editing, saving and invalidation | Current |
| [personal-vault.md](personal-vault.md) | Key access, learning preferences, encrypted persistence, migration and recovery | Implemented in part |
| [macos-update.md](macos-update.md) | Paired app installation and Homebrew ownership | Implemented in part |
| [ime-update.md](ime-update.md) | User-initiated upgrade and recovery across installation channels | Proposed |
