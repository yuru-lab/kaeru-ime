#!/usr/bin/env python3
"""Unit tests for tools/build_mobile_pack.py."""
from __future__ import annotations

import json
import sys
import tempfile
import unittest
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(REPO_ROOT / "tools"))

from build_lexicon import write_vocab_trie_klex  # noqa: E402
from build_mobile_pack import (  # noqa: E402
    build_mobile_pack,
    prune_vocab_entries,
    read_vocab_trie_klex,
)


class BuildMobilePackTests(unittest.TestCase):
    def test_pruning_enforces_distinct_pos_cutoffs_and_length_cap(self) -> None:
        sample = {
            # rlen >= 3 core grammar (pos_cat=6 particle) with cost > max_cost must survive
            "けれども": [("けれども", 15000, 6, 0)],
            # rlen <= 10 noun vs proper noun at identical cost (6000) between proper_cut (4500) and max_cost (7200)
            "あおい": [
                ("葵", 6000, 1, 0),       # common noun (<= 7200) -> kept
                ("蒼井", 6000, 2, 0),     # proper noun (> 4500) -> dropped
                ("青井", 4000, 2, 0),     # common proper noun (<= 4500) -> kept
            ],
            # verb (pos_cat=3) uses verb_max_cost (20000) above max_cost (7200)
            "かんがえる": [
                ("考える", 18000, 3, 0),  # verb <= 20000 -> kept
                ("勘える", 26000, 3, 0),  # verb > 20000 -> dropped
            ],
            # reading longer than max_reading_len=10 is dropped even at low cost
            "あいうえおかきくけこさ": [("長語彙", 1000, 1, 0)],
        }
        with tempfile.TemporaryDirectory() as tmp:
            p = Path(tmp) / "vocab_trie.klex"
            write_vocab_trie_klex(p, sample)
            decoded = read_vocab_trie_klex(p)
            self.assertEqual(decoded, sample)

            pruned = prune_vocab_entries(
                decoded,
                max_cost=7200,
                verb_max_cost=20000,
                proper_noun_max_cost=4500,
                max_per_reading=8,
                max_reading_len=10,
            )
            self.assertEqual([s for s, _, _, _ in pruned["けれども"]], ["けれども"])
            self.assertEqual([s for s, _, _, _ in pruned["あおい"]], ["青井", "葵"])
            self.assertEqual([s for s, _, _, _ in pruned["かんがえる"]], ["考える"])
            self.assertNotIn("あいうえおかきくけこさ", pruned)

    def test_read_vocab_trie_rejects_bad_magic_and_truncated_file(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            bad_magic = Path(tmp) / "bad.klex"
            bad_magic.write_bytes(b"NOTKLEX!" + b"\x00" * 32)
            with self.assertRaises(ValueError):
                read_vocab_trie_klex(bad_magic)

            truncated = Path(tmp) / "trunc.klex"
            truncated.write_bytes(b"KRUVOC01" + b"\x01\x00\x00\x00" + b"\x00" * 12)
            with self.assertRaises(ValueError):
                read_vocab_trie_klex(truncated)

    def test_build_mobile_pack_schedule_fallback_clamping_and_atomic_failure(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            lex_dir = root / "lex"
            mod_dir = root / "model"
            lex_dir.mkdir()
            mod_dir.mkdir()

            # Valid minimal headers
            (lex_dir / "kanji_readings.klex").write_bytes(b"KRUKLX01" + b"\x00" * 16)
            (mod_dir / "explorer.k3").write_bytes(b"KRUPH3SL" + b"\x00" * 32)
            (mod_dir / "charlm.kclm").write_bytes(b"KRCLM001" + b"\x00" * 32)

            # Populate enough entries across cost tiers so a tight budget forces fallback past step 1
            vocab: dict[str, list[tuple[str, int, int, int]]] = {
                "てんき": [("天気", 3200, 1, 0), ("転機", 6100, 1, 0)],
                "かえる": [("帰る", 4200, 3, 0)],
            }
            for i in range(40):
                # Medium-cost nouns (cost 9000..11000) dropped when schedule tightens to step 4+
                vocab[f"たんご{i:02d}"] = [(f"単語{i:02d}", 9000 + i * 20, 1, 0)]
                # Proper nouns with cost 4000 (above strict caller override 3000)
                vocab[f"ひと{i:02d}"] = [(f"人物{i:02d}", 4000, 2, 0)]
            write_vocab_trie_klex(lex_dir / "vocab_trie.klex", vocab)

            # 1. Normal build succeeds and enforces caller's stricter proper_noun_max_cost=3000
            out_ok = root / "pack_ok"
            manifest = build_mobile_pack(
                lex_dir,
                mod_dir,
                out_ok,
                max_total_mib=1.0,
                initial_proper_max_cost=3000,
            )
            self.assertTrue(manifest["within_budget"])
            self.assertEqual(manifest["pruning_params"]["proper_noun_max_cost"], 3000)
            decoded_ok = read_vocab_trie_klex(out_ok / "vocab_trie.klex")
            self.assertIn("てんき", decoded_ok)
            self.assertNotIn("ひと00", decoded_ok)

            # 2. Tight budget triggers schedule fallback past step 1 without loosening initial_proper_max_cost
            full_vocab_bytes = (out_ok / "vocab_trie.klex").stat().st_size
            fixed_bytes = 24 + 40 + 40
            tight_budget_bytes = fixed_bytes + (full_vocab_bytes // 2)
            out_tight = root / "pack_tight"
            tight_manifest = build_mobile_pack(
                lex_dir,
                mod_dir,
                out_tight,
                max_total_mib=tight_budget_bytes / (1024 * 1024),
                initial_proper_max_cost=3000,
            )
            self.assertTrue(tight_manifest["within_budget"])
            self.assertLess(tight_manifest["pruning_params"]["max_cost"], 11500)
            self.assertLessEqual(tight_manifest["pruning_params"]["proper_noun_max_cost"], 3000)
            loaded = json.loads(
                (out_tight / "mobile_pack_manifest.json").read_text(encoding="utf-8")
            )
            self.assertEqual(loaded["schema"], "kaeru-mobile-pack-v1")

            # 3. Exhausted budget raises ValueError and leaves `out_fail` completely untouched (no partial files)
            out_fail = root / "pack_fail"
            with self.assertRaises(ValueError):
                build_mobile_pack(
                    lex_dir,
                    mod_dir,
                    out_fail,
                    max_total_mib=(fixed_bytes + 64) / (1024 * 1024),
                )
            self.assertFalse(out_fail.exists())


if __name__ == "__main__":
    unittest.main()
