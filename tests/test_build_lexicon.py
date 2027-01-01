#!/usr/bin/env python3
"""Unit tests for tools/build_lexicon.py (Joyo seeding, bare verb-stem filter, --verify-joyo)."""
from __future__ import annotations

import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(REPO_ROOT / "tools"))

import build_lexicon as bl  # noqa: E402


def _sudachi_row(surface: str, cost: int, pos1: str, pos2: str, reading: str, norm: str = "") -> str:
    cols = [
        surface, "1", "1", str(cost), surface,
        pos1, pos2, "*", "*", "*", "*",
        reading, norm or surface, "*", "*", "*", "*", "*",
    ]
    return ",".join(cols)


class TestBuildLexicon(unittest.TestCase):
    def test_is_kanji_includes_compat_and_ext_b(self) -> None:
        self.assertTrue(bl.is_kanji("漢"))
        self.assertTrue(bl.is_kanji("𠮟"))  # CJK Ext B (U+20B9F), Joyo Kanji
        self.assertTrue(bl.is_kanji("﨑"))  # CJK Compatibility Ideograph
        self.assertTrue(bl.is_kanji("々"))
        self.assertFalse(bl.is_kanji("あ"))
        self.assertFalse(bl.is_kanji("A"))

    def test_filters_high_cost_bare_verb_stem_but_keeps_single_kanji_reading(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            tmp = Path(td)
            csv_path = tmp / "mini_sudachi.csv"
            csv_path.write_text(
                "\n".join([
                    _sudachi_row("入", 14467, "動詞", "一般", "カエル"),
                    _sudachi_row("映", 13200, "動詞", "一般", "ウツ"),
                    _sudachi_row("帰る", 3200, "動詞", "一般", "カエル"),
                    _sudachi_row("打つ", 3100, "動詞", "一般", "ウツ"),
                    _sudachi_row("山", 2800, "名詞", "普通名詞", "ヤマ"),
                    _sudachi_row("見", 4200, "動詞", "一般", "ミ"),
                ]) + "\n",
                encoding="utf-8",
            )
            single_kanji, _multi, vocab, stats = bl.extract_kanji_and_vocab(
                csv_path, extra_tsvs=[], joyo_tsv=None
            )
            self.assertEqual(stats["filtered_bare_verb_stems"], 2)
            kaeru_surfs = [s for s, *_ in vocab.get("かえる", [])]
            utsu_surfs = [s for s, *_ in vocab.get("うつ", [])]
            self.assertIn("帰る", kaeru_surfs)
            self.assertNotIn("入", kaeru_surfs)
            self.assertIn("打つ", utsu_surfs)
            self.assertNotIn("映", utsu_surfs)
            # Low-cost noun & 1-kana verb stem remain intact
            self.assertIn("山", [s for s, *_ in vocab.get("やま", [])])
            self.assertIn("見", [s for s, *_ in vocab.get("み", [])])
            # Single-kanji readings are still extracted for tankanji lookup
            self.assertIn("かえる", single_kanji["入"])
            self.assertIn("うつ", single_kanji["映"])

    def test_joyo_seeding_and_verify_joyo_roundtrip_and_failure_detection(self) -> None:
        joyo_tsv = REPO_ROOT / "data" / "joyo_kanji.tsv"
        entries = bl.load_joyo_kanji_tsv(joyo_tsv)
        self.assertEqual(len(entries), bl.EXPECTED_JOYO_COUNT)

        with tempfile.TemporaryDirectory() as td:
            tmp = Path(td)
            csv_path = tmp / "mini_sudachi.csv"
            # Seed minimal entries for the okurigana-only Joyo kanji (empty col2) so every Joyo char has >=1 reading
            rows = []
            for ch, rds in entries:
                if not rds:
                    rows.append(_sudachi_row(ch, 5000, "名詞", "普通名詞", "ア"))
            # Add a noisy reading to verify official Joyo reading boost ranks first
            rows.append(_sudachi_row("𠮟", 5000, "名詞", "普通名詞", "ノイズ"))
            csv_path.write_text("\n".join(rows) + "\n", encoding="utf-8")

            single_kanji, filtered_multi, _vocab, stats = bl.extract_kanji_and_vocab(
                csv_path, extra_tsvs=[], joyo_tsv=joyo_tsv
            )
            self.assertGreater(stats["joyo_seeded_readings"], 2000)

            klex_ok = tmp / "kanji_readings_ok.klex"
            bl.write_kanji_readings_klex(klex_ok, single_kanji, filtered_multi)

            decoded = bl.read_kanji_readings_klex(klex_ok)
            self.assertEqual(decoded["𠮟"][0], "しつ")
            self.assertIn("ぼう", decoded["肪"])
            self.assertIn("ふん", decoded["雰"])
            self.assertIn("いばら", decoded["茨"])
            self.assertIn("わき", decoded["脇"])
            self.assertIn("やみ", decoded["闇"])

            ok, report = bl.verify_joyo_klex(klex_ok, joyo_tsv, itaiji_tsv=None)
            self.assertTrue(ok, f"expected 100% Joyo coverage, got {report}")
            self.assertEqual(report["missing_kanji_count"], 0)
            self.assertEqual(report["missing_pairs_count"], 0)

            # Mutate: drop `𠮟` and drop `ふん` from `雰` -> --verify-joyo MUST fail and report both
            del single_kanji["𠮟"]
            single_kanji["雰"].pop("ふん", None)
            klex_broken = tmp / "kanji_readings_broken.klex"
            bl.write_kanji_readings_klex(klex_broken, single_kanji, filtered_multi)

            ok_broken, report_broken = bl.verify_joyo_klex(klex_broken, joyo_tsv, itaiji_tsv=None)
            self.assertFalse(ok_broken)
            self.assertIn("𠮟", report_broken["missing_kanji"])
            self.assertIn(["雰", "ふん"], report_broken["missing_pairs"])

            # Verify CLI exit codes
            proc_ok = subprocess.run(
                [
                    sys.executable,
                    str(REPO_ROOT / "tools" / "build_lexicon.py"),
                    "--verify-joyo",
                    str(klex_ok),
                    "--joyo-tsv",
                    str(joyo_tsv),
                    "--no-itaiji",
                ],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(proc_ok.returncode, 0, proc_ok.stderr)

            proc_fail = subprocess.run(
                [
                    sys.executable,
                    str(REPO_ROOT / "tools" / "build_lexicon.py"),
                    "--verify-joyo",
                    str(klex_broken),
                    "--joyo-tsv",
                    str(joyo_tsv),
                    "--no-itaiji",
                ],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertNotEqual(proc_fail.returncode, 0)
            self.assertIn("FAIL: Joyo Kanji verification failed", proc_fail.stderr)


if __name__ == "__main__":
    unittest.main()
