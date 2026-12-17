"""Compare Space and Enter on fixed correct inputs and typos with two IME builds.

python3 scripts/repair_bench.py [--fixture scripts/repair_blind.tsv] OLD NEW ibus-stdio --user-config ... > result.json
"""
import argparse
import csv
import json
from pathlib import Path
from statistics import median

from engine_probe import engine, inference_errors, require
from release_quality import IBUS_INPUT_HINT_PRIVATE, grade, p95


def run(old, new, args, fixture):
    with fixture.open(encoding="utf-8") as f:
        cases = list(csv.DictReader(f, delimiter="\t"))
    metrics = [[], []]
    cfg = {"learning_history_enabled": False}
    with engine([old, *args], config=cfg, metrics=metrics[0]) as before, \
            engine([new, *args], config=cfg, metrics=metrics[1]) as after:
        first = {"clean": 0, "typo": 1}
        for i, case in enumerate(cases):
            # Adjacent clean/typo pairs would otherwise always run in the same order.
            kind = case["kind"]
            start = first[kind]
            first[kind] = 1 - start
            for j in (start, 1 - start):
                client = (before, after)[j]
                client.focus(f"case-{i}")
                client.send("set_content_type", purpose=0, hints=IBUS_INPUT_HINT_PRIVATE)
                words, ms = client.convert(case["keys"])
                client.send("focus_out")
                rank, _ = grade(words, case["expected"].split("|"))
                case[("before", "after")[j]] = dict(first=words[0], rank=rank, ms=ms)
    summary = {}
    for label, samples in zip(("before", "after"), metrics):
        errors = inference_errors(label, samples)
        require(len(samples) == len(cases) and not errors,
                f"{label} expected {len(cases)} conversions, got {len(samples)}. Check inference. {errors}")
        for case, sample in zip(cases, samples):
            case[label]["source"] = sample["top_source"]
            case[label]["calls"] = sample["decode_calls"]
        for kind, count in (("clean", 70), ("typo", 30)):
            group = [c[label] for c in cases if c["kind"] == kind]
            require(len(group) == count, f"Expected {count} {kind} rows, got {len(group)}. Check fixture.")
            times = [r["ms"] for r in group]
            summary[f"{label}_{kind}"] = dict(
                hits=[sum((r["rank"] or 11) <= k for r in group) for k in (1, 3, 10)],
                median_ms=median(times), p95_ms=p95(times),
                calls=sum(r["calls"] for r in group),
                repair_leaders=sum(r["source"] == "kaeru_neural_typo" for r in group))
    lost = [c["reading"] for c in cases if c["kind"] == "clean"
            and c["before"]["rank"] == 1 and c["after"]["rank"] != 1]
    missing = [c["reading"] for c in cases if (c["before"]["rank"] or 11) <= 10
               and (c["after"]["rank"] or 11) > 10]
    print(json.dumps(dict(summary=summary, lost=lost, missing=missing, cases=cases), ensure_ascii=False, indent=2))
    require(not missing, f"Correct answers disappeared from the top ten for {missing}. Check repair routing.")
    require(not lost, f"Clean inputs lost first place for {lost}. Inspect the paired candidates.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--fixture", type=Path, default=Path(__file__).with_name("repair_controls.tsv"))
    parser.add_argument("old")
    parser.add_argument("new")
    parser.add_argument("args", nargs=argparse.REMAINDER)
    run(**vars(parser.parse_args()))
