# Architecture

- [overview.md](overview.md) — **as-built, for review**: parts, 3-OS boundaries, local data ownership, failure modes, and current grounds.
- [input-security.md](input-security.md) — Current and planned process ownership, trust boundaries, input protocol and commit acceptance.

Each architecture doc covers:

1. **Parts** — each part, what it does, and the one fact each owns.
2. **Boundaries** — how parts talk (calls, messages, storage), and what crosses each one.
3. **Data** — where each kind of data lives, who writes it, who reads it.
4. **Failure** — what each part does when another is slow, gone or wrong.
5. **Why this shape** — grounds with refs, and the alternatives they rule out.
