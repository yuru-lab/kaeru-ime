# State models

One file per seam that starts or abandons async work, retries, has a lifecycle, or owns a
shared resource. Each follows the model template in the groundwork plugin's `guides/state-model.md`: where the
state lives, states and events, diagram, complete transition table, invariants, work alive
at each edge, guards with their level, and *Why this shape*.

| Model | Seam | Status |
|---|---|---|
| [windows-tsf-composition.md](windows-tsf-composition.md) | Windows TSF composition, edit-session fallback, poll reconciliation, and Enter/Escape commit recovery (`platforms/windows/kaeru-tsf/`) | Current |
