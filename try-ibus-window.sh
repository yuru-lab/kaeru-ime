#!/usr/bin/python3
"""Isolated GTK3 desktop test window for trying `kaeru-ime ibus` safely.

Spawns an isolated `ibus-daemon` and `kaeru-ime ibus` in a temporary XDG directory
(never touching ~/.config/ibus/bus or the user's desktop Mozc session) and opens
a native GTK3 desktop window connected to the isolated IBus bus so you can type
directly into a real desktop widget and see IBus preedit, segment highlighting,
candidate lookup table, and AI reranking in action.

Usage:
  ./try-ibus-window.sh          # Real Mozc + Resident zenz AI
  ./try-ibus-window.sh --mozc   # Real Mozc without AI
  ./try-ibus-window.sh --sample # Sample dictionary + demo rules
"""
import os
import shutil
import subprocess
import sys
import tempfile
import time
import warnings
from pathlib import Path

import gi
gi.require_version("Gdk", "3.0")
gi.require_version("Gtk", "3.0")
gi.require_version("IBus", "1.0")
gi.require_version("Pango", "1.0")
from gi.repository import Gdk, GLib, Gtk, IBus, Pango

warnings.filterwarnings("ignore", message=".*g_object_is_floating.*", category=Warning)

ROOT = Path(__file__).resolve().parent
BIN = ROOT / "target/release/kaeru-ime"
MOZC_BIN = ROOT / ".experiments/mozc/bin/mozc_candidate_bridge"
MOZC_DATA = ROOT / ".experiments/mozc/bin/mozc.data"
ZENZ_BIN = ROOT / ".experiments/resident_zenz/resident-zenz"
ZENZ_MODEL = ROOT / "models/zenz-v3.2-xsmall-Q5_K_M.gguf"


