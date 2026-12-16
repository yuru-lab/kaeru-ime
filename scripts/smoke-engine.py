#!/usr/bin/env python3
"""Start a Kaeru engine and prove it converts Japanese with the neural engine.

Usage:
  python3 scripts/smoke-engine.py [--timeout SECONDS] -- <engine command...>

The engine command must speak the `ibus-stdio` JSONL protocol, e.g.
  kaeru-ime ibus-stdio --llama-dylib LIB --model MODEL.gguf --lexicon-dir DIR
or a launcher that execs it (platforms/macos/kaeru-macos-engine.sh).

Passes when, in order:
  1. the engine prints its `ready` line with `status.engine == "kaeru_v2"`
     (libllama loaded with every required symbol, model and lexicon opened);
  2. typing `kyouhaiitenki`, Space (convert) and Enter commits exactly `今日はいい天気`.
     Exact text, not just "some kanji": the lexicon lattice alone also yields kanji
     (e.g. `今日配意天気` when libllama returns meaningless logits).
Exit 0 on pass, 1 on any failure, with a message saying what failed and what to do.
"""
import json
import os
import queue
import subprocess
import sys
import threading
import time

ROMAJI = "kyouhaiitenki"
EXPECTED = "今日はいい天気"


def fail(what, actual, expected, why, todo, stderr_tail=""):
    print(f"FAIL: {what}", file=sys.stderr)
    print(f"  actual:   {actual}", file=sys.stderr)
    print(f"  expected: {expected}", file=sys.stderr)
    print(f"  why:      {why}", file=sys.stderr)
    print(f"  next:     {todo}", file=sys.stderr)
    if stderr_tail:
        print("  engine stderr (last lines):", file=sys.stderr)
        for line in stderr_tail.splitlines()[-15:]:
            print(f"    {line}", file=sys.stderr)
    sys.exit(1)


def main():
    # Windows pipes default to the ANSI code page, which cannot print the Japanese result.
    for stream in (sys.stdout, sys.stderr):
        stream.reconfigure(encoding="utf-8", errors="backslashreplace")
    args = sys.argv[1:]
    timeout = 120.0
    if args[:1] == ["--timeout"]:
        timeout = float(args[1])
        args = args[2:]
    if args[:1] != ["--"] or len(args) < 2:
        print(__doc__, file=sys.stderr)
        sys.exit(2)
    cmd = args[1:]

    try:
        proc = subprocess.Popen(
            cmd,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
        )
    except OSError as exc:
        fail(
            "could not start the engine",
            f"{type(exc).__name__}: {exc}",
            f"a running process for {cmd[0]}",
            "the engine binary or launcher is missing or not executable",
            "check the path given after `--`",
        )

    lines = queue.Queue()
    stderr_chunks = []

    def pump_stdout():
        for raw in proc.stdout:
            lines.put(raw)
        lines.put(None)

    def pump_stderr():
        for raw in proc.stderr:
            stderr_chunks.append(raw.decode("utf-8", "replace"))

    threading.Thread(target=pump_stdout, daemon=True).start()
    threading.Thread(target=pump_stderr, daemon=True).start()

    def stderr_tail():
        time.sleep(0.2)
        return "".join(stderr_chunks)

    def read_json(step):
        deadline = time.monotonic() + timeout
        while True:
            left = deadline - time.monotonic()
            if left <= 0:
                proc.kill()
                fail(
                    f"no reply to {step} within {timeout:.0f}s",
                    "silence (engine still running)",
                    "one JSON line",
                    "the engine hung, e.g. stuck loading the model or inside libllama",
                    "rerun the command by hand and watch stderr",
                    stderr_tail(),
                )
            try:
                raw = lines.get(timeout=left)
            except queue.Empty:
                continue
            if raw is None:
                code = proc.wait()
                fail(
                    f"engine exited during {step}",
                    f"exit code {code}",
                    "the engine keeps running and replies",
                    "the engine crashed or refused to start: a missing model or lexicon, "
                    "or a libllama from another llama.cpp than "
                    "crates/kaeru-engine/llama-cpp-tag (missing symbol, or a crash from "
                    "another struct layout); the stderr below names which",
                    "fix what the stderr names; for libllama, rebuild llama.cpp at the tag "
                    "in crates/kaeru-engine/llama-cpp-tag",
                    stderr_tail(),
                )
            text = raw.decode("utf-8", "replace").strip()
            if not text:
                continue
            try:
                return json.loads(text)
            except json.JSONDecodeError:
                # A launcher may print plain text (e.g. download progress); skip it.
                continue

    def send(payload, step):
        try:
            proc.stdin.write((json.dumps(payload) + "\n").encode("utf-8"))
            proc.stdin.flush()
        except (BrokenPipeError, OSError):
            pass  # read_json reports the exit with its code and stderr
        return read_json(step)

    ready = read_json("startup (waiting for the ready line)")
    engine = (ready.get("status") or {}).get("engine")
    if ready.get("type") != "ready" or engine != "kaeru_v2":
        proc.kill()
        fail(
            "the engine started without the neural converter",
            f"type={ready.get('type')!r}, status.engine={engine!r}",
            "type='ready', status.engine='kaeru_v2'",
            "no --model was given, so only the sample dictionary is loaded",
            "pass --model, --lexicon-dir and --llama-dylib to the engine",
            stderr_tail(),
        )

    ctx = "smoke"
    send({"type": "focus_in", "context_id": ctx, "app_id": "smoke-engine"}, "focus_in")
    for ch in ROMAJI:
        send(
            {"type": "ime_key_event", "context_id": ctx, "key": {"kind": "char", "value": ch}},
            f"key {ch!r}",
        )
    send({"type": "ime_key_event", "context_id": ctx, "key": {"kind": "space"}}, "Space (convert)")
    resp = send({"type": "ime_key_event", "context_id": ctx, "key": {"kind": "enter"}}, "Enter")
    committed = resp.get("commit_text") or ""

    try:
        proc.stdin.close()
        proc.wait(timeout=10)
    except (OSError, subprocess.TimeoutExpired):
        proc.kill()

    if committed != EXPECTED:
        fail(
            f"typing {ROMAJI!r} + Space + Enter committed the wrong text",
            f"commit_text={committed!r}",
            f"commit_text={EXPECTED!r}",
            "the neural converter did not rank the conversion (e.g. libllama returned "
            "meaningless logits and only the lexicon lattice answered), or the model "
            "is not the kaeru-large the checks download",
            "run the engine by hand with the same arguments and type the keys",
            stderr_tail(),
        )
    print(f"PASS: engine={engine}; {ROMAJI!r} + Space + Enter -> {committed!r}")


if __name__ == "__main__":
    main()
