"""Keep installer defaults and the versions reported by installed apps in sync."""
import json
import os
import plistlib
import re
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]


def version(path):
    return re.search(r'^version = "([^"]+)"', (ROOT / path).read_text(), re.M)[1]


class ReleaseVersions(unittest.TestCase):
    def test_distributed_apps_match_root_package(self):
        expected = version("Cargo.toml")
        for path in ("crates/kaeru-engine/Cargo.toml", "platforms/windows/kaeru-tsf/Cargo.toml",
                     "apps/kaeru-settings/src-tauri/Cargo.toml"):
            self.assertEqual(version(path), expected, f"Update {path} for the current release")
        for path in ("package.json", "package-lock.json", "src-tauri/tauri.conf.json"):
            data = json.loads((ROOT / "apps/kaeru-settings" / path).read_text())
            self.assertEqual(data["version"], expected, f"Update Settings {path}")
            if path == "package-lock.json":
                self.assertEqual(data["packages"][""]["version"], expected, "Sync the npm lockfile")
        info = plistlib.loads((ROOT / "platforms/macos/KaeruIME/Info.plist").read_bytes())
        self.assertEqual(info["CFBundleShortVersionString"], expected, "Update the IME bundle version")
        build = (ROOT / "platforms/macos/build-macos.sh").read_text()
        for key in ("CFBundleShortVersionString", "CFBundleVersion"):
            self.assertRegex(build, rf"<key>{key}</key>\s*<string>{re.escape(info[key])}</string>",
                             f"Align Settings {key} with the IME")

    def test_installer_defaults_match_root_package(self):
        expected = version("Cargo.toml")
        for path, pattern in (
            ("scripts/release/build-linux-deb.sh", 'VERSION="${1:-%s}"'),
            ("scripts/release/generate-homebrew-cask.sh", 'VERSION="${1:-%s}"'),
            ("scripts/release/build-windows-installer.ps1", '$Version = "%s"'),
            ("platforms/windows/installer/kaeru-ime.iss", '#define AppVersion "%s"'),
            ("kaeru.ps1", "KaeruIME-Setup-%s-x64.exe"),
            ("kaeru.sh", "kaeru-ime_%s_amd64.deb"),
        ):
            self.assertIn(pattern % expected, (ROOT / path).read_text(), f"Update {path} to {expected}")

    @unittest.skipUnless(sys.platform.startswith("linux") and os.uname().machine == "x86_64", "Debian installer")
    def test_unresolved_latest_does_not_download_an_old_deb(self):
        with tempfile.TemporaryDirectory() as tmp:
            curl = Path(tmp) / "curl"
            curl.write_text('#!/bin/sh\necho "$*" >> "$TMPDIR/calls"\nexit 1\n')
            curl.chmod(0o755)
            result = subprocess.run(["bash", ROOT / "install.sh"], text=True, capture_output=True,
                                    env=dict(os.environ, PATH=f"{tmp}:/usr/bin:/bin", TMPDIR=tmp,
                                             KAERU_VERSION="latest", KAERU_METHOD="deb"))
            self.assertNotEqual(result.returncode, 0, "Stop before selecting an unverified release")
            self.assertIn("KAERU_VERSION", result.stderr)
            self.assertEqual(len((Path(tmp) / "calls").read_text().splitlines()), 1,
                             "Only query the latest tag when its lookup fails")
