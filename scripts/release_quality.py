"""Check a distributed IME in isolated JSONL sessions. Run with --help for usage."""
import argparse
from collections import Counter
import hashlib
import json
import math
import os
from pathlib import Path
import re
import sys
import time

from engine_probe import engine, inference_errors, require, ROMAJI, EXPECTED

IBUS_INPUT_HINT_PRIVATE = 1 << 11  # src/ibus/protocol.rs
DATA = Path(__file__).resolve().parent / "release"
COUNTS = dict(daily=20, business=15, homophone=15, long=10, typo=10,
              tech=10, mixed=10, prediction=10)


def load_cases(path):
    cases = [json.loads(line) for line in path.read_text(encoding="utf-8").splitlines()]
    require(Counter(c["category"] for c in cases) == COUNTS, f"Expected 100 cases distributed as {COUNTS}")
    require(len(set(c["keys"] for c in cases)) == 100, "Duplicate release input. Restore the fixed cases.")
    for c in cases:
        require(re.fullmatch("[a-z-]+", c["keys"]) and isinstance(c["expected"], list)
                and c["expected"] and all(isinstance(t, str) and t for t in c["expected"]),
                f"Invalid release example: {c}")
    return cases


def grade(candidates, expected):
    for rank, item in enumerate(candidates[:10], 1):
        if item in expected:
            return rank, 100 if rank == 1 else 70 if rank <= 3 else 30
    return None, 0


def p95(samples):
    return sorted(samples)[math.ceil(len(samples) * .95) - 1]


def check_edits(client):
    client.focus("editing")
    client.type_text("kaka")
    require(client.key("backspace")["preedit"]["text"] == "か", "Backspace did not preserve the first kana")
    esc = client.key("escape")
    require(esc["handled"] and not esc["preedit"]["visible"] and not esc["commit_text"],
            f"Escape should cancel without committing: {esc}")
    require(client.key("toggle_direct_mode")["state"]["direct_mode"], "Failed to enter direct mode")
    client.type_text("abcXYZ123", direct=True)
    require(not client.key("toggle_direct_mode")["state"]["direct_mode"], "Failed to return to kana")
    client.type_text("ka")
    require(client.key("enter")["commit_text"] == "か", "Lost kana after direct mode")
    client.send("focus_out")
    client.focus("chain")
    client.type_text("otsu")
    for expected in ("お疲れ様です", "よろしくお願いいたします"):
        action = client.key("tab")
        require(action["handled"] and action["commit_text"] == expected,
                f"Consecutive Tab expected {expected!r}, got {action!r}")
    client.send("focus_out")


def prediction(client, keys):
    action = client.type_text(keys)
    for _ in range(12):
        delay = action.get("poll_after_ms")
        if delay is None:
            return action["lookup"]["candidates"] if action["lookup"]["visible"] else []
        require(0 <= delay <= 1500, f"Invalid prediction delay {delay} for {keys}")
        poll_id = action.get("poll_id")
        require(type(poll_id) is int,
                f"{keys}: expected Japanese prediction poll_id, got {poll_id!r}. Check timer registration.")
        time.sleep(delay / 1000)
        action = client.send("poll", poll_id=poll_id)
    raise RuntimeError(f"Prediction for {keys} did not settle after 12 polls")


def run_suite(command, cases, report):
    with engine(command, metrics=report["startup"]) as client:
        report["startup_ms"] = client.smoke()
    # Exercise both registered boundaries without assuming a canned reply on a fresh profile.
    phrases = [
        {"reading": "おつかれさまです", "surface": "お疲れ様です"},
        {"reading": "おつかれさまですよろしくおねがいいたします", "surface": "お疲れ様ですよろしくお願いいたします"},
    ]
    with engine(command, config={"prediction_enabled": False, "inline_prediction_style": "chip",
                                "user_dictionary": phrases},
                metrics=report["edits"]) as client:
        check_edits(client)
        report["edits_passed"] = True
    # A fresh process keeps the fixture and personal history out of the score.
    with engine(command, config={"private_enabled": False}, metrics=report["metrics"]) as client:
        # Keep the same resident process for 100 consecutive Space/Enter operations.
        for n in range(10):
            client.focus(f"required-{n}")
            # Do not let the last committed answer replace a neural candidate.
            client.send("set_content_type", purpose=0, hints=IBUS_INPUT_HINT_PRIVATE)
            candidates, ms = client.convert(ROMAJI)
            report["required"].append(dict(text=candidates[0], ms=ms))
            client.send("focus_out")
        for i, case in enumerate(cases):
            client.focus(f"case-{i}")
            if case["category"] == "prediction":
                candidates = prediction(client, case["keys"])
                ms = None
            else:
                # Disable in-memory topic hints as well as persisted learning.
                client.send("set_content_type", purpose=0, hints=IBUS_INPUT_HINT_PRIVATE)
                candidates, ms = client.convert(case["keys"])
            rank, points = grade(candidates, case["expected"])
            report["results"].append(dict(**case, rank=rank, points=points, ms=ms, top=candidates[:10]))
            client.send("focus_out")
        report["key_p95_ms"] = p95(client.key_ms)


