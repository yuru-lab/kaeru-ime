"""Compare frozen completion and conversion cases on the same assets.

Use a 60 ms popup delay for correctness runs. Latency is measured separately.

python3 scripts/ranking_bench.py -- BIN ibus-stdio --user-config ... > old.json
python3 scripts/ranking_bench.py --baseline old.json -- BIN ibus-stdio --user-config ... > new.json

Exit 0 for a successful run, 1 for a failed check, 2 for setup or protocol errors.
"""
import argparse
from collections import Counter
from hashlib import sha256
import json
from pathlib import Path
from statistics import mean
import sys
from time import sleep

from engine_probe import engine, inference_errors, require
from release_quality import grade
from typing_bench import require_raw, reset, settle

FIXTURE = Path(__file__).with_name("ranking_holdout.tsv")


def cases(data):
    for line in data.decode("utf-8").splitlines()[1:]:
        keys, kana, a, ca, b, cb, c, ec, d, ed = line.split("\t")
        for label, left, completion, complete in [
            ("extend1", a, ca, ""), ("extend2", b, cb, ""),
            ("stop1", c, "", ec), ("stop2", d, "", ed),
            # The same unprompted list serves both intents. Accept either context's spellings.
            ("empty", "", ca + "|" + cb, ec + "|" + ed),
        ]:
            yield f"{keys}-{label}", dict(keys=keys, kana=kana, left=left,
                                         completion=completion.split("|") if completion else [],
                                         complete=complete.split("|") if complete else [])


def probe(client, case, stage):
    reset(client, case["left"])
    action = client.type_text(case["keys"])
    if stage == "live" and len(case["kana"]) < 3:
        require_raw(action, case["kana"])
    else:
        require(action["preedit"]["text"] == case["kana"] and action.get("poll_id"),
                f"{stage}: expected {case['kana']} with pending work, got {action}. Check keys and --user-config.")
    if stage == "running":
        sleep(action["poll_after_ms"] / 1000)
        action = client.send("poll", poll_id=action["poll_id"])
        require(action.get("poll_id") and not action["commit_text"],
                f"Expected pending conversion before Space, got {action}. Check prediction dispatch.")
    elif stage != "immediate":
        action = settle(client, action)
    if case["complete"]:
        space = client.key("space")
        require(space["handled"] and not space["commit_text"] and space["lookup"]["candidates"],
                f"{stage}: expected Space candidates for {case['keys']}, got {space}. Check conversion.")
        return action, space["lookup"]["candidates"]
    return action, []


def measure(command, inputs, normal_only, errors):
    rows, metrics = {}, []
    with engine(command, config={"private_enabled": False, "prediction_debounce_ms": 60}, metrics=metrics) as client:
        for key, case in inputs.items():
            action, space = probe(client, case, "settled")
            lookup = action["lookup"]
            words = lookup["candidates"] if lookup["visible"] else []
            row = rows[key] = dict(normal=words[:10])
            if case["completion"]:
                row["completion"] = grade(words, case["completion"])[0]
            if case["complete"]:
                row["complete"] = grade(words, case["complete"])[0]
                row["space"] = grade(space, case["complete"])[0]
                row["candidates"] = space
                if not normal_only:
                    for stage in ("immediate", "running"):
                        _, other = probe(client, case, stage)
                        if other != space:
                            errors.append(f"{key}: {stage} Space {other} differs from settled {space}. Check reuse.")
    errors.extend(inference_errors("normal", metrics))
    intents = Counter(m["intent"] for m in metrics)
    controls = sum(bool(case["complete"]) for case in inputs.values())
    expected = Counter(prepared=len(inputs))
    if not normal_only:
        expected.update(prepared=controls, full=controls)
    if intents != expected:
        errors.append(f"Expected one search per input {expected}, got {intents}. Check prepared conversion reuse.")
    if not normal_only:
        with engine(command, config=dict(private_enabled=False, live_conversion_enabled=True)) as client:
            for key, case in inputs.items():
                if case["complete"]:
                    action, space = probe(client, case, "live")
                    if len(case["kana"]) < 3:
                        if space != rows[key]["candidates"]:
                            errors.append(f"{key}: live Space {space} differs from normal {rows[key]['candidates']}. "
                                          "Check explicit conversion of short readings.")
                        continue
                    live = action["preedit"]["text"]
                    phase = action["lookup"]["phase"]
                    if phase != "live_conversion" or live != space[0] or live != rows[key]["candidates"][0]:
                        errors.append(f"{key}: expected live preview and Space to match settled "
                                      f"{rows[key]['candidates'][0]}, got {phase} {live} and {space[0]}. Check live dispatch.")
    return rows, dict(intents=intents, decode_calls=sum(m.get("decode_calls", 0) for m in metrics),
                      reused_tokens=sum(m.get("reused_tokens", 0) for m in metrics))


