# Experimental resident zenz worker

Small C++ API adapter for the official, already fetched llama.cpp v0.9.0 source. Rust owns process control, candidates, and fallback; this worker loads the model and context **once** and clears KV memory before each request. It uses greedy decoding, 4 CPU threads, no GPU offload, context 2048, batch 2048, microbatch 128. No HTTP, TCP, Unix socket, or other listener is created. Standard input/output must be private inherited pipes. No prompt, reading, or left context may be supplied in argv. The worker accepts only a model path and an optional explicit experimental tokenizer flag. Library logs are disabled to prevent accidental prompt/token logging.

The model's `tokenizer.ggml.pre=gpt2-small-japanese-char` is unsupported by this stock runtime. Default loading therefore fails closed. `--experimental-gpt2-override` explicitly substitutes `gpt-2`; it is experimental compatibility evidence, **not** validated tokenizer equivalence or production readiness. No model file is modified. The generated surface text must still pass the existing Rust candidate-membership safety gate.

## Reproduce

From the repository root, with the existing official llama.cpp source/libraries:

```
native/resident_zenz/build.sh
python3 native/resident_zenz/smoke_test.py > .experiments/resident_zenz/smoke-results.json
```

Build needs the existing C++ compiler and pthreads, and does not install or download anything. `LLAMA_SOURCE` / `LLAMA_LIB` may override the existing source/library paths. Output is `.experiments/resident_zenz/resident-zenz`; the executable has an absolute runtime library path for the local build and is not a portable distribution binary.

## Version 1 framing

All integers are unsigned little-endian. Each frame starts with u32 payload byte length, excluding the length itself. Length must be 12..65536. A malformed length receives an invalid response and closes the session. A truncated frame or EOF closes the session and cooperatively aborts any active request. No allocation depends on an unchecked length.

Common payload header (12 bytes): u8 version (1), u8 kind, u16 reserved (0), u64 request ID.

- Infer, kind 1: u32 deadline milliseconds (1..60000), u32 maximum generated tokens (1..128), then UTF-8 prompt bytes (1..16384). Request ID must be nonzero. The caller should use unique monotonically increasing IDs for its session. Deadline starts when the validated request is admitted, not when model loading begins. A tokenized prompt plus requested generation must fit 2048 tokens.
- Cancel, kind 2: no further payload. Target ID is the common request ID. If it matches the sole occupied request, set its cancellation flag. No separate acknowledgment. The inference returns cancelled; an unknown/completed ID does nothing.
- Shutdown, kind 3: no further payload. Abort active work and exit. No shutdown response. Close stdin instead for equivalent teardown.
- Response, kind 128: u32 status, u64 inference elapsed microseconds, UTF-8 text remainder. Response length is 24..32792. Startup sends ID 0 with status 0 and text `ready`, after both model and context are initialized. Startup failure sends ID 0 status 5 and a fixed error before exiting nonzero. Read the ready frame before sending work.

Statuses: 0 success, 1 invalid, 2 busy, 3 cancelled, 4 deadline exceeded, 5 inference failure. Error text is fixed diagnostic text, never the prompt. Status 0 contains generated text only, not the echoed prompt. Cancellation/deadline discards partial output. Token-limit completion can return a partial linguistic phrase, so status 0 must **not** imply candidate validity.

Only one request is admitted at a time, including pending execution; concurrent requests receive busy. A dedicated reader remains available during CPU work. Cancellation/deadline uses llama.cpp's abort callback and checks between decode steps. These bounds are **cooperative**, not hard real-time guarantees; Rust must keep a kill/restart watchdog for a hung or unresponsive process. Late cancellation of a response that already completed has no effect. A success can complete before a cancellation arrives.

Output writes are serialized and flushed. The caller must continuously drain stdout and bound its own frame reads; if it stops reading, output can block and only an external watchdog can guarantee termination. No promise of secure erasure of model or tokenizer allocation memory is made. KV state is cleared between requests to avoid cross-request context reuse.

## Tests and measurements

`smoke_test.py` uses only hard-coded public synthetic Japanese text. It asserts default tokenizer rejection, explicit experimental readiness, three successful requests in one PID, a cooperative 1 ms deadline, cancellation, successful inference after both interruptions, invalid parameters, busy handling, oversized framing rejection, and safe truncated-input exit. It writes timings and outputs, without persisting any user inputs. Run on the target hardware before interpreting latency. Model startup measurements benefit from OS file cache; they are not cold-boot benchmarks.
