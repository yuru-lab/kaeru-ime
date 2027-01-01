import json
import tempfile
from pathlib import Path
import unittest

from tools.build_lexicon import write_vocab_trie_klex
from tools.compile_phase3_klex import compile_spare_klex, compile_words_klex, japanese_number_reading


class CompilePhase3KlexTests(unittest.TestCase):
    def test_number_reading_samples(self):
        self.assertEqual(japanese_number_reading(0), "ぜろ")
        self.assertEqual(japanese_number_reading(14), "じゅうよん")
        self.assertEqual(japanese_number_reading(300), "さんびゃく")
        self.assertEqual(japanese_number_reading(2026), "にせんにじゅうろく")
        self.assertEqual(japanese_number_reading(8888), "はっせんはっぴゃくはちじゅうはち")

    def test_compile_words_and_spare_klex(self):
        with tempfile.TemporaryDirectory() as tmp:
            p = Path(tmp)
            primary = p / "vocab_trie.klex"
            write_vocab_trie_klex(primary, {"あい": [("愛", 3000, 1, 0)]})

            words_jsonl = p / "words.jsonl"
            words_jsonl.write_text(
                json.dumps(["あい", [["藍", 0, 5000, 1]], ["AI"], []], ensure_ascii=False) + "\n",
                encoding="utf-8",
            )
            words_klex = p / "words.klex"
            stats_w = compile_words_klex(words_jsonl, primary, words_klex)
            self.assertGreater(stats_w["trie_entries"], 20000)
            self.assertEqual(words_klex.read_bytes()[:8], b"KRUVOC01")

            spare_jsonl = p / "spare.jsonl"
            spare_jsonl.write_text(
                json.dumps(["あい", [["AI", 16, 0, 1], ["Ai", 16, 0, 1]], [], []], ensure_ascii=False) + "\n",
                encoding="utf-8",
            )
            spare_klex = p / "spare.klex"
            stats_s = compile_spare_klex(spare_jsonl, spare_klex)
            self.assertEqual(stats_s["trie_entries"], 2)
            self.assertEqual(spare_klex.read_bytes()[:8], b"KRUVOC01")
