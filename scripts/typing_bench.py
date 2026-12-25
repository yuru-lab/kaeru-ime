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
    return action


def require_raw(action, reading):
    lookup = action["lookup"]
    require(action["preedit"]["visible"] and action["preedit"]["text"] == reading
            and action.get("poll_id") is None and action.get("poll_after_ms") is None
            and not lookup["visible"] and not lookup["candidates"] and not lookup["phase"],
            f"Expected {reading} without candidates or a timer, got {action}. Check the live length gate.")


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


def paced_latency(command):
    # Service timers between keys. Only wait for a final preview on eligible live inputs.
    words = WORDS + "hashi taishou koushou kanji kaeru shiyou".split()
    normal_space = {}
    for live in (False, True):
        metrics, times, previews = [], [], []
        with engine(command, config=dict(live_conversion_enabled=live, private_enabled=False),
                    metrics=metrics) as client:
            reset(client, LEFT)
            client.type_text("ashitanokaigi")
            client.key("space")
            for word in words:
                reset(client, LEFT)
                for i, ch in enumerate(word):
                    target = monotonic() + .060
                    action = client.type_text(ch)
                    if i + 1 == len(word):
                        break
                    while action.get("poll_after_ms") is not None:
                        delay = action["poll_after_ms"] / 1000
                        if monotonic() + delay >= target:
                            break
                        sleep(delay)
                        action = client.send("poll", poll_id=action["poll_id"])
                        require(not action["commit_text"], f"Automatic commit while typing {word}")
                    sleep(max(0, target - monotonic()))
                if live and word == "hashi":
                    require_raw(action, "はし")
                elif live:
                    start = monotonic()
                    action = settle(client, action)
                    previews.append((monotonic() - start) * 1000)
                start = monotonic()
                candidates = client.key("space")["lookup"]["candidates"]
                times.append((monotonic() - start) * 1000)
                require(candidates, f"Empty Space list for {word}. Check explicit conversion.")
                if not live:
                    normal_space[word] = candidates
                elif word == "hashi":
                    require(candidates == normal_space[word],
                            f"Expected Space for はし to match {normal_space[word]}, got {candidates}. Check conversion.")
                else:
                    require(candidates[0] == action["preedit"]["text"],
                            f"Expected Space for {word} to match {action['preedit']['text']}, got {candidates}. Check reuse.")
        if live:
            report("live paced preview", previews)
        else:
            report("normal paced immediate Space", times)
            final = [m for m in metrics if m["intent"] == "full"][1:]
            reused = sum(m["reused_tokens"] for m in final)
            tokens = sum(m["first_prefix_tokens"] for m in final)
            require(len(final) == len(words) and 0 < reused <= tokens,
                    f"Expected KV reuse across {len(words)} conversions, got {len(final)} with {reused}/{tokens}")
            print("immediate Space reused prompt tokens", reused, "/", tokens)


def verify_trailing_n(command):
    with engine(command, config={"private_enabled": False}) as client:
        reset(client, "")
        pending = client.type_text("nihok")
        require(pending["poll_after_ms"] > 1, f"Unfinished k started a search early: {pending}")
        reset(client, "")
        n = client.type_text("nihon")
        require(n["poll_after_ms"] == 1, f"Expected prefill for trailing n on the next tick: {n}")
        sleep(.002)
        work = client.send("poll", poll_id=n["poll_id"])
        require(work.get("poll_id"), f"Missing trailing n job: {work}")
        edited = client.type_text("i")
        stale = client.send("poll", poll_id=work["poll_id"])
        require(edited["preedit"]["text"] == "にほに" and not stale["handled"] and not stale["commit_text"],
                f"Obsolete trailing n job survived a vowel: {edited}, {stale}")


def verify_reuse(command):
    # The last key reaches the first prediction boundary in each mode.
    immediate = {}
    for live, keys in [(False, "hashi"), (True, "kaigi")]:
        metrics = []
        cfg = dict(live_conversion_enabled=live, private_enabled=False)
        with engine(command, config=cfg, metrics=metrics) as client:
            if live:
                reset(client, LEFT)
                require_raw(client.type_text("hashi"), "はし")
                words = client.key("space")["lookup"]["candidates"]
                require(words == immediate["hashi"],
                        f"Expected normal Space order for はし {immediate['hashi']}, got {words}. Check conversion.")
            for stage in ("immediate", "running", "settled"):
                reset(client, LEFT)
                action = client.type_text(keys)
                require(action.get("poll_id"), f"Expected pending work at {stage}, got {action}. Check dispatch.")
                if stage == "running" and not live:
                    sleep(action["poll_after_ms"] / 1000)
                    action = client.send("poll", poll_id=action["poll_id"])
                    require(action.get("poll_id"), f"Expected pending work before Space, got {action}")
                elif stage == "settled":
                    settle(client, action)
                words = client.key("space")["lookup"]["candidates"]
                if stage == "immediate":
                    immediate[keys] = words
                require(words and words == immediate[keys],
                        f"Space for {keys} at {stage}: got {words}, expected {immediate[keys]}. Check reuse.")
                if stage == "running":
                    stale = client.send("poll", poll_id=action["poll_id"])
                    require(not stale["handled"] and not stale["commit_text"],
                            f"Obsolete prediction affected Space: {stale}")
        intents = [m["intent"] for m in metrics if m["intent"] != "auxiliary"]
        expected_intents = ["full"] + ["prepared"] * (3 if live else 2)
        require(intents == expected_intents,
                f"Expected {expected_intents} (live={live}), got {intents}. Check job reuse.")
    print("Space matched immediate conversion in both modes with one search per input.")


def early_tab(command):
    # This checks the compound itself, not the full sentence or the Kaeru-Bench B1 score.
    with engine(command, config={"private_enabled": False}) as client:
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
    verify_trailing_n(sys.argv[2:])
    verify_reuse(sys.argv[2:])
    paced_latency(sys.argv[2:])