def main():
    mode = "ai"
    for arg in sys.argv[1:]:
        if arg == "--mozc":
            mode = "mozc"
        elif arg == "--sample":
            mode = "sample"
        elif arg in ("-h", "--help"):
            print(__doc__.strip())
            return

    tmp = tempfile.mkdtemp(prefix="kaeru-ibus-gui-")
    for sub in ("config", "cache", "run", "profiles"):
        os.makedirs(f"{tmp}/{sub}", exist_ok=True)
    addr = f"unix:path={tmp}/ibus.sock"

    # Strictly isolate ibus-daemon from the user's real ~/.config/ibus/bus
    daemon_env = {
        "PATH": os.environ.get("PATH", "/usr/bin:/bin"),
        "HOME": tmp,
        "XDG_CONFIG_HOME": f"{tmp}/config",
        "XDG_CACHE_HOME": f"{tmp}/cache",
        "XDG_RUNTIME_DIR": f"{tmp}/run",
        "IBUS_ADDRESS": addr,
        "LANG": os.environ.get("LANG", "ja_JP.UTF-8"),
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
        env=daemon_env,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    engine_proc = None
    try:
        for _ in range(60):
            if os.path.exists(f"{tmp}/ibus.sock"):
                break
            time.sleep(0.05)
        else:
            raise RuntimeError("Isolated ibus-daemon socket did not appear")

        cmd = [str(BIN), "ibus"]
        if mode in ("ai", "mozc"):
            cmd += [
                "--mozc-worker",
                str(MOZC_BIN),
                "--mozc-data",
                str(MOZC_DATA),
                "--mozc-budget-ms",
                "500",
                "--profile-root",
                f"{tmp}/profiles",
            ]
        if mode == "ai":
            cmd += [
                "--resident-worker",
                str(ZENZ_BIN),
                "--model",
                str(ZENZ_MODEL),
                "--zenz-tokenizer-compat",
                "--budget-ms",
                "500",
            ]
        elif mode == "sample":
            cmd += ["--demo-rules"]

        engine_proc = subprocess.Popen(
            cmd,
            cwd=ROOT,
            env=daemon_env,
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
        ctx = bus.create_input_context("kaeru-gtk-window")
        ctx.set_capabilities(
            IBus.Capabilite.PREEDIT_TEXT
            | IBus.Capabilite.LOOKUP_TABLE
            | IBus.Capabilite.FOCUS
            | IBus.Capabilite.SURROUNDING_TEXT
        )
        ctx.focus_in()
        bus.set_global_engine("kaeru-ime")

        win = Gtk.Window(title="Kaeru IME • 隔離 IBus 試用ウィンドウ (既存デスクトップ環境に影響しません)")
        win.set_default_size(720, 520)
        win.set_border_width(18)

        vbox = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=12)
        win.add(vbox)

        mode_label = {
            "ai": "実 Mozc + 常駐 zenz AI (500ms 予算)",
            "mozc": "実 Mozc のみ (AI オフ)",
            "sample": "サンプル辞書 + 動作確認ルール",
        }[mode]
        header = Gtk.Label()
        header.set_markup(
            f"<b>Kaeru IME 隔離 IBus テストウィンドウ</b>   <span foreground='#326b51'>[{mode_label}]</span>\n"
            "<small>※このウィンドウ内では既存の OS 日本語入力を一時オフ（英数モード）にして、直接ローマ字でタイピングしてください。</small>"
        )
        header.set_xalign(0.0)
        vbox.pack_start(header, False, False, 0)

        preedit_frame = Gtk.Frame(label=" プリエディット (未確定文字列) ")
        preedit_lbl = Gtk.Label(label="(ローマ字を入力するとここにかな・変換文節が表示されます)")
        preedit_lbl.set_xalign(0.0)
        preedit_lbl.set_margin_top(10)
        preedit_lbl.set_margin_bottom(10)
        preedit_lbl.set_margin_start(12)
        preedit_lbl.set_margin_end(12)
        preedit_frame.add(preedit_lbl)
        vbox.pack_start(preedit_frame, False, False, 0)

        cand_frame = Gtk.Frame(label=" IBus 変換候補 (Space/↑↓: 選択, ←/→: 文節移動, Shift+←/→: 文節伸縮, 1〜8/Enter: 確定) ")
        cand_box = Gtk.FlowBox()
        cand_box.set_selection_mode(Gtk.SelectionMode.NONE)
        cand_box.set_max_children_per_line(8)
        cand_box.set_margin_top(8)
        cand_box.set_margin_bottom(8)
        cand_box.set_margin_start(10)
        cand_box.set_margin_end(10)
        cand_frame.add(cand_box)
        vbox.pack_start(cand_frame, False, False, 0)

        text_frame = Gtk.Frame(label=" 確定テキスト (ここにキーボード入力をフォーカスしてタイピング) ")
        scrolled = Gtk.ScrolledWindow()
        scrolled.set_vexpand(True)
        textview = Gtk.TextView()
        textview.set_wrap_mode(Gtk.WrapMode.CHAR)
        textview.set_top_margin(10)
        textview.set_bottom_margin(10)
        textview.set_left_margin(12)
        textview.set_right_margin(12)
        buf = textview.get_buffer()
        scrolled.add(textview)
        text_frame.add(scrolled)
        vbox.pack_start(text_frame, True, True, 0)

        pw_check = Gtk.CheckButton(label="パスワード欄モードを試す (IBus.InputPurpose.PASSWORD — 変換と AI を遮断)")
        vbox.pack_start(pw_check, False, False, 0)

        def on_pw_toggled(btn):
            purpose = 2 if btn.get_active() else 0
            ctx.set_content_type(purpose, 0)
            textview.grab_focus()

        pw_check.connect("toggled", on_pw_toggled)

        def on_preedit(_c, text, _pos, vis):
            s = text.get_text() if vis else ""
            if s:
                esc = GLib.markup_escape_text(s)
                preedit_lbl.set_markup(f"<span size='x-large' underline='single' foreground='#245438'><b>{esc}</b></span>")
            else:
                preedit_lbl.set_text("(入力待ち)")

        def on_hide_preedit(_c):
            preedit_lbl.set_text("(入力待ち)")

        def clear_cand_box():
            for child in cand_box.get_children():
                cand_box.remove(child)

        def on_lookup(_c, tbl, vis):
            clear_cand_box()
            if not vis or tbl.get_number_of_candidates() == 0:
                cand_box.show_all()
                return
            total = tbl.get_number_of_candidates()
            page_size = tbl.get_page_size() or 8
            cursor = tbl.get_cursor_pos()
            page = cursor // page_size
            start = page * page_size
            end = min(start + page_size, total)
            for i in range(start, end):
                cand_text = GLib.markup_escape_text(tbl.get_candidate(i).get_text())
                lbl = Gtk.Label()
                num = i - start + 1
                if i == cursor:
                    lbl.set_markup(f"<span background='#eaf2e8' foreground='#245438' size='large'><b> [{num}] {cand_text} </b></span>")
                else:
                    lbl.set_markup(f"<span size='large'> {num}. {cand_text} </span>")
                cand_box.add(lbl)
            total_pages = (total + page_size - 1) // page_size
            if total_pages > 1:
                info = Gtk.Label()
                info.set_markup(f"<small foreground='#738078'>  ({page + 1}/{total_pages} ページ・全{total}件)</small>")
                cand_box.add(info)
            cand_box.show_all()

        def on_hide_lookup(_c):
            clear_cand_box()
            cand_box.show_all()

        def on_commit(_c, text):
            buf.insert_at_cursor(text.get_text())

        ctx.connect("update-preedit-text", on_preedit)
        ctx.connect("hide-preedit-text", on_hide_preedit)
        ctx.connect("update-lookup-table", on_lookup)
        ctx.connect("hide-lookup-table", on_hide_lookup)
        ctx.connect("commit-text", on_commit)

        def on_key_press(_widget, event):
            state = int(event.state)
            handled = ctx.process_key_event(event.keyval, event.hardware_keycode - 8, state)
            return bool(handled)

        textview.connect("key-press-event", on_key_press)
        win.connect("destroy", Gtk.main_quit)
        win.show_all()
        textview.grab_focus()
        Gtk.main()
    finally:
        if engine_proc:
            engine_proc.terminate()
            engine_proc.wait(timeout=5)
        daemon.terminate()
        daemon.wait(timeout=5)
        shutil.rmtree(tmp, ignore_errors=True)


if __name__ == "__main__":
    main()
