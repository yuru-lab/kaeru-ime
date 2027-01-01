"""Release policy and failure paths, without a network, model or desktop."""
from contextlib import redirect_stderr
import hashlib
import io
import json
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import Mock, call

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "scripts"))
from engine_probe import EXPECTED, engine
from release_assets import packages, verify_assets, verify_reports
from release_quality import DATA, evaluate, grade, load_cases, p95, prediction


BASELINE = json.loads((DATA / "quality-baseline.json").read_text(encoding="utf-8"))


def successful_report():
    cases = load_cases(DATA / "quality-cases.jsonl")
    sample = dict(ok=True, deadline_exceeded=False, inference_failed=False,
                  decode_calls=1, elapsed_ms=25, budget_ms=100, has_neural_candidate=True)
    return dict(
        revision="test", cases_sha256=BASELINE["cases_sha256"], model_sha256=BASELINE["model_sha256"],
        startup=[dict(sample, intent="full")], startup_ms=25, edits=[], edits_passed=True,
        required=[dict(text=EXPECTED) for _ in range(10)], errors=[], key_p95_ms=50,
        results=[dict(c, points=100, rank=1, top=c["expected"],
                      ms=None if c["category"] == "prediction" else 500) for c in cases],
        metrics=[dict(sample, intent="full" if i < 100 else "prepared") for i in range(110)],
    )


class QualityTests(unittest.TestCase):
    def setUp(self):
        self.report = successful_report()
        self.reference = BASELINE["platforms"]["linux"]

    def test_fixed_cases_and_rank_boundaries(self):
        data = (DATA / "quality-cases.jsonl").read_bytes().replace(b"\r\n", b"\n")
        self.assertEqual(hashlib.sha256(data).hexdigest(), BASELINE["cases_sha256"])
        for pos, score in [(1, 100), (2, 70), (3, 70), (4, 30), (10, 30), (11, 0)]:
            candidates = ["お"] * (pos - 1) + ["おはよう"]
            self.assertEqual(grade(candidates, ["お早う", "おはよう"]), (pos if score else None, score))
        self.assertEqual(grade(["おは"], ["おはよう"]), (None, 0))
        self.assertEqual(p95([1000] + [50] * 19), 50)

    def test_prediction_echoes_each_reservation_even_on_unhandled_polls(self):
        client = Mock()
        client.type_text.return_value = dict(poll_after_ms=0, poll_id=7)
        client.send.side_effect = [
            dict(handled=False, poll_after_ms=0, poll_id=9),
            dict(handled=True, lookup=dict(visible=True, candidates=["ありがとう"])),
        ]
        self.assertEqual(prediction(client, "ariga"), ["ありがとう"])
        self.assertEqual(client.send.call_args_list, [call("poll", poll_id=7), call("poll", poll_id=9)])

    def test_japanese_prediction_rejects_an_untagged_reservation(self):
        client = Mock()
        client.type_text.return_value = dict(poll_after_ms=0)
        client.send.return_value = dict(handled=False, lookup=dict(visible=False))
        with self.assertRaisesRegex(RuntimeError, "poll_id"):
            prediction(client, "ariga")
        client.send.assert_not_called()

    def test_total_boundary_and_improvement_goals(self):
        for row in self.report["results"]:
            row["points"] = 70
        # Test the total independently of per-category changes.
        reference = dict(score=72, categories=dict.fromkeys(self.reference["categories"], 70))
        self.assertFalse(evaluate(self.report, reference))
        self.assertFalse(self.report["goals_met"])
        self.report["results"][0]["points"] = 30
        self.assertIn("total", evaluate(self.report, reference)[0])

    def test_category_regression_even_when_total_passes(self):
        reference = dict(self.reference, categories=dict(self.reference["categories"], mixed=61))
        mixed = [r for r in self.report["results"] if r["category"] == "mixed"]
        for row, points in zip(mixed, [100, 100, 100, 70, 70, 70, 0, 0, 0, 0]):
            row["points"] = points
        self.assertFalse(evaluate(self.report, reference))  # 61 -> 51
        mixed[5]["points"] = 0
        errors = evaluate(self.report, reference)
        self.assertEqual(len(errors), 1)
        self.assertIn("mixed 44.0", errors[0])

    def test_hard_failures_override_perfect_scores(self):
        self.assertFalse(evaluate(self.report, self.reference))
        for field, value in [("deadline_exceeded", True), ("inference_failed", True),
                             ("decode_calls", 0), ("elapsed_ms", 101), ("ok", False)]:
            with self.subTest(field=field):
                report = successful_report()
                report["metrics"][-1][field] = value
                self.assertTrue(evaluate(report, self.reference))
        for change in (
            lambda r: r["startup"][0].update(has_neural_candidate=False),
            lambda r: r["required"][0].update(text="今日配意天気"),
            lambda r: r["metrics"].pop(),
            lambda r: r["metrics"][-1].update(intent="live"),
            lambda r: r["metrics"][9].update(has_neural_candidate=False),
            lambda r: r["edits"].append(dict(intent="auxiliary", ok=False, deadline_exceeded=True)),
            lambda r: r["results"].pop(),
            lambda r: r.update(edits_passed=False),
            lambda r: r.update(key_p95_ms=50.1),
            lambda r: [row.update(ms=501) for row in r["results"] if row["ms"]],
        ):
            report = successful_report()
            change(report)
            self.assertTrue(evaluate(report, self.reference))

    def test_hang_crash_and_wrong_engine(self):
        for program, why in [
            ("import time; time.sleep(10)", "no JSON reply"),
            ("raise SystemExit(2)", "closed stdout"),
            ('print(\'{"type":"ready","status":{"engine":"demo"}}\')', "kaeru_v2"),
        ]:
            with self.subTest(program=program), redirect_stderr(io.StringIO()):
                with self.assertRaisesRegex(RuntimeError, why):
                    with engine([sys.executable, "-c", program], timeout=1):
                        self.fail("Unusable engine passed startup")