def evaluate(report, baseline):
    errors = []
    results = report["results"]
    scores = {cat: sum(r["points"] for r in results if r["category"] == cat) / count
              for cat, count in COUNTS.items()}
    score = sum(r["points"] for r in results) / 100
    short = [r["ms"] for r in results if r["ms"] is not None and len(r["keys"]) <= 24]
    report.update(score=score, categories=scores, short_p95_ms=p95(short))
    report["baseline"] = baseline
    report["goals_met"] = score >= 85 and min(scores.values()) >= 70
    if score < baseline["score"] - 2:
        errors.append(f"total {score:.1f} regressed by more than 2 from {baseline['score']}")
    # Use integer point totals at the boundary (business and homophone have 15 cases).
    for cat, value in scores.items():
        reference = baseline["categories"][cat]
        if round(reference * COUNTS[cat]) - round(value * COUNTS[cat]) > 10 * COUNTS[cat]:
            errors.append(f"{cat} {value:.1f} regressed by more than 10 from {reference:.1f}")
    for metric, limit in (("key_p95_ms", 50), ("short_p95_ms", 500)):
        if not 0 <= report[metric] <= limit:
            errors.append(f"{metric} {report[metric]:.1f} ms outside 0..{limit} ms")
    if report.get("edits_passed") is not True or "startup_ms" not in report:
        errors.append("Incomplete startup or editing checks. Inspect the engine responses.")
    intents = Counter(m["intent"] for m in report["metrics"])
    if intents != {"full": 100, "prepared": 10}:
        errors.append(f"expected 100 explicit and 10 prepared full conversions, got {intents}. Check KAERU_RELEASE_METRICS.")
    if len(report["required"]) != 10 or Counter(r["category"] for r in results) != COUNTS:
        errors.append("Incomplete repeated conversions or quality cases. Inspect the engine log.")
    for i, metric in enumerate(report["metrics"][:10]):
        if metric["intent"] != "full" or metric["has_neural_candidate"] is not True:
            errors.append(f"required {i+1}: missing neural evidence: {metric}")
    for i, sample in enumerate(report["required"]):
        if sample["text"] != EXPECTED:
            errors.append(f"required {i+1}: expected {EXPECTED}, got {sample['text']}")
    for group in ("startup", "edits", "metrics"):
        errors.extend(inference_errors(group, report[group]))
    return errors


def hash_model_dir(model_dir: Path) -> str:
    """Deterministic SHA-256 over the Pure Rust v2 model directory assets."""
    digest = hashlib.sha256()
    for name in ("explorer.k3", "charlm.kclm", "words.klex", "bilingual_spare.klex", "reserve.klex"):
        path = model_dir / name
        require(path.is_file(), f"Missing Pure Rust v2 model file {path}. Check --model-dir.")
        digest.update(name.encode("utf-8"))
        digest.update(b"\0")
        with path.open("rb") as stream:
            for chunk in iter(lambda: stream.read(1024 * 1024), b""):
                digest.update(chunk)
    return digest.hexdigest()


def main():
    for stream in (sys.stdout, sys.stderr):
        stream.reconfigure(encoding="utf-8", errors="backslashreplace")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--report", type=Path, required=True)
    parser.add_argument("command", nargs=argparse.REMAINDER, help="-- <packaged launcher or ibus-stdio --user-config command>")
    args = parser.parse_args()
    if args.command[:1] != ["--"] or len(args.command) < 2:
        parser.error("expected -- followed by a packaged engine command")
    report = dict(platform=sys.platform, revision=os.getenv("GITHUB_SHA"), required=[], edits=[], startup=[],
                  metrics=[], results=[], errors=[])
    try:
        path = DATA / "quality-cases.jsonl"
        report["cases_sha256"] = hashlib.sha256(path.read_bytes().replace(b"\r\n", b"\n")).hexdigest()
        baseline = json.loads((DATA / "quality-baseline.json").read_text(encoding="utf-8"))
        require(report["cases_sha256"] == baseline["cases_sha256"],
                "Case set changed. Re-evaluate the reference before comparing scores.")
        command = args.command[1:]
        model_dir = Path(command[command.index("--model-dir") + 1] if "--model-dir" in command else os.environ["KAERU_MODEL_DIR"])
        report["model_sha256"] = hash_model_dir(model_dir)
        require(report["model_sha256"] == baseline["model_sha256"],
                f"Unexpected model hash {report['model_sha256']}. Check the installed Kaeru v2 model pack.")
        run_suite(command, load_cases(path), report)
        report["errors"] = evaluate(report, baseline["platforms"][sys.platform])
    except Exception as exc:
        report["errors"].append(f"{type(exc).__name__}: {exc}")
    args.report.write_text(json.dumps(report, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    summary = {k: report[k] for k in ("platform", "score", "categories", "key_p95_ms", "short_p95_ms") if k in report}
    print(json.dumps(summary))
    if report["errors"]:
        for issue in report["errors"][:12]:
            print(f"FAIL: {issue}", file=sys.stderr)
        sys.exit(f"Release blocked. Inspect {args.report} for the inputs, inference evidence and timing.")
    print("PASS: required operations, 100 conversions, quality and latency")


if __name__ == "__main__":
    main()
