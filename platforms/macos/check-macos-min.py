#!/usr/bin/env python3
"""Fail when a Mach-O file targets a newer macOS than the declared minimum.

Usage: python3 check-macos-min.py <min-version> <path>...

Walks each path (a file or a directory; symlinks are skipped), finds every Mach-O file
(thin 32/64-bit little-endian, or fat/universal), and reads the minimum macOS of each slice
from LC_BUILD_VERSION (platform macOS) or the legacy LC_VERSION_MIN_MACOSX. dyld refuses to
launch a binary whose minimum is newer than the running macOS, so every shipped binary must
be <= the floor the Homebrew cask promises. Rule: docs/rules/macos-minimum-version.md.

Exit codes: 0 every Mach-O file is within the minimum; 1 at least one is not (all are
listed); 2 the check could not run (bad arguments, missing path, unreadable file, no Mach-O file found).
"""

import os
import struct
import sys

TOOL = "check-macos-min"
USAGE = f"usage: python3 {os.path.basename(__file__)} <min-version, e.g. 14.0> <file-or-dir>..."

MH_MAGIC = 0xFEEDFACE  # thin 32-bit, read little-endian
MH_MAGIC_64 = 0xFEEDFACF  # thin 64-bit, read little-endian
FAT_MAGIC = 0xCAFEBABE  # fat, 32-bit offsets, big-endian headers
FAT_MAGIC_64 = 0xCAFEBABF  # fat, 64-bit offsets, big-endian headers
LC_VERSION_MIN_MACOSX = 0x24
LC_BUILD_VERSION = 0x32
PLATFORM_MACOS = 1
CPU_NAMES = {0x01000007: "x86_64", 0x0100000C: "arm64", 7: "i386"}


def parse_version(text):
    """'14.0' -> (14, 0, 0); raises ValueError on anything else."""
    parts = text.split(".")
    if not 1 <= len(parts) <= 3 or not all(p.isdigit() for p in parts):
        raise ValueError(text)
    return tuple(int(p) for p in parts) + (0,) * (3 - len(parts))


def decode_version(packed):
    """Mach-O packs X.Y.Z in a uint32: X in the high 16 bits, Y and Z in one byte each."""
    return (packed >> 16, (packed >> 8) & 0xFF, packed & 0xFF)


def fmt(version):
    return ".".join(str(v) for v in version)


def thin_minos(data, offset):
    """Minimum macOS of the thin Mach-O at data[offset:], or None if it declares none."""
    magic = struct.unpack_from("<I", data, offset)[0]
    header_size = 32 if magic == MH_MAGIC_64 else 28
    ncmds = struct.unpack_from("<I", data, offset + 16)[0]
    pos = offset + header_size
    for _ in range(ncmds):
        cmd, cmdsize = struct.unpack_from("<II", data, pos)
        if cmd == LC_BUILD_VERSION:
            platform, minos = struct.unpack_from("<II", data, pos + 8)
            if platform == PLATFORM_MACOS:
                return decode_version(minos)
        elif cmd == LC_VERSION_MIN_MACOSX:
            return decode_version(struct.unpack_from("<I", data, pos + 8)[0])
        if cmdsize < 8:
            raise ValueError(f"load command at byte {pos} has size {cmdsize}")
        pos += cmdsize
    return None


def slices(path):
    """[(label, minos or None)] for a Mach-O file; [] when the file is not Mach-O."""
    with open(path, "rb") as f:
        head = f.read(8)
        if len(head) < 8:
            return []
        if struct.unpack_from("<I", head)[0] in (MH_MAGIC, MH_MAGIC_64):
            return [("", thin_minos(head + f.read(), 0))]
        magic, nfat = struct.unpack_from(">II", head)
        # Java class files share 0xCAFEBABE; their "count" is a class-file version >= 45.
        if magic not in (FAT_MAGIC, FAT_MAGIC_64) or not 0 < nfat < 45:
            return []
        data = head + f.read()
    result = []
    entry, size = ("I", 20) if magic == FAT_MAGIC else ("Q", 32)
    for i in range(nfat):
        cputype = struct.unpack_from(">I", data, 8 + i * size)[0]
        offset = struct.unpack_from(">" + entry, data, 8 + i * size + 8)[0]
        label = f" [{CPU_NAMES.get(cputype, hex(cputype))}]"
        if struct.unpack_from("<I", data, offset)[0] not in (MH_MAGIC, MH_MAGIC_64):
            raise ValueError(f"fat slice {i}{label} at byte {offset} is not a Mach-O image")
        result.append((label, thin_minos(data, offset)))
    return result


def walk(root):
    """Yield (path, display name) for every regular file under root, skipping symlinks."""
    if os.path.isfile(root):
        if not os.path.islink(root):
            yield root, root
        return
    base = os.path.dirname(os.path.abspath(root))
    for dirpath, _dirs, files in os.walk(root):
        for name in sorted(files):
            path = os.path.join(dirpath, name)
            if not os.path.islink(path):
                yield path, os.path.relpath(path, base)


def main(argv):
    if len(argv) < 2:
        print(f"{TOOL}: expected a minimum version and at least one path\n{USAGE}", file=sys.stderr)
        return 2
    try:
        floor, want = parse_version(argv[0]), argv[0]
    except ValueError:
        print(f"{TOOL}: minimum version {argv[0]!r} is not like 14 or 14.0 or 14.0.1\n{USAGE}",
              file=sys.stderr)
        return 2
    missing = [p for p in argv[1:] if not os.path.exists(p)]
    if missing:
        print(f"{TOOL}: path not found: {', '.join(missing)}\n{USAGE}", file=sys.stderr)
        return 2

    checked, offenders = 0, []
    for root in argv[1:]:
        for path, name in walk(root):
            try:
                found = slices(path)
            except OSError as err:
                print(f"{TOOL}: could not read {name}: {err.strerror or err}; the check needs read "
                      f"access to every file in the bundle. Fix the file's permissions and rerun.",
                      file=sys.stderr)
                return 2
            except (struct.error, ValueError) as err:
                offenders.append(f"{name}: malformed Mach-O ({err or 'truncated'})")
                checked += 1
                continue
            checked += bool(found)
            for label, minos in found:
                if minos is None:
                    offenders.append(f"{name}{label}: no minimum-OS load command "
                                     f"(expected LC_BUILD_VERSION minos <= {want})")
                elif minos > floor:
                    offenders.append(f"{name}{label}: minos {fmt(minos)} (expected <= {want})")

    if checked == 0:
        print(f"{TOOL}: no Mach-O file found under {', '.join(argv[1:])}; expected the built "
              f"app bundle (KaeruIME.app). Check the path passed to the checker.", file=sys.stderr)
        return 2
    if offenders:
        print(f"{TOOL}: FAIL: {len(offenders)} image(s) in the {checked} Mach-O file(s) checked "
              f"do not declare a minimum macOS of {want} or older:", file=sys.stderr)
        for line in offenders:
            print(f"  {line}", file=sys.stderr)
        print(f"Why: dyld refuses to launch a binary whose minimum macOS is newer than the running "
              f"OS, and the Homebrew cask promises macOS {want}; on an older Mac the IME "
              f"installs but never starts (https://github.com/yuru-lab/kaeru-ime/issues/4).\n"
              f"Fix: rebuild the listed binaries with deployment target {want} "
              f"(docs/rules/macos-minimum-version.md).", file=sys.stderr)
        return 1
    print(f"{TOOL}: OK: {checked} Mach-O file(s) checked, all target macOS {want} or older")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
