"""Prepare pinned test data and check the exact files about to be published."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import time

from engine_probe import require
from release_quality import DATA, evaluate, grade, load_cases


def digest(path):
    with path.open("rb") as stream:
        sha = hashlib.sha256()
        for block in iter(lambda: stream.read(1024 * 1024), b""):
            sha.update(block)
        return sha.hexdigest()


def prepare(url, root, baseline):
    require(url.startswith("https://"), "Provide an HTTPS lexicon_url for the release dictionary.")
    archive = root / "kaeru-lexicon.tar.gz"
    subprocess.run(["curl", "-fsSL", "--retry", "3", "-o", str(archive), url], check=True)
    actual = digest(archive)
    require(actual == baseline["lexicon_sha256"],
            f"Lexicon SHA-256 {actual} differs from {baseline['lexicon_sha256']}. Verify the pack and baseline.")
    subprocess.run(["tar", "-xzf", str(archive), "-C", str(root)], check=True)
    lex = root / "kaeru-lexicon"
    for name in ("vocab_trie.klex", "kanji_readings.klex", "knowledge.kgraph", "english_freq.tsv", "english_bigram.tsv"):
        require((lex / name).is_file(), f"Missing dictionary {lex / name}. Check the archive layout.")
    with open(os.environ["GITHUB_ENV"], "a", encoding="utf-8") as env:
        print(f"KAERU_LEXICON_DIR={lex}", file=env)


def targets(version):
    return {
        "kaeru-ime-linux-x64.tar.gz": ("linux", "x86_64", "archive"),
        f"kaeru-ime_{version}_amd64.deb": ("linux", "x86_64", "deb"),
        "kaeru-ime-macos-arm64.tar.gz": ("macos", "aarch64", "archive"),
        "kaeru-ime-windows-x64.zip": ("windows", "x86_64", "zip"),
        f"KaeruIME-Setup-{version}-x64.exe": ("windows", "x86_64", "setup"),
    }


def packages(version):
    return {name: name.removesuffix(".tar.gz").removesuffix(".zip") + ".sha256"
            for name in targets(version)}


def verify_assets(root, version):
    files = packages(version)
    expected = set(files) | set(files.values())
    actual = {p.name for p in root.iterdir()}
    require(actual == expected, f"Release file mismatch. Missing {expected - actual}, unexpected {actual - expected}. Rebuild archives.")
    verified = {}
    for name, checksum in files.items():
        path = root / name
        require(not path.is_symlink() and path.is_file() and path.stat().st_size,
                f"Missing, linked or empty package {name}. Rebuild it.")
        sidecar = root / checksum
        require(not sidecar.is_symlink() and sidecar.is_file() and sidecar.stat().st_size <= 1024,
                f"Expected a regular checksum file up to 1 KiB at {sidecar}. Regenerate it.")
        line = sidecar.read_text(encoding="utf-8-sig").strip()
        actual_hash = digest(path)
        require(line.split() == [actual_hash, name], f"Checksum or filename mismatch for {name}. Check {checksum}.")
        verified[name] = actual_hash
    return verified


def write_index(root, version, expiry):
    require(re.fullmatch(r"(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)", version)
            and all(int(n) < 2**64 for n in version.split(".")),
            f"Expected a stable MAJOR.MINOR.PATCH, got {version!r}. Check Cargo.toml.")
    require(expiry is not None and time.time() < expiry < 2**64,
            f"Expected a future --expires-unix in seconds, got {expiry!r}. Check the expiry and clock.")
    hashes = verify_assets(root, version)
    artifacts = []
    for name, (system, arch, channel) in targets(version).items():
        size = (root / name).stat().st_size
        require(0 < size <= 4 * 1024**3, f"{name} is {size} bytes. Rebuild within the 4 GiB update limit.")
        artifacts.append(dict(os=system, arch=arch, channel=channel, name=name, size=size, sha256=hashes[name]))

    repo = "yuru-lab/kaeru-ime"
    out = Path("update-assets")
    out.mkdir()
    cask = out / "kaeru-ime.rb"
    generator = Path(__file__).resolve().parent / "release" / "generate-homebrew-cask.sh"
    subprocess.run(["bash", generator, version, repo, cask, hashes["kaeru-ime-macos-arm64.tar.gz"]], check=True)
    size = cask.stat().st_size
    require(0 < size <= 1024**2, f"Cask is {size} bytes. Check the generator and the 1 MiB limit.")
    artifacts.append(dict(os="macos", arch="aarch64", channel="homebrew", name=cask.name,
                          size=size, sha256=digest(cask)))
    index = dict(schema=1, repository=repo, tag=f"v{version}", expires_unix=expiry, artifacts=artifacts)
    (out / "update-index.json").write_bytes((json.dumps(index, indent=2) + "\n").encode())


def verify_reports(root, revision, baseline):
    cases = load_cases(DATA / "quality-cases.jsonl")
    for os_name, platform in (("linux", "linux"), ("windows", "win32"), ("macos", "darwin")):
        report = json.loads((root / f"quality-{os_name}.json").read_text(encoding="utf-8"))
        require(report["revision"] == revision and report["platform"] == platform and report["errors"] == [],
                f"Expected a passing {os_name} report for {revision}. Check the build job.")
        for field in ("cases_sha256", "model_sha256"):
            require(report[field] == baseline[field], f"{os_name} {field} differs from the baseline. Check test inputs.")
        require(len(report["results"]) == len(cases), f"Incomplete {os_name} results. Inspect the quality report.")
        for row, case in zip(report["results"], cases):
            require(all(row[k] == v for k, v in case.items())
                    and grade(row["top"], case["expected"]) == (row["rank"], row["points"]),
                    f"{os_name} result differs from the fixed input or candidate rank for {case['keys']}.")
        errors = evaluate(report, baseline["platforms"][platform])
        require(not errors, f"{os_name} quality check failed. Inspect {errors[:3]}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("stage", choices=["prepare", "verify", "index"])
    parser.add_argument("--expires-unix", type=int, help="index expiry, UTC seconds since the Unix epoch")
    args = parser.parse_args()
    if args.stage != "index" and args.expires_unix is not None:
        parser.error("--expires-unix applies only to the index stage. Check the release command.")
    version = os.environ.get("VERSION")
    manifest = Path("Cargo.toml").read_text(encoding="utf-8")
    declared = re.search(r'^version = "([^"]+)"', manifest, re.MULTILINE).group(1)
    require(version == declared, f"Requested version {version!r} must match Cargo.toml {declared!r}. Check release inputs.")
    if args.stage == "index":
        try:
            write_index(Path("release-assets"), version, args.expires_unix)
        except (RuntimeError, ValueError, OSError, subprocess.CalledProcessError) as error:
            parser.error(f"Cannot build update index: {error}. Check inputs and use a fresh output directory.")
        return
    baseline = json.loads((DATA / "quality-baseline.json").read_text(encoding="utf-8"))
    if args.stage == "prepare":
        prepare(os.environ["LEXICON_URL"], Path(os.environ["RUNNER_TEMP"]), baseline)
    else:
        verify_reports(Path("quality-reports"), os.environ["GITHUB_SHA"], baseline)
        verify_assets(Path("release-assets"), version)


if __name__ == "__main__":
    main()
