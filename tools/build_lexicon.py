#!/usr/bin/env python3
"""Build clean Apache-2.0 binary lexicon assets for Kaeru IME (crates/kaeru-engine).

Inputs (100% permissive license, zero CC-BY-SA):
  - SudachiDict CSV (Apache-2.0, Works Applications)
  - data/extra_dict.tsv (BSD-3-Clause, Kaeru IME)
  - data/joyo_kanji.tsv (official 2,136 Joyo Kanji standalone readings for seeding & --verify-joyo)
  - data/itaiji_variants.tsv (Shinjitai<->Itaiji & legacy .klex supplements for --verify-joyo)

Outputs:
  - kanji_readings.klex (KRUKLX01): Single-kanji readings + multi-char jukujikun/foreign readings
  - vocab_trie.klex     (KRUVOC01): mmap-friendly Compact CSR Trie for exact, prefix, and lattice lookup
"""
from __future__ import annotations

import argparse
import csv
import json
import struct
import sys
import time
from collections import defaultdict
from pathlib import Path

# Bare 1-kanji verb stem entries in SudachiDict (e.g. `入` for `かえる` at cost 14467,
# `映` for `うつ`) carry high cost because okurigana-less single-kanji verb stems are
# almost never intended as standalone words. Filter them from vocab_trie while still
# keeping their kanji readings in kanji_readings.klex.
BARE_VERB_STEM_MIN_COST = 12000

# Frequency boost applied to official Joyo Kanji standalone readings seeded from
# data/joyo_kanji.tsv so they always rank ahead of rare/nanori readings and never
# get dropped by the per-kanji reading cap.
JOYO_OFFICIAL_READING_BOOST = 1000
EXPECTED_JOYO_COUNT = 2136
REPO_ROOT = Path(__file__).resolve().parent.parent


def kata_to_hira(s: str) -> str:
    out = []
    for ch in s:
        o = ord(ch)
        if 0x30A1 <= o <= 0x30F6:
            out.append(chr(o - 0x60))
        else:
            out.append(ch)
    return "".join(out)


def is_kanji(ch: str) -> bool:
    o = ord(ch)
    return (
        (0x4E00 <= o <= 0x9FFF)
        or (0x3400 <= o <= 0x4DBF)
        or (0xF900 <= o <= 0xFAFF)
        or (0x20000 <= o <= 0x2FA1F)
        or ch == "々"
    )


def load_joyo_kanji_tsv(joyo_tsv: Path) -> list[tuple[str, list[str]]]:
    """Load official Joyo Kanji & standalone (ON + bare KUN) readings from TSV."""
    entries: list[tuple[str, list[str]]] = []
    for line in joyo_tsv.read_text(encoding="utf-8").splitlines():
        trimmed = line.strip()
        if not trimmed or trimmed.startswith("#"):
            continue
        cols = trimmed.split("\t")
        if not cols or not cols[0]:
            continue
        kanji = cols[0][0]
        standalone_raw = cols[1] if len(cols) >= 2 else ""
        standalone_rds = [
            kata_to_hira(r.strip())
            for r in standalone_raw.split(",")
            if r.strip()
        ]
        entries.append((kanji, standalone_rds))
    return entries


def read_kanji_readings_klex(klex_path: Path) -> dict[str, list[str]]:
    """Decode single-kanji readings from a KRUKLX01 binary file."""
    data = klex_path.read_bytes()
    if len(data) < 24 or data[:8] != b"KRUKLX01":
        raise ValueError(
            f"invalid kanji_readings.klex header in {klex_path}: "
            f"expected 8-byte magic KRUKLX01 (got {data[:8]!r}, size={len(data)} bytes)"
        )
    num_single, num_multi, pool_len, _reserved = struct.unpack_from("<IIII", data, 8)
    pool_offset = 24 + num_single * 12 + num_multi * 12
    if pool_offset + pool_len > len(data):
        raise ValueError(
            f"truncated KRUKLX01 file {klex_path}: expected >= {pool_offset + pool_len} bytes, got {len(data)}"
        )
    pool = data[pool_offset : pool_offset + pool_len]
    out: dict[str, list[str]] = {}
    pos = 24
    for idx in range(num_single):
        cp, off, ln = struct.unpack_from("<III", data, pos)
        pos += 12
        if cp > 0x10FFFF or (0xD800 <= cp <= 0xDFFF):
            raise ValueError(
                f"invalid Unicode scalar codepoint 0x{cp:X} at single entry {idx} in {klex_path}"
            )
        if off + ln > pool_len:
            raise ValueError(
                f"out-of-bounds pool slice (off={off}, len={ln}, pool_len={pool_len}) "
                f"at single entry {idx} (U+{cp:04X}) in {klex_path}"
            )
        ch = chr(cp)
        blob = pool[off : off + ln].decode("utf-8")
        out[ch] = [r for r in blob.split("\x00") if r]
    return out


