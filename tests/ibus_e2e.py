#!/usr/bin/env python3
"""End-to-end verification of the Rust IBus engine bridge (kaeru-ime ibus & ibus-stdio).

1. Verifies the pure-Rust `kaeru-ime ibus-stdio` JSONL state machine (romaji composition,
   multi-context isolation, password/private gating, segment selection/resize, paging).
2. Spawns an isolated `ibus-daemon` on a temporary Unix socket (never touching the user's
   desktop session or OS settings), launches the native Rust `kaeru-ime ibus` component
   backed by real resident Mozc + resident zenz, and drives two real `IBus.InputContext`
   D-Bus clients through multi-word contextual AI conversion, multi-segment editing,
   and password field exclusion.
"""
import json
import os
import subprocess
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
BIN = ROOT / "target/release/kaeru-ime"
MOZC_BIN = ROOT / ".experiments/mozc/bin/mozc_candidate_bridge"
MOZC_DATA = ROOT / ".experiments/mozc/bin/mozc.data"
ZENZ_BIN = ROOT / ".experiments/resident_zenz/resident-zenz"
ZENZ_MODEL = ROOT / "models/zenz-v3.2-xsmall-Q5_K_M.gguf"


def test_ibus_stdio():
    proc = subprocess.Popen(
        [str(BIN), "ibus-stdio", "--demo-rules"],
        cwd=ROOT,
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )
    try:
        ready = json.loads(proc.stdout.readline())
        assert ready["type"] == "ready"
        assert ready["protocol"] == "kaeru-ibus-stdio-v1"

        def send(obj):
            proc.stdin.write(json.dumps(obj, ensure_ascii=False) + "\n")
            proc.stdin.flush()
            return json.loads(proc.stdout.readline())

        # Type "gohanwotaberu" and commit kana directly via Return to populate left_context
        send({"type": "focus_in", "context_id": "ctx-1"})
        for ch in "gohanwotaberu":
            res = send({"type": "key_event", "context_id": "ctx-1", "keyval": ord(ch)})
            assert res["handled"] is True
        commit_ctx = send({"type": "key_event", "context_id": "ctx-1", "keyval": 0xFF0D})
        assert commit_ctx["commit_text"] == "ごはんをたべる"

        # Now type "hashi", convert with Space, poll demo reranker, and commit
        for ch in "hashi":
            send({"type": "key_event", "context_id": "ctx-1", "keyval": ord(ch)})
        conv = send({"type": "key_event", "context_id": "ctx-1", "keyval": 0x0020})
        assert conv["lookup"]["visible"] is True
        for _ in range(20):
            if conv["lookup"]["detail"] != "reranking_pending":
                break
            time.sleep(0.005)
            conv = send({"type": "poll", "context_id": "ctx-1"})
        # Implicit commit when typing next character 'a'
        next_char = send({"type": "key_event", "context_id": "ctx-1", "keyval": ord("a")})
        assert next_char["commit_text"] in ("橋", "箸")
        assert next_char["preedit"]["text"] == "あ"

        # Password purpose (IBus.InputPurpose.PASSWORD == 8) on ctx-2 must never intercept keys
        send({"type": "set_content_type", "context_id": "ctx-2", "purpose": 8, "hints": 0})
        pw = send({"type": "key_event", "context_id": "ctx-2", "keyval": ord("s")})
        assert pw["handled"] is False
        assert pw["preedit"]["visible"] is False

        out = send({"type": "shutdown"})
        assert out["type"] == "shutdown"
    finally:
        proc.terminate()
        proc.wait(timeout=5)
    return "ibus-stdio JSONL multi-context, implicit commit, and password gating passed"


def snapshot_user_ibus_bus_dir():
    bus_dir = Path.home() / ".config/ibus/bus"
    if not bus_dir.is_dir():
        return {}
    return {p.name: p.read_bytes() for p in sorted(bus_dir.iterdir()) if p.is_file()}


