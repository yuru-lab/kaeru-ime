# Diagnostics self-test — state model

Pressing "診断情報をコピー" in Kaeru Settings runs a launch self-test before the text is
copied: the button shows it is working, and after at most the runner's limit the text is
on the clipboard with a report for each probe, whether it passed, failed, or hung. A
second press while one runs does nothing, and "restart" refuses while one runs. The
running IME is never stopped or contacted, and nothing is downloaded.
The runner is the `run_self_test` command in `apps/kaeru-settings/src-tauri`; the probes
are the OS launcher with `--self-test` (`-SelfTest` on Windows), which ends in
`kaeru-ime self-test`, and on macOS also `KaeruIME --self-test`
([requirements/diagnostics.md](../requirements/diagnostics.md)).

The log writer in `src/diag_log.rs` needs no model: each event opens the day's file in
append mode, writes one line and closes it, under a process-wide mutex. It holds no file
handle, buffer or timer between events, so there is no lifecycle to get wrong. Old files
are pruned when a write creates a new day's file, which needs no timer either.

## Where the state lives

| Fact | Owner (path, field) | Written by | Read by | Duplicate? |
|---|---|---|---|---|
| A run is in progress | `run_self_test`: a static `AtomicBool` claimed with `compare_exchange`, released by a drop guard | the runner | the runner | no |
| Which probe runs, its child, its deadline | locals of the one blocking task that runs the probes | that task | that task | no |
| The button's busy state | frontend, the pending `invoke` promise | `main.ts` | `main.ts` | **DUPLICATE** of "a run is in progress"; can disagree only when the window reloads mid-run, and then the backend refuses the second run (`already_running`) |
| A probe's stdout and stderr so far | two reader threads per probe, each keeping the last 64 KiB in a ring buffer | the reader threads | the runner, after the probe ends or at its deadline | no |
| The probe report | return value of `run_self_test` | the runner | the diagnostic-text builder | no |

## States and events

```
State: Idle | Running(run r, probe i, child c, deadline d)
Event: Start (UI) | ProbeExited(r, i, status, stdout, stderr) (OS) | SpawnFailed(r, i, io kind) (OS)
     | Deadline(r, i) (runner's clock) | AppExit (Tauri)
```

`Running` exists only inside one blocking task, which spawns probe `i`, waits for it with
a timeout, and moves to probe `i+1`. Results for another run or another probe cannot
arrive: the task that would receive them is the task that spawned that child, and it reaps
each child before spawning the next.

## Diagram

```mermaid
stateDiagram-v2
  [*] --> Idle
  Idle --> Running: Start (claim won)
  Idle --> Idle: Start (claim lost) / already_running
  Idle --> Idle: Start (claim won, no probe has the marker) / report
  Running --> Running: ProbeExited or SpawnFailed or Deadline, more probes
  Running --> Idle: ProbeExited or SpawnFailed or Deadline, last probe / report
  Running --> [*]: AppExit
  Idle --> [*]: AppExit
```

## Transitions

| From | Event (sent by) | Guard | To | Effects | Notes |
|---|---|---|---|---|---|
| Idle | Start (UI) | claim won, probe 0's file carries the self-test marker | Running(r, 0, c0, now+limit) | spawn probe 0 with `KAERU_TRACE` removed, stdout and stderr piped and drained by two reader threads | |
| Idle | Start (UI) | claim won, probe's file has no self-test marker | next probe, or Idle after the last | record `launcher_without_self_test`; do not run it; after the last probe, release the claim and return the report | an older launcher or `KaeruIME` would ignore the flag and start the resident mode |
| Idle | Start (UI) | claim lost | Idle | return `already_running` | a reloaded window pressing again |
| Idle | ProbeExited / SpawnFailed / Deadline | — | Idle | none | impossible: no child exists outside `Running`, and the deadline is a timeout on a wait inside it |
| Running(r, i) | Start (UI) | claim lost | Running(r, i) | return `already_running` to the second caller | the first caller still gets its report |
| Running(r, i) | ProbeExited(r, i, status) | i not last | Running(r, i+1) | join the reader threads (they end at EOF); record status (code or signal), stdout's report line, the stderr tail; spawn probe i+1 (same marker check) | |
| Running(r, i) | ProbeExited(r, i, status) | i last | Idle | record; release the claim; return the report | |
| Running(r, i) | SpawnFailed(r, i, kind) | — | next probe or Idle | record `spawn_failed:<kind>` (launcher missing, not executable) | |
| Running(r, i) | Deadline(r, i) | — | next probe or Idle | kill the child, reap it, record `timed_out` with the ring buffers' contents so far; the reader threads are not joined | a grandchild may still hold the pipes (Windows) |
| Running(r, i) | ProbeExited(r', i') | (r', i') ≠ (r, i) | — | — | impossible by construction: one task owns every child it waits on |
| Running(r, i) | AppExit (Tauri) | — | gone | the task is dropped; the child is not killed by the runner | its own limit ends it (below) |
| Idle | AppExit (Tauri) | — | gone | none | |

