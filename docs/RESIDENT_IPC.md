# Resident native pipeline, stage 3

This is a Linux command-line integration harness. Rust owns validation, isolated worker lifetime, model deadlines, input revisions, candidate identity projection, and JSONL client responses. A small C++ wrapper around each existing upstream C++ API supplies real Mozc conversion and local llama.cpp inference. It is **not** an installed OS IME, a Mozc session client, or a full-sentence N-best rescoring engine.

## Inputs stay out of process arguments

The host accepts only configuration paths and budgets in argv. Convert requests enter stdin JSONL. The host starts both workers with private inherited anonymous stdin/stdout pipes; there are no TCP/HTTP/Unix-socket listeners in this path. Reading/context are not worker arguments or environment variables. Worker stderr is discarded, and library prompt/token logging is disabled. Normal candidate responses necessarily contain conversion text on stdout; the client must treat them as private. Do not enable raw input/output logging for real typing.

The old one-shot host `convert` now reads one Request JSON object from stdin. `mozc-import` receives optional context through `--context-stdin`. The cold llama CLI evaluator uses `-f /dev/stdin`. Legacy typed-text arguments are rejected without echoing them. Historical synthetic benchmark artifacts have not been rewritten.

A shell here-document is convenient for the **synthetic examples** in README, but real input should be sent by a trusted client through pipes, not pasted into shell history or saved in evaluation artifacts. Configuration filenames can themselves reveal information if a caller chooses descriptive names.

## JSONL host protocol

Launch `kaeru-ime pipeline` with the paths shown in README. A `ready` event is emitted after both configured workers finish startup. It includes startup timing, PIDs, and counters, not input text. Model configuration is optional; without a model, native baseline responses are terminal.

Requests (one UTF-8 JSON object per line, maximum 16 KiB including newline):

- `{"type":"convert","request_id":1,"reading":"かみ","context":"美容院で切る","kind":"normal","private":false,"segment":0}`
- `{"type":"stats"}`
- `{"type":"cancel"}`
- `{"type":"shutdown"}`

IDs must be nonzero and strictly increase in each host session. Unknown fields and invalid commands are rejected with fixed diagnostics, without echoing their contents. Context defaults to empty, kind to normal, private to false, and segment to zero. Readings are bounded to 128 scalar values / 512 bytes for native conversion and exclude control characters. Context is at most 256 scalar values. The JSONL queue holds at most eight parsed commands plus one bounded line; stdin backpressure limits further admission.

A normal request produces an immediate `conversion` event with:

- `request_id`, `terminal`, and total host `elapsed_us` since native conversion began;
- `native`, the original validated native snapshot (initial event only);
- `order`, containing selected segment, original native candidate indices in projected order, selected surface, revision, phase/detail, and Rust engine timing;
- `full_text`, selected text for that segment plus the **unchanged first candidate of every other segment**.

If the initial detail is `reranking_pending`, a later terminal event either applies a valid existing-candidate match or retains exactly the original native order. Duplicate surfaces keep their original native identities. Snapshot indices are **not** live Mozc session candidate IDs. Only the selected segment is assisted, using at most the first eight distinct surfaces from the first 16 exported native candidates. This is not a complete lattice rescorer.

Each admitted conversion supersedes the prior model revision. Cancel invalidates current work and emits `cancelled`. Old model responses cannot alter a newer admitted conversion or a committed Engine snapshot. A client must also keep its own UI/composition epoch and reject responses to inputs it has already superseded locally. Queued but not yet admitted commands are not an OS event ordering guarantee. Stats and rejected commands do not prevent deadline polling.

EOF waits for the last pending result, then exits. Shutdown cancels work, stops/reaps both workers, removes the session's isolated Mozc profile, and emits `shutdown`. This function is designed to end a CLI process: its detached blocking stdin reader is **not a reusable library session API** if a caller keeps stdin open after returning.

## Framed worker IPC