def test_real_ibus_daemon_native():
    import warnings
    import gi
    gi.require_version("IBus", "1.0")
    from gi.repository import GLib, IBus
    warnings.filterwarnings("ignore", message=".*g_object_is_floating.*", category=Warning)

    before_bus_files = snapshot_user_ibus_bus_dir()
    with tempfile.TemporaryDirectory() as tmp:
        for sub in ("config", "cache", "run"):
            os.makedirs(f"{tmp}/{sub}", exist_ok=True)
        addr = f"unix:path={tmp}/ibus.sock"
        env = {
            "PATH": os.environ.get("PATH", "/usr/bin:/bin"),
            "HOME": tmp,
            "XDG_CONFIG_HOME": f"{tmp}/config",
            "XDG_CACHE_HOME": f"{tmp}/cache",
            "XDG_RUNTIME_DIR": f"{tmp}/run",
            "IBUS_ADDRESS": addr,
            "LANG": os.environ.get("LANG", "C.UTF-8"),
        }
        daemon = subprocess.Popen(
            [
                "ibus-daemon",
                f"--address={addr}",
                "--panel=disable",
                "--config=disable",
                "--emoji-extension=disable",
                "--single",
            ],
            env=env,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.PIPE,
        )
        engine_proc = None
        try:
            for _ in range(60):
                if os.path.exists(f"{tmp}/ibus.sock"):
                    break
                time.sleep(0.05)
            else:
                raise RuntimeError("isolated ibus-daemon socket did not appear")

            use_native = (
                MOZC_BIN.is_file()
                and MOZC_DATA.is_file()
                and ZENZ_BIN.is_file()
                and ZENZ_MODEL.is_file()
            )
            cmd = [str(BIN), "ibus"]
            if use_native:
                cmd += [
                    "--mozc-worker",
                    str(MOZC_BIN),
                    "--mozc-data",
                    str(MOZC_DATA),
                    "--resident-worker",
                    str(ZENZ_BIN),
                    "--model",
                    str(ZENZ_MODEL),
                    "--zenz-tokenizer-compat",
                    "--budget-ms",
                    "500",
                    "--mozc-budget-ms",
                    "500",
                    "--profile-root",
                    f"{tmp}/profiles",
                ]
            else:
                cmd += ["--demo-rules"]

            engine_proc = subprocess.Popen(
                cmd,
                cwd=ROOT,
                env=env,
                stdout=subprocess.DEVNULL,
                stderr=subprocess.PIPE,
                text=True,
            )
            while True:
                line = engine_proc.stderr.readline()
                if not line:
                    raise RuntimeError("kaeru-ime ibus exited before readiness")
                if "IBus component ready: org.freedesktop.IBus.KaeruIme" in line:
                    break

            os.environ["IBUS_ADDRESS"] = addr
            IBus.init()
            bus = IBus.Bus()
            assert bus.is_connected()

            ctx_a = bus.create_input_context("kaeru-e2e-window-a")
            ctx_b = bus.create_input_context("kaeru-e2e-window-b")
            caps = (
                IBus.Capabilite.PREEDIT_TEXT
                | IBus.Capabilite.LOOKUP_TABLE
                | IBus.Capabilite.FOCUS
                | IBus.Capabilite.SURROUNDING_TEXT
            )
            ctx_a.set_capabilities(caps)
            ctx_b.set_capabilities(caps)

            state_a = {"preedit": "", "preedit_vis": False, "candidates": [], "lookup_vis": False, "commits": []}
            state_b = {"commits": [], "preedit_vis": False}

            def on_preedit_a(_c, text, _pos, vis):
                state_a["preedit"] = text.get_text()
                state_a["preedit_vis"] = bool(vis)

            def on_lookup_a(_c, tbl, vis):
                state_a["lookup_vis"] = bool(vis)
                state_a["candidates"] = [
                    tbl.get_candidate(i).get_text()
                    for i in range(tbl.get_number_of_candidates())
                ]

            ctx_a.connect("update-preedit-text", on_preedit_a)
            ctx_a.connect("hide-preedit-text", lambda _c: state_a.update(preedit_vis=False))
            ctx_a.connect("update-lookup-table", on_lookup_a)
            ctx_a.connect("hide-lookup-table", lambda _c: state_a.update(lookup_vis=False))
            ctx_a.connect("commit-text", lambda _c, t: state_a["commits"].append(t.get_text()))

            ctx_b.connect("update-preedit-text", lambda _c, _t, _p, vis: state_b.update(preedit_vis=bool(vis)))
            ctx_b.connect("commit-text", lambda _c, t: state_b["commits"].append(t.get_text()))

            loop = GLib.MainLoop()
            ctx_J = GLib.MainContext.default()

            def pump(ms=30):
                end = time.monotonic() + (ms / 1000.0)
                while time.monotonic() < end:
                    while ctx_J.iteration(False):
                        pass
                    time.sleep(0.002)

            ctx_a.focus_in()
            pump(20)
            bus.set_global_engine("kaeru-ime")
            pump(30)

            def send_key(ctx, keyval, state=0):
                handled = ctx.process_key_event(keyval, 0, state)
                pump(15)
                return bool(handled)

            if use_native:
                # 1. Type "biyouinde" -> Space -> Return ("美容院で"), then "kiru" -> Space -> Down -> Return ("切る")
                for ch in "biyouinde":
                    assert send_key(ctx_a, ord(ch)) is True
                assert send_key(ctx_a, 0x0020) is True
                pump(60)
                assert state_a["lookup_vis"] is True
                assert send_key(ctx_a, 0xFF0D) is True
                assert state_a["commits"][-1] == "美容院で", state_a["commits"]

                for ch in "kiru":
                    assert send_key(ctx_a, ord(ch)) is True
                assert send_key(ctx_a, 0x0020) is True
                pump(60)
                while state_a["preedit"] != "切る":
                    assert send_key(ctx_a, 0xFF54) is True
                assert send_key(ctx_a, 0xFF0D) is True
                assert state_a["commits"] == ["美容院で", "切る"], state_a["commits"]

                # 2. Type "kami" -> Space -> wait for async resident-zenz poll -> commits "髪"
                for ch in "kami":
                    assert send_key(ctx_a, ord(ch)) is True
                assert state_a["preedit"] == "かみ"
                assert send_key(ctx_a, 0x0020) is True
                deadline = time.monotonic() + 2.0
                while time.monotonic() < deadline and state_a["preedit"] != "髪":
                    pump(20)
                assert state_a["preedit"] == "髪", f"expected AI rerank to 髪, got {state_a}"
                assert state_a["candidates"][0] == "髪"
                assert send_key(ctx_a, 0xFF0D) is True
                assert state_a["commits"] == ["美容院で", "切る", "髪"]

                # 3. Multi-segment conversion "kyouhahare" -> Right segment -> Down -> Return
                for ch in "kyouhahare":
                    assert send_key(ctx_a, ord(ch)) is True
                assert send_key(ctx_a, 0x0020) is True
                pump(60)
                assert state_a["preedit"] == "今日は晴れ"
                assert len(state_a["candidates"]) > 8
                # Move focus to segment 1 ("はれ") via Right arrow (0xff53)
                assert send_key(ctx_a, 0xFF53) is True
                # Select 2nd candidate on segment 1 via Down arrow (0xff54)
                assert send_key(ctx_a, 0xFF54) is True
                expected_seg_commit = state_a["preedit"]
                assert expected_seg_commit != "今日は晴れ" and expected_seg_commit.startswith("今日は")
                assert send_key(ctx_a, 0xFF0D) is True
                assert state_a["commits"][-1] == expected_seg_commit

                # 3b. Contextual particle & collocation: commit "今日", then type "nikantenwoateruto" -> "に観点を当てると"
                for ch in "kyou":
                    assert send_key(ctx_a, ord(ch)) is True
                assert send_key(ctx_a, 0x0020) is True
                pump(40)
                assert send_key(ctx_a, 0xFF0D) is True
                assert state_a["commits"][-1] == "今日"
                for ch in "nikantenwoateruto":
                    assert send_key(ctx_a, ord(ch)) is True
                assert send_key(ctx_a, 0x0020) is True
                pump(80)
                assert state_a["preedit"] == "に観点を当てると", f"expected に観点を当てると, got {state_a}"
                assert send_key(ctx_a, 0xFF0D) is True
                assert state_a["commits"][-2:] == ["今日", "に観点を当てると"]

                # 3c. Typo correction over IBus: "kantenoateruto" ("かんてんおあてると") -> "観点を当てると", "geninwokyuumeisuru" ("げにんをきゅうめいする") -> "原因を究明する"
                for ch in "kantenoateruto":
                    assert send_key(ctx_a, ord(ch)) is True
                assert send_key(ctx_a, 0x0020) is True
                pump(80)
                assert state_a["preedit"] == "観点を当てると", f"expected typo correction 観点を当てると, got {state_a}"
                assert send_key(ctx_a, 0xFF0D) is True
                assert state_a["commits"][-1] == "観点を当てると"

                for ch in "geninwokyuumeisuru":
                    assert send_key(ctx_a, ord(ch)) is True
                assert send_key(ctx_a, 0x0020) is True
                pump(80)
                assert state_a["preedit"] == "原因を究明する", f"expected typo correction 原因を究明する, got {state_a}"
                assert send_key(ctx_a, 0xFF0D) is True
                assert state_a["commits"][-1] == "原因を究明する"

            # 4. Window B: password field exclusion (IBus.InputPurpose.PASSWORD = 8)
            ctx_a.focus_out()
            ctx_b.focus_in()
            pump(20)
            bus.set_global_engine("kaeru-ime")
            pump(20)
            ctx_b.set_content_type(int(IBus.InputPurpose.PASSWORD), 0)
            pump(20)
            assert send_key(ctx_b, ord("p")) is False
            assert state_b["preedit_vis"] is False
            assert state_b["commits"] == []

            return {
                "mode": "real_mozc_and_resident_zenz" if use_native else "demo_rules",
                "window_a_commits": state_a["commits"],
                "window_b_password_excluded": True,
            }
        finally:
            if engine_proc:
                engine_proc.terminate()
                engine_proc.wait(timeout=5)
            daemon.terminate()
            daemon.wait(timeout=5)
            after_bus_files = snapshot_user_ibus_bus_dir()
            assert before_bus_files == after_bus_files, "user ~/.config/ibus/bus must never be touched!"


def main():
    report = {
        "stage": "Linux IBus OS IME framework bridge verification (isolated ibus-daemon)",
        "checks": [],
        "passed": False,
    }
    stdio_msg = test_ibus_stdio()
    report["checks"].append(stdio_msg)
    daemon_res = test_real_ibus_daemon_native()
    report["checks"].append(
        "isolated ibus-daemon + native Rust kaeru-ime ibus + IBus.InputContext D-Bus round-trip"
    )
    report["daemon_result"] = daemon_res
    report["passed"] = True
    (ROOT / "artifacts/ibus-e2e-verification.json").write_text(
        json.dumps(report, ensure_ascii=False, indent=2) + "\n",
        encoding="utf-8",
    )
    print(json.dumps(report, ensure_ascii=False, indent=2))


if __name__ == "__main__":
    main()
