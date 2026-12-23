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

    def test_pending_update_blocks_server_before_config_and_watch_relaunch(self):
        launcher = (WIN / "scripts/start-kaeru-server.ps1").read_text(encoding="utf-8-sig")
        self.assertLess(launcher.index("if (-not $ProbeAssets"), launcher.index("$CfgFile"))
        watch = launcher.split("if ($Watch) {", 1)[1].split("\n}", 1)[0]
        self.assertIn("while (-not (Test-UpdatePending))", watch)
        self.assertTrue(watch.rstrip().endswith("return"), "watchdog must not fall through to Start-Process")
        self.assertLess(launcher.index("if ($ProbeAssets)"), launcher.index("Start-Process"))
        entry = (ROOT / "src/main.rs").read_text()
        self.assertLess(entry.index("tsf_server::pending()"), entry.index("let result = run_ime("))

    def test_both_distributions_ship_the_identity_check(self):
        for name in ("package-windows", "build-windows-installer"):
            script = (ROOT / f"scripts/release/{name}.ps1").read_text()
            self.assertIn("install-identity.ps1", script, f"{name} must stage the machine record helper")

    def test_update_modes_stop_before_user_setup_and_normal_launch(self):
        setup = (WIN / "installer/kaeru-ime.iss").read_text()
        self.assertIn("{param:KAERUUPDATE|0}') = '1'", setup, "Setup must default to normal installation")
        self.assertIn("if Updating then Extra := ' -RequireRecord'", setup)
        self.assertIn("if Updating then Extra := ' -UpdateOnly'", setup)
        self.assertIn("(CurStep = ssPostInstall) and Updating then RegisterKaeru", setup)
        self.assertIn("BeforeInstall: RegisterKaeru; Check: not Updating", setup)
        for entry in setup.split("[Run]")[1].split("[UninstallRun]")[0].splitlines():
            if entry.startswith("Filename:"):
                self.assertIn("Check: not Updating", entry, "normal launches must wait for commit")
        post = (WIN / "installer/post-install.ps1").read_text()
        self.assertLess(post.index("if ($UpdateOnly)"), post.index("Get-WinUserLanguageList"))
        archive = (WIN / "scripts/install-tsf.ps1").read_text(encoding="utf-8-sig")
        self.assertIn("-RequireRecord:$UpdateOnly", archive)
        self.assertIn("if ($UpdateOnly -and -not $IsReleasePack)", archive)
        self.assertLess(archive.index("if ($UpdateOnly)"), archive.index('Write-Host "[3/6]'))
        self.assertIn("return", archive.split("if ($UpdateOnly)")[-1].split('Write-Host "[3/6]')[0])

    def test_setup_loads_only_windows_powershell_modules_before_preflight_and_registration(self):
        for script, first_use in (("scripts/install-identity.ps1", "Get-Acl"),
                                  ("installer/post-install.ps1", "Get-WinUserLanguageList")):
            source = (WIN / script).read_text()
            self.assertLess(source.index(r'$env:PSModulePath = "$PSHOME\Modules"'), source.index(first_use))

    def test_worker_is_machine_owned_and_preflight_rejects_competing_installers(self):
        identity = (WIN / "scripts/install-identity.ps1").read_text()
        self.assertIn(r"C:\Program Files\KaeruIME Updater", identity)
        self.assertIn("worker.exe", identity)
        self.assertIn("UpdateId", identity)
        self.assertIn("$RequireRecord -ne", identity)
        self.assertIn("InitializeUninstall", (WIN / "installer/kaeru-ime.iss").read_text())
        uninstall = (WIN / "scripts/uninstall-tsf.ps1").read_text(encoding="utf-8-sig")
        self.assertLess(uninstall.index("pending"), uninstall.index("Stop-Process"))
