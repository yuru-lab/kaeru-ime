"""Actual resident Mozc + zenz HTTP integration; synthetic inputs only.

This does not launch a browser or claim visual QA. Build release and both native
workers first. No OS input settings, personal dictionaries, or remote inference.
"""
import json
import socket
import subprocess
import time
import urllib.error
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
REPORT = {"checks": [], "examples": [], "visual_qa": "not run"}


def main():
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        port = sock.getsockname()[1]
    command = [str(ROOT / "target/release/kaeru-ime"), "serve", "--port", str(port),
               "--mozc-worker", str(ROOT / ".experiments/mozc/bin/mozc_candidate_bridge"),
               "--mozc-data", str(ROOT / ".experiments/mozc/bin/mozc.data"),
               "--resident-worker", str(ROOT / ".experiments/resident_zenz/resident-zenz"),
               "--model", str(ROOT / "models/zenz-v3.2-xsmall-Q5_K_M.gguf"),
               "--zenz-tokenizer-compat", "--budget-ms", "500", "--mozc-budget-ms", "500"]
    server = subprocess.Popen(command, cwd=ROOT, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
    base = f"http://127.0.0.1:{port}"

    def get():
        with urllib.request.urlopen(base + "/api/status", timeout=3) as response:
            return json.load(response)

    try:
        # Read the child's post-bind readiness line. No speculative protocol retry.
        while True:
            line = server.stderr.readline()
            if not line:
                raise AssertionError("server exited before readiness")
            if b"Local prototype:" in line:
                break
        status = get()
        assert status["engine"] == "mozc" and status["model"] != "disabled"
        assert status["history_enabled"] is False
        token = status["csrf"]

        def post(path, body):
            request = urllib.request.Request(base + path, json.dumps(body).encode(),
                headers={"Content-Type": "application/json", "X-CSRF-Token": token})
            with urllib.request.urlopen(request, timeout=4) as response:
                return json.load(response)

        def expect_rejected(path, body):
            try:
                post(path, body)
            except urllib.error.HTTPError as error:
                assert error.code == 400
            else:
                raise AssertionError("stale or forged request was accepted")

        def finish(snapshot):
            deadline = time.monotonic() + 3
            while snapshot["detail"] == "reranking_pending":
                assert time.monotonic() < deadline
                time.sleep(.005)
                snapshot = post("/api/poll", {"revision": snapshot["revision"]})
            return snapshot

        for reading, context, expected in [("かみ", "美容院で切る", "髪"), ("いし", "病院で診察する", "医師")]:
            initial = post("/api/convert", {"reading": reading, "context": context})
            final = finish(initial)
            assert final["candidates"][0]["text"] == expected, final
            assert final["phase"] == "reranked", final
            assert all(c["source"] == "mozc" for c in initial["candidates"])
            assert {c["text"] for c in initial["candidates"]} == {c["text"] for c in final["candidates"]}
            assert post("/api/commit", {"revision": final["revision"], "text": expected})["text"] == expected
            assert post("/api/commit", {"revision": final["revision"], "text": expected})["text"] == expected
            REPORT["examples"].append({"reading": reading, "context": context, "initial": initial, "final": final})
        REPORT["checks"].append("actual Mozc candidates, resident zenz rerank, commit, idempotent duplicate commit")
        first = post("/api/convert", {"reading": "かみ", "context": "美容院で切る"})
        post("/api/cancel", {})
        expect_rejected("/api/poll", {"revision": first["revision"]})
        expect_rejected("/api/commit", {"revision": first["revision"], "text": first["candidates"][0]["text"]})
        REPORT["checks"].append("cancel invalidates active native candidates and pending model result")
        second = post("/api/convert", {"reading": "はし", "private": True})
        assert second["detail"] == "private_mode_model_and_history_disabled"
        assert finish(second)["phase"] == "base"
        expect_rejected("/api/commit", {"revision": second["revision"], "text": "FORGED_NON_CANDIDATE"})
        post("/api/history", {"enabled": True})
        post("/api/commit", {"revision": second["revision"], "text": second["candidates"][0]["text"]})
        assert get()["history_entries"] == 0
        REPORT["checks"].append("private mode retains Mozc but skips AI/history; forged commit rejected")
        before = get()["native_requests"]
        sensitive = post("/api/convert", {"reading": "SYNTHETIC_SECRET", "context": "SYNTHETIC_CONTEXT", "kind": "sensitive"})
        assert sensitive["phase"] == "suppressed" and sensitive["candidates"] == []
        assert get()["native_requests"] == before
        assert "SYNTHETIC" not in json.dumps(sensitive)
        empty = post("/api/convert", {"reading": ""})
        assert empty["candidates"] == [] and get()["native_requests"] == before
        REPORT["checks"].append("sensitive and empty inputs are excluded before native IPC")
        sentence = post("/api/convert", {"reading": "きょうははれ", "private": True})
        origins = sentence["native"]["candidate_origins"]
        assert len(sentence["native"]["segment_readings"]) > 1
        assert sentence["candidates"][0]["text"] == "今日は晴れ", sentence
        assert all(len(o["native_indices"]) == len(sentence["native"]["segment_readings"]) for o in origins)
        assert {o["text"] for o in origins} == {c["text"] for c in sentence["candidates"]}
        assert post("/api/commit", {"revision": sentence["revision"], "text": "今日は晴れ"})["text"] == "今日は晴れ"
        REPORT["examples"].append({"reading": "きょうははれ", "snapshot": sentence})
        REPORT["checks"].append("multi-segment complete text commit preserves original Mozc candidate indices")
        post("/api/history", {"enabled": False})
        REPORT["passed"] = True
    finally:
        server.terminate()
        server.wait(timeout=5)
        (ROOT / "artifacts/http-native-interaction.json").write_text(json.dumps(REPORT, ensure_ascii=False, indent=2))
    print(json.dumps({k: v for k, v in REPORT.items() if k != "examples"}, ensure_ascii=False, indent=2))


if __name__ == "__main__":
    main()