def apply_itaiji_tsv_to_readings(
    kanji_readings: dict[str, set[str]],
    itaiji_tsv: Path,
) -> None:
    """Mirror crates/kaeru-engine/src/tankanji.rs::extend_variants_tsv (non-transitive base lookup)."""
    base_readings = {ch: set(rds) for ch, rds in kanji_readings.items()}
    raw = itaiji_tsv.read_text(encoding="utf-8").lstrip("\ufeff")
    for line in raw.splitlines():
        trimmed = line.strip()
        if not trimmed or trimmed.startswith("#"):
            continue
        parts = trimmed.split("\t")
        if len(parts) < 2:
            continue
        key_col = parts[0].strip()
        val_col = parts[1].strip()
        if not key_col or not val_col:
            continue
        variants = [s.strip()[0] for s in val_col.split(",") if s.strip()]
        if not variants:
            continue
        if key_col.startswith("@"):
            rd = kata_to_hira(key_col[1:].strip())
            if rd:
                for ch in variants:
                    kanji_readings[ch].add(rd)
        else:
            base_ch = key_col[0]
            base_rds = base_readings.get(base_ch, set())
            if base_rds:
                for ch in variants:
                    kanji_readings[ch].update(base_rds)


def _is_bare_verb_stem(pos1: str, surface: str, reading: str, cost: int) -> bool:
    return (
        pos1 == "動詞"
        and len(surface) == 1
        and is_kanji(surface)
        and len(reading) >= 2
        and cost >= BARE_VERB_STEM_MIN_COST
    )


def verify_joyo_klex(
    klex_path: Path,
    joyo_tsv: Path,
    itaiji_tsv: Path | None = None,
) -> tuple[bool, dict]:
    """Verify 100% Joyo Kanji (2,136 chars) and official standalone ON/bare-KUN coverage."""
    entries = load_joyo_kanji_tsv(joyo_tsv)
    raw_map = read_kanji_readings_klex(klex_path)
    kanji_readings: dict[str, set[str]] = defaultdict(set)
    for ch, rds in raw_map.items():
        for r in rds:
            kanji_readings[ch].add(kata_to_hira(r))

    itaiji_applied = False
    if itaiji_tsv is not None:
        apply_itaiji_tsv_to_readings(kanji_readings, itaiji_tsv)
        itaiji_applied = True

    missing_kanji: list[str] = []
    missing_pairs: list[list[str]] = []
    checked_pairs = 0
    for ch, standalone_rds in entries:
        rds = kanji_readings.get(ch, set())
        if not rds:
            missing_kanji.append(ch)
        for rd in standalone_rds:
            checked_pairs += 1
            if rd not in rds:
                missing_pairs.append([ch, rd])

    ok = (
        len(entries) == EXPECTED_JOYO_COUNT
        and not missing_kanji
        and not missing_pairs
    )
    report = {
        "ok": ok,
        "klex_path": str(klex_path),
        "joyo_tsv": str(joyo_tsv),
        "itaiji_applied": itaiji_applied,
        "joyo_count": len(entries),
        "expected_joyo_count": EXPECTED_JOYO_COUNT,
        "checked_pairs": checked_pairs,
        "missing_kanji_count": len(missing_kanji),
        "missing_kanji": missing_kanji,
        "missing_pairs_count": len(missing_pairs),
        "missing_pairs": missing_pairs,
    }
    return ok, report


def is_hiragana(ch: str) -> bool:
    o = ord(ch)
    return (0x3041 <= o <= 0x3096) or ch == "ー"


def is_katakana(ch: str) -> bool:
    o = ord(ch)
    return (0x30A1 <= o <= 0x30F6) or ch == "ー"


