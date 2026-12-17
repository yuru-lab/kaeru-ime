"""Measure JSONL typing latency and early Tab on synthetic text. See docs/BENCHMARKS.md."""
import json
from pathlib import Path
import re
from statistics import median
import sys
from time import monotonic, sleep

from engine_probe import engine, require
from release_quality import p95

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "benchmarks/kaeru_bench"))
from data_homophones import COMPOUND_CONTRAST_GROUPS

LEFT = "明日の会議について、"
WORDS = "kyouhaiitenkidesu ashitanokaigi henkan nihongo yoroshikuonegaisimasu ohayougozaimasu".split()


def write(client, event, **fields):
    line = json.dumps(dict(type=event, context_id=client.context, **fields)) + "\n"
    start = monotonic()
    client.writer.write(line.encode())
    client.writer.flush()
    return start


def reset(client, text):
    client.send("reset")
    client.send("focus_in", app_id="TextEdit")
    write(client, "set_surrounding_text", text=text, cursor_pos=len(text))
    reply = client.read("surrounding")
    require(reply.get("type") == "surrounding_ok", f"Expected surrounding_ok, got {reply}")


def report(label, samples):
    print(label, len(samples), *(round(v, 3) for v in (median(samples), p95(samples), max(samples))),
          sum(ms > 16.67 for ms in samples), flush=True)


def settle(client, action):
    end = monotonic() + 3
    while action.get("poll_after_ms") is not None:
        require(monotonic() < end, "Preedit still polling after 3 s. Check prediction deadlines.")
        sleep(action["poll_after_ms"] / 1000)
        action = client.send("poll", poll_id=action["poll_id"])
        require(not action["commit_text"], "Poll committed a prediction without user input.")
    require(action["preedit"]["visible"], "Preedit disappeared after the last poll.")


def latency(command):
    print("mode context operation count median_ms p95_ms max_ms over_16.67ms")
    for mode, cfg in [("normal", {}), ("live", {"live_conversion_enabled": True})]:
        with engine(command, config=cfg) as client:
            for text in ("", LEFT):
                times, stops, spaces = [], [], []
                for run in range(4):  # One warm-up pass.
                    for word in WORDS:
                        reset(client, text)
                        for ch in word:
                            start = write(client, "ime_key_event", key=dict(kind="char", value=ch))
                            action = client.read("char")
                            elapsed = (monotonic() - start) * 1000
                            require(action["handled"] and action["preedit"]["text"] and not action["commit_text"],
                                    f"Expected immediate preedit for {word}, got {action}")
                            if run:
                                times.append(elapsed)
                        start = monotonic()
                        settle(client, action)
                        if run:
                            stops.append((monotonic() - start) * 1000)
                        start = monotonic()
                        space = client.key("space")
                        if run:
                            spaces.append((monotonic() - start) * 1000)
                        require(space["handled"] and space["lookup"]["candidates"] and not space["commit_text"],
                                f"Space after prediction failed for {word}, got {space}")
                label = mode + (" left" if text else " empty")
                report(label + " key", times)
                report(label + " settled", stops)
                report(label + " space", spaces)
    with engine(command, config={}) as client:
        times = []
        for run in range(19):
            reset(client, LEFT)
            action = client.type_text("ashitanokaigi")
            sleep(action["poll_after_ms"] / 1000)
            write(client, "poll", poll_id=action["poll_id"])
            sleep(.005)
            start = write(client, "ime_key_event", key=dict(kind="char", value="w"))
            pending = client.read("poll")
            resumed = client.read("resume")
            elapsed = (monotonic() - start) * 1000
            require(pending.get("poll_id") and resumed["preedit"]["text"] == "あしたのかいぎw",
                    f"Expected pending poll then complete preedit, got {pending}, {resumed}")
            if run:
                times.append(elapsed)
        report("normal left resume", times)


def verify_reuse(command):
    # Two kana avoid triggering speculative work on an earlier live boundary.
    for live in (False, True):
        metrics = []
        cfg = dict(live_conversion_enabled=live, learning_history_enabled=False)
        with engine(command, config=cfg, metrics=metrics) as client:
            for stage in ("immediate", "running", "settled"):
                reset(client, LEFT)
                action = client.type_text("hashi")
                if stage == "running":
                    sleep(action["poll_after_ms"] / 1000)
                    action = client.send("poll", poll_id=action["poll_id"])
                    require(action.get("poll_id"), f"Expected pending work before Space, got {action}")
                elif stage == "settled":
                    settle(client, action)
                words = client.key("space")["lookup"]["candidates"]
                if stage == "immediate":
                    expected = words
                require(words and words == expected,
                        f"Space order changed at {stage} (live={live}): {words} vs {expected}")
                if stage == "running":
                    stale = client.send("poll", poll_id=action["poll_id"])
                    require(not stale["handled"] and not stale["commit_text"],
                            f"Obsolete prediction affected Space: {stale}")
        intents = [m["intent"] for m in metrics if m["intent"] != "auxiliary"]
        require(intents == ["full", "prepared", "prepared"],
                f"Expected one conversion per Space (live={live}), got {intents}. Check job reuse.")
    print("Space matched immediate conversion in both modes with one search per input.")


def early_tab(command):
    # This checks the compound itself, not the full sentence or the Kaeru-Bench B1 score.
    with engine(command, config={"learning_history_enabled": False}) as client:
        for name, groups in [("development", COMPOUND_CONTRAST_GROUPS[:6]),
                             ("remaining", COMPOUND_CONTRAST_GROUPS[6:])]:
            ranks = []
            for label, kana, cases in groups:
                raw = {"cmp_kouryu": "kouryuu", "cmp_shinpai_shinpan": "shinpan"}.get(label, label[4:])
                raw = re.sub("n(?=[^aiueoy]|$)", "nn", raw)
                for left, goal, alternatives in cases:
                    reset(client, left)
                    typed = client.type_text(raw)["preedit"]["text"]
                    require(typed == kana, f"Fix fixture {label}. {raw} produced {typed}, expected {kana}")
                    words = client.key("tab")["lookup"]["candidates"]
                    size = 1 if goal.startswith("麹") else 2
                    targets = {s[:size] for s in [goal, *alternatives]}
                    ranks.append(next((i for i, w in enumerate(words, 1) if w in targets), None))
            hits = [sum(r is not None and r <= k for r in ranks) for k in (1, 3, 10)]
            print("early Tab", name, len(ranks), "Top-1/3/10", hits)


if __name__ == "__main__":
    if len(sys.argv) < 3 or sys.argv[1] != "--":
        sys.exit("Usage: python3 scripts/typing_bench.py -- <kaeru-ime> ibus-stdio --user-config <model options>")
    latency(sys.argv[2:])
    early_tab(sys.argv[2:])
    verify_reuse(sys.argv[2:])
