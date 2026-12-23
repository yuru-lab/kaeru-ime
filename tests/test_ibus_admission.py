#!/usr/bin/python3
"""Opt-in Linux check. Run /usr/bin/python3 tests/test_ibus_admission.py target/debug/kaeru-ime."""
import fcntl
import os
from pathlib import Path
import shutil
import signal
import subprocess
import sys
import tempfile
import time


def run(home, binary):
    root = home / "kaeru-ime"
    update = root / ".update"
    ready = update / "ibus-ready"
    pending = update / "pending"
    address = f"unix:path={home}/ibus.sock"
    os.environ.clear()
    os.environ.update(
        HOME=str(home), PATH="/usr/bin:/bin", LANG="C.UTF-8", XDG_RUNTIME_DIR=str(home),
        XDG_DATA_HOME=str(home), IBUS_COMPONENT_PATH=str(home / "component"), IBUS_ADDRESS=address,
        DBUS_SESSION_BUS_ADDRESS=f"unix:path={home}/unused",
    )
    import gi
    gi.require_version("IBus", "1.0")
    from gi.repository import GLib, IBus

    def switch(generation):
        (root / "next").symlink_to(f".update/releases/{generation}/tree")
        (root / "next").rename(root / "current")
        (update / "state").write_text('{"generation":"' + generation + '"}')

    os.umask(0o077)
    for generation in ("N", "M"):
        bin_dir = update / "releases" / generation / "tree/bin"
        bin_dir.mkdir(parents=True)
        shutil.copy(binary, bin_dir / "kaeru-ime")
    switch("N")
    (root / "bin").symlink_to("current/bin")
    lease = (update / "leases").open("w")
    (update / "leases.inode").write_text(f"{os.fstat(lease.fileno()).st_ino}\n")
    launcher = root / "kaeru-ibus.sh"
    launcher.write_text("""#!/bin/sh
set -eu
test "$1" = "--ibus"
echo start >> "$HOME/starts"
while test -e "$HOME/kaeru-ime/.update/pending"; do sleep 0.01; done
exec "$HOME/kaeru-ime/bin/kaeru-ime" ibus --demo-rules
""")
    launcher.chmod(0o700)
    (home / "component").mkdir()
    xml = subprocess.check_output([binary, "ibus-xml", "--exec", f"{launcher} --ibus"])
    (home / "component/kaeru-ime.xml").write_bytes(xml)

    def pump(ms):
        end = time.monotonic() + ms / 1000
        while time.monotonic() < end:
            while GLib.MainContext.default().iteration(False):
                pass
            time.sleep(0.002)

    def wait(condition, message):
        for _ in range(100):
            if condition():
                return
            pump(30)
        raise AssertionError(message)

    commits = []

    def compose(*, initial):
        ctx = bus.create_input_context("kaeru-admission-test")
        caps = IBus.Capabilite
        ctx.set_capabilities(caps.PREEDIT_TEXT | caps.LOOKUP_TABLE | caps.FOCUS | caps.SURROUNDING_TEXT)
        ctx.connect("commit-text", lambda _, text: commits.append(text.get_text()))
        ctx.focus_in()
        pump(50)
        if initial:
            assert bus.set_global_engine("kaeru-ime"), "Kaeru registration failed. Check the launcher."
        else:
            wait(lambda: (engine := bus.get_global_engine()) and engine.get_name() == "kaeru-ime",
                 "Kaeru was relaunched but not selected. Check the IBus update handoff.")
        pump(300)
        ctx.set_content_type(0, 2)
        pump(40)
        for ch in "ame":
            assert ctx.process_key_event(ord(ch), 0, 0), f"Kaeru did not accept {ch}. Check engine focus."
        return ctx

    daemon = subprocess.Popen([
        "ibus-daemon", f"--address={address}", "--panel=disable", "--config=disable",
        "--emoji-extension=disable",
    ], start_new_session=True)
    try:
        wait((home / "ibus.sock").exists, "No private IBus socket. Check ibus-daemon permissions.")
        IBus.init()
        bus = IBus.Bus.new()
        ctx = compose(initial=True)
        assert ready.read_text() == "N", "Expected N to report ready before the update."
        pending.touch()
        pump(400)
        assert not commits, f"Forced commit while waiting for input: {commits}"
        try:
            fcntl.flock(lease, fcntl.LOCK_EX | fcntl.LOCK_NB)
            raise AssertionError("IME released the lease during preedit. Check the idle guard.")
        except BlockingIOError:
            pass
        assert ctx.process_key_event(0xff0d, 0, 0), "Enter failed while waiting for preedit."
        wait(lambda: not ready.exists(), "IME did not retire. Check the idle callback.")
        wait(lambda: (home / "starts").read_text().count("start") == 2,
             "No relaunch while the gate was closed. Check the daemon handoff.")
        assert commits == ["あめ"], f"Expected a single preedit commit before retirement, got {commits}"
        fcntl.flock(lease, fcntl.LOCK_EX | fcntl.LOCK_NB)
        switch("M")
        pending.unlink()
        fcntl.flock(lease, fcntl.LOCK_UN)
        wait(ready.exists, "IME did not relaunch. Check the stable launcher.")
        assert ready.read_text() == "M", "Expected M to register after the switch."
        ctx = compose(initial=False)
        assert ctx.process_key_event(0x20, 0, 0), "Space failed to convert on the fresh client."
        assert ctx.process_key_event(0xff0d, 0, 0), "Enter failed to commit the fresh conversion."
        wait(lambda: len(commits) >= 2, "No commit from the fresh client. Check delivery.")
        assert commits == ["あめ", "雨"], f"Expected あめ followed by converted 雨, got {commits}"
        starts = (home / "starts").read_text().splitlines()
        assert starts == ["start", "start"], f"Expected one launch per generation, got {starts}"
        print("PASS IBus kept the preedit, relaunched once, and converted on a fresh client.")
    finally:
        os.killpg(daemon.pid, signal.SIGTERM)
        daemon.wait()
        lease.close()


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="kaeru-admission-", dir=".") as tmp:
        run(Path(tmp).resolve(), Path(sys.argv[1]).resolve())
