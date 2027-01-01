"""Compile Phase 3 JSONL lexicons (words.jsonl, bilingual_spare.jsonl) into mmap KRUVOC01 .klex tries."""
from __future__ import annotations

import argparse
from collections import defaultdict
import json
import mmap
from pathlib import Path
from struct import unpack_from
import sys

if __package__ in (None, ""):
    repo_root = str(Path(__file__).resolve().parents[1])
    if repo_root not in sys.path:
        sys.path.insert(0, repo_root)

from tools.build_lexicon import write_vocab_trie_klex

EXTRA_FLAG_COUNTER = 1
EXTRA_FLAG_LATIN = 2


def to_fullwidth_ascii(text: str) -> str:
    out = []
    for ch in text:
        code = ord(ch)
        if 0x21 <= code <= 0x7E:
            out.append(chr(code + 0xFEE0))
        else:
            out.append(ch)
    return "".join(out)


def japanese_number_reading(val: int) -> str:
    if val == 0:
        return "ぜろ"
    parts = []
    thou = val // 1000
    hund = (val // 100) % 10
    tens = (val // 10) % 10
    ones = val % 10
    if thou:
        parts.append(["", "せん", "にせん", "さんぜん", "よんせん", "ごせん", "ろくせん", "ななせん", "はっせん", "きゅうせん"][thou])
    if hund:
        parts.append(["", "ひゃく", "にひゃく", "さんびゃく", "よんひゃく", "ごひゃく", "ろっぴゃく", "ななひゃく", "はっぴゃく", "きゅうひゃく"][hund])
    if tens:
        parts.append(["", "じゅう", "にじゅう", "さんじゅう", "よんじゅう", "ごじゅう", "ろくじゅう", "ななじゅう", "はちじゅう", "きゅうじゅう"][tens])
    if ones:
        parts.append(["", "いち", "に", "さん", "よん", "ご", "ろく", "なな", "はち", "きゅう"][ones])
    return "".join(parts)


def load_primary_pos_map(primary_klex: Path) -> dict[str, dict[str, int]]:
    """Map reading -> {surface: pos_cat} from a KRUVOC01 primary trie."""
    pos_map: dict[str, dict[str, int]] = {}
    with primary_klex.open("rb") as f, mmap.mmap(f.fileno(), 0, access=mmap.ACCESS_READ) as buf:
        if buf[:8] != b"KRUVOC01":
            raise ValueError(f"Expected KRUVOC01 magic in {primary_klex}")
        nodes, arcs, items, size = unpack_from("<IIII", buf, 8)
        edges = 24 + 16 * nodes
        records = edges + 8 * arcs
        pool = records + 12 * items
        assert pool + size == len(buf)
        stack = [(0, "")]
        while stack:
            idx, key = stack.pop()
            first, n, k, start = unpack_from("<IHHI", buf, 24 + idx * 16)
            if k:
                bucket: dict[str, int] = {}
                for j in range(start, start + k):
                    off, width, _cost, pos = unpack_from("<IHhB", buf, records + j * 12)
                    surf = buf[pool + off : pool + off + width].decode("utf-8")
                    if surf not in bucket:
                        bucket[surf] = pos
                pos_map[key] = bucket
            for j in range(first, first + n):
                c, dest = unpack_from("<II", buf, edges + j * 8)
                stack.append((dest, key + chr(c)))
    return pos_map


def compile_words_klex(words_jsonl: Path, primary_klex: Path, out_klex: Path) -> dict[str, int]:
    """Compile words.jsonl + programmatic 0..9999 numerals into KRUVOC01 matching Extras::load exactly."""
    primary_pos = load_primary_pos_map(primary_klex)
    buckets: dict[str, list[tuple[str, int, int, int]]] = defaultdict(list)

    def add_forms(key: str, text: str, flag: int) -> None:
        length = len(key)
        base_cost = 4500 if (flag == EXTRA_FLAG_COUNTER and length >= 3) else 8000
        final_cost = max(-32768, min(32767, base_cost - 450 * (length - 1)))
        buckets[key].append((text, final_cost, 1, flag))
        buckets[key].append((to_fullwidth_ascii(text), final_cost, 1, flag))

    with words_jsonl.open("r", encoding="utf-8") as f:
        for line_no, line in enumerate(f, 1):
            r, words, letters, nums = json.loads(line)
            if not r:
                raise ValueError(f"{words_jsonl} line {line_no}: empty reading")
            length = len(r)
            base = primary_pos.get(r)
            for w in nums:
                add_forms(r, w, EXTRA_FLAG_COUNTER)
            for w in letters:
                add_forms(r, w, EXTRA_FLAG_LATIN)
            # Sort regular words by their explicit rank so trie entry order matches rank order.
            for w, _rank, raw, pos in sorted(words, key=lambda x: x[1]):
                tag = base.get(w, pos) if base else pos
                base_cost = 5000 + max(0, int(raw)) + (6000 if length <= 2 else 3000)
                final_cost = max(-32768, min(32767, base_cost - 450 * (length - 1)))
                buckets[r].append((w, final_cost, int(tag), 0))

    for v in range(10000):
        key = japanese_number_reading(v)
        if key.endswith("ゃく") or key.endswith("じゅう"):
            add_forms(key[:-1] + "っ", str(v), EXTRA_FLAG_COUNTER)
        if v % 10 == 4:
            prefix = key[:-2] if key.endswith("よん") else key
            add_forms(prefix + "よねん", f"{v}年", EXTRA_FLAG_COUNTER)
        add_forms(key, str(v), EXTRA_FLAG_COUNTER)

    return write_vocab_trie_klex(out_klex, dict(buckets))


def compile_spare_klex(spare_jsonl: Path, out_klex: Path) -> dict[str, int]:
    """Compile bilingual spare JSONL into KRUVOC01 preserving exact per-reading output rank order."""
    buckets: dict[str, list[tuple[str, int, int, int]]] = {}
    with spare_jsonl.open("r", encoding="utf-8") as f:
        for line_no, line in enumerate(f, 1):
            r, words, _letters, _nums = json.loads(line)
            if not r or not words:
                raise ValueError(f"{spare_jsonl} line {line_no}: empty reading or outputs")
            entries = []
            for rank, item in enumerate(words):
                surf = item[0]
                entries.append((surf, min(32767, rank), 1, 0))
            if r in buckets:
                raise ValueError(f"{spare_jsonl} line {line_no}: duplicate reading {r!r}")
            buckets[r] = entries
    return write_vocab_trie_klex(out_klex, buckets)


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__)
    sub = ap.add_subparsers(dest="cmd", required=True)
    p_w = sub.add_parser("words", help="Compile words.jsonl into words.klex")
    p_w.add_argument("words_jsonl", type=Path)
    p_w.add_argument("primary_klex", type=Path)
    p_w.add_argument("out_klex", type=Path)
    p_s = sub.add_parser("spare", help="Compile spare JSONL into bilingual_spare.klex")
    p_s.add_argument("spare_jsonl", type=Path)
    p_s.add_argument("out_klex", type=Path)
    args = ap.parse_args()
    if args.cmd == "words":
        print(compile_words_klex(args.words_jsonl, args.primary_klex, args.out_klex))
    else:
        print(compile_spare_klex(args.spare_jsonl, args.out_klex))


if __name__ == "__main__":
    main()
