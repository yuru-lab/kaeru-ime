"""Real dpkg transitions in a disposable non-root filesystem with synthetic binaries."""
import fcntl
import os
from pathlib import Path
import socket
import subprocess
import tempfile
import unittest
import uuid

REPO = Path(__file__).resolve().parents[1]


class DebUpdate(unittest.TestCase):
    def setUp(self):
        self.assertNotEqual(os.geteuid(), 0, "Run this isolated dpkg test as an ordinary user")
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.base = Path(tmp.name)
        self.root = self.base / "root"
        self.db = self.root / "var/lib/dpkg"
        self.db.mkdir(parents=True)
        self.log = self.base / "effects"
        self.env = dict(PATH=f"{self.base}:/usr/sbin:/usr/bin:/sbin:/bin",
                        HOME=str(self.base), LC_ALL="C", SUDO_USER="fixture", LOG=str(self.log))
        self.script("id", "echo 1234")
        bus = self.root / "run/user/1234/bus"
        bus.parent.mkdir(parents=True)
        with socket.socket(socket.AF_UNIX) as fixture:
            fixture.bind(str(bus))
        for name in ("ibus", "gsettings", "su", "pkill", "update-desktop-database",
                     "gtk-update-icon-cache", "scripts/release/download-model.sh"):
            self.script(name, 'echo "$0 $*" >> "$LOG"')
        for name in ("data", "licenses", "LICENSE", "THIRD_PARTY_NOTICES.md",
                     "platforms/linux", "apps/kaeru-settings/src-tauri/icons"):
            (self.base / name).parent.mkdir(parents=True, exist_ok=True)
            (self.base / name).symlink_to(REPO / name)
        for name in ("vocab_trie.klex", "kanji_readings.klex",
                     "english_freq.tsv", "english_bigram.tsv"):
            (self.base / name).write_text("fixture")
        self.builder = self.base / "scripts/release/build-linux-deb.sh"
        self.builder.symlink_to(REPO / "scripts/release/build-linux-deb.sh")
        self.first = self.package("1.2.3")
        self.next = self.package("1.2.4")
        self.log.write_text("")
        self.dpkg = ["dpkg", f"--root={self.root}", f"--log={self.base}/dpkg.log",
                     "--force-not-root", "--force-depends", "--force-script-chrootless",
                     "--no-triggers"]
        self.query = ["dpkg-query", f"--admindir={self.db}"]

    def script(self, name, body):
        path = self.base / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(f"#!/bin/sh\n{body}\n")
        path.chmod(0o755)

    def command(self, *args, success=True):
        run = subprocess.run(args, env=self.env, capture_output=True, text=True)
        self.assertEqual(run.returncode == 0, success,
                         f"{args} exited {run.returncode}\n{run.stdout}\n{run.stderr}")
        return run.stdout if success else run.stderr

    def package(self, version):
        self.script("target/release/kaeru-ime", f'echo "IME {version}" >> "$LOG"\necho "{version} <layout>jp</layout>"')
        self.script("target/release/kaeru-settings", f'echo "{version}"')
        self.command("bash", self.builder, version, self.base)
        package = self.base / f"dist/kaeru-ime_{version}_amd64.deb"
        self.assertEqual(self.command("dpkg-deb", "-f", package, "Package", "Version", "Architecture"),
                         f"Package: kaeru-ime\nVersion: {version}\nArchitecture: amd64\n")
        for member in self.command("dpkg-deb", "-c", package).splitlines():
            mode, owner, *_ = member.split()
            self.assertEqual(owner, "root/root", member)
            if not mode.startswith("l"):
                self.assertEqual(mode[5] + mode[8], "--", member)
        # This user namespace cannot chown files to uid 0. Repack only the
        # fixture for the caller after checking the original ownership.
        tree = self.base / version
        self.command("dpkg-deb", "-R", package, tree)
        # The scripts run outside chroot. Redirect all their absolute paths
        # before dpkg can reach any Kaeru installation on the host.
        for hook in (tree / "DEBIAN").glob("*"):
            if os.access(hook, os.X_OK):
                script = hook.read_text()
                for path in ("/usr/", "/var/lib/", "/run/user/", "/etc/default/"):
                    script = script.replace(path, f"{self.root}{path}")
                hook.write_text(script)
        self.command("dpkg-deb", "-b", tree, package)
        return package

    def status(self, version, state="installed"):
        self.assertEqual(self.command(*self.query, "-W", "-f=${Version} ${Status}", "kaeru-ime"),
                         f"{version} install ok {state}")
        settings = "/usr/lib/kaeru-ime/kaeru-settings"
        self.assertEqual(self.command(*self.query, "-S", settings), f"kaeru-ime: {settings}\n")
        self.assertEqual(self.command(self.root / "usr/bin/kaeru-settings"), f"{version}\n")
        xml = self.root / "usr/share/ibus/component/kaeru-ime.xml"
        self.assertEqual(xml.read_text(), f"{version} <layout>default</layout>\n")
        self.assertEqual(self.log.read_text(), "", "Replacement hooks touched the desktop, IME or model")

    def install(self):
        self.command(*self.dpkg, "-i", self.first)
        self.assertIn("download-model.sh", self.log.read_text())
        self.assertIn("/su - fixture", self.log.read_text())
        self.log.write_text("")
        state = self.root / "var/lib/kaeru-ime"
        identity = (state / "install-id").read_text()
        self.assertEqual(identity, f"{uuid.UUID(identity.strip())}\n")
        self.assertEqual(state.stat().st_mode & 0o777, 0o755)
        for name in ("leases", "leases.inode", "install-id"):
            self.assertEqual((state / name).stat().st_mode & 0o777, 0o644, name)
        return state

    def test_runtime_dependencies_for_conversion_and_update(self):
        dependencies = self.command("dpkg-deb", "-f", self.first, "Depends").strip().split(", ")
        for package in ("python3", "pkexec | policykit-1"):
            self.assertIn(package, dependencies, "A clean desktop must support isolated probes and pkexec")
        self.assertNotIn("libgomp1", dependencies, "Pure Rust v2 no longer depends on OpenMP/libgomp1")

    def test_helper_is_a_fixed_package_owned_copy_without_setuid(self):
        self.install()
        path = "/usr/lib/kaeru-ime/kaeru-deb-update"
        helper = self.root / path.lstrip("/")
        for package in (self.first, self.next, self.first):
            self.command(*self.dpkg, "-i", package)
            self.assertTrue(helper.is_file(), "Missing fixed pkexec helper. Rebuild the deb from the Settings binary.")
            self.assertFalse(helper.is_symlink())
            self.assertEqual(helper.stat().st_mode & 0o7777, 0o755)
            self.assertEqual(helper.read_bytes(), (helper.parent / "kaeru-settings").read_bytes())
            self.assertEqual(self.command(*self.query, "-S", path), f"kaeru-ime: {path}\n")

    def test_upgrade_retry_and_restoration_preserve_leases_and_sessions(self):
        state = self.install()
        guard = state / "leases"
        with guard.open() as lease:
            fcntl.lockf(lease, fcntl.LOCK_SH | fcntl.LOCK_NB)
            inode = os.fstat(lease.fileno()).st_ino
            identity = (state / "install-id").read_bytes()
            for package, version in [(self.next, "1.2.4"), (self.first, "1.2.3")]:
                self.command(*self.dpkg, "-i", package)
                self.status(version)
                self.assertEqual(guard.stat().st_ino, inode)
                self.assertEqual((state / "leases.inode").read_text(), f"{inode}\n")
                self.assertEqual((state / "install-id").read_bytes(), identity)
                self.command(self.db / "info/kaeru-ime.postinst", "configure", "")
                self.assertEqual(self.log.read_text(), "")

    def test_upgrade_without_previous_records_skips_initial_setup(self):
        self.install().rename(self.base / "saved")
        self.command(*self.dpkg, "-i", self.next)
        self.status("1.2.4")
        self.assertTrue((self.root / "var/lib/kaeru-ime/install-id").is_file())

    def test_purge_retires_only_an_idle_installation(self):
        state = self.install()
        identity = (state / "install-id").read_bytes()
        self.command(*self.dpkg, "--purge", "kaeru-ime")
        self.assertFalse(state.exists(), "Purged metadata would suppress first install setup")
        self.install()
        self.assertNotEqual((state / "install-id").read_bytes(), identity)
        pending = state / "pending"
        pending.write_text("transaction")
        self.command(*self.dpkg, "--purge", "kaeru-ime")
        self.assertEqual(pending.read_text(), "transaction")
        self.assertTrue((state / "install-id").is_file())

    def test_reinstall_after_remove_restores_input_source_once(self):
        state = self.install()
        identity = (state / "install-id").read_bytes()
        self.command(*self.dpkg, "--remove", "kaeru-ime")
        self.log.write_text("")
        self.command(*self.dpkg, "-i", self.first)
        self.assertIn("/su - fixture", self.log.read_text())
        self.assertEqual((state / "install-id").read_bytes(), identity)
        self.log.write_text("")
        self.command(self.db / "info/kaeru-ime.postinst", "configure", "")
        self.assertEqual(self.log.read_text(), "")

    def test_keyboard_layout_follows_target_on_each_configure(self):
        keyboard = self.root / "etc/default/keyboard"
        keyboard.parent.mkdir(parents=True)
        keyboard.write_text('XKBLAYOUT="us"\n')
        self.install()
        self.status("1.2.3")
        keyboard.write_text('XKBLAYOUT="us, jp"\n')
        self.command(*self.dpkg, "-i", self.next)
        xml = self.root / "usr/share/ibus/component/kaeru-ime.xml"
        self.assertEqual(xml.read_text(), "1.2.4 <layout>jp</layout>\n")
        self.assertEqual(self.log.read_text(), "")

    def test_interrupted_configure_then_restore(self):
        state = self.install()
        model_dir = self.root / "usr/share/kaeru-ime/models/kaeru-v2-20m"
        model_dir.mkdir(parents=True, exist_ok=True)
        model = model_dir / "explorer.k3"
        model.write_bytes(b"model")
        marker = state / "leases.inode"
        marker.write_text("damaged")
        self.command(*self.dpkg, "--unpack", self.next)
        self.status("1.2.4", "unpacked")
        hook = self.db / "info/kaeru-ime.postinst"
        hook.write_text("#!/bin/sh\nexit 73\n")
        error = self.command(*self.dpkg, "--configure", "kaeru-ime", success=False)
        self.assertIn("73", error)
        self.status("1.2.4", "half-configured")
        self.command(*self.dpkg, "-i", self.first)
        self.status("1.2.3")
        self.assertEqual(marker.read_text(), "damaged")
        self.assertEqual(model.read_bytes(), b"model")

    def test_dpkg_contention_leaves_installed_package_intact(self):
        self.install()
        with (self.db / "lock-frontend").open("a") as lock:
            fcntl.lockf(lock, fcntl.LOCK_EX)
            error = self.command(*self.dpkg, "-i", self.next, success=False)
            self.assertIn("lock", error)
        self.status("1.2.3")


if __name__ == "__main__":
    unittest.main()
