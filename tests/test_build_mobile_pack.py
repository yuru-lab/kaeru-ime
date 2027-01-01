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
    def test_roundtrip_and_pruning_protects_core_grammar_and_drops_rare_proper_nouns(self) -> None:
        sample = {
            "きょう": [
                ("今日", 3000, 1, 0),
                ("京", 5200, 1, 0),
                ("稀少固有名詞", 9200, 2, 0),
            ],
            "は": [
                ("は", 9900, 6, 0),  # particle (pos_cat=6) must survive
            ],
            "とてもながいこゆうめいし": [
                ("稀少人名", 7500, 2, 0),  # rare proper noun > proper_noun_max_cost -> dropped
            ],
        }
        with tempfile.TemporaryDirectory() as tmp:
            p = Path(tmp) / "vocab_trie.klex"
            write_vocab_trie_klex(p, sample)
            decoded = read_vocab_trie_klex(p)
            self.assertEqual(decoded, sample)

            pruned = prune_vocab_entries(
                decoded, max_cost=7200, proper_noun_max_cost=5000, max_per_reading=8
            )
            self.assertIn("きょう", pruned)
            surfaces = [s for s, _, _, _ in pruned["きょう"]]
            self.assertEqual(surfaces, ["今日", "京"])
            self.assertIn("は", pruned)
            self.assertNotIn("とてもながいこゆうめいし", pruned)

    def test_build_mobile_pack_writes_manifest_and_enforces_budget(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            lex_dir = root / "lex"
            mod_dir = root / "model"
            out_dir = root / "pack"
            lex_dir.mkdir()
            mod_dir.mkdir()

            # Valid minimal headers
            (lex_dir / "kanji_readings.klex").write_bytes(b"KRUKLX01" + b"\x00" * 16)
            (mod_dir / "explorer.k3").write_bytes(b"KRUPH3SL" + b"\x00" * 32)
            (mod_dir / "charlm.kclm").write_bytes(b"KRCLM001" + b"\x00" * 32)

            vocab = {
                "てんき": [("天気", 3200, 1, 0), ("転機", 6100, 1, 0)],
                "かえる": [("蛙", 4500, 1, 0), ("帰る", 4200, 3, 0)],
                "まれなひと": [("稀人", 8500, 2, 0)],
            }
            write_vocab_trie_klex(lex_dir / "vocab_trie.klex", vocab)

            manifest = build_mobile_pack(lex_dir, mod_dir, out_dir, max_total_mib=1.0)
            self.assertTrue(manifest["within_budget"])
            self.assertTrue((out_dir / "mobile_pack_manifest.json").is_file())
            loaded = json.loads((out_dir / "mobile_pack_manifest.json").read_text(encoding="utf-8"))
            self.assertEqual(loaded["schema"], "kaeru-mobile-pack-v1")
            self.assertEqual(set(loaded["files"].keys()), {
                "vocab_trie.klex",
                "kanji_readings.klex",
                "explorer.k3",
                "charlm.kclm",
            })

            # Verify pruned vocab round-trips cleanly
            pruned_decoded = read_vocab_trie_klex(out_dir / "vocab_trie.klex")
            self.assertIn("てんき", pruned_decoded)
            self.assertNotIn("まれなひと", pruned_decoded)

            # Reject impossible budget cleanly
            with self.assertRaises(ValueError):
                build_mobile_pack(lex_dir, mod_dir, root / "too_small", max_total_mib=0.00001)


if __name__ == "__main__":
    unittest.main()