## Invariants

1. At most one run is in progress per settings process.
2. At most one probe child of a run is alive and unreaped while the runner is alive.
3. Every probe ends in the report as exactly one of: exited (code or signal), spawn
   failed, timed out.
4. A run returns within the runner's limit times the number of probes, plus the time to
   kill and reap. A probe never blocks on a full pipe: its output is drained while it
   runs, and what is kept is bounded.
5. No self-test process lives longer than the child's own limit after it starts, whether
   or not the settings app is still running.
6. The child's own limit is shorter than the runner's limit, so a well-behaved hang is
   reported as the child's own `deadline` step, and only a stuck loader is `timed_out`.
7. No probe stops, restarts or connects to the resident IME, and no probe reaches the
   network: a launcher in self-test mode never runs `download-model.sh` and reports a
   missing model as a failed step.

## Alive at each edge

| Transition | Still running | Owner | Ended by | If it finishes late |
|---|---|---|---|---|
| Idle → Running (spawn), before `exec` | the launcher shell and its short `python3` config reads (no download in self-test mode) | the runner task | the `exec`, or kill at the deadline | a `python3` child killed with the shell's group is not waited for; it ends on its own within its read of `config.json` |
| Idle → Running (spawn), after `exec` | probe child (on Linux and macOS the launcher `exec`s `kaeru-ime`, so the child is the binary itself) | the runner task | its exit, or kill at the deadline | it cannot be late: the task waits for it before moving on |
| Idle → Running (spawn) | two reader threads on the probe's stdout and stderr | the runner task | EOF on their pipe | after a deadline they are not joined; they end when the last holder of the pipe (a Windows grandchild) exits, and their buffers are dropped |
| Running → next probe on Deadline (Windows) | `kaeru-ime.exe self-test`, the grandchild of the killed `powershell.exe` | the grandchild itself | its own limit | it exits by itself; its output goes to a closed pipe and is lost; the report already says `timed_out` |
| Running → gone on AppExit | the current probe child | the child itself | its own limit (`kaeru-ime self-test`), or the dyld/loader failure that ends `KaeruIME --self-test` at once | it exits into a closed pipe; nothing reads its result |

## Guards

| Bad state | Prevented by | Level (1–5) |
|---|---|---|
| Two runs at once | the `AtomicBool` claim with a drop guard; the busy button | 3 (test: a second call while one runs returns `already_running`) |
| A hung probe blocks the button forever | the runner's deadline with kill and reap | 4 (test: a probe that sleeps past the limit is reported `timed_out`, and the test fails when the kill is removed) |
| A self-test process outlives the app | the child's own limit in `kaeru-ime self-test` | 4 (test: `self-test` with a limit of zero exits with the `deadline` step) |
| A probe stops the running IME | the self-test branch of each launcher comes before anything that stops or starts the resident process; the marker check refuses launchers without that branch; the restart command refuses with `self_test_running` while the claim is held, so a reloaded window cannot restart either | 3 (a cargo test in the `kaeru-ime` lib, run by CI on all three OSes, reads `start-kaeru-server.ps1` with `include_str!` and checks the `SelfTest` branch exits before the first `Stop-Process`); review on Linux and macOS, whose launchers stop nothing |
| A probe downloads a model | each launcher's self-test branch skips `download-model.sh` | 4 (a cargo test runs each Unix launcher with `--self-test`, no model, and a stub `download-model.sh` that writes a marker file; the marker must not exist) |
| A probe blocks on a full pipe | the reader threads drain while it runs | 4 (test: a probe writing 1 MiB to stderr exits normally and is not reported `timed_out`) |
| A result attributed to the wrong probe | one task owns and reaps each child in turn | 1 (no shared channel exists to deliver it on) |
| Typed text in a probe's output | the fixed self-test reading, no history load, `KAERU_TRACE` removed ([rules/diagnostic-privacy.md](../rules/diagnostic-privacy.md)) | 2 (the diagnostic-text canary test runs the real builder) |