def is_valid_reading(r: str) -> bool:
    if not r or len(r) > 48:
        return False
    for ch in r:
        o = ord(ch)
        if (0x3041 <= o <= 0x3096) or ch in "ー・、。！？（）「」":
            continue
        if ch.isascii() and (ch.isalnum() or ch in "-_."):
            continue
        return False
    return True


def pos_category(pos1: str, pos2: str) -> int:
    # Compact POS buckets for lattice transitions & ranking priors:
    # 0=other, 1=noun, 2=proper_noun, 3=verb, 4=adj, 5=adv/conj, 6=particle, 7=aux_verb, 8=prefix/suffix, 9=symbol, 10=expression
    if pos1 == "名詞":
        if pos2 == "固有名詞":
            return 2
        return 1
    if pos1 == "動詞":
        return 3
    if pos1 in ("形容詞", "形状詞"):
        return 4
    if pos1 in ("副詞", "接続詞", "連体詞", "感動詞", "代名詞"):
        return 5
    if pos1 == "助詞":
        return 6
    if pos1 == "助動詞":
        return 7
    if pos1 in ("接頭辞", "接尾辞"):
        return 8
    if pos1 in ("補助記号", "記号"):
        return 9
    return 0


def strip_matching_kana_affixes(surface: str, reading: str) -> tuple[str, str]:
    """Strip identical leading/trailing hiragana/katakana (converted to hira) from (surface, reading)."""
    s = surface
    r = reading
    while s and r:
        c = s[0]
        h = kata_to_hira(c)
        if (is_hiragana(c) or is_katakana(c)) and r[0] == h:
            s = s[1:]
            r = r[1:]
        else:
            break
    while s and r:
        c = s[-1]
        h = kata_to_hira(c)
        if (is_hiragana(c) or is_katakana(c)) and r[-1] == h:
            s = s[:-1]
            r = r[:-1]
        else:
            break
    return s, r


