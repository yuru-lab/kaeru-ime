"""Bounded, isolated client for the packaged Kaeru JSONL engine."""
from contextlib import contextmanager
import json
import os
from pathlib import Path
import queue
import subprocess
import sys
import tempfile
import threading
import time

ROMAJI = "kyouhaiitenki"
EXPECTED = "今日はいい天気"
LEXICAL_ROMAJI = "nihongo"
LEXICAL_EXPECTED = "日本語"


def require(condition, message):
    if not condition:
        raise RuntimeError(message)


def inference_errors(group, metrics):
    errors = []
    if group == "startup" and (len(metrics) != 1 or metrics[0]["intent"] != "full"
                               or metrics[0]["has_neural_candidate"] is not True):
        errors.append(f"Missing neural conversion evidence on startup: {metrics}")
    for i, sample in enumerate(metrics, 1):
        if (sample["ok"] is not True or sample["deadline_exceeded"] is not False
                or sample["inference_failed"] is not False or sample["decode_calls"] < 1
                or not 0 <= sample["elapsed_ms"] <= sample["budget_ms"]):
            errors.append(f"{group} {i} failed inference or exceeded its budget: {sample}")
    return errors


class Probe:
    def __init__(self, reader, writer, timeout):
        self.reader = reader
        self.writer = writer
        self.timeout = timeout
        self.lines = queue.Queue()
        self.context = "smoke"
        self.key_ms = []
        if reader is not writer:
            threading.Thread(target=self._pump, daemon=True).start()

    def _pump(self):
        try:
            for line in self.reader:
                self.lines.put(line)
        finally:
            self.lines.put(None)

    def read(self, step, startup=False):
        end = time.monotonic() + self.timeout
        while True:
            try:
                if self.reader is self.writer:
                    # A synchronous Windows pipe cannot write during a pending read.
                    # Its caller bounds the whole exchange with a process timeout.
                    line = self.reader.readline() or None
                else:
                    line = self.lines.get(timeout=max(0, end - time.monotonic()))
            except queue.Empty:
                raise RuntimeError(f"{step}: no JSON reply within {self.timeout}s. Check engine latency and the model path.") from None
            require(line is not None, f"{step}: engine closed stdout. Check Pure Rust v2 model and lexicon compatibility.")
            try:
                reply = json.loads(line)
            except json.JSONDecodeError:
                if startup and time.monotonic() < end:
                    continue  # A launcher may print download progress before ready.
                raise
            require(isinstance(reply, dict) and reply.get("type") != "error",
                    f"{step}: expected an engine reply, got {reply!r}")
            return reply

    def send(self, command, **fields):
        step = fields.get("key", {}).get("kind", command)
        payload = dict(type=command, context_id=self.context, **fields)
        start = time.monotonic()
        self.writer.write((json.dumps(payload) + "\n").encode())
        self.writer.flush()
        reply = self.read(step)
        if command == "applied":
            require(reply.get("accepted") is True, f"Host commit rejected in {self.context}. Check generation and delivery.")
        elif command != "shutdown":
            require(reply.get("context_id") == self.context and type(reply.get("handled")) is bool,
                    f"{step}: expected action for {self.context}, got {reply!r}")
        if reply.get("commit_id") is not None:
            self.send("applied", commit_id=reply["commit_id"], applied=True)
        if step == "char":
            self.key_ms.append((time.monotonic() - start) * 1000)
        return reply

    def focus(self, context):
        self.context = context
        self.send("focus_in", app_id="smoke-engine")

    def key(self, kind):
        return self.send("ime_key_event", key={"kind": kind})

    def type_text(self, keys, direct=False):
        for char in keys:
            action = self.send("ime_key_event", key={"kind": "char", "value": char})
            require(action["handled"] != direct and action.get("commit_text") is None,
                    f"{self.context}: unexpected handling or premature commit for {char!r} in {keys!r}: {action}")
        return action

    def convert(self, keys):
        self.type_text(keys)
        start = time.monotonic()
        space = self.key("space")
        ms = (time.monotonic() - start) * 1000
        require(space["handled"] and not space.get("commit_text"),
                f"{keys}: Space did not start conversion: {space}")
        enter = self.key("enter")
        text = enter.get("commit_text")
        candidates = space["lookup"]["candidates"]
        require(enter["handled"] and text and candidates and text == candidates[0],
                f"{keys}: Enter committed {text!r}, expected first candidate of {candidates[:3]!r}")
        return candidates, ms

    def smoke(self, context="smoke"):
        self.focus(context)
        candidates, ms = self.convert(ROMAJI)
        require(candidates[0] == EXPECTED,
                f"{ROMAJI} + Space + Enter committed {candidates[0]!r}, expected {EXPECTED!r} "
                f"({ms:.1f} ms). Check the model, decode status and time budget.")
        self.send("focus_out")
        return ms

    def smoke_lexical(self, context="smoke"):
        self.focus(context)
        candidates, ms = self.convert(LEXICAL_ROMAJI)
        require(candidates[0] == LEXICAL_EXPECTED,
                f"{LEXICAL_ROMAJI} + Space + Enter committed {candidates[0]!r}, expected {LEXICAL_EXPECTED!r} "
                f"({ms:.1f} ms). Check engine startup and --demo-rules.")
        self.send("focus_out")
        return ms


@contextmanager
def engine(command, timeout=120, config=None, metrics=None, expected_engine="kaeru_v2"):
    """Use a private config and collect stderr after exit to avoid pipe races."""
    with tempfile.TemporaryDirectory(prefix="kaeru-check-") as tmp:
        config_path = Path(tmp) / "config.json"
        if config is not None:
            config_path.write_text(json.dumps(config), encoding="utf-8")
        env = dict(os.environ, HOME=tmp, XDG_CONFIG_HOME=tmp, XDG_DATA_HOME=tmp,
                   KAERU_IME_CONFIG=str(config_path))
        if metrics is not None:
            env["KAERU_RELEASE_METRICS"] = "1"
        log = Path(tmp) / "engine.log"
        try:
            with log.open("wb") as err, subprocess.Popen(
                command, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=err, env=env
            ) as proc:
                try:
                    client = Probe(proc.stdout, proc.stdin, timeout)
                    ready = client.read("startup", startup=True)
                    require(ready.get("type") == "ready" and ready.get("status", {}).get("engine") == expected_engine,
                            f"Expected {expected_engine} ready. Check engine and model arguments: {ready}")
                    yield client
                    require(client.send("shutdown").get("type") == "shutdown", "Missing shutdown acknowledgement")
                    code = proc.wait(timeout=10)
                    require(code == 0, f"Engine exited with status {code} after shutdown, expected 0")
                finally:
                    if proc.poll() is None:
                        proc.kill()
        except Exception:
            if log.exists():
                print("\n".join(log.read_text(encoding="utf-8", errors="replace").splitlines()[-15:]), file=sys.stderr)
            raise
        finally:
            if metrics is not None and log.exists():
                for line in log.read_text(encoding="utf-8", errors="replace").splitlines():
                    if line.startswith("KAERU_METRIC "):
                        metrics.append(json.loads(line.split(" ", 1)[1]))