Common little-endian envelope: u32 byte length excluding the prefix, followed by u8 version (1), u8 kind, u16 reserved (0), u64 request ID. Replies use kind 128 and append u32 status, u64 worker elapsed microseconds, and UTF-8 text. Ready is ID zero / status zero / text `ready`. Requests use nonzero IDs. Lengths and UTF-8 are checked before trusting payloads.

The model cap is 65,536 bytes and the native response cap is 512 KiB. Native request validation has its own 4 KiB cap. The host response reader uses a bounded four-element channel and fails closed on overflow/malformed framing. Writes are nonblocking and deadline bounded. Reader shutdown has an independent stop flag so a descendant accidentally holding stdout cannot hang the host reader join. Supported native workers do not fork; arbitrary descendant termination is not promised.

Exact worker payloads and status codes:

- [Mozc worker](../native/mozc_bridge/README.md)
- [Resident model worker](../native/resident_zenz/README.md)

## Cancellation and budgets

Both budgets default to 30 ms and are configurable from 1 to 10,000 ms. Initial process/model loading occurs before ready and is measured separately. Restart readiness is charged to the request budget; it is not a hidden five-second wait during a short request.

Mozc conversion is synchronous. Its timeout stops/reaps the worker and a subsequent request starts a replacement. Native failure is reported as `native_conversion_unavailable`; no handcrafted candidate is misrepresented as Mozc output. There is no native in-place cancellation.

Model inference runs asynchronously and clears its KV context before each request. The worker supports cooperative cancellation and a deadline through llama.cpp's abort callback and checks between decode steps. Rust also polls cancellation and deadlines. Cancellation sends a frame with a 5 ms write allowance and waits up to 100 ms for the matching terminal response; an unresponsive process is stopped/reaped. New queued work replaces previous queued work rather than building an unbounded inference backlog.

These are **not hard real-time guarantees**. Scheduling, process teardown, and the client's polling/draining behavior can increase observed latency. A deadline result only promises retention of the native baseline, not successful inference. Model errors and unmatched generated text also retain the baseline. The client must continuously drain stdout and apply its own watchdog: blocked host stdout can delay command admission, cancellation, and cleanup. Native conversion can block admission until its own bounded call returns.

## Privacy boundary

Password, PIN, and sensitive flags are checked before any native/model frame is constructed. Responses contain no input text or candidates. Private mode permits incognito native conversion but no model/history use. The public model adapter independently enforces these gates, even when called outside Engine. These flags are supplied by the caller; **trusted OS input-scope detection is still unimplemented**.

The native profile is a fresh random directory with mode 0700, not the user's profile. Initialization creates two DB files; synthetic probes check unchanged hashes after conversion. No finish-conversion, commit, learning, or OS registration operation is sent. The harness never imports personal history. Normal graceful teardown removes the directory; abrupt host death/crash can leave it behind.

Clearing KV state and cancelling work are not secure erasure of CPU memory, allocator caches, or old strings. Previous normal input can remain in an in-flight worker until cancellation completes. No protection from a privileged memory inspector, core dumps, swap, or an untrusted local client is claimed. Existing optional in-memory history in the sample Engine remains off by default; this native pipeline does not enable it.

## Compatibility and limits

The fixed model requires explicit experimental `gpt-2` tokenizer metadata substitution in the tested stock llama.cpp v0.9.0. Default load fails closed. This is not certified equivalence for all Japanese/mixed-script strings. The model file is unchanged. Generated output is accepted only on exact match to an existing nonliteral candidate; this limits damage, not all ranking errors.

Real model worker: four CPU threads, context 2048, batch 2048, microbatch 128, greedy decoding, no GPU. Earlier cold CLI experiments used two threads and context 512. Differences cannot be attributed solely to residency.

The HTTP sample UI remains a separate handcrafted dictionary demo unless configured otherwise. This stage does not wire live IBus/Fcitx5, Mozc composition sessions, actual commit, personalization migration, or cross-platform input APIs. UI visual QA remains blocked as documented in README; no UI was changed in this stage.
