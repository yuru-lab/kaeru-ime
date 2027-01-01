#!/usr/bin/env python3
"""Start a Kaeru engine and prove it converts Japanese with the neural engine.

Usage:
  python3 scripts/smoke-engine.py [--timeout SECONDS] [--lexical-only] -- <engine command...>
  python scripts/smoke-engine.py --tsf-pipe  (Windows Setup runner only)

The pipe check connects to the installed server and checks the same exact conversion.
The child process check below also verifies startup and inference records.

The engine command must speak the `ibus-stdio` JSONL protocol, e.g.
  kaeru-ime ibus-stdio --llama-dylib LIB --model MODEL.gguf --lexicon-dir DIR
or a launcher that execs it (platforms/macos/kaeru-macos-engine.sh).

Passes when, in order:
  1. the engine prints its `ready` line with `status.engine == "kaeru_v2"`
     (libllama or Pure Rust v2 model and lexicon opened);
  2. typing `kyouhaiitenki`, Space (convert) and Enter commits exactly `今日はいい天気`.
     Exact text, not just "some kanji": the lexicon lattice alone also yields kanji
     (e.g. `今日配意天気` when libllama returns meaningless logits).
  3. the conversion reports successful neural decoding within the deadline.
With `--lexical-only` (used only by the v0.3.6 updater bridge before a v0.4.0 model is downloaded):
  1. the engine prints `ready` with `status.engine == "sample_dictionary"`;
  2. typing `nihongo`, Space and Enter commits exactly `日本語` and exits 0 on `shutdown`.
Exit 0 on pass, 1 on any failure, with a message saying what failed and what to do.
"""
import io
import subprocess
import sys
import time
from engine_probe import (
    EXPECTED,
    LEXICAL_EXPECTED,
    LEXICAL_ROMAJI,
    ROMAJI,
    Probe,
    engine,
    inference_errors,
    require,
)


def check_tsf_server():
    # Setup launches the server asynchronously. Wait for connection only, never retry a conversion.
    deadline = time.monotonic() + 30
    while True:
        try:
            pipe = open(r"\\.\pipe\kaeru-ime-v2", "r+b", buffering=0)
            break
        except OSError as exc:
            if time.monotonic() >= deadline:
                sys.exit(f"Setup did not start the Kaeru TSF server within 30s: {exc}. Check start-kaeru-server.ps1.")
            time.sleep(.25)
    # The TSF server uses the JSONL protocol without a ready greeting.
    with pipe, io.BufferedRWPair(pipe, pipe) as stream:
        client = Probe(stream, stream, timeout=10)
        client.smoke("setup-check")
        # The input pipe rejects management commands. Closing this stream ends the session.
    print("PASS: the installed TSF server accepted input and committed the expected sentence")


def main():
    for stream in (sys.stdout, sys.stderr):
        stream.reconfigure(encoding="utf-8", errors="backslashreplace")
    args = sys.argv[1:]
    if args == ["--tsf-pipe"]:
        try:
            result = subprocess.run([sys.executable, __file__, "--check-connection"], timeout=50)
        except subprocess.TimeoutExpired:
            sys.exit("TSF server did not finish the conversion within 50s. Check the installed server and its model.")
        sys.exit(result.returncode)
    if args == ["--check-connection"]:
        return check_tsf_server()
    timeout = 120.0
    lexical_only = False
    while args and args[0] != "--":
        if args[0] == "--timeout" and len(args) >= 2:
            timeout = float(args[1])
            args = args[2:]
        elif args[0] == "--lexical-only":
            lexical_only = True
            args = args[1:]
        else:
            sys.exit(__doc__)
    if args[:1] != ["--"] or len(args) < 2 or timeout <= 0:
        sys.exit(__doc__)
    try:
        if lexical_only:
            with engine(args[1:], timeout, expected_engine="sample_dictionary") as client:
                client.smoke_lexical()
        else:
            metrics = []
            with engine(args[1:], timeout, metrics=metrics) as client:
                client.smoke()
            errors = inference_errors("startup", metrics)
            require(not errors, str(errors))
    except Exception as exc:
        sys.exit(f"FAIL: {exc}. Check the engine command and stderr above.")
    if lexical_only:
        print(f"PASS: engine=sample_dictionary; {LEXICAL_ROMAJI!r} + Space + Enter -> {LEXICAL_EXPECTED!r}")
    else:
        print(f"PASS: engine=kaeru_v2; {ROMAJI!r} + Space + Enter -> {EXPECTED!r}")


if __name__ == "__main__":
    main()