def extract_kanji_and_vocab(
    sudachi_csv: Path,
    extra_tsvs: list[Path],
    max_entries_per_reading: int = 24,
    notcore_slang_csv: Path | None = None,
    joyo_tsv: Path | None = None,
):
    t0 = time.time()
    # reading -> {surface: (min_cost, pos_cat, flags)}
    vocab: dict[str, dict[str, tuple[int, int, int]]] = defaultdict(dict)
    # single kanji char -> {reading: count}
    single_kanji: dict[str, dict[str, int]] = defaultdict(lambda: defaultdict(int))
    # multi-char stem (jukujikun / compounds / ASCII-brand) -> {reading: min_cost}
    multi_readings: dict[str, dict[str, int]] = defaultdict(dict)
    # Common non-proper 2-kanji compounds eligible for Pass 2 decomposition
    pass2_compounds: dict[str, set[str]] = defaultdict(set)

    # First pass: collect all valid entries from SudachiDict (Apache-2.0)
    raw_rows = 0
    kept_rows = 0
    filtered_bare_verb_stems = 0
    with sudachi_csv.open("r", encoding="utf-8", newline="") as f:
        reader = csv.reader(f)
        for row in reader:
            raw_rows += 1
            if raw_rows == 1 and row and row[0] == "IndexForm":
                continue
            if len(row) < 12:
                continue
            surface = row[0].strip()
            if not surface or len(surface) > 32:
                continue
            try:
                cost = int(row[3])
            except ValueError:
                continue
            pos1, pos2 = row[5], row[6]
            reading_raw = row[11].strip()
            if not reading_raw or reading_raw == "*":
                continue
            reading = kata_to_hira(reading_raw)
            if not is_valid_reading(reading):
                continue
            # Filter noisy standalone punctuation/garbage with huge cost
            if pos1 in ("空白", "補助記号") and len(surface) == 1 and surface.isascii():
                continue
            # SudachiDict v1 nuance:
            # - cost == 0 marks unweighted/archaic/kyujitai variants (e.g. 燒, 堵墻, 搔) -> penalize heavily
            # - row[12] (NormalizedForm) non-empty & != surface marks non-canonical spelling variant (e.g. 雰囲氣, 世露死苦)
            norm_form = row[12].strip() if len(row) > 12 else ""
            norm_head = norm_form.split(",", 1)[0].strip() if norm_form else ""
            is_non_canonical = bool(norm_head and norm_head != surface and norm_head != "*")
            eff_cost = cost
            if eff_cost == 0:
                if is_non_canonical:
                    # Drop unweighted archaic/kyujitai spelling variants from vocab trie (keep in kanji readings!)
                    eff_cost = 24000
                else:
                    eff_cost = 12500
            elif is_non_canonical:
                # Keep valid hiragana/katakana variants lightly penalized, penalize archaic kanji variants strongly
                if all(is_hiragana(c) or is_katakana(c) for c in surface):
                    eff_cost += 1200
                else:
                    eff_cost += 4500
            pcat = pos_category(pos1, pos2)
            # Clamp cost into i16
            c16 = max(-32000, min(32000, eff_cost))
            is_bare_verb_stem = _is_bare_verb_stem(pos1, surface, reading, eff_cost)
            if is_bare_verb_stem:
                filtered_bare_verb_stems += 1
            if not (cost == 0 and is_non_canonical and any(is_kanji(c) for c in surface)) and not is_bare_verb_stem:
                prev = vocab[reading].get(surface)
                if prev is None or c16 < prev[0]:
                    vocab[reading][surface] = (c16, pcat, 0)
            kept_rows += 1

            # Extract single-kanji readings & stem readings by stripping matching kana affixes
            stem_s, stem_r = strip_matching_kana_affixes(surface, reading)
            if not stem_s or not stem_r:
                continue
            if len(stem_s) == 1 and is_kanji(stem_s) and len(stem_r) <= 8:
                single_kanji[stem_s][stem_r] += 1
            elif len(stem_s) <= 8 and len(stem_r) <= 16:
                # Keep multi-char kanji/ASCII stems (jukujikun, proper nouns, foreign acronyms)
                if any(is_kanji(c) for c in stem_s) or (stem_s.isascii() and any(c.isalpha() for c in stem_s)):
                    # Keep reasonably common stems (cost <= 14000) or short stems (<=4 chars)
                    if c16 <= 14000 or len(stem_s) <= 3:
                        old_c = multi_readings[stem_s].get(stem_r)
                        if old_c is None or c16 < old_c:
                            multi_readings[stem_s][stem_r] = c16
                    if (
                        len(surface) == 2
                        and surface == stem_s
                        and pos2 != "固有名詞"
                        and c16 <= 10000
                        and is_kanji(surface[0])
                        and is_kanji(surface[1])
                        and surface[1] != "々"
                    ):
                        pass2_compounds[surface].add(stem_r)

    # Optional filtered modern slang/neologism import from Apache-2.0 SudachiDict `notcore_lex.csv`
    # Captures modern words like `ドパガキ`, `メロい`, `沼る`, `AIエージェント` (~34k rows, ~2.5 MiB)
    # without pulling in 1.2M obscure proper-noun/part-number bloat!
    notcore_added = 0
    if notcore_slang_csv is not None and notcore_slang_csv.is_file():
        with notcore_slang_csv.open("r", encoding="utf-8", newline="") as f:
            for row in csv.reader(f):
                if len(row) < 13:
                    continue
                surface = row[0].strip()
                if not surface or len(surface) > 8:
                    continue
                pos1, pos2 = row[5], row[6]
                if not (pos1 in ("動詞", "形容詞", "形状詞") or (pos1 == "名詞" and pos2 == "普通名詞")):
                    continue
                try:
                    cost = int(row[3])
                except ValueError:
                    continue
                if not (0 < cost <= 17000):
                    continue
                reading_raw = row[11].strip()
                if not reading_raw or reading_raw == "*":
                    continue
                reading = kata_to_hira(reading_raw)
                if not is_valid_reading(reading):
                    continue
                pcat = pos_category(pos1, pos2)
                c16 = max(-32000, min(32000, cost))
                if _is_bare_verb_stem(pos1, surface, reading, cost):
                    filtered_bare_verb_stems += 1
                    continue
                prev = vocab[reading].get(surface)
                if prev is None or c16 < prev[0]:
                    vocab[reading][surface] = (c16, pcat, 0)
                    notcore_added += 1

    # Extra curated permissive TSVs (BSD-3-Clause extra_dict.tsv, etc.)
    # Supports 2..4 columns: reading<TAB>surface[<TAB>category[<TAB>graph_hubs]]
    proper_categories = {"game", "anime", "vtuber", "music", "person"}
    extra_count = 0
    for tsv in extra_tsvs:
        if not tsv.is_file():
            continue
        for line in tsv.read_text(encoding="utf-8").splitlines():
            line = line.strip()
            if not line or line.startswith("#"):
                continue
            parts = line.split("\t")
            if len(parts) < 2:
                continue
            reading = kata_to_hira(parts[0].strip())
            surface = parts[1].strip()
            category = parts[2].strip().lower() if len(parts) >= 3 else ""
            if not reading or not surface:
                continue
            pcat = {"verb": 3, "expression": 10}.get(category, 2 if category in proper_categories else 1)
            # Conflict-safe cost: avoid hijacking everyday common words on short ambiguous readings
            # (e.g. かのう->可能 vs 叶, かえる->帰る vs Kaeru, ほたる->蛍 vs ホタル), while still keeping
            # the entry comfortably inside VocabTrie (<9000) so contextual neural scoring can promote it!
            existing = vocab.get(reading)
            existing_min = min(
                (v[0] for s, v in existing.items() if s != surface),
                default=99999,
            ) if existing else 99999
            if len(reading) <= 4 and existing_min < 4500:
                cost = max(4800, min(6500, existing_min + 600))
            else:
                cost = 2500
            prev = vocab[reading].get(surface)
            if prev is None or cost < prev[0] or prev[2] == 0:
                vocab[reading][surface] = (cost, pcat, 1)  # flags=1: curated modern boost
            if len(surface) == 1 and is_kanji(surface):
                single_kanji[surface][reading] += 5
            else:
                multi_readings[surface][reading] = min(cost, 4500)
            extra_count += 1

    # Seed official 2,136 Joyo Kanji standalone readings (ON + bare KUN) from data/joyo_kanji.tsv
    # so freshly built kanji_readings.klex achieves 100% official coverage natively.
    joyo_seeded = 0
    if joyo_tsv is not None:
        for kanji, standalone_rds in load_joyo_kanji_tsv(joyo_tsv):
            for rd in standalone_rds:
                if is_valid_reading(rd):
                    if rd not in single_kanji[kanji]:
                        joyo_seeded += 1
                    single_kanji[kanji][rd] += JOYO_OFFICIAL_READING_BOOST

    def is_composable_by_single(surf: str, reading: str, single_map: dict[str, set[str] | dict[str, int]]) -> bool:
        if not all(is_kanji(c) and c != "々" for c in surf):
            return False
        n = len(surf)
        memo: dict[tuple[int, int], bool] = {}

        def dfs(si: int, ri: int) -> bool:
            if si == n:
                return ri == len(reading)
            key = (si, ri)
            if key in memo:
                return memo[key]
            rmap = single_map.get(surf[si])
            if not rmap:
                memo[key] = False
                return False
            for kr in rmap:
                if reading.startswith(kr, ri) and dfs(si + 1, ri + len(kr)):
                    memo[key] = True
                    return True
            memo[key] = False
            return False

        return dfs(0, 0)

    # Second pass: decompose common non-proper 2-kanji compounds ONLY when not already
    # composable by known Pass-1 single-kanji readings (prevents bogus splits like 高央/たかお -> 央:かお).
    known_single = {k: set(v.keys()) for k, v in single_kanji.items()}
    inferred_additions = 0
    for surf, rset in pass2_compounds.items():
        c0, c1 = surf[0], surf[1]
        r0s = known_single.get(c0, set())
        r1s = known_single.get(c1, set())
        for r in rset:
            if is_composable_by_single(surf, r, known_single):
                continue
            if r0s and len(r) >= 2:
                for p in r0s:
                    if r.startswith(p) and 1 <= len(r) - len(p) <= 4:
                        rem = r[len(p):]
                        if rem not in single_kanji[c1]:
                            single_kanji[c1][rem] = 0
                            inferred_additions += 1
            if r1s and len(r) >= 2:
                for suf in r1s:
                    if r.endswith(suf) and 1 <= len(r) - len(suf) <= 4:
                        rem = r[:-len(suf)]
                        if rem not in single_kanji[c0]:
                            single_kanji[c0][rem] = 0
                            inferred_additions += 1

    # Prune vocab entries per reading to top-K by cost
    pruned_vocab: dict[str, list[tuple[str, int, int, int]]] = {}
    total_vocab_entries = 0
    for reading, smap in vocab.items():
        items = sorted(
            ((surf, cost, pcat, flags) for surf, (cost, pcat, flags) in smap.items()),
            key=lambda x: (x[1], len(x[0]), x[0]),
        )[:max_entries_per_reading]
        if items:
            pruned_vocab[reading] = items
            total_vocab_entries += len(items)

    # Prune multi_readings: remove entries that are purely trivial 2-kanji concatenations of known single readings
    # ONLY keep entries that are useful jukujikun / irregular / ASCII / high-frequency compounds (<= 120k entries)
    filtered_multi: dict[str, list[str]] = {}
    for surf, rmap in multi_readings.items():
        # Always keep ASCII/foreign, iteration mark 々, or non-composable (jukujikun/rendaku/irregular)
        kept_rs = []
        for r, c in sorted(rmap.items(), key=lambda x: x[1]):
            if c <= 9000 or not is_composable_by_single(surf, r, single_kanji):
                kept_rs.append(r)
        if kept_rs:
            filtered_multi[surf] = kept_rs[:8]

    elapsed = time.time() - t0
    stats = {
        "raw_rows": raw_rows,
        "kept_rows": kept_rows,
        "filtered_bare_verb_stems": filtered_bare_verb_stems,
        "notcore_slang_rows": notcore_added,
        "extra_rows": extra_count,
        "joyo_seeded_readings": joyo_seeded,
        "unique_readings": len(pruned_vocab),
        "total_vocab_entries": total_vocab_entries,
        "single_kanji_count": len(single_kanji),
        "inferred_kanji_readings": inferred_additions,
        "multi_stem_count": len(filtered_multi),
        "parse_seconds": round(elapsed, 2),
    }
    return single_kanji, filtered_multi, pruned_vocab, stats


