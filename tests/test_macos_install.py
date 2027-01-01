"""Exercise the shipped scripts in a private HOME without touching OS services."""
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
CASK = ["--homebrew", "0.2.10", "89f984add10d05a159188560501bcdd308abfe239d695a69d2917f478e76e02e"]


class InstallTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.home = Path(tmp.name)
        self.package = self.home / "Caskroom/kaeru-ime/0.2.10/kaeru-ime-macos-arm64"
        self.package.mkdir(parents=True)
        shutil.copy(ROOT / "platforms/macos/brew-update.sh", self.package)
        self.recipe = self.home / "Library/Taps/yuru-lab/homebrew-tap/Casks/kaeru-ime.rb"
        self.recipe.parent.mkdir(parents=True)
        shutil.copy(ROOT / "tests/fixtures/kaeru-ime.rb", self.recipe)
        self.direct = self.home / "archive"
        self.direct.mkdir()
        self.ime = self.home / "Library/Input Methods/KaeruIME.app"
        self.settings = self.home / "Applications/Kaeru Settings.app"
        self.receipt = self.ime.parent / ".kaeru-receipt"
        for folder in (self.direct, self.package):
            for action in ("install", "uninstall"):
                shutil.copy(ROOT / f"platforms/macos/{action}-macos.sh", folder / f"{action}.sh")
            app = folder / self.ime.name
            self.bundle(app, "KaeruIME", "dev.kaeru.inputmethod.KaeruIME")
            self.bundle(app / "Contents/Resources" / self.settings.name, "kaeru-settings", "dev.kaeru.ime.settings")
            (app / "Contents/MacOS/kaeru-ime").touch(mode=0o755)
            lex = app / "Contents/Resources/lexicon"
            lex.mkdir()
            (lex / "vocab_trie.klex").write_text("packaged")

        for cmd in ("pkill", "pgrep", "killall", "swift", "open", "python3", "xattr", "lsregister"):
            self.stub(cmd, 'echo "$0" >> "$HOME/calls"; exit 1')
        self.stub("stat", 'stat_args="${!#}"; /usr/bin/stat -c "%d:%i" "$stat_args" || /usr/bin/stat -f "%d:%i" "$stat_args"')
        self.stub("plutil", 'grep "^$2 " "$4" | cut -d" " -f2')
        self.stub("codesign", '''
if [[ "$1" == -d ]]; then
  echo "designated => team $(cat "${!#}/Contents/team" 2>/dev/null || echo A)" >&2
elif [[ "${!#}" == "${FAIL_AT:-}" && ! -e "${!#}/previous" ]]; then
  echo "Injected signing failure" >&2
  exit 1
fi''')
        self.stub("mv", '''
if [[ "$2" == "${FAIL_MOVE:-}" && "$1" == */new.app ]]; then echo "Injected move failure" >&2; exit 1; fi
if [[ "$2" == "${SIGNAL_AT:-}" && "$1" == */new.app ]]; then
  /bin/mv "$@" || exit 1
  echo "Injected interrupt" >&2
  kill -TERM "$PPID"
  exit 0
fi
exec /bin/mv "$@"''')

    def stub(self, cmd, body):
        tool = self.home / cmd
        tool.write_text("#!/bin/bash\n" + body + "\n")
        tool.chmod(0o755)

    def bundle(self, app, executable, identifier):
        (app / "Contents/MacOS").mkdir(parents=True)
        (app / "Contents/MacOS" / executable).touch(mode=0o755)
        (app / "Contents/Info.plist").write_text(
            f"CFBundleIdentifier {identifier}\nCFBundleShortVersionString 0.2.10\n")

    def invoke(self, *, brew=False, fail=False, action="install", **extra):
        folder = self.package if brew else self.direct
        result = subprocess.run(
            ["bash", folder / f"{action}.sh", *(CASK if brew else [])],
            env=dict(HOME=str(self.home), PATH=f"{self.home}:/usr/bin:/bin", **extra),
            text=True, capture_output=True, timeout=8)
        self.assertEqual(result.returncode != 0, fail, result.stdout + result.stderr)
        return result.stderr

    def test_failure_after_first_move_restores_both_and_keeps_receipt(self):
        self.invoke()
        for app in [self.ime, self.settings]:
            (app / "previous").touch()
        before = self.receipt.read_bytes()
        for plist in self.direct.rglob("Info.plist"):
            plist.write_text(plist.read_text().replace("0.2.10", "0.3.0"))
        for fault in ["FAIL_MOVE", "FAIL_AT", "SIGNAL_AT"]:
            with self.subTest(fault=fault):
                failure = self.invoke(fail=True, **{fault: str(self.settings)})
                self.assertIn("Injected", failure)
                self.assertIn("Prior files restored", failure)
                for app in [self.ime, self.settings]:
                    self.assertTrue((app / "previous").exists(), f"lost previous {app.name} after {fault}")
                self.assertEqual(self.receipt.read_bytes(), before)
        self.invoke()
        self.assertEqual(self.receipt.read_text(), "archive 0.3.0\n")
        for app in [self.ime, self.settings]:
            self.assertIn("0.3.0", (app / "Contents/Info.plist").read_text())
            self.assertFalse((app / "previous").exists(), app)

    def test_replaced_client_lock_stops_manual_upgrade(self):
        self.invoke()
        lock = self.ime.parent / ".kaeru-clients"
        lock.rename(lock.with_suffix(".old"))
        lock.touch(mode=0o600)
        self.assertIn("Client lock changed", self.invoke(fail=True))

    def test_direct_does_not_replace_or_uninstall_a_cask(self):
        self.invoke(brew=True)
        self.assertEqual(self.receipt.read_text().split(), ["homebrew", *CASK[1:]])
        self.invoke(fail=True)
        self.invoke(action="uninstall", fail=True)
        self.assertTrue(self.ime.exists())
        self.invoke(brew=True, action="uninstall")
        self.assertFalse(self.receipt.exists())

    def test_different_requirement_or_missing_settings_preserves_pair(self):
        self.invoke()
        target = self.direct / self.ime.name / "Contents/Resources" / self.settings.name
        (target / "Contents/team").write_text("B")
        self.assertIn("Changed signing requirement", self.invoke(fail=True))
        target.rename(self.home / "missing")
        self.assertIn("Missing embedded Settings", self.invoke(fail=True))
        self.assertTrue(self.settings.exists())

    def test_upgrade_leaves_input_sources_processes_and_user_files_alone(self):
        self.invoke()
        calls = self.home / "calls"
        calls.write_text("")
        model_dir = self.home / "Library/Application Support/kaeru-ime/models/kaeru-v2-20m"
        model_dir.mkdir(parents=True, exist_ok=True)
        model = model_dir / "explorer.k3"
        model.write_text("user")
        (model_dir / "charlm.kclm").write_text("user")
        self.invoke()
        self.assertEqual(calls.read_text(), "")
        self.assertEqual(model.read_text(), "user")

    def test_stale_tap_rejected_before_install(self):
        self.recipe.write_text(self.recipe.read_text().replace("0.2.10", "0.2.9"))
        self.assertIn("Refresh the tap", self.invoke(brew=True, fail=True))
        self.assertFalse(self.ime.exists())

    def test_interrupted_install_blocks_further_changes(self):
        self.invoke()
        lock = self.ime.parent / ".kaeru-install"
        lock.mkdir(mode=0o700)
        for action in ("install", "uninstall"):
            self.assertIn("interrupted", self.invoke(action=action, fail=True))
        self.assertTrue(lock.is_dir())
        self.assertTrue(self.ime.is_dir())

    def test_linked_destination_is_never_followed(self):
        self.settings.parent.mkdir()
        self.settings.symlink_to(self.direct, target_is_directory=True)
        self.assertIn("Linked", self.invoke(fail=True))
        self.assertTrue(self.settings.is_symlink())
        self.assertFalse(self.ime.exists())

    def test_first_install_retries_download_and_registration_after_failure(self):
        self.stub("archive/download-model.sh", 'echo "Injected download failure" >&2; exit 2')
        self.assertIn("Injected download failure", self.invoke(fail=True))
        for path in (self.ime, self.settings, self.receipt, self.home / "calls"):
            self.assertFalse(path.exists(), f"Published {path} before model setup succeeded")
        self.stub("archive/download-model.sh", 'mkdir -p "$1" && echo downloaded > "$1/explorer.k3" && echo downloaded > "$1/charlm.kclm"')
        self.invoke()
        model = self.home / "Library/Application Support/kaeru-ime/models/kaeru-v2-20m/explorer.k3"
        self.assertEqual(model.read_text(), "downloaded\n")
        self.assertIn("lsregister", (self.home / "calls").read_text())
        self.assertEqual(self.receipt.read_text(), "archive 0.2.10\n")

    def test_direct_uninstall_protects_unmarked_cask(self):
        self.invoke(brew=True)
        self.receipt.unlink()
        self.assertIn("Homebrew", self.invoke(action="uninstall", fail=True, HOMEBREW_PREFIX=str(self.home)))
        self.assertTrue(self.ime.is_dir())
        self.assertTrue(self.settings.is_dir())

    def test_malformed_receipt_cannot_authorize_removal(self):
        self.invoke()
        for receipt in ("unknown 0.2.10", "archive bad", "archive 0.2.10 extra", "archive 0.2.10\nsource 0.2.10"):
            with self.subTest(receipt=receipt):
                self.receipt.write_text(receipt + "\n")
                self.assertIn("receipt", self.invoke(action="uninstall", fail=True))
                self.assertTrue(self.ime.is_dir())
                self.assertTrue(self.settings.is_dir())
        self.receipt.write_text("archive 0.2.10\n")
        self.invoke(action="uninstall")
        self.assertFalse(self.ime.exists())

    def test_uninstall_excludes_concurrent_install_even_without_input_methods(self):
        self.assertFalse(self.ime.parent.exists())
        self.stub("pkill", '''
if [[ ! -e "$HOME/concurrent" ]]; then
  bash "$HOME/archive/install.sh" 2>"$HOME/concurrent"
fi''')
        self.invoke(action="uninstall")
        self.assertIn("active or interrupted", (self.home / "concurrent").read_text())
        self.assertFalse((self.ime.parent / ".kaeru-install").exists())

    def test_committed_signature_receipt_supports_manual_install_and_removal(self):
        self.invoke()
        self.receipt.write_text(f"archive 0.2.10 {CASK[2]}\n")
        self.invoke()
        self.receipt.write_text(f"archive 0.2.10 {CASK[2]}\n")
        self.invoke(action="uninstall")
        self.assertFalse(self.ime.exists())

    def test_source_tree_install_keeps_ordinary_source_channel(self):
        repo = self.home / "repo"
        mac = repo / "platforms/macos"
        mac.mkdir(parents=True)
        shutil.copy(self.direct / "install.sh", mac / "install-macos.sh")
        shutil.copytree(self.direct / self.ime.name, repo / "dist" / self.ime.name)
        result = subprocess.run(["bash", mac / "install-macos.sh", "--skip-model-download"],
                                env=dict(HOME=str(self.home), PATH=f"{self.home}:/usr/bin:/bin"),
                                capture_output=True, text=True, timeout=8)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.receipt.read_text(), "source 0.2.10\n")
        self.assertFalse((self.ime.parent / ".kaeru-clients").exists())

    def test_installed_launcher_prefers_bundled_lexicon_and_v2_model_dir(self):
        self.invoke()
        contents = self.ime / "Contents"
        launcher = contents / "MacOS/kaeru-macos-engine.sh"
        shutil.copy(ROOT / "platforms/macos" / launcher.name, launcher)
        v2_dir = self.home / "Library/Application Support/kaeru-ime/models/kaeru-v2-20m"
        v2_dir.mkdir(parents=True, exist_ok=True)
        (v2_dir / "explorer.k3").write_bytes(b"e")
        (v2_dir / "charlm.kclm").write_bytes(b"c")
        (launcher.parent / "kaeru-ime").write_text('#!/bin/bash\nprintf "%s\\n" "$@"\n')
        result = subprocess.run(["bash", launcher], env=dict(HOME=str(self.home), PATH="/usr/bin:/bin"),
                                check=True, capture_output=True, text=True)
        args = result.stdout.splitlines()
        self.assertEqual(Path(args[args.index("--lexicon-dir") + 1]), contents / "Resources/lexicon")
        self.assertEqual(Path(args[args.index("--model-dir") + 1]), v2_dir)
        self.assertNotIn("--llama-dylib", args)

    def test_brew_handoff_preserves_pair_and_rejects_other_transactions(self):
        self.invoke(brew=True)
        methods = self.ime.parent
        self.assertTrue((methods / ".kaeru-clients.id").is_file(),
                        "Homebrew must pin the same client lease as an archive install")
        lock = methods / ".kaeru-install"
        lock.mkdir(mode=0o700)
        (lock / "pending").touch()
        token = "a" * 32
        (lock / "brew").write_text(f"{token} {CASK[1]} {CASK[2]} 0.3.0 {CASK[2]}\n")
        for action in ["install", "uninstall"]:
            self.invoke(action=action, brew=True, fail=True, KAERU_BREW_TRANSACTION="b" * 32)
            self.invoke(action=action, brew=True, KAERU_BREW_TRANSACTION=token)
        self.assertTrue(self.ime.exists() and self.settings.exists() and self.receipt.exists())
