#!/usr/bin/env python3
"""Tests for platforms/macos/check-macos-min.py (rule: docs/rules/macos-minimum-version.md).

Run: python3 -m unittest tests/test_check_macos_min.py -v
The Mach-O files are synthesized byte by byte, so this runs on any OS with python3.
"""

import os
import struct
import subprocess
import sys
import tempfile
import unittest

CHECKER = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "platforms", "macos",
                       "check-macos-min.py")
ARM64, X86_64 = 0x0100000C, 0x01000007


def packed(major, minor=0, patch=0):
    return (major << 16) | (minor << 8) | patch


def build_version(minos, platform=1):
    """LC_BUILD_VERSION: cmd, cmdsize, platform, minos, sdk, ntools."""
    return struct.pack("<IIIIII", 0x32, 24, platform, packed(*minos), packed(26), 0)


def version_min_macosx(version):
    """Legacy LC_VERSION_MIN_MACOSX: cmd, cmdsize, version, sdk."""
    return struct.pack("<IIII", 0x24, 16, packed(*version), packed(26))


def uuid_command():
    """An unrelated load command (LC_UUID) that the checker must step over."""
    return struct.pack("<II", 0x1B, 24) + bytes(16)


def thin(*commands, cputype=ARM64):
    """Thin 64-bit little-endian Mach-O executable with the given load commands."""
    body = b"".join(commands)
    header = struct.pack("<IIIIIIII", 0xFEEDFACF, cputype, 0, 2, len(commands), len(body), 0, 0)
    return header + body


def fat(*images):
    """Fat/universal binary (0xCAFEBABE, big-endian header) from (cputype, thin bytes)."""
    header = struct.pack(">II", 0xCAFEBABE, len(images))
    offset, arches, payload = 4096, b"", b""
    for cputype, image in images:
        arches += struct.pack(">IIIII", cputype, 0, offset, len(image), 12)
        payload += image.ljust(4096, b"\0")
        offset += 4096
    return (header + arches).ljust(4096, b"\0") + payload