def write_kanji_readings_klex(
    out_path: Path,
    single_kanji: dict[str, dict[str, int]],
    multi_readings: dict[str, list[str]],
):
    # KRUKLX01 format:
    # magic: 8B "KRUKLX01"
    # num_single: u32, num_multi: u32, pool_len: u32, reserved: u32
    # single_table: num_single * (codepoint: u32, off: u32, len: u32)  [sorted by codepoint]
    # multi_table:  num_multi  * (surf_off: u32, surf_len: u16, read_len: u16, read_off: u32) [sorted by surf bytes]
    # pool: raw UTF-8 bytes
    pool = bytearray()

    def intern_bytes(b: bytes) -> tuple[int, int]:
        off = len(pool)
        pool.extend(b)
        return off, len(b)

    single_rows = []
    for ch, rmap in sorted(single_kanji.items(), key=lambda kv: ord(kv[0])):
        # Sort readings by frequency desc
        readings = [r for r, _ in sorted(rmap.items(), key=lambda kv: (-kv[1], kv[0]))[:32]]
        blob = "\x00".join(readings).encode("utf-8")
        off, ln = intern_bytes(blob)
        single_rows.append((ord(ch), off, ln))

    multi_rows = []
    for surf, readings in sorted(multi_readings.items(), key=lambda kv: kv[0].encode("utf-8")):
        sb = surf.encode("utf-8")
        rb = "\x00".join(readings).encode("utf-8")
        if len(sb) > 65535 or len(rb) > 65535:
            continue
        soff, sln = intern_bytes(sb)
        roff, rln = intern_bytes(rb)
        multi_rows.append((soff, sln, rln, roff))

    with out_path.open("wb") as f:
        f.write(b"KRUKLX01")
        f.write(struct.pack("<IIII", len(single_rows), len(multi_rows), len(pool), 0))
        for cp, off, ln in single_rows:
            f.write(struct.pack("<III", cp, off, ln))
        for soff, sln, rln, roff in multi_rows:
            f.write(struct.pack("<IHHI", soff, sln, rln, roff))
        f.write(pool)