def summary(rows):
    ranks = [r["completion"] for r in rows if "completion" in r]
    exact = [r for r in rows if "complete" in r]
    return dict(completions=len(ranks), mrr=mean(1 / rank if rank else 0 for rank in ranks),
                completion_hits=[sum(bool(r and r <= k) for r in ranks) for k in (1, 3, 10)],
                controls=len(exact), complete_top1=sum(r["complete"] == 1 for r in exact),
                space_top1=sum(r["space"] == 1 for r in exact),
                takeovers=sum(r["space"] == 1 and r["complete"] != 1 for r in exact))


def compare(old, rows, errors):
    """A better completion score cannot mask a displaced exact match.

    >>> old = {"a": dict(completion=None, complete=1, space=1)}
    >>> new = {"a": dict(completion=2, complete=3, space=1)}
    >>> errors = []
    >>> compare(old, new, errors)
    {'a': {'completion': [None, 2], 'complete': [1, 3]}}
    >>> summary(new.values())["mrr"], len(errors)
    (0.5, 2)
    """
    before, after = summary(old.values()), summary(rows.values())
    if after["mrr"] <= before["mrr"]:
        errors.append(f"Expected higher completion MRR than {before['mrr']}, got {after['mrr']}. Check completion ranks.")
    if after["takeovers"] > before["takeovers"]:
        errors.append(f"Expected at most {before['takeovers']} takeovers, got {after['takeovers']}. Check normal leaders.")
    changes = {}
    for key, row in rows.items():
        for field in ("completion", "complete", "space"):
            a, b = old[key].get(field), row.get(field)
            if a != b:
                changes.setdefault(key, {})[field] = [a, b]
                if field != "completion" and a == 1:
                    errors.append(f"{key}: {field} fell from first to {b}. Check the complete-input candidates.")
    return changes


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--baseline", type=Path)
    parser.add_argument("--fixture", type=Path, default=FIXTURE)
    parser.add_argument("--normal-only", action="store_true", help="Skip timing and live checks for ablations.")
    args, command = parser.parse_known_args()
    if command[:1] != ["--"] or "--user-config" not in command:
        parser.error("use -- BIN ibus-stdio --user-config <model options>")
    data = args.fixture.read_bytes()
    digest = sha256(data).hexdigest()
    inputs = dict(cases(data))
    require(len(inputs) == 150, f"Expected 30 groups × 5 inputs, got {len(inputs)}. Restore {args.fixture}.")
    if args.baseline:
        old = json.loads(args.baseline.read_text(encoding="utf-8"))
        require(old["sha256"] == digest and old["rows"].keys() == inputs.keys(),
                f"{args.baseline} does not match {args.fixture}. Rerun both binaries on the same frozen cases.")
    errors = []
    rows, metrics = measure(command[1:], inputs, args.normal_only, errors)
    report = dict(sha256=digest, normal_only=args.normal_only, summary=summary(rows.values()),
                  left=summary([r for k, r in rows.items() if inputs[k]["left"]]),
                  empty=summary([r for k, r in rows.items() if not inputs[k]["left"]]), metrics=metrics)
    if args.baseline:
        report["changes"] = compare(old["rows"], rows, errors)
    print(json.dumps(dict(**report, errors=errors, rows=rows), ensure_ascii=False, indent=2))
    for error in errors:
        print("ranking_bench:", error, file=sys.stderr)
    return int(bool(errors))


if __name__ == "__main__":
    try:
        sys.exit(main())
    except (KeyError, OSError, RuntimeError, ValueError) as exc:
        print(f"ranking_bench: {exc}. Check the fixture, baseline and engine command.", file=sys.stderr)
        sys.exit(2)
