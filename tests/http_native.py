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

        for reading, context, expected in [
            ("かみ", "美容院で切る", "髪"),
            ("いし", "病院で診察する", "医師"),
            ("にかんてんをあてると", "今日", "に観点を当てると"),
            ("にしょうてんをあてると", "今日", "に焦点を当てると"),
            ("きょうにしょうてんをあてると", "", "今日に焦点を当てると"),
            ("がかんてんをあてると", "これ", "が観点を当てると"),
            ("げんいんをきゅうめいする", "", "原因を究明する"),
            ("ちゅういをかんきする", "", "注意を喚起する"),
            ("かんてんおあてると", "", "観点を当てると"),
            ("きようはいいてんき", "", "今日はいい天気"),
            ("おねがいしまし", "", "お願いします"),
            ("げにんをきゅうめいする", "", "原因を究明する"),
            ("こんにちわ", "", "こんにちは"),
            ("かいきにさんかする", "", "会議に参加する"),
        ]:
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
        assert len(sentence["candidates"]) > 8, "retains more than 8 candidates for paging"
        # Per-segment selection & free combination across multiple segments on native Mozc
        seg0_alt = sentence["segments"][0]["candidates"][1]["text"]
        seg1_alt = sentence["segments"][1]["candidates"][1]["text"]
        step_seg1 = post("/api/segment", {
            "revision": sentence["revision"],
            "segment": 1,
            "candidate_index": 1,
            "select_current": 1,
        })
        assert step_seg1["detail"] == "segment_editing"
        assert step_seg1["segments"][0]["selected_text"] == seg0_alt
        assert step_seg1["segments"][1]["selected_text"] == seg1_alt
        combined_target = seg0_alt + seg1_alt
        assert any(c["text"] == combined_target for c in step_seg1["candidates"])
        # Segment boundary resize on native Mozc
        resized = post("/api/resize", {
            "revision": step_seg1["revision"],
            "segment": 0,
            "delta": -1,
        })
        assert resized["segments"][0]["reading"] == "きょう"
        grown = post("/api/resize", {
            "revision": resized["revision"],
            "segment": 0,
            "delta": 1,
        })
        assert grown["segments"][0]["reading"] == "きょうは"
        assert post("/api/commit", {"revision": grown["revision"], "text": grown["candidates"][0]["text"]})["text"] == grown["candidates"][0]["text"]
        REPORT["examples"].append({"reading": "きょうははれ", "snapshot": sentence})
        REPORT["checks"].append("multi-segment free combination, boundary resize, >8 candidate retention, and native commit")
        post("/api/history", {"enabled": False})

        # Verify --dictionary user dictionary TSV works alongside native Mozc
        dict_path = ROOT / ".experiments/test-user-dict.tsv"
        dict_path.parent.mkdir(parents=True, exist_ok=True)
        dict_path.write_text("かえるぷろと\t蛙プロトタイプ\t名詞\nきょうは\t蛙今日は\t名詞\n", encoding="utf-8")
        with socket.socket() as sock2:
            sock2.bind(("127.0.0.1", 0))
            port2 = sock2.getsockname()[1]
        cmd2 = command[:3] + [str(port2), "--dictionary", str(dict_path)] + command[4:]
        srv2 = subprocess.Popen(cmd2, cwd=ROOT, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
        try:
            while True:
                line2 = srv2.stderr.readline()
                if not line2:
                    raise AssertionError("dict server exited before readiness")
                if b"Local prototype:" in line2:
                    break
            with urllib.request.urlopen(f"http://127.0.0.1:{port2}/api/status", timeout=3) as resp2:
                st2 = json.load(resp2)
            assert st2["engine"] == "mozc" and st2["user_dictionary_entries"] >= 2
            req2 = urllib.request.Request(
                f"http://127.0.0.1:{port2}/api/convert",
                json.dumps({"reading": "かえるぷろと", "private": True}).encode(),
                headers={"Content-Type": "application/json", "X-CSRF-Token": st2["csrf"]},
            )
            with urllib.request.urlopen(req2, timeout=4) as resp2:
                conv2 = json.load(resp2)
            assert conv2["candidates"][0]["text"] == "蛙プロトタイプ"
            assert conv2["candidates"][0]["source"] == "user_dictionary"
            REPORT["checks"].append("native Mozc merges --dictionary user dictionary TSV entries at top priority")
        finally:
            srv2.terminate()
            srv2.wait(timeout=5)
            dict_path.unlink(missing_ok=True)
        REPORT["passed"] = True
    finally:
        server.terminate()
        server.wait(timeout=5)
        (ROOT / "artifacts/http-native-interaction.json").write_text(json.dumps(REPORT, ensure_ascii=False, indent=2))
    print(json.dumps({k: v for k, v in REPORT.items() if k != "examples"}, ensure_ascii=False, indent=2))


if __name__ == "__main__":
    main()