## Unknown

- Whether `KaeruIME --self-test` on a macOS older than a binary's minimum ends with a
  signal or an exit code, and what dyld prints: settled by running the v0.1.0 bundle's
  `KaeruIME --self-test` on macOS 14 (owner, by hand).
- Whether killing `powershell.exe` on Windows leaves the grandchild's pipe handles open
  long enough to delay the reap: settled by a `cfg(windows)` timeout test in the settings
  crate's lib, which the `rust-windows` CI job runs.

## Why this shape

| # | Ground | Kind | Ref | Overturned if |
|---|---|---|---|---|
| G1 | The Linux and macOS launchers end in `exec`, so after it the probe's PID is `kaeru-ime` itself and killing it ends the work. | platform limit | [kaeru-ibus.sh#L107](https://github.com/yuru-lab/kaeru-ime/blob/d6e9d92976d1468638da627756a18e9300742b5b/platforms/linux/kaeru-ibus.sh#L107), [kaeru-macos-engine.sh#L102](https://github.com/yuru-lab/kaeru-ime/blob/d6e9d92976d1468638da627756a18e9300742b5b/platforms/macos/kaeru-macos-engine.sh#L102) | a launcher stops using `exec` |
| G4 | Before `exec`, both Unix launchers run `download-model.sh` (curl to Hugging Face) when no model is found. | platform limit | [kaeru-ibus.sh#L65-L68](https://github.com/yuru-lab/kaeru-ime/blob/d6e9d92976d1468638da627756a18e9300742b5b/platforms/linux/kaeru-ibus.sh#L65-L68), [#L77-L80](https://github.com/yuru-lab/kaeru-ime/blob/d6e9d92976d1468638da627756a18e9300742b5b/platforms/linux/kaeru-ibus.sh#L77-L80), [kaeru-macos-engine.sh#L79-L82](https://github.com/yuru-lab/kaeru-ime/blob/d6e9d92976d1468638da627756a18e9300742b5b/platforms/macos/kaeru-macos-engine.sh#L79-L82) | the launchers stop downloading |
| G5 | The Windows "restart" in Settings runs the launcher, which stops every `kaeru-ime`, the probe included. | platform limit | [lib.rs#L501-L512](https://github.com/yuru-lab/kaeru-ime/blob/d6e9d92976d1468638da627756a18e9300742b5b/apps/kaeru-settings/src-tauri/src/lib.rs#L501-L512) | restart stops only the resident server |
| G2 | The Windows launcher runs inside `powershell.exe` and stops every `kaeru-ime` process before starting one. | platform limit | [start-kaeru-server.ps1#L94-L95](https://github.com/yuru-lab/kaeru-ime/blob/d6e9d92976d1468638da627756a18e9300742b5b/platforms/windows/scripts/start-kaeru-server.ps1#L94-L95) | the launcher becomes a binary, or stops killing |
| G3 | Loading the model can take seconds and the IME process may be stuck in the loader, so a probe must be bounded from outside as well as inside. | platform limit | [src/main.rs#L197-L212](https://github.com/yuru-lab/kaeru-ime/blob/d6e9d92976d1468638da627756a18e9300742b5b/src/main.rs#L197-L212) | the model load becomes instant and cannot hang |

**Ruled out**
- Running probes in parallel: invariant 2 keeps memory to one extra model load at a time
  (the resident process already holds one).
- A cancel button: the runner's limit already bounds a run; a cancel adds a state for no
  outcome the person needs.