class PublicationTests(unittest.TestCase):
    def test_missing_extra_or_corrupt_asset(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp)
            for name, checksum in packages("1.2.3").items():
                (path / name).write_bytes(b"payload")
                digest = hashlib.sha256(b"payload").hexdigest()
                (path / checksum).write_text(f"{digest}  {name}\n", encoding="utf-8-sig")
            verify_assets(path, "1.2.3")
            with self.assertRaisesRegex(RuntimeError, "Missing"):
                verify_assets(path, "1.2.4")
            extra = path / "quality-linux.json"
            extra.touch()
            with self.assertRaisesRegex(RuntimeError, "unexpected"):
                verify_assets(path, "1.2.3")
            extra.unlink()
            (path / name).write_bytes(b"corrupt")
            with self.assertRaisesRegex(RuntimeError, "Checksum"):
                verify_assets(path, "1.2.3")

    def test_all_reports_must_match_and_pass(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp)
            report = successful_report()
            for os_name, platform in (("macos", "darwin"), ("windows", "win32"), ("linux", "linux")):
                report["platform"] = platform
                file = path / f"quality-{os_name}.json"
                file.write_text(json.dumps(report), encoding="utf-8")
            verify_reports(path, "test", BASELINE)
            with self.assertRaisesRegex(RuntimeError, "passing"):
                verify_reports(path, "another", BASELINE)
            top = report["results"][0].pop("top")
            report["results"][0]["top"] = []
            file.write_text(json.dumps(report), encoding="utf-8")
            with self.assertRaisesRegex(RuntimeError, "candidate rank"):
                verify_reports(path, "test", BASELINE)
            report["results"][0]["top"] = top
            report["metrics"][0]["deadline_exceeded"] = True
            file.write_text(json.dumps(report), encoding="utf-8")
            with self.assertRaisesRegex(RuntimeError, "failed"):
                verify_reports(path, "test", BASELINE)
            file.unlink()
            with self.assertRaises(FileNotFoundError):
                verify_reports(path, "test", BASELINE)


class SmokeLexicalTests(unittest.TestCase):
    def test_lexical_only_mode_verifies_engine_name_and_committed_nihongo(self):
        import subprocess
        smoke = Path(__file__).resolve().parents[1] / "scripts/smoke-engine.py"
        stub = """
import json, sys
engine_name, candidate = sys.argv[1], sys.argv[2]
print(json.dumps({"type": "ready", "protocol": "kaeru-ibus-stdio-v1", "status": {"engine": engine_name}}), flush=True)
for raw in sys.stdin:
    msg = json.loads(raw)
    t = msg["type"]
    ctx = msg.get("context_id", "smoke")
    if t == "shutdown":
        print(json.dumps({"type": "shutdown"}), flush=True)
        break
    if t in ("focus_in", "focus_out"):
        print(json.dumps({"context_id": ctx, "handled": True}), flush=True)
    elif t == "applied":
        print(json.dumps({"accepted": True}), flush=True)
    elif t == "ime_key_event":
        k = msg["key"]
        if k["kind"] == "char":
            print(json.dumps({"context_id": ctx, "handled": True}), flush=True)
        elif k["kind"] == "space":
            print(json.dumps({"context_id": ctx, "handled": True, "lookup": {"candidates": [candidate]}}), flush=True)
        elif k["kind"] == "enter":
            print(json.dumps({"context_id": ctx, "handled": True, "commit_text": candidate, "commit_id": 1}), flush=True)
"""
        run_probe = lambda eng, cand: subprocess.run(
            [sys.executable, str(smoke), "--timeout", "10", "--lexical-only", "--",
             sys.executable, "-c", stub, eng, cand],
            capture_output=True, text=True, check=False,
        )
        ok = run_probe("sample_dictionary", "日本語")
        self.assertEqual(ok.returncode, 0, ok.stdout + ok.stderr)
        self.assertIn("PASS: engine=sample_dictionary", ok.stdout)

        wrong_engine = run_probe("kaeru_v2", "日本語")
        self.assertNotEqual(wrong_engine.returncode, 0)

        wrong_text = run_probe("sample_dictionary", "日本誤")
        self.assertNotEqual(wrong_text.returncode, 0)
