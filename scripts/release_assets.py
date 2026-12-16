"""Prepare pinned test data and check the exact files about to be published."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess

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


def packages(version):
    return {
        "kaeru-ime-linux-x64.tar.gz": "kaeru-ime-linux-x64.sha256",
        f"kaeru-ime_{version}_amd64.deb": f"kaeru-ime_{version}_amd64.deb.sha256",
        "kaeru-ime-macos-arm64.tar.gz": "kaeru-ime-macos-arm64.sha256",
        "kaeru-ime-windows-x64.zip": "kaeru-ime-windows-x64.sha256",
        f"KaeruIME-Setup-{version}-x64.exe": f"KaeruIME-Setup-{version}-x64.exe.sha256",
    }


def verify_assets(root, version):
    files = packages(version)
    expected = set(files) | set(files.values())
    actual = {p.name for p in root.iterdir()}
    require(actual == expected, f"Release file mismatch. Missing {expected - actual}, unexpected {actual - expected}. Rebuild archives.")
    for name, checksum in files.items():
        path = root / name
        require(path.is_file() and path.stat().st_size, f"Empty package {name}. Rebuild it.")
        line = (root / checksum).read_text(encoding="utf-8-sig").strip()
        require(line.split() == [digest(path), name], f"Checksum or filename mismatch for {name}. Check {checksum}.")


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
    parser.add_argument("stage", choices=["prepare", "verify"])
    args = parser.parse_args()
    version = os.environ["VERSION"]
    manifest = Path("Cargo.toml").read_text(encoding="utf-8")
    declared = re.search(r'^version = "([^"]+)"', manifest, re.MULTILINE).group(1)
    require(version == declared, f"Requested version {version!r} must match Cargo.toml {declared!r}. Check release inputs.")
    baseline = json.loads((DATA / "quality-baseline.json").read_text(encoding="utf-8"))
    if args.stage == "prepare":
        prepare(os.environ["LEXICON_URL"], Path(os.environ["RUNNER_TEMP"]), baseline)
    else:
        verify_reports(Path("quality-reports"), os.environ["GITHUB_SHA"], baseline)
        verify_assets(Path("release-assets"), version)


if __name__ == "__main__":
    main()
