"""Check packaging and installer safety contracts without changing a machine."""
from pathlib import Path
import unittest

ROOT = Path(__file__).resolve().parents[1]
WIN = ROOT / "platforms/windows"


class WindowsInstallers(unittest.TestCase):
    def test_no_forced_exit_or_deferred_replacement(self):
        for name in ("installer/kaeru-ime.iss", "scripts/install-tsf.ps1"):
            with self.subTest(name=name):
                source = (WIN / name).read_text(encoding="utf-8-sig").lower()
                for unsafe in ("stop-process", "restartreplace", "taskkill", "-restart"):
                    self.assertNotIn(unsafe, source, f"{name} must leave active clients untouched")

    def test_installer_launch_leaves_existing_engine_running(self):
        source = (WIN / "scripts/start-kaeru-server.ps1").read_text(encoding="utf-8-sig")
        self.assertIn("[switch]$Restart", source)
        self.assertIn("return", source.split("if (-not $Restart) {")[1].split("}")[0])
        self.assertIn("$_.SessionId -eq $Session -and $_.Path -eq $Exe", source)
        settings = (ROOT / "apps/kaeru-settings/src-tauri/src/lib.rs").read_text()
        self.assertIn('"-Restart"', settings)

    def test_both_distributions_ship_the_identity_check(self):
        for name in ("package-windows", "build-windows-installer"):
            script = (ROOT / f"scripts/release/{name}.ps1").read_text()
            self.assertIn("install-identity.ps1", script, f"{name} must stage the machine record helper")
