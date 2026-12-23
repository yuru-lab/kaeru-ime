"""macOS worker after signed verification, with OS-only calls isolated."""
import fcntl
import os
import hashlib
import shutil
from pathlib import Path
import sys
import tarfile
import tempfile
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "apps/kaeru-settings/src-tauri/src/updates/macos"))
import apply as mac


class RestartTests(unittest.TestCase):
    def test_requires_fresh_versioned_reply_from_host(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            recovery = root / ".kaeru-recovery"
            recovery.mkdir()
            (root / ".kaeru-receipt").write_text("archive 0.3.1\n")
            request = recovery / "start"
            reply = recovery / "start.reply"
            def launch(*args):
                if args[0] == "/usr/bin/open":
                    reply.write_text(request.read_text() + " " + version)
            with patch.object(mac, "run", side_effect=launch):
                version = "0.3.0"
                with patch.object(mac.time, "monotonic", side_effect=[0, 1, 46]), patch.object(mac.time, "sleep"), self.assertRaisesRegex(RuntimeError, "IMK"):
                    mac.restart(root / mac.IME)
                version = "0.3.1"
                mac.restart(root / mac.IME)
                self.assertFalse(request.exists() or reply.exists())


class SwitchTests(unittest.TestCase):
    def setUp(self):
        self.addCleanup(os.umask, os.umask(0o077))
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.home = Path(temp.name)
        self.stage = self.home / "stage"
        self.stage.mkdir(mode=0o700)
        self.im = self.home / "Library/Input Methods"
        self.im.mkdir(parents=True)
        self.settings = self.home / "Applications" / mac.SETTINGS
        self.settings.parent.mkdir()
        self.ime = self.im / mac.IME
        self.receipt = self.im / ".kaeru-receipt"
        self.receipt.write_text("archive 0.3.0\n")
        self.lease = self.im / ".kaeru-clients"
        self.lease.touch(mode=0o600)
        meta = self.lease.stat()
        self.identity = f"{meta.st_dev}:{meta.st_ino}"
        self.lease.with_suffix(".id").write_text(self.identity + "\n")
        self.config = self.home / "Library/preferences"
        self.config.write_bytes(b"private")
        for folder, version in [("prior", "0.3.0"), ("target", "0.3.1")]:
            tree = self.stage / folder
            tree.mkdir()
            app = tree / mac.IME
            settings = app / "Contents/Resources" / mac.SETTINGS
            binary = settings / "Contents/MacOS/kaeru-settings"
            binary.parent.mkdir(parents=True)
            binary.write_text(version)
            binary.chmod(0o700)
            for bundle in (app, settings):
                (bundle / "version").write_text(version)
            (tree / "update-index.json").write_text(version)
            (tree / "update-index.sig").write_text("fixture")
            with tarfile.open(tree / mac.PACKAGE, "w:gz") as archive:
                archive.add(app, f"{mac.BASE}/{mac.IME}")
            if folder == "prior":
                shutil.copytree(app, self.ime)
                shutil.copytree(settings, self.settings)
        self.phases = []
        self.probes = []
        for name, side_effect in (("probe", self.probe), ("signature", lambda *args: "team"), ("restart", lambda *args: None)):
            mock = patch.object(mac, name, side_effect=side_effect)
            mock.start()
            self.addCleanup(mock.stop)

    def probe(self, ime, settings, version, *_):
        self.probes.append(version)
        self.assertPair(version)

    def assertPair(self, version):
        self.assertEqual((self.ime / "version").read_text(), version)
        self.assertEqual((self.settings / "version").read_text(), version)
        self.assertEqual(self.config.read_bytes(), b"private")

    def switch(self):
        mac.apply(self.home, self.stage, "0.3.0", "0.3.1", "abc", self.identity, self.phases.append)

    def test_commit_after_both_probes_keeps_recovery_inputs(self):
        self.switch()
        self.assertEqual(self.probes, ["0.3.0", "0.3.1"])
        self.assertPair("0.3.1")
        sha = hashlib.sha256(b"0.3.1").hexdigest()
        self.assertEqual(self.receipt.read_text(), f"archive 0.3.1 {sha}\n")
        self.assertEqual(self.phases, ["applying", "restarting"])
        self.assertTrue((self.im / ".kaeru-recovery/0.3.1" / mac.PACKAGE).is_file())

    def test_late_probe_failure_restores_then_checks(self):
        def fail_target(*args):
            self.probe(*args)
            if args[2] == "0.3.1":
                raise RuntimeError("probe")
        mac.probe.side_effect = fail_target
        with self.assertRaisesRegex(RuntimeError, "probe"):
            self.switch()
        self.assertEqual(self.probes, ["0.3.0", "0.3.1", "0.3.0"])
        self.assertEqual(self.receipt.read_text(), "archive 0.3.0\n")
        self.assertFalse((self.im / ".kaeru-install").exists())

    def test_failed_recovery_keeps_gate_closed(self):
        mac.probe.side_effect = [None, RuntimeError("target"), RuntimeError("prior")]
        with self.assertRaisesRegex(RuntimeError, "prior"):
            self.switch()
        self.assertEqual(self.phases[-1], "repair")
        self.assertTrue((self.im / ".kaeru-install/pending").exists())

    def test_replaced_lock_cannot_bypass_active_host(self):
        with self.lease.open() as held:
            fcntl.flock(held, fcntl.LOCK_SH)
            self.lease.rename(self.im / "held")
            self.lease.touch(mode=0o600)
            with self.assertRaisesRegex(RuntimeError, "lock changed"):
                self.switch()
        self.assertPair("0.3.0")

    def test_failed_journal_sync_never_exposes_partial_pending(self):
        pending = self.im / "pending"
        with patch.object(mac.os, "fsync", side_effect=OSError("sync")), self.assertRaises(OSError):
            mac.publish(pending, b"complete record")
        self.assertFalse(pending.exists())

    def test_held_client_prevents_switch(self):
        with self.lease.open() as client:
            fcntl.flock(client, fcntl.LOCK_SH)
            with patch.object(mac.time, "monotonic", side_effect=[0, 21]), self.assertRaises(BlockingIOError):
                self.switch()
        self.assertPair("0.3.0")
        self.assertEqual(self.phases, [])
        mac.restart.assert_called_once_with(self.ime)

    def test_idle_host_retires_before_first_move(self):
        with self.lease.open() as client:
            fcntl.flock(client, fcntl.LOCK_SH)

            def finish_input(_):
                self.assertTrue((self.im / ".kaeru-install/pending").exists())
                self.assertPair("0.3.0")
                fcntl.flock(client, fcntl.LOCK_UN)

            with patch.object(mac, "time", wraps=mac.time) as clock:
                clock.sleep.side_effect = finish_input
                self.switch()
        self.assertPair("0.3.1")
        mac.restart.assert_called_once_with(self.ime)

    def test_rejects_wrong_installed_files_and_changed_signature(self):
        (self.settings / "version").write_text("changed")
        with self.assertRaises(RuntimeError):
            self.switch()
        (self.settings / "version").write_text("0.3.0")
        mac.signature.side_effect = lambda *args: args[2]
        with self.assertRaises(RuntimeError):
            self.switch()
        self.assertEqual(self.phases, [])

    def test_escaping_archive_never_reaches_probe(self):
        with tarfile.open(self.stage / "target" / mac.PACKAGE, "w:gz") as archive:
            archive.addfile(tarfile.TarInfo(f"{mac.BASE}/{mac.IME}/../../escape"))
        with self.assertRaises(RuntimeError):
            self.switch()
        self.assertPair("0.3.0")
        self.assertEqual(self.probes, [])

    def test_interrupt_between_bundle_moves_restores_originals(self):
        original = Path.rename

        def interrupt(path, dest):
            if dest == self.settings and path.name == "new.app":
                raise OSError("second move failed")
            return original(path, dest)

        with patch.object(Path, "rename", interrupt), self.assertRaisesRegex(OSError, "second move"):
            self.switch()
        self.assertPair("0.3.0")
        self.assertEqual(self.phases, ["applying", "restoring"])

    def test_final_verification_refusal_cancels_without_replacement(self):
        with self.assertRaisesRegex(RuntimeError, "verification"), patch.object(mac.sys, "stdin") as request:
            request.readline.return_value = ""
            with patch("builtins.print"):
                mac.apply(self.home, self.stage, "0.3.0", "0.3.1", "abc", self.identity, mac.report)
        self.assertPair("0.3.0")
        self.assertFalse((self.im / ".kaeru-install").exists())

    def interrupt(self, boundary):
        # Simulate process death without giving exception handlers a chance to roll back.
        pid = os.fork()
        if pid == 0:
            count = 0
            rename = os.rename
            replace = os.replace

            def cut(operation, src, dst):
                nonlocal count
                operation(src, dst)
                if Path(dst).name in (mac.IME, mac.SETTINGS, "previous.app", ".kaeru-receipt") and (self.im / ".kaeru-install/pending").exists():
                    count += 1
                    if count == boundary:
                        os._exit(77)

            with patch("os.rename", lambda src, dst: cut(rename, src, dst)), \
                 patch("os.replace", lambda src, dst: cut(replace, src, dst)):
                try:
                    self.switch()
                finally:
                    os._exit(1)
        self.assertEqual(os.waitstatus_to_exitcode(os.waitpid(pid, 0)[1]), 77,
                         "Did not reach the intended installation interruption")
        return (self.im / ".kaeru-install/pending").read_bytes()

    def test_recovery_after_each_rename_obeys_receipt_commit(self):
        for boundary in range(1, 6):
            with self.subTest(boundary=boundary):
                journal = self.interrupt(boundary)
                with tempfile.TemporaryDirectory(dir=self.home) as temp:
                    mac.recover(self.home, Path(temp), journal)
                self.assertPair("0.3.1" if boundary == 5 else "0.3.0")
                self.assertFalse((self.im / ".kaeru-install").exists())

    def test_recovery_refuses_substituted_backup_before_moving_anything(self):
        journal = self.interrupt(4)
        (self.im / ".kaeru-install/previous.app/version").write_text("tampered")
        with self.assertRaises(RuntimeError):
            mac.recover(self.home, self.stage, journal)
        self.assertPair("0.3.1")
        self.assertTrue((self.im / ".kaeru-install/pending").is_file())

    def test_committed_recovery_preserves_changed_backup(self):
        journal = self.interrupt(5)
        backup = self.im / ".kaeru-install/previous.app/version"
        backup.write_text("unknown")
        with self.assertRaisesRegex(RuntimeError, "Unexpected recovery"):
            mac.recover(self.home, self.stage, journal)
        self.assertEqual(backup.read_text(), "unknown")
        self.assertTrue((self.im / ".kaeru-install/pending").exists())

    def test_framework_symlink_chain_stays_inside_bundle(self):
        archive = self.stage / "target" / mac.PACKAGE
        prefix = f"{mac.BASE}/{mac.IME}/Contents/Frameworks/"
        with tarfile.open(archive, "w:gz") as tar:
            tar.addfile(tarfile.TarInfo(prefix + "libllama.1.0.dylib"))
            for name, target in (("libllama.dylib", "libllama.1.dylib"),
                                 ("libllama.1.dylib", "libllama.1.0.dylib")):
                link = tarfile.TarInfo(prefix + name)
                link.type = tarfile.SYMTYPE
                link.linkname = target
                tar.addfile(link)
        tree = mac.unpack(archive, self.stage)
        framework = tree / "Contents/Frameworks"
        self.assertEqual((framework / "libllama.dylib").resolve(strict=True), (framework / "libllama.1.0.dylib").resolve(strict=True))

    def test_framework_link_cannot_leave_frameworks(self):
        archive = self.stage / "target" / mac.PACKAGE
        with tarfile.open(archive, "w:gz") as tar:
            link = tarfile.TarInfo(f"{mac.BASE}/{mac.IME}/Contents/Frameworks/libllama.dylib")
            link.type = tarfile.SYMTYPE
            link.linkname = "../elsewhere.dylib"
            tar.addfile(link)
        with self.assertRaisesRegex(RuntimeError, "Unsafe framework"):
            mac.unpack(archive, self.stage)