class CheckMacosMinTest(unittest.TestCase):
    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory()
        self.app = os.path.join(self._tmp.name, "KaeruIME.app")
        os.makedirs(os.path.join(self.app, "Contents", "MacOS"))

    def tearDown(self):
        self._tmp.cleanup()

    def put(self, relpath, data):
        path = os.path.join(self.app, relpath)
        os.makedirs(os.path.dirname(path), exist_ok=True)
        with open(path, "wb") as f:
            f.write(data)
        return path

    def run_checker(self, *args):
        proc = subprocess.run([sys.executable, "-I", CHECKER, *args], capture_output=True,
                              text=True, check=False)
        return proc.returncode, proc.stdout, proc.stderr

    def assert_exit(self, expected, result):
        code, out, err = result
        self.assertEqual(expected, code, f"checker exit code: expected {expected}, got {code}\n"
                                         f"stdout:\n{out}\nstderr:\n{err}")

    def test_passes_a_thin_binary_built_for_the_minimum(self):
        self.put("Contents/MacOS/KaeruIME", thin(uuid_command(), build_version((14, 0))))
        result = self.run_checker("14.0", self.app)
        self.assert_exit(0, result)
        self.assertIn("1 Mach-O file(s) checked", result[1])

    def test_fails_a_thin_binary_built_for_a_newer_macos_and_names_both_versions(self):
        self.put("Contents/MacOS/KaeruIME", thin(uuid_command(), build_version((27, 3))))
        result = self.run_checker("14.0", self.app)
        self.assert_exit(1, result)
        self.assertIn("KaeruIME.app/Contents/MacOS/KaeruIME: minos 27.3.0 (expected <= 14.0)",
                      result[2])

    def test_fails_a_binary_newer_only_in_the_minor_or_patch_version(self):
        self.put("Contents/MacOS/KaeruIME", thin(build_version((14, 1))))
        self.put("Contents/MacOS/kaeru-ime", thin(build_version((14, 0, 1))))
        result = self.run_checker("14.0", self.app)
        self.assert_exit(1, result)
        self.assertIn("KaeruIME: minos 14.1.0 (expected <= 14.0)", result[2])
        self.assertIn("kaeru-ime: minos 14.0.1 (expected <= 14.0)", result[2])

    def test_an_unreadable_file_exits_2_naming_it(self):
        self.put("Contents/MacOS/KaeruIME", thin(build_version((14, 0))))
        path = os.path.join(self.app, "Contents", "MacOS", "KaeruIME")
        os.chmod(path, 0)
        if os.access(path, os.R_OK):
            self.skipTest("running as a user who can read mode-000 files (root)")
        result = self.run_checker("14.0", self.app)
        self.assert_exit(2, result)
        self.assertIn("could not read", result[2])
        self.assertIn("KaeruIME", result[2])

    def test_reports_every_offender_not_only_the_first(self):
        self.put("Contents/MacOS/KaeruIME", thin(build_version((27, 3))))
        self.put("Contents/Frameworks/libhelper.0.9.0.dylib", thin(build_version((15, 1))))
        self.put("Contents/MacOS/kaeru-ime", thin(build_version((11, 0))))
        result = self.run_checker("14.0", self.app)
        self.assert_exit(1, result)
        self.assertIn("Contents/MacOS/KaeruIME: minos 27.3.0", result[2])
        self.assertIn("Contents/Frameworks/libhelper.0.9.0.dylib: minos 15.1.0", result[2])
        self.assertNotIn("kaeru-ime:", result[2])

    def test_fails_a_fat_binary_when_one_slice_is_too_new(self):
        self.put("Contents/MacOS/KaeruIME", fat((X86_64, thin(build_version((13, 0)), cputype=X86_64)),
                                                (ARM64, thin(build_version((27, 3))))))
        result = self.run_checker("14.0", self.app)
        self.assert_exit(1, result)
        self.assertIn("KaeruIME [arm64]: minos 27.3.0 (expected <= 14.0)", result[2])
        self.assertNotIn("[x86_64]", result[2])

    def test_reads_the_legacy_version_min_macosx_command(self):
        self.put("Contents/MacOS/KaeruIME", thin(version_min_macosx((15, 0))))
        result = self.run_checker("14.0", self.app)
        self.assert_exit(1, result)
        self.assertIn("KaeruIME: minos 15.0.0 (expected <= 14.0)", result[2])

    def test_ignores_files_that_are_not_mach_o(self):
        self.put("Contents/MacOS/KaeruIME", thin(build_version((14, 0))))
        self.put("Contents/MacOS/kaeru-macos-engine.sh", b"#!/usr/bin/env bash\necho hi\n")
        self.put("Contents/Resources/kaeru-menu.tiff", b"MM\0*" + bytes(64))
        result = self.run_checker("14.0", self.app)
        self.assert_exit(0, result)
        self.assertIn("1 Mach-O file(s) checked", result[1])

    def test_skips_symlinks(self):
        self.put("Contents/Frameworks/libhelper.0.9.0.dylib", thin(build_version((14, 0))))
        outside = os.path.join(self._tmp.name, "too-new.dylib")
        with open(outside, "wb") as f:
            f.write(thin(build_version((27, 3))))
        os.symlink(outside, os.path.join(self.app, "Contents", "Frameworks", "libhelper.dylib"))
        result = self.run_checker("14.0", self.app)
        self.assert_exit(0, result)
        self.assertIn("1 Mach-O file(s) checked", result[1])

    def test_fails_a_mach_o_with_no_minimum_os_command(self):
        self.put("Contents/MacOS/KaeruIME", thin(uuid_command()))
        result = self.run_checker("14.0", self.app)
        self.assert_exit(1, result)
        self.assertIn("KaeruIME: no minimum-OS load command", result[2])

    def test_usage_error_without_paths_exits_2(self):
        result = self.run_checker("14.0")
        self.assert_exit(2, result)
        self.assertIn("usage:", result[2])

    def test_usage_error_on_a_malformed_version_exits_2(self):
        result = self.run_checker("sonoma", self.app)
        self.assert_exit(2, result)
        self.assertIn("'sonoma' is not like 14", result[2])

    def test_a_tree_without_any_mach_o_exits_2(self):
        self.put("Contents/Info.plist", b"<plist/>")
        result = self.run_checker("14.0", self.app)
        self.assert_exit(2, result)
        self.assertIn("no Mach-O file found", result[2])


if __name__ == "__main__":
    unittest.main()
