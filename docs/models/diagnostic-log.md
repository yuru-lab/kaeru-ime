# Resident diagnostic log

A resident IME leaves a bounded local record even if engine startup fails. Input keeps
working when the log cannot be written. The [privacy rule](../rules/diagnostic-privacy.md)
limits the event fields.

## State and ownership

The process initializes the directory and latency threshold once from the config handle.
The UTC date selects a file. Its length and final marker are the only persistent state,
shared across restarts. The writer owns no background task or open file between events.

```mermaid
stateDiagram-v2
    [*] --> Off
    Off --> Enabled: init with directory
    Enabled --> Enabled: event or repeated init
```

| State | Init | Event (including panic) |
|---|---|---|
| Off | Enable once with a directory and prune expired logs. Stay off without a path or if the config itself is named `logs`. | Discard |
| Enabled | Keep the original configuration | Discard conversions below the configured threshold. Otherwise select today's file and apply the table below |

| Day on disk | Append under lock |
|---|---|
| Missing | Prune expired logs, create the file, then handle as open |
| Open | Append one complete line if it fits with room for a marker. Otherwise append the marker and close the day. |
| Marked or full | Discard until a new day is selected |
| Unsafe path, lock unavailable or I/O failure | Drop the event. A partial write consumes space. Recheck the file at the next event. |

A write or prune holds the directory open. On Unix, file creation and removal
use basenames relative to its descriptor. On Windows, the handle denies delete
sharing until the operation ends. This keeps a replacement link from redirecting
an operation between enumeration and removal.

All work ends synchronously on return, including errors. No queued retries or late
results exist. A panic must never wait on a lock held by the panicking thread.

### Config reloads

Each config handle remembers the last reported reload failure. A broken config may
be retried at each key event. Repeated identical errors would consume the daily
budget and leave a timing record of typing. Retries and the last valid config are
unaffected.

| Last failure | Reload succeeds | No change | Reload fails with cause C |
|---|---|---|---|
| None | Log success | Stay silent | Log and remember C |
| A | Log success and clear A | Stay silent | Keep C and log only if C differs from A |

## Invariants and guards

1. Only closed events and source locations from the panic hook enter the private writer
   (level 1, compile-fail tests). No error or panic payload enters a record.
2. Only regular files with an exact Kaeru date name outside the retention window are
   pruned. A directory link must never redirect pruning (level 3, filesystem tests).
3. Writers serialize the size check and append. A capped day stays closed after restart
   (level 3, rollover and repeated append tests). No cached date or counter can diverge
   from the file.

## Why this shape

| # | Ground | Kind | Ref | Overturned if |
|---|---|---|---|---|
| G1 | Users require automatic deletion and local storage. | owner's preference | [#9](https://github.com/yuru-lab/kaeru-ime/issues/9) | retention becomes manual |
| G2 | A panic message can include input. | measurement | [privacy rule G2](../rules/diagnostic-privacy.md#why-this-shape) | panic messages cannot contain input |
