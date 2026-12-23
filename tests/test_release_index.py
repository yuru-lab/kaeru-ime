"""Exercise the publisher with synthetic packages shared with the Rust verifier."""
import hashlib
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time
import unittest

ROOT = Path(__file__).resolve().parents[1]
FIXTURES = ROOT / "tests" / "fixtures"
sys.path.insert(0, str(ROOT / "scripts"))
from release_assets import packages


class IndexTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.expiry = str(int(time.time()) + 86400)
        self.root = Path(tmp.name)
        self.assets = self.root / "release-assets"
        self.assets.mkdir()
        self.output = self.root / "update-assets"
        (self.root / "Cargo.toml").write_text('[package]\nversion = "0.2.10"\n')
        for name, sidecar in packages("0.2.10").items():
            payload = name.encode()
            (self.assets / name).write_bytes(payload)
            (self.assets / sidecar).write_text(f"{hashlib.sha256(payload).hexdigest()}  {name}\n")

    def generate(self, expiry=None):
        return subprocess.run(
            [sys.executable, str(ROOT / "scripts/release_assets.py"), "index", "--expires-unix", expiry or self.expiry],
            cwd=self.root, env=dict(os.environ, VERSION="0.2.10"), capture_output=True, text=True,
        )

    def test_publisher_matches_the_verifiers_six_targets(self):
        result = self.generate()
        self.assertEqual(result.returncode, 0, f"Expected an index and Cask from five valid packages: {result.stderr}")
        for name in ["update-index.json", "kaeru-ime.rb"]:
            expected = (FIXTURES / name).read_bytes().replace(b"2000000000", self.expiry.encode())
            self.assertEqual((self.output / name).read_bytes(), expected, name)

        retry = self.generate()
        self.assertNotEqual(retry.returncode, 0, "Must not overwrite a previously signed index")
        self.assertIn("update-assets", retry.stderr)

    def test_signing_requires_the_build_key_and_covers_exact_bytes(self):
        self.assertEqual(self.generate().returncode, 0)
        pem = subprocess.check_output(["openssl", "genpkey", "-algorithm", "Ed25519"])
        public = subprocess.check_output(["openssl", "pkey", "-pubout", "-outform", "DER"], input=pem)
        signature = self.output / "update-index.sig"
        index = self.output / "update-index.json"

        def sign(pin, key=pem):
            return subprocess.run(
                [sys.executable, str(ROOT / "scripts/release/sign-update.py")], cwd=self.root,
                env=dict(os.environ, KAERU_UPDATE_PUBLIC_KEY=pin, KAERU_UPDATE_SIGNING_KEY=key.decode()),
                capture_output=True,
            )

        pin = public[-32:].hex()
        self.assertNotEqual(sign(pin, b"").returncode, 0)
        self.assertNotEqual(sign("00" * 32).returncode, 0)
        self.assertFalse(signature.exists())
        result = sign(pin)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(signature.stat().st_size, 64)
        verify = ["openssl", "pkeyutl", "-verify", "-rawin", "-inkey", "/dev/stdin",
                  "-pubin", "-keyform", "DER", "-sigfile", signature, "-in", index]
        subprocess.run(verify, input=public, check=True, capture_output=True)
        index.write_bytes(index.read_bytes().rstrip())
        self.assertNotEqual(subprocess.run(verify, input=public, capture_output=True).returncode, 0)

    def test_bad_inputs_never_produce_a_signable_index(self):
        def reject(reason, expiry=None):
            result = self.generate(expiry)
            self.assertNotEqual(result.returncode, 0, f"Expected rejection for {reason}")
            self.assertIn(reason, result.stderr)
            self.assertFalse((self.output / "update-index.json").exists(), reason)

        reject("future --expires-unix", "1")
        archive = self.assets / "kaeru-ime-macos-arm64.tar.gz"
        archive.write_bytes(b"changed")
        reject("Checksum or filename mismatch")
        archive.unlink()
        reject("Release file mismatch")
        archive.symlink_to(self.root / "Cargo.toml")
        reject("linked or empty package")
