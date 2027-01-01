#!/usr/bin/env python3
"""Real-operation E2E test suite for 100% Mozc-free Kaeru IME (IBus + Pure Rust v2 crates/kaeru-engine).

Runs on a completely isolated `ibus-daemon` socket so it NEVER touches the live desktop session.
"""
import argparse
import json
import os
import pathlib
import signal
import subprocess
import sys
import tempfile
import time
import warnings

ROOT = pathlib.Path(__file__).resolve().parents[1]
BIN = pathlib.Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target")) / "release/kaeru-ime"
LAUNCHER = pathlib.Path(os.environ.get("KAERU_TEST_LAUNCHER", ROOT / "platforms/linux/kaeru-ibus.sh"))


def find_kaeru_and_mozc_pids(daemon_pid: int) -> tuple[list[int], list[int]]:
    kaeru_pids = []
    mozc_pids = []
    # Walk /proc for processes in the daemon's process group or descendants
    pgid = os.getpgid(daemon_pid)
    for entry in pathlib.Path("/proc").iterdir():
        if not entry.name.isdigit():
            continue
        pid = int(entry.name)
        try:
            if os.getpgid(pid) != pgid:
                continue
            cmd = (entry / "cmdline").read_bytes().decode("utf-8", "ignore")
            if "kaeru-ime" in cmd and "ibus" in cmd:
                kaeru_pids.append(pid)
            if "mozc_candidate_bridge" in cmd:
                mozc_pids.append(pid)
        except OSError:
            continue
    return kaeru_pids, mozc_pids


def read_rss_mib(pid: int) -> float:
    try:
        for line in pathlib.Path(f"/proc/{pid}/status").read_text().splitlines():
            if line.startswith("VmRSS:"):
                return int(line.split()[1]) / 1024.0
    except OSError:
        pass
    return 0.0