def write_vocab_trie_klex(
    out_path: Path,
    pruned_vocab: dict[str, list[tuple[str, int, int, int]]],
):
    # Build in-memory trie first, then flatten to CSR arrays
    # Each node: [children: dict[str, int], entries: list[(surf, cost, pcat, flags)], best_subtree_cost: int]
    nodes_children: list[dict[str, int]] = [{}]
    nodes_entries: list[list[tuple[str, int, int, int]]] = [[]]

    for reading, items in pruned_vocab.items():
        cur = 0
        for ch in reading:
            nxt = nodes_children[cur].get(ch)
            if nxt is None:
                nxt = len(nodes_children)
                nodes_children[cur][ch] = nxt
                nodes_children.append({})
                nodes_entries.append([])
            cur = nxt
        nodes_entries[cur] = items

    num_nodes = len(nodes_children)
    # Compute best_subtree_cost bottom-up (post-order via reverse topological order:
    # parent always has smaller index than children!)
    best_cost = [32767] * num_nodes
    for u in range(num_nodes - 1, -1, -1):
        bc = 32767
        if nodes_entries[u]:
            bc = min(bc, nodes_entries[u][0][1])
        for v in nodes_children[u].values():
            if best_cost[v] < bc:
                bc = best_cost[v]
        best_cost[u] = bc

    # Flatten to CSR arrays + deduplicated string pool
    pool = bytearray()
    pool_map: dict[str, tuple[int, int]] = {}

    def intern_str(s: str) -> tuple[int, int]:
        got = pool_map.get(s)
        if got is not None:
            return got
        b = s.encode("utf-8")
        off = len(pool)
        pool.extend(b)
        val = (off, len(b))
        pool_map[s] = val
        return val

    flat_nodes = []
    flat_edges = []
    flat_entries = []

    for u in range(num_nodes):
        edge_start = len(flat_edges)
        ch_items = sorted(nodes_children[u].items(), key=lambda kv: ord(kv[0]))
        for ch, child_idx in ch_items:
            flat_edges.append((ord(ch), child_idx))
        edge_count = len(ch_items)

        entry_start = len(flat_entries)
        ents = nodes_entries[u]
        for surf, cost, pcat, flags in ents:
            soff, sln = intern_str(surf)
            flat_entries.append((soff, sln, cost, pcat, flags))
        entry_count = len(ents)
        flat_nodes.append((edge_start, edge_count, entry_count, entry_start, best_cost[u]))

    # KRUVOC01 format:
    # magic: 8B "KRUVOC01"
    # header: num_nodes(u32), num_edges(u32), num_entries(u32), pool_len(u32)
    # nodes:   num_nodes   * 16B: (edge_start:u32, edge_count:u16, entry_count:u16, entry_start:u32, best_cost:i32)
    # edges:   num_edges   *  8B: (ch:u32, child_node:u32)
    # entries: num_entries * 12B: (surf_off:u32, surf_len:u16, cost:i16, pos_cat:u8, flags:u8, pad:u16)
    # pool:    pool_len bytes
    with out_path.open("wb") as f:
        f.write(b"KRUVOC01")
        f.write(struct.pack("<IIII", len(flat_nodes), len(flat_edges), len(flat_entries), len(pool)))
        for es, ec, enc, ens, bc in flat_nodes:
            f.write(struct.pack("<IHHIi", es, ec, enc, ens, bc))
        for ch, child in flat_edges:
            f.write(struct.pack("<II", ch, child))
        for soff, sln, cost, pcat, flags in flat_entries:
            f.write(struct.pack("<IHhBBH", soff, sln, cost, pcat, flags, 0))
        f.write(pool)

    return {
        "trie_nodes": len(flat_nodes),
        "trie_edges": len(flat_edges),
        "trie_entries": len(flat_entries),
        "unique_surfaces": len(pool_map),
        "pool_bytes": len(pool),
    }


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--sudachi-csv", type=Path, default=Path(".experiments/v2-assets/sudachi/small_lex.csv"))
    ap.add_argument("--notcore-csv", type=Path, default=None, help="Optional filtered slang/neologism notcore_lex.csv")
    ap.add_argument("--extra-tsv", type=Path, action="append", default=None)
    ap.add_argument("--joyo-tsv", type=Path, default=REPO_ROOT / "data/joyo_kanji.tsv", help="Official Joyo Kanji TSV for seeding and --verify-joyo")
    ap.add_argument("--itaiji-tsv", type=Path, default=REPO_ROOT / "data/itaiji_variants.tsv", help="Itaiji variant TSV applied during --verify-joyo")
    ap.add_argument("--no-itaiji", action="store_true", help="In --verify-joyo mode, verify kanji_readings.klex standalone without itaiji_variants.tsv")
    ap.add_argument("--verify-joyo", type=Path, default=None, metavar="KLEX_PATH", help="Audit an existing kanji_readings.klex for 100%% Joyo Kanji coverage and exit")
    ap.add_argument("--out-dir", type=Path, default=Path(".experiments/v2-assets/lexicon"))
    ap.add_argument("--max-per-reading", type=int, default=24)
    ap.add_argument("--skip-kanji", action="store_true", help="Only write vocab_trie.klex")
    ap.add_argument("--skip-vocab", action="store_true", help="Only write kanji_readings.klex")
    args = ap.parse_args()

    if args.verify_joyo is not None:
        if not args.verify_joyo.is_file():
            print(
                f"ERROR: --verify-joyo target not found: {args.verify_joyo} "
                "(pass an existing kanji_readings.klex path)",
                file=sys.stderr,
            )
            sys.exit(2)
        if not args.joyo_tsv.is_file():
            print(
                f"ERROR: Joyo Kanji TSV not found: {args.joyo_tsv} "
                "(pass --joyo-tsv data/joyo_kanji.tsv)",
                file=sys.stderr,
            )
            sys.exit(2)
        itaiji_path: Path | None = None
        if not args.no_itaiji:
            if not args.itaiji_tsv.is_file():
                print(
                    f"ERROR: Itaiji variants TSV not found: {args.itaiji_tsv} "
                    "(pass --itaiji-tsv data/itaiji_variants.tsv or --no-itaiji for standalone check)",
                    file=sys.stderr,
                )
                sys.exit(2)
            itaiji_path = args.itaiji_tsv
        try:
            ok, report = verify_joyo_klex(args.verify_joyo, args.joyo_tsv, itaiji_path)
        except (ValueError, UnicodeDecodeError, OSError) as exc:
            print(
                f"ERROR: failed to read/verify {args.verify_joyo}: {exc} "
                "(check that the file is a valid KRUKLX01 kanji_readings.klex)",
                file=sys.stderr,
            )
            sys.exit(2)
        print(json.dumps(report, indent=2, ensure_ascii=False))
        if not ok:
            print(
                f"FAIL: Joyo Kanji verification failed for {args.verify_joyo} "
                f"(joyo_count={report['joyo_count']}/{EXPECTED_JOYO_COUNT}, "
                f"missing_kanji={report['missing_kanji_count']}, "
                f"missing_pairs={report['missing_pairs_count']}). "
                "Rebuild kanji_readings.klex with --joyo-tsv data/joyo_kanji.tsv "
                "or supplement missing readings in data/itaiji_variants.tsv.",
                file=sys.stderr,
            )
            sys.exit(1)
        sys.exit(0)

    extra_tsvs = args.extra_tsv if args.extra_tsv else [REPO_ROOT / "data/extra_dict.tsv"]
    joyo_tsv: Path | None = None
    if not args.skip_kanji:
        if not args.joyo_tsv.is_file():
            print(
                f"ERROR: Joyo Kanji TSV not found: {args.joyo_tsv} "
                "(pass --joyo-tsv data/joyo_kanji.tsv)",
                file=sys.stderr,
            )
            sys.exit(2)
        joyo_tsv = args.joyo_tsv

    args.out_dir.mkdir(parents=True, exist_ok=True)
    single_kanji, filtered_multi, pruned_vocab, stats = extract_kanji_and_vocab(
        args.sudachi_csv, extra_tsvs, args.max_per_reading, args.notcore_csv, joyo_tsv=joyo_tsv
    )

    klex_path = args.out_dir / "kanji_readings.klex"
    if not args.skip_kanji:
        write_kanji_readings_klex(klex_path, single_kanji, filtered_multi)
    trie_path = args.out_dir / "vocab_trie.klex"
    trie_stats = {}
    if not args.skip_vocab:
        trie_stats = write_vocab_trie_klex(trie_path, pruned_vocab)

    summary = {
        **stats,
        **trie_stats,
        "kanji_readings_bytes": klex_path.stat().st_size if klex_path.is_file() else 0,
        "vocab_trie_bytes": trie_path.stat().st_size if trie_path.is_file() else 0,
    }
    (args.out_dir / "lexicon_manifest.json").write_text(
        json.dumps(summary, indent=2, ensure_ascii=False) + "\n", encoding="utf-8"
    )
    print(json.dumps(summary, indent=2, ensure_ascii=False))


if __name__ == "__main__":
    main()
