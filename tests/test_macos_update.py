"""macOS worker after signed verification, with OS-only calls isolated."""
import fcntl
import os
import hashlib
import json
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
        self.home = Path(temp.name).resolve()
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
            binary.chmod(0o755)
            for name in ["kaeru-ime", "KaeruIME"]:
                host = app / "Contents/MacOS" / name
                host.parent.mkdir(exist_ok=True)
                host.write_text(version)
                host.chmod(0o755)
            for bundle in (app, settings):
                (bundle / "version").write_text(version)
                (bundle / "version").chmod(0o644)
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

    def test_restored_bundles_without_a_running_host_require_repair(self):
        mac.probe.side_effect = [None, RuntimeError("target"), None]
        mac.restart.side_effect = RuntimeError("host")
        with self.assertRaisesRegex(RuntimeError, "host"):
            self.switch()
        self.assertPair("0.3.0")
        self.assertEqual(self.phases, ["applying", "restoring", "repair"])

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
        self.assertEqual(self.phases, ["applying", "restoring", "restored"])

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
            # Python 3.9 pathlib caches the OS functions before the test can patch them.
            rename = Path.rename
            replace = Path.replace

            def cut(operation, src, dst):
                nonlocal count
                result = operation(src, dst)
                if Path(dst).name in (mac.IME, mac.SETTINGS, "previous.app", ".kaeru-receipt") and (self.im / ".kaeru-install/pending").exists():
                    count += 1
                    if count == boundary:
                        os._exit(77)
                return result

            with patch.object(Path, "rename", lambda src, dst: cut(rename, src, dst)), \
                 patch.object(Path, "replace", lambda src, dst: cut(replace, src, dst)):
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

    def test_link_sidecar_cannot_create_a_regular_file_before_linking(self):
        archive = self.stage / "target" / mac.PACKAGE
        prefix = f"{mac.BASE}/{mac.IME}/Contents/Frameworks/"
        with tarfile.open(archive, "w:gz") as tar:
            for name in ("lib.dylib", "._lib.dylib", "._alias.dylib"):
                tar.addfile(tarfile.TarInfo(prefix + name))
            link = tarfile.TarInfo(prefix + "alias.dylib")
            link.type = tarfile.SYMTYPE
            link.linkname = "lib.dylib"
            tar.addfile(link)

        def merge(tool, option, root):
            frameworks = root / "Contents/Frameworks"
            self.assertTrue((frameworks / "._lib.dylib").exists())
            self.assertFalse((frameworks / "._alias.dylib").exists())

        with patch.object(mac.sys, "platform", "darwin"), patch.object(mac.shutil, "which", return_value="dot_clean"), patch.object(mac, "run", side_effect=merge) as clean:
            tree = mac.unpack(archive, self.stage)
            clean.assert_called_once()
            self.assertTrue((tree / "Contents/Frameworks/alias.dylib").is_symlink())

    def test_framework_link_cannot_leave_frameworks(self):
        archive = self.stage / "target" / mac.PACKAGE
        with tarfile.open(archive, "w:gz") as tar:
            link = tarfile.TarInfo(f"{mac.BASE}/{mac.IME}/Contents/Frameworks/libllama.dylib")
            link.type = tarfile.SYMTYPE
            link.linkname = "../elsewhere.dylib"
            tar.addfile(link)
        with self.assertRaisesRegex(RuntimeError, "Unsafe framework"):
            mac.unpack(archive, self.stage)

    def prepare_cask(self):
        # Only Homebrew registration is simulated. Its hooks are the packaged shell scripts.
        import subprocess
        self.prefix = self.home / "opt/homebrew"
        self.room = self.prefix / "Caskroom/kaeru-ime"
        self.tap = self.prefix / "Library/Taps/yuru-lab/homebrew-tap/Casks" / mac.RECIPE
        self.tap.parent.mkdir(parents=True)
        prefix = patch.object(mac, "PREFIX", self.prefix)
        prefix.start()
        self.addCleanup(prefix.stop)
        shutil.copy(ROOT / "scripts/release/kaeru-ime.rb.in", self.stage)
        packages = {}
        for side, version in [("prior", "0.3.0"), ("target", "0.3.1")]:
            source = self.stage / side
            archive = source / mac.PACKAGE
            package = source / mac.BASE
            package.mkdir()
            for hook in mac.HOOKS:
                name = hook if hook == "brew-update.sh" else hook.replace(".sh", "-macos.sh")
                shutil.copy(ROOT / "platforms/macos" / name, package / hook)
                (package / hook).chmod(0o644 if hook == "brew-update.sh" else 0o755)
            with tarfile.open(archive, "w:gz") as contents:
                contents.add(source / mac.IME, f"{mac.BASE}/{mac.IME}")
                for hook in mac.HOOKS:
                    contents.add(package / hook, f"{mac.BASE}/{hook}")
            sha = mac.digest(archive).hex()
            subprocess.run(["bash", ROOT / "scripts/release/generate-homebrew-cask.sh", version,
                            "yuru-lab/kaeru-ime", source / mac.RECIPE, sha],
                           check=True, stdout=subprocess.DEVNULL)
            packages[side] = package, sha
        shutil.copy(self.stage / "target" / mac.RECIPE, self.tap)
        old_package, old = packages["prior"]
        new_package, new = packages["target"]
        self.receipt.write_text(f"homebrew 0.3.0 {old}\n")
        old_install = self.room / "0.3.0" / mac.BASE
        new_install = self.room / "0.3.1" / mac.BASE
        shutil.copytree(old_package, old_install)
        metadata = self.room / ".metadata"
        (metadata / "0.3.0").mkdir(parents=True)
        self.tab = metadata / "INSTALL_RECEIPT.json"
        def record(version):
            script = {"executable": str(self.room / version / mac.BASE / "uninstall.sh"), "sudo": False,
                      "args": ["--homebrew", version, old if version == "0.3.0" else new]}
            return json.dumps({"source": {"tap": "yuru-lab/tap", "version": version},
                               "uninstall_artifacts": [
                                   {"uninstall": [{"script": script}]},
                                   {"zap": [{"trash": ["~/Library/Application Support/kaeru-ime"]}]},
                               ]})
        self.tab.write_text(record("0.3.0"))
        def invoke(home, stage, token, releases):
            shutil.copytree(new_package, new_install)
            return subprocess.Popen(["bash", "-c", """
                set -e
                bash "$1/uninstall.sh" --homebrew 0.3.0 "$2"
                if bash "$3/install.sh" --homebrew 0.3.1 "$4"; then
                  mv "$5/0.3.0" "$HOME/old-cask"
                  mv "$5/.metadata/0.3.0" "$5/.metadata/0.3.1"
                  printf '%s' "$6" > "$5/.metadata/INSTALL_RECEIPT.json"
                  printf '%s' "$KAERU_BREW_TRANSACTION" > "$HOME/Library/Input Methods/.kaeru-install/brew-complete"
                else
                  mv "$5/0.3.1" "$HOME/rejected-cask"
                  bash "$1/install.sh" --homebrew 0.3.0 "$2"
                  exit 1
                fi
            """, "cask", old_install, old, new_install, new, self.room, record("0.3.1")],
                env=dict(HOME=str(home), PATH="/usr/bin:/bin", KAERU_BREW_TRANSACTION=token),
                stderr=subprocess.DEVNULL)
        return invoke

    def brew_switch(self):
        mac.apply(self.home, self.stage, "0.3.0", "0.3.1", "a" * 32, self.identity,
                  self.phases.append, "Homebrew")

    def test_brew_receives_transaction_and_recipe_hashes_even_when_it_filters_environment(self):
        token, old, new = "c" * 32, "a" * 64, "b" * 64
        with patch.object(mac.subprocess, "Popen") as start:
            mac.cask_command(self.home, self.stage, token, [("old", {}, old), ("new", {}, new)])
        self.assertEqual(start.call_args.args[0], [
            mac.PREFIX / "bin/brew", "ruby", self.stage / "upgrade.rb", token, old, new,
        ])
        self.assertEqual(start.call_args.kwargs["env"]["HOMEBREW_NO_AUTO_UPDATE"], "1")

    def test_extra_uninstall_artifact_prevents_cask_start(self):
        self.prepare_cask()
        tab = json.loads(self.tab.read_bytes())
        tab["uninstall_artifacts"].append({"uninstall_preflight": None})
        self.tab.write_text(json.dumps(tab))
        with patch.object(mac, "cask_command") as brew, self.assertRaisesRegex(RuntimeError, "registration"):
            self.brew_switch()
        brew.assert_not_called()

    def test_cask_commits_after_signed_pair_and_metadata(self):
        with patch.object(mac, "cask_command", side_effect=self.prepare_cask()):
            self.brew_switch()
        self.assertPair("0.3.1")
        self.assertEqual(self.receipt.read_text().split()[:2], ["homebrew", "0.3.1"])
        self.assertEqual(self.probes, ["0.3.0", "0.3.1"])
        self.assertEqual(self.phases, ["applying", "restarting"])
        for version in ("0.3.0", "0.3.1"):
            self.assertTrue((self.im / ".kaeru-recovery" / version / mac.RECIPE).is_file())

    def test_cask_recovers_after_homebrew_finishes_before_receipt(self):
        original = mac.publish
        def interrupt(path, data):
            if path.name == "receipt":
                raise OSError("receipt write failed")
            original(path, data)
        with patch.object(mac, "cask_command", side_effect=self.prepare_cask()), \
             patch.object(mac, "publish", side_effect=interrupt), self.assertRaises(Exception):
            self.brew_switch()
        lock = self.im / ".kaeru-install"
        self.assertTrue((lock / "brew-complete").is_file())
        self.assertEqual(self.receipt.read_text().split()[1], "0.3.0")
        # Coordinator exit before observing the child's success also leaves this marker.
        (lock / "uncertain").write_bytes(b"Homebrew")
        journal = (lock / "pending").read_bytes()
        with tempfile.TemporaryDirectory(dir=self.home) as temp:
            shutil.copy(self.stage / "kaeru-ime.rb.in", temp)
            mac.recover(self.home, Path(temp), journal)
        self.assertPair("0.3.1")
        self.assertEqual(self.receipt.read_text().split()[:2], ["homebrew", "0.3.1"])
        self.assertFalse(lock.exists())

    def test_cask_probe_failure_reverts_homebrew_and_live_bundles(self):
        mac.probe.side_effect = [None, RuntimeError("failed health check"), None]
        with patch.object(mac, "cask_command", side_effect=self.prepare_cask()), self.assertRaisesRegex(RuntimeError, "failed health"):
            self.brew_switch()
        self.assertPair("0.3.0")
        self.assertTrue((self.room / "0.3.0").is_dir())
        self.assertFalse((self.im / ".kaeru-install").exists())
        self.assertEqual(self.phases, ["applying", "restoring", "restored"])

    def test_lagging_tap_changed_hook_or_forged_metadata_prevents_cask_start(self):
        self.prepare_cask()
        for file in (self.tap, self.tab, self.room / "0.3.0" / mac.BASE / "uninstall.sh",
                     self.stage / "target" / mac.RECIPE):
            with self.subTest(path=file), patch.object(mac, "cask_command") as brew:
                original = file.read_bytes()
                file.write_text('{"source":{"tap":"another/tap","version":"0.3.0"}}')
                with self.assertRaises(RuntimeError):
                    self.brew_switch()
                brew.assert_not_called()
                self.assertPair("0.3.0")
                file.write_bytes(original)