def run_ibus_e2e(installed=False, unclassified=False):
    import gi

    gi.require_version("IBus", "1.0")
    from gi.repository import GLib, IBus

    warnings.filterwarnings("ignore", message=".*g_object_is_floating.*", category=Warning)

    with tempfile.TemporaryDirectory(prefix="kaeru_ibus_e2e_") as td:
        td_path = pathlib.Path(td)
        comp_dir = td_path / "component"
        comp_dir.mkdir()
        cfg_path = td_path / "config.json"

        data = pathlib.Path("/usr/share/kaeru-ime/data") if installed else ROOT / "data"
        cfg = {
            "prediction_enabled": True,
            "prediction_ai_rerank": False,
            "prediction_limit": 8,
            "prediction_debounce_ms": 60,
            "private_enabled": False,
            "ai_rerank_enabled": True,
            "active_model": "kaeru_v2_20m",
            "show_candidates_on_second_space": True,
            "toggle_ascii_key": True,
            "theme": "system",
            "suggest_compounds": False,
            "extra_dictionaries": [str(data / "extra_dict.tsv")],
            "active_style_preset": "none",
            "style_rules": [],
            "max_candidates": 16,
            "user_dictionary": [{"reading": "かえるえーあい", "surface": "Kaeru AI v2"}],
        }
        cfg_path.write_text(json.dumps(cfg, ensure_ascii=False, indent=2), encoding="utf-8")

        if installed:
            xml = pathlib.Path("/usr/share/ibus/component/kaeru-ime.xml").read_text(encoding="utf-8")
        else:
            xml = subprocess.check_output(
                [str(BIN), "ibus-xml", "--exec", f"{LAUNCHER} --ibus"],
                text=True,
            )
        (comp_dir / "kaeru-ime.xml").write_text(xml, encoding="utf-8")

        env = os.environ.copy()
        env["IBUS_COMPONENT_PATH"] = str(comp_dir)
        env["XDG_CACHE_HOME"] = str(td_path / "cache")
        env["XDG_CONFIG_HOME"] = str(td_path / "config")
        env["KAERU_IME_CONFIG"] = str(cfg_path)
        addr = f"unix:path={td}/ibus.sock"
        env["IBUS_ADDRESS"] = addr
        os.environ["IBUS_ADDRESS"] = addr
        os.environ["XDG_CONFIG_HOME"] = env["XDG_CONFIG_HOME"]

        daemon = subprocess.Popen(
            [
                "ibus-daemon",
                f"--address={addr}",
                "--panel=disable",
                "--config=disable",
                "--emoji-extension=disable",
            ],
            env=env,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.PIPE,
            text=True,
            start_new_session=True,
        )
        try:
            for _ in range(80):
                if os.path.exists(f"{td}/ibus.sock"):
                    break
                time.sleep(0.05)
            else:
                raise RuntimeError("isolated ibus-daemon socket did not appear")

            IBus.init()
            bus = IBus.Bus.new()
            assert bus.is_connected(), "IBus bus not connected"

            caps = (
                IBus.Capabilite.PREEDIT_TEXT
                | IBus.Capabilite.LOOKUP_TABLE
                | IBus.Capabilite.FOCUS
                | IBus.Capabilite.SURROUNDING_TEXT
            )
            ctx = bus.create_input_context("dummy" if unclassified else "kaeru-v2-e2e")
            ctx.set_capabilities(caps)

            state = {"preedit": "", "candidates": [], "lookup_vis": False, "commits": [], "deletes": []}

            def on_preedit(_c, text, _pos, _vis):
                state["preedit"] = text.get_text()

            def on_lookup(_c, tbl, vis):
                state["lookup_vis"] = bool(vis)
                state["candidates"] = [
                    tbl.get_candidate(i).get_text()
                    for i in range(tbl.get_number_of_candidates())
                ]

            ctx.connect("update-preedit-text", on_preedit)
            ctx.connect("hide-preedit-text", lambda _c: state.update(preedit=""))
            ctx.connect("update-lookup-table", on_lookup)
            ctx.connect("hide-lookup-table", lambda _c: state.update(lookup_vis=False, candidates=[]))
            ctx.connect("commit-text", lambda _c, t: state["commits"].append(t.get_text()))
            ctx.connect("delete-surrounding-text", lambda _c, off, n: state["deletes"].append((off, n)))

            gctx = GLib.MainContext.default()

            def pump(ms=40):
                end = time.monotonic() + ms / 1000.0
                while time.monotonic() < end:
                    while gctx.iteration(False):
                        pass
                    time.sleep(0.002)

            def type_str(s):
                for ch in s:
                    assert ctx.process_key_event(ord(ch), 0, 0) is True, f"key {ch!r} not handled"

            def clear_esc():
                ctx.process_key_event(0xFF1B, 0, 0)
                pump(25)
                ctx.process_key_event(0xFF1B, 0, 0)
                pump(25)

            ctx.focus_in()
            pump(30)
            assert bus.set_global_engine("kaeru-ime"), "failed to set kaeru-ime engine"
            # Wait for Pure Rust v2 engine to finish loading
            pump(1200)
            if unclassified:
                # An unclassified key permanently blocks this field's host-text access.
                assert not ctx.process_key_event(ord("x"), 0, 0), "unclassified key reached the IME"
                pump(50)
                assert not state["commits"] and not state["preedit"] and not (td_path / "vault" / "learning").exists()
                print("  [PASS] Unclassified field rejects the first key")
                return
            ctx.set_content_type(0, 2)  # non-default public hint after engine focus
            pump(40)

            passed = []

            # 1. Confirm ZERO Mozc subprocess running!
            kpids, mpids = find_kaeru_and_mozc_pids(daemon.pid)
            assert len(kpids) >= 1, f"expected running kaeru-ime process, found {kpids}"
            assert len(mpids) == 0, f"Kaeru v2 must be 100% Mozc-free, found mozc pids: {mpids}"
            passed.append(f"1. 100% Mozc-free process verified (kaeru pid={kpids[0]}, mozc=0)")

            # Each key must deliver exactly one space through IBus.
            for mask, expected in [(0, "　"), (1, " ")]:
                before = len(state["commits"])
                handled = ctx.process_key_event(0x0020, 0, mask)
                pump(40)
                actual = state["commits"][before:]
                assert handled and actual == [expected], (
                    f"Idle Space (mask={mask}) expected one {expected!a}, got {actual!a}, "
                    f"handled={handled}. Check the Japanese Space mapping and IBus delivery."
                )
            passed.append("Idle Space and Shift+Space commit full-width and half-width spaces once")

            before = len(state["commits"])
            type_str("tesuto")
            for key, expected in [
                (IBus.KEY_BackSpace, "てす"),
                (IBus.KEY_F9, "ｔｅｓｕ"),
                (IBus.KEY_F9, "ＴＥＳＵ"),
                (IBus.KEY_F9, "Ｔｅｓｕ"),
                (IBus.KEY_F10, "tesu"),
                (IBus.KEY_F10, "TESU"),
            ]:
                handled = ctx.process_key_event(key, 0, 0)
                pump(40)
                assert handled and state["preedit"] == expected, (
                    f"After editing tesuto, key {key:#x} expected {expected!r}, got "
                    f"{state['preedit']!r}, handled={handled}. Check key spans and width cycling."
                )
            ctx.process_key_event(IBus.KEY_Return, 0, 0)
            pump(40)
            assert state["commits"][before:] == ["TESU"], (
                f"Expected only TESU on Enter, got {state['commits'][before:]!r}. Check transform delivery."
            )
            passed.append("F9 and F10 preserve the edited spelling and commit once")

            # 1b. Default 2nd-Space candidate popup mode: 1st Space converts inline (lookup hidden), 2nd Space shows popup!
            type_str("sennyou")
            pump(40)
            ctx.process_key_event(0x0020, 0, 0)
            pump(250)
            assert state["preedit"] == "専用", f"1st Space did not convert sennyou -> 専用: {state}"
            assert not state["lookup_vis"], f"1st Space must keep lookup hidden by default: {state}"
            first_surface = state["preedit"]
            ctx.process_key_event(0x0020, 0, 0)
            pump(80)
            assert state["lookup_vis"] and len(state["candidates"]) >= 2, (
                f"2nd Space did not open candidate popup: {state}"
            )
            assert state["preedit"] != first_surface, (
                f"2nd Space did not advance to 2nd candidate: {state}"
            )
            clear_esc()
            passed.append(f"1b. Default 2nd-Space popup verified (1st={first_surface}, 2nd={state['candidates'][:2]})")

            # Switch to immediate popup mode for the single-Space candidate-inspection assertions below
            cfg["show_candidates_on_second_space"] = False
            cfg_path.write_text(json.dumps(cfg, ensure_ascii=False, indent=2), encoding="utf-8")

            # 2. Live prediction (`yoroshi` -> よろしくお願いします / よろしく)
            type_str("yoroshi")
            pump(120)
            assert state["lookup_vis"] and any(
                c in ("よろしくお願いします", "よろしくお願いいたします", "よろしく")
                for c in state["candidates"][:5]
            ), f"unexpected prediction candidates: {state['candidates']}"
            clear_esc()
            passed.append(f"2. Live prediction ({state['candidates'][:3]})")

            # 3. Context conversion + anti-hallucination (`広島の海鮮` -> `yakikaki` -> `焼き牡蠣`, NEVER `下記`!)
            type_str("hirosimanokaisenn")
            ctx.process_key_event(0x0020, 0, 0)
            pump(250)
            ctx.process_key_event(0xFF0D, 0, 0)
            pump(40)
            type_str("yakikaki")
            ctx.process_key_event(0x0020, 0, 0)
            pump(250)
            assert state["candidates"], "no candidates for yakikaki"
            assert state["candidates"][0] in ("焼き牡蠣", "焼きかき", "焼きカキ"), state["candidates"][:5]
            assert "下記" not in state["candidates"][:5], state["candidates"][:5]
            ctx.process_key_event(0xFF0D, 0, 0)
            pump(40)
            passed.append(f"3. Context anti-hallucination (やきかき -> {state['commits'][-1]})")

            # 4. Controlled typo recovery (`fuinnkigaii` -> 雰囲気が良い / 雰囲気がいい)
            type_str("fuinnkigaii")
            ctx.process_key_event(0x0020, 0, 0)
            pump(350)
            assert any(
                c in ("雰囲気が良い", "雰囲気がいい") for c in state["candidates"][:2]
            ), f"typo fix missing in top-2: {state['candidates'][:5]}"
            clear_esc()
            passed.append(f"4. Controlled typo recovery ({state['candidates'][:2]})")

            # 5. Pure-Rust deterministic date rewriter (`kyou` -> YYYY年MM月DD日 present!)
            type_str("kyou")
            ctx.process_key_event(0x0020, 0, 0)
            pump(250)
            assert any("年" in c and "月" in c and "日" in c for c in state["candidates"]), (
                f"date rewriter missing for kyou: {state['candidates']}"
            )
            clear_esc()
            passed.append("5. Pure-Rust deterministic date rewriter (きょう -> 年月日)")

            # 6. User dictionary instant match (`kaerue-ai` -> `Kaeru AI v2`)
            type_str("kaerue-ai")
            ctx.process_key_event(0x0020, 0, 0)
            pump(250)
            assert state["candidates"][0] == "Kaeru AI v2", state["candidates"][:5]
            ctx.process_key_event(0xFF0D, 0, 0)
            pump(40)
            passed.append("6. User dictionary instant match (Kaeru AI v2)")

            # 7. Long sentence (>135 chars) conversion — must produce clean candidates without failing!
            long_romaji = (
                "kyouhaasakaraamegahutteitanode,iedeyukkurihonnwoyominagara"
                "atatakaiko-hi-wononndeimasita.sonoatoyuugataninatteamegayandanode,"
                "tikakunosu-pa-madekaimononiittebanngohannnozairyouwokaimasita."
            )
            type_str(long_romaji)
            pump(60)
            ctx.process_key_event(0x0020, 0, 0)
            pump(900)
            assert state["lookup_vis"] and len(state["candidates"]) >= 2, (
                f"long sentence failed to produce candidates: {state}"
            )
            top_long = state["candidates"][0]
            assert "雨" in top_long and "買い物" in top_long, (
                f"long sentence conversion quality issue: {top_long!r}"
            )
            clear_esc()
            passed.append(f"7. Long 135+ char sentence conversion ({len(top_long)}c: {top_long[:24]}...)")

            # 8. Multi-segment bunsetsu focus (Right) + boundary resize (Shift+Left / Shift+Right)
            type_str("kyouhatennkigaiinodekouennheikimasita")
            ctx.process_key_event(0x0020, 0, 0)
            pump(350)
            assert state["candidates"], "no candidates for multi-segment sentence"
            first_full = state["candidates"][0]
            # Move segment focus right (IBUS_KEY_Right = 0xFF53)
            ctx.process_key_event(0xFF53, 0, 0)
            pump(120)
            assert state["lookup_vis"] and len(state["candidates"]) >= 2, (
                f"segment focus right failed: {state}"
            )
            # Resize focused segment boundary with Shift+Left (state = 1 = IBUS_SHIFT_MASK)
            ctx.process_key_event(0xFF51, 0, 1)
            pump(300)
            assert state["lookup_vis"] and state["preedit"], (
                f"segment Shift+Left resize failed: {state}"
            )
            clear_esc()
            passed.append(f"8. Multi-segment focus & Shift+Arrow boundary resize ({first_full})")

            # 9. Short readings stay raw on Enter, longer readings convert automatically.
            cfg["live_conversion_enabled"] = True
            cfg["prediction_ai_rerank"] = True
            cfg_path.write_text(json.dumps(cfg, ensure_ascii=False, indent=2), encoding="utf-8")
            ctx.focus_out()
            ctx.focus_in()
            pump(40)
            for pause in (0, 550):
                before = len(state["commits"])
                type_str("nee")
                if pause:
                    pump(pause)
                    assert state["preedit"] == "ねえ" and not state["lookup_vis"], (
                        f"Expected ねえ without a popup after {pause} ms, got {state['preedit']!r}, "
                        f"popup={state['lookup_vis']}. Check the live conversion minimum."
                    )
                ctx.process_key_event(IBus.KEY_Return, 0, 0)
                pump(60)
                assert state["commits"][before:] == ["ねえ"], (
                    f"nee + Enter after {pause} ms expected one ねえ, got {state['commits'][before:]!r}. "
                    "Check the live conversion length before committing."
                )
            type_str("kyouhatennkigaii")
            pump(550)
            assert "天気" in state["preedit"] or "今日" in state["preedit"], (
                f"live conversion did not update preedit: {state['preedit']!r}"
            )
            commits_before = len(state["commits"])
            ctx.process_key_event(0xFF0D, 0, 0)
            pump(60)
            assert len(state["commits"]) == commits_before + 1
            live_committed = state["commits"][-1]
            assert "天気" in live_committed or "今日" in live_committed, (
                f"live conversion Enter commit unexpected: {live_committed!r}"
            )
            passed.append(f"9. Live Enter keeps ねえ with or without a pause and converts {live_committed}")

            # 10. Trailing `ん` (`nn` AND single `n`) regression: `がっこうがいちばん` MUST be `学校が一番`, NEVER `市場`!
            type_str("gakkougaichibann")
            pump(600)
            assert state["preedit"] == "学校が一番", (
                f"gakkougaichibann dropped trailing ん! got preedit={state['preedit']!r}, cands={state['candidates'][:5]}"
            )
            clear_esc()
            type_str("gakkougaichiban")
            pump(600)
            assert state["preedit"] == "学校が一番", (
                f"gakkougaichiban (single n) failed! got preedit={state['preedit']!r}"
            )
            ctx.process_key_event(0xFF0D, 0, 0)
            pump(50)
            assert state["commits"][-1] == "学校が一番", state["commits"][-1]
            # Unfinished consonant must NOT be hidden in live preedit (`kyouhak` -> `今日はk`)
            type_str("kyouhak")
            pump(250)
            assert state["preedit"].endswith("k"), (
                f"unfinished trailing consonant swallowed in live preedit: {state['preedit']!r}"
            )
            clear_esc()
            type_str("neek")
            pump(250)
            assert state["preedit"] == "ねえk", (
                f"neek expected ねえk, got {state['preedit']!r}. Exclude pending k from the live reading length."
            )
            clear_esc()
            passed.append("10. Trailing ん (nn & single n) + unfinished consonant regression (学校が一番)")

            # 11. Forward Prediction (先の文字予測): greetings, kanji-over-katakana, loanwords, history & neural continuation!
            cfg["live_conversion_enabled"] = False
            cfg["prediction_ai_rerank"] = True
            cfg_path.write_text(json.dumps(cfg, ensure_ascii=False, indent=2), encoding="utf-8")
            ctx.focus_out()
            ctx.focus_in()
            pump(40)
            for romaji, expected_any in [
                ("konnni", ("こんにちは", "こんにちは。")),
                ("nihonn", ("日本", "日本語")),
                ("purogu", ("プログラム", "プログラミング", "プログラマー")),
                ("ariga", ("ありがとうございます", "ありがとうございました", "ありがとう")),
            ]:
                type_str(romaji)
                pump(400)
                assert any(c.startswith(e) for c in state["candidates"][:6] for e in expected_any), (
                    f"forward prediction failed for {romaji}: {state['candidates'][:6]}"
                )
                clear_esc()
            # Neural next-phrase continuation prediction (`きょうはてんきが` -> predicts longer phrase!)
            type_str("kyouhatennkiga")
            pump(450)
            longer_conts = [c for c in state["candidates"] if c.startswith("今日は天気が") and len(c) > len("今日は天気が")]
            assert longer_conts, (
                f"neural next-phrase continuation missing for kyouhatennkiga: {state['candidates'][:8]}"
            )
            clear_esc()
            passed.append(f"11. Forward prediction & neural continuation ({longer_conts[:2]})")

            # 12. Context isolation across Idle Enter + zero garbage candidates (`変換機能` NOT `変換昨日`!)
            type_str("kyouhaiitennki")
            ctx.process_key_event(0x0020, 0, 0)
            pump(250)
            ctx.process_key_event(0xFF0D, 0, 0)
            pump(40)
            # Idle Enter (newline/send) must clear stale left_context so `今日` never poisons `機能` -> `昨日`!
            ctx.process_key_event(0xFF0D, 0, 0)
            pump(30)
            type_str("hennkannkinougaomottayori")
            ctx.process_key_event(0x0020, 0, 0)
            pump(300)
            assert state["candidates"], "no candidates for hennkannkinougaomottayori"
            assert state["candidates"][0].startswith("変換機能"), (
                f"stale left_context poisoned conversion: {state['candidates'][:5]}"
            )
            assert not any("オモッ便り" in c or "雨後家内" in c or "外囲" in c for c in state["candidates"]), (
                f"garbage lattice candidates leaked: {state['candidates']}"
            )
            ctx.process_key_event(0xFF0D, 0, 0)
            pump(40)
            assert state["commits"][-1].startswith("変換機能"), state["commits"][-1]
            passed.append(f"12. Context isolation & clean candidate list ({state['commits'][-1]})")

            # 13. Use real acknowledged conversions and require the encrypted store.
            deadline = time.monotonic() + 3
            store = td_path / "vault" / "learning"
            while not store.is_file() and time.monotonic() < deadline:
                pump(50)
            assert store.is_file(), "No encrypted learning file. Run with an unlocked disposable Secret Service."
            blob = store.read_bytes()
            assert blob.startswith(b"KIME") and "変換機能".encode() not in blob
            assert not (td_path / "history.json").exists()
            ctx.reset()  # Deliver surrounding text within the verified focus.
            pump(40)
            ctx.set_surrounding_text(
                IBus.Text.new_from_string("ライブ変換はまだ微妙なところかな。まぁいっか。"),
                len("ライブ変換はまだ微妙なところかな。まぁいっか。"),
                len("ライブ変換はまだ微妙なところかな。まぁいっか。"),
            )
            pump(30)
            type_str("konohe")
            pump(400)
            assert any(c in ("この変換", "この変換機能") for c in state["candidates"][:8]), (
                f"context/learning compound prediction failed for このへ: {state['candidates'][:8]}"
            )
            ctx_preds_found = [c for c in state["candidates"][:8] if c in ("この変換", "この変換機能")]
            clear_esc()
            passed.append(f"13. Context & encrypted learning compound prediction (このへ -> {ctx_preds_found})")

            # 14. Extended romaji (`zye` -> `じぇ`), fullwidth digits (`2026` -> `２０２６` / `2026` / `令和8年`),
            # mixed digit+kana (`8gatsu1nichi` -> `8月1日`), and symbols (`(tesuto)` -> `（テスト）`)!
            type_str("zyera-to")
            pump(40)
            assert state["preedit"] == "じぇらーと", f"zye romaji failed: {state['preedit']!r}"
            ctx.process_key_event(0x0020, 0, 0)
            pump(250)
            assert any("ジェラート" in c for c in state["candidates"][:4]), state["candidates"][:5]
            clear_esc()

            type_str("2026")
            pump(40)
            assert state["preedit"] == "２０２６", f"fullwidth digit preedit failed: {state['preedit']!r}"
            ctx.process_key_event(0x0020, 0, 0)
            pump(250)
            assert "２０２６" in state["candidates"] and "2026" in state["candidates"] and "令和8年" in state["candidates"], (
                f"digit rewriter missing expected forms: {state['candidates']}"
            )
            clear_esc()

            type_str("dai3sha")
            pump(40)
            assert state["preedit"] == "だい３しゃ", f"dai3sha preedit order/fullwidth failed: {state['preedit']!r}"
            ctx.process_key_event(0x0020, 0, 0)
            pump(250)
            assert "第3者" in state["candidates"][:4] and any("３" in c for c in state["candidates"][:4]), (
                f"dai3sha conversion missing half/fullwidth digit forms: {state['candidates'][:6]}"
            )
            clear_esc()

            type_str("8gatsu1nichi")
            pump(40)
            assert state["preedit"] == "８がつ１にち", state["preedit"]
            ctx.process_key_event(0x0020, 0, 0)
            pump(250)
            assert any("8月1日" in c or "８月１日" in c for c in state["candidates"][:4]), state["candidates"][:5]
            clear_esc()
            passed.append("14. Extended romaji (zye->ジェラート), fullwidth digits (２０２６/だい３しゃ->第3者・第３者), mixed dates (8月1日)")

            for keys, symbol in [("1", "①"), ("ichi", "①"), ("maruichi", "①"), ("komejirushi", "※")]:
                type_str(keys)
                ctx.process_key_event(IBus.KEY_space, 0, 0)
                pump(100)
                assert state["lookup_vis"] and symbol in state["candidates"], (
                    f"{keys} + Space expected {symbol} in the lookup table, got {state['candidates']!r}. "
                    "Check symbol readings and candidate ranking."
                )
                clear_esc()
            passed.append("Circled numbers and named symbols appear in the IBus lookup table")

            type_str("5ji")
            ctx.process_key_event(IBus.KEY_space, 0, 0)
            pump(100)
            assert state["lookup_vis"] and state["candidates"][:1] == ["5時"], (
                f"5ji + Space expected 5時 first, got {state['candidates']!r}. "
                "Check digit normalization and counter priority."
            )
            clear_esc()
            passed.append("5ji offers 5時 first in the IBus lookup table")

            type_str("tameiki")
            ctx.process_key_event(IBus.KEY_space, 0, 0)
            pump(100)
            candidates = state["candidates"]
            assert state["lookup_vis"] and "😮‍💨" in candidates and "ため息" in candidates, (
                f"Expected 😮‍💨 and ため息 for tameiki, got {candidates!r}. Check emoji and word candidates."
            )
            before = len(state["commits"])
            for _ in range(candidates.index("😮‍💨")):
                ctx.process_key_event(IBus.KEY_space, 0, 0)
            ctx.process_key_event(IBus.KEY_Return, 0, 0)
            pump(50)
            assert state["commits"][before:] == ["😮‍💨"], (
                f"Expected one intact 😮‍💨, got {state['commits'][before:]!r}. Check joined emoji delivery."
            )
            passed.append("A joined emoji can be selected alongside a word and committed intact")

            # 15. Process RSS verification (Mozc-free Kaeru IME)
            rss_mib = read_rss_mib(kpids[0])
            assert 50.0 < rss_mib < 500.0, f"unexpected Kaeru IME RSS: {rss_mib:.1f} MiB"
            passed.append(f"15. Mozc-free Kaeru IME live RSS = {rss_mib:.1f} MiB")

            # 16. Contextual completion from a learned stem (`お疲れ様です` -> `確認します`)
            ctx.process_key_event(0xFF0D, 0, 0)  # idle Enter clears prior context
            pump(30)
            type_str("otsukaresamadesu")
            ctx.process_key_event(0x0020, 0, 0)
            pump(250)
            ctx.process_key_event(0xFF0D, 0, 0)
            pump(40)
            type_str("kakuninnshimasu")
            ctx.process_key_event(0x0020, 0, 0)
            pump(250)
            ctx.process_key_event(0xFF0D, 0, 0)
            pump(40)
            # Reset context, type `お疲れ様です` again, then just 1 kana `か` -> `確認します` must appear at top!
            ctx.process_key_event(0xFF0D, 0, 0)
            pump(30)
            type_str("otsukaresamadesu")
            ctx.process_key_event(0x0020, 0, 0)
            pump(250)
            ctx.process_key_event(0xFF0D, 0, 0)
            pump(40)
            type_str("ka")
            pump(80)
            assert "確認します" in state["candidates"][:2], (
                f"contextual completion failed after お疲れ様です + か: {state['candidates'][:6]}"
            )
            bg_cands = list(state["candidates"][:3])
            clear_esc()
            passed.append(f"16. Contextual stem prediction (お疲れ様です + か -> {bg_cands})")

            # 17. Post-commit Retroactive Context Correction (`箸` + `を渡る` -> Ctrl+Shift+R -> `橋を渡る`!)
            ctx.process_key_event(0xFF0D, 0, 0)
            pump(30)
            ctx.set_surrounding_text(IBus.Text.new_from_string(""), 0, 0)
            pump(30)
            type_str("hashi")
            ctx.process_key_event(0x0020, 0, 0)
            pump(250)
            # Deliberately pick `箸` (or if `橋` is top, step to `箸`) so right-context `を渡る` contradicts it!
            hashi_cands = list(state["candidates"])
            if "箸" in hashi_cands and "橋" in hashi_cands:
                target_idx = hashi_cands.index("箸")
                for _ in range(target_idx):
                    ctx.process_key_event(0x0020, 0, 0)
                    pump(30)
                ctx.process_key_event(0xFF0D, 0, 0)
                pump(50)
                assert state["commits"][-1] == "箸", f"expected 箸 commit, got {state['commits'][-1]}"
                type_str("wowataru")
                ctx.process_key_event(0x0020, 0, 0)
                pump(250)
                ctx.process_key_event(0xFF0D, 0, 0)
                pump(300)
                assert state["commits"][-1] == "を渡る", state["commits"][-1]
                # Model an editor that has applied both commits with a collapsed selection.
                applied = "".join(state["commits"][-2:])
                ctx.set_surrounding_text(IBus.Text.new_from_string(applied), len(applied), len(applied))
                pump(30)
                deletes_before = len(state["deletes"])
                # Press Ctrl+Shift+R (0x0052, state = IBUS_SHIFT_MASK | IBUS_CONTROL_MASK = 5)
                handled_retro = ctx.process_key_event(0x0052, 0, 5)
                pump(80)
                assert handled_retro is True, "Ctrl+Shift+R was not handled for pending retroactive fix"
                assert len(state["deletes"]) == deletes_before + 1, f"expected delete_surrounding_text, got {state['deletes']}"
                assert state["deletes"][-1] == (-4, 4), f"unexpected delete range: {state['deletes'][-1]}"
                assert state["commits"][-1] == "橋を渡る", f"retroactive fix failed: {state['commits'][-1]!r}"
                corrected = state["commits"][-1]
                ctx.set_surrounding_text(IBus.Text.new_from_string(corrected), len(corrected), len(corrected))
                pump(30)
                passed.append("17. Post-commit retroactive context correction (箸 + を渡る -> Ctrl+Shift+R -> 橋を渡る)")
            else:
                raise AssertionError(f"expected both 橋 and 箸 in candidates for はし: {hashi_cands}")

            # 18. Kaeru-Duplex DELEGATE:DATE / CALC (natural Japanese tax & relative weekday calculation)
            type_str("zeikomi1280")
            ctx.process_key_event(0x0020, 0, 0)
            pump(250)
            tax_cands = list(state["candidates"])
            assert tax_cands and tax_cands[0] == "1,408円", f"expected 1,408円 at rank 0 for ぜいこみ1280, got {tax_cands}"
            clear_esc()
            type_str("raisyuunomokuyoubi")
            ctx.process_key_event(0x0020, 0, 0)
            pump(250)
            date_cands = list(state["candidates"])
            assert any("月" in c and "日(木)" in c for c in date_cands[:4]), f"expected next-Thu date in {date_cands}"
            clear_esc()
            passed.append(f"18. Kaeru-Duplex DELEGATE:DATE/CALC (ぜいこみ1280->{tax_cands[0]}, らいしゅうのもくようび->{date_cands[:2]})")

            # 19. Seamless English/Acronym in Romaji mode (`typo` != `tyぽ`, `ime` -> `IME`/`ime`) + strong typos
            type_str("typo")
            ctx.process_key_event(0x0020, 0, 0)
            pump(250)
            typo_cands = list(state["candidates"])
            assert typo_cands and typo_cands[0] == "typo", f"`typo` mangled: {typo_cands}"
            clear_esc()
            type_str("ime")
            ctx.process_key_event(0x0020, 0, 0)
            pump(250)
            ime_cands = list(state["candidates"])
            assert ime_cands and ime_cands[0] == "IME" and "ime" in ime_cands[:3], f"`ime` missing IME/ime: {ime_cands}"
            clear_esc()
            type_str("modaigaaru")
            ctx.process_key_event(0x0020, 0, 0)
            pump(350)
            modai_cands = list(state["candidates"])
            assert any("問題がある" == c for c in modai_cands[:2]), f"`もだいがある` missed 問題がある: {modai_cands}"
            clear_esc()
            # Hot reload without refocus. Only the two-kana reading いめ needs Space.
            cfg["live_conversion_enabled"] = True
            cfg_path.write_text(json.dumps(cfg, ensure_ascii=False, indent=2), encoding="utf-8")
            # Intentionally DO NOT call focus_out/focus_in — next Idle keystroke must hot-reload config.json!
            type_str("typo")
            pump(350)
            assert state["preedit"] == "typo", f"live conversion (hot-reloaded without focus_in) mangled `typo`: {state['preedit']!r}"
            clear_esc()
            type_str("ime")
            pump(550)
            assert state["preedit"] == "いめ" and not state["lookup_vis"], (
                f"ime expected いめ without a popup before Space, got {state['preedit']!r}, "
                f"popup={state['lookup_vis']}. Count kana for live conversion."
            )
            ctx.process_key_event(IBus.KEY_space, 0, 0)
            pump(250)
            assert state["preedit"] == "IME" and state["candidates"][:1] == ["IME"], (
                f"ime + Space expected IME first, got {state['preedit']!r}, {state['candidates'][:3]}. "
                "Check explicit acronym conversion in live mode."
            )
            clear_esc()
            type_str("typowotyekku")
            pump(500)
            assert state["preedit"] == "typoをチェック", f"live conversion swallowed `typowotyekku`: {state['preedit']!r}"
            clear_esc()
            type_str("fsmdemoderukasubekidesune")
            pump(650)
            assert state["preedit"] == "FSMでモデル化すべきですね", f"live conversion failed on `fsmdemoderukasubekidesune`: {state['preedit']!r}"
            clear_esc()
            passed.append(f"19. ConversionRouteFsm mixed sentences (`typoをチェック`, `FSMでモデル化すべきですね`), Rank-2+ typo & no-refocus hot-reload E2E")

            # IBus suppresses duplicate ContentType notifications, including on refocus.
            def refocus(target):
                ctx.focus_out()
                pump(20)
                target.focus_in()
                assert target.process_key_event(ord("k"), 0, 0), "first key lost on refocus"
                assert target.process_key_event(ord("a"), 0, 0), "second key lost on refocus"
                pump(30)
                if target == ctx:
                    assert state["preedit"] == "か", f"refocus lost kana: {state['preedit']!r}"
                target.reset()
                pump(20)

            refocus(ctx)
            assert not state["preedit"], "reset left a stale preedit after refocus"
            other = bus.create_input_context("kaeru-other")
            other.set_capabilities(caps)
            other.set_content_type(0, 2)
            refocus(other)
            other.focus_out()
            ctx.focus_in()
            pump(20)
            passed.append("20. Same field and another field accept unchanged content types")

            # 21. A delayed public signal must never unlock a reused engine.
            pump(200)
            before = store.read_bytes()
            commits = len(state["commits"])
            for purpose in (8, 9):
                ctx.set_content_type(purpose, 0)
                pump(30)
                assert not ctx.process_key_event(ord("x"), 0, 0), f"protected purpose {purpose} handled input"
            ctx.focus_out()
            pump(30)
            ctx.focus_in()
            ctx.set_content_type(0, 1)
            pump(40)
            assert not ctx.process_key_event(ord("x"), 0, 0), "stale scope reopened a reused engine"
            pump(100)
            assert len(state["commits"]) == commits and store.read_bytes() == before
            passed.append("21. Password, PIN and stale public notifications pass through")
            ctx.focus_out()
            fresh = bus.create_input_context("kaeru-default")
            fresh.set_capabilities(caps)
            seen = []
            fresh.connect("commit-text", lambda _c, t: seen.append(t.get_text()))
            fresh.focus_in()
            for k in [*map(ord, "nihon"), 0x20, 0xFF0D]:
                assert fresh.process_key_event(k, 0, 0), "default free-form field lost input"
            pump(150)
            assert seen == ["日本"], f"expected one Japanese commit in default field, got {seen}"
            assert store.read_bytes() == before, "default free-form field learned personal input"
            passed.append("22. Default free-form accepts Japanese with no learning")
            for purpose, hints in [(8, 0), (9, 0), (0, 1 << 12), (9, 1 << 11)]:
                fresh.focus_out()
                fresh = bus.create_input_context("kaeru-protected")
                fresh.set_capabilities(caps)
                fresh.set_content_type(purpose, hints)
                fresh.focus_in()
                assert not fresh.process_key_event(ord("x"), 0, 0), f"protected initial key consumed: {purpose}, {hints}"
            passed.append("23. Pre-focused password, PIN and hidden fields reject first key")
            # 24. Case 21 saw a weaker declaration and then a matching FocusOutId.
            # Returning to that same real context must allow manual conversion only.
            fresh.focus_out()
            ctx.focus_in()
            for k in [*map(ord, "nihon"), 0x20, 0xFF0D]:
                assert ctx.process_key_event(k, 0, 0), "same context stayed blocked after a confirmed return"
            pump(200)
            assert state["commits"][commits:] == ["日本"], "expected one fresh commit after PIN"
            assert store.read_bytes() == before, "reused context learned after PIN"
            for purpose, hints in [(8, 0), (9, 0), (0, 1 << 12)]:
                ctx.set_content_type(purpose, hints)
                assert not ctx.process_key_event(ord("x"), 0, 0), "new protection failed after return"
                ctx.set_content_type(0, 2)
                assert not ctx.process_key_event(ord("x"), 0, 0), "same-focus public event reopened input"
                refocus(ctx)
            passed.append("24. Same ID recovers in Private across blur and blocks renewed protection")
            print("KAERU IME MOZC-FREE IBUS E2E PASSED:")
            for p in passed:
                print(f"  [PASS] {p}")
        finally:
            try:
                os.killpg(os.getpgid(daemon.pid), signal.SIGTERM)
            except ProcessLookupError:
                pass
            try:
                daemon.wait(timeout=3)
            except subprocess.TimeoutExpired:
                os.killpg(os.getpgid(daemon.pid), signal.SIGKILL)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--installed", action="store_true", help="Use the installed Debian package and its IBus component")
    parser.add_argument("--unclassified", action="store_true", help=argparse.SUPPRESS)
    args = parser.parse_args()
    if not args.unclassified:
        subprocess.run([sys.executable, *sys.argv, "--unclassified"], check=True)
    run_ibus_e2e(installed=args.installed, unclassified=args.unclassified)