class ProbeCommandTests(unittest.TestCase):
    def test_selects_legacy_pure_rust_v2_or_lexical_bridge(self):
        with tempfile.TemporaryDirectory() as temp:
            home = Path(temp)
            ime = home / "Library/Input Methods" / mac.IME
            lex = ime / "Contents/Resources/lexicon"
            lex.mkdir(parents=True)

            # Missing or corrupt vocab_trie.klex fails closed on 0.4.0.
            with self.assertRaisesRegex(RuntimeError, "lexicon"):
                mac.probe_command(ime, home, "0.4.0")
            (lex / "vocab_trie.klex").write_bytes(b"BADMAGIC")
            with self.assertRaisesRegex(RuntimeError, "lexicon"):
                mac.probe_command(ime, home, "0.4.0")

            # Valid KRUVOC01 lexicon: legacy < 0.4.0 without libllama.dylib fails closed.
            (lex / "vocab_trie.klex").write_bytes(b"KRUVOC01payload")
            with self.assertRaisesRegex(RuntimeError, "libllama"):
                mac.probe_command(ime, home, "0.3.7")

            # Orphan libggml without libllama.dylib fails closed even on 0.4.0.
            fw = ime / "Contents/Frameworks"
            fw.mkdir(parents=True)
            (fw / "libggml.0.dylib").write_bytes(b"ggml")
            with self.assertRaisesRegex(RuntimeError, "libggml"):
                mac.probe_command(ime, home, "0.4.0")
            (fw / "libggml.0.dylib").unlink()

            # Partial kaeru-v2-20m (only explorer.k3) falls back to lexical-only probe.
            v2_dir = home / "Library/Application Support/kaeru-ime/models/kaeru-v2-20m"
            v2_dir.mkdir(parents=True)
            (v2_dir / "explorer.k3").write_bytes(b"e")
            cmd, lexical_only = mac.probe_command(ime, home, "0.4.0")
            self.assertTrue(lexical_only)
            self.assertIn("--demo-rules", cmd)
            self.assertNotIn("--llama-dylib", cmd)

            # Complete kaeru-v2-20m runs --model-dir neural probe.
            (v2_dir / "charlm.kclm").write_bytes(b"c")
            cmd, lexical_only = mac.probe_command(ime, home, "0.4.0")
            self.assertFalse(lexical_only)
            self.assertIn("--model-dir", cmd)
            self.assertIn(v2_dir, cmd)

            # Dangling libllama.dylib symlink does not fall through to Pure Rust v2.
            (fw / "libllama.dylib").symlink_to("missing.dylib")
            cmd, lexical_only = mac.probe_command(ime, home, "0.4.0")
            self.assertFalse(lexical_only)
            self.assertIn("--llama-dylib", cmd)
            (fw / "libllama.dylib").unlink()

            # Legacy bundle with libllama.dylib keeps the exact legacy llama.cpp probe.
            (fw / "libllama.dylib").write_bytes(b"dylib")
            cmd, lexical_only = mac.probe_command(ime, home, "0.3.6")
            self.assertFalse(lexical_only)
            self.assertIn("--llama-dylib", cmd)
            self.assertNotIn("--model-dir", cmd)
