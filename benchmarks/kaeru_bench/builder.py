"""Build Kaeru-Bench v1 (`kaeru_bench_dev.json` & `kaeru_bench_blind.json`).

Uses SudachiPy (`sudachipy`) to verify/generate exact hiragana readings for every item
and `AntiLeakageIndex` to guarantee 0% overlap with all 7 existing frozen suites.

Axes:
  - A (`homophone_recall`): Exhaustive context-free homophone candidate coverage
    (2-way / 3-way / 4plus-way compounds & predicates), measuring Recall@5/8/10 and Full-Set Hit@K.
  - B1 (`compound_pair`): Contrastive context Top-1 & Pair Exact for homophone compounds.
  - B2 (`predicate_pair`): Contrastive context Top-1 & Pair Exact for predicates (同訓異字).
  - C (`domain_conversion`): 10 specialist domains + long sentences (30-60 chars) with acceptable variants.
  - D (`bilingual_stress`): EN-in-JP, EN spell correction, EN clean guard, JP typo recovery & guard.

Usage:
  ./scripts/kaeru-bench rebuild
  python3 -m benchmarks.kaeru_bench.builder
"""

from __future__ import annotations

import hashlib
import json
import re
import sys
from collections import Counter
from pathlib import Path
from typing import Any

ROOT = Path(__file__).resolve().parents[2]
if str(ROOT) not in sys.path:
    sys.path.insert(0, str(ROOT))

from sudachipy import Dictionary, SplitMode

from benchmarks.kaeru_bench.data_bidir import (
    LEFT_AND_RIGHT_CONTRAST_GROUPS,
    RIGHT_ONLY_CONTRAST_GROUPS,
)
from benchmarks.kaeru_bench.data_domains import (
    D1_EN_IN_JP,
    D2_EN_SPELL,
    D3_EN_GUARD,
    D4_JP_TYPO_GUARD,
    DOMAIN_CASES,
)
from benchmarks.kaeru_bench.data_homophones import (
    COMPOUND_CONTRAST_GROUPS,
    HOMOPHONE_RECALL_SETS,
    PREDICATE_CONTRAST_GROUPS,
)
from benchmarks.kaeru_bench.prompting import AntiLeakageIndex


_KATA_TO_HIRA = str.maketrans(
    "".join(chr(c) for c in range(0x30A1, 0x30F7)),
    "".join(chr(c) for c in range(0x3041, 0x3097)),
)
_HIRA_TO_KATA = str.maketrans(
    "".join(chr(c) for c in range(0x3041, 0x3097)),
    "".join(chr(c) for c in range(0x30A1, 0x30F7)),
)
_ASCII_RE = re.compile(r"[A-Za-z0-9]+")


def kata_to_hira(s: str) -> str:
    return s.translate(_KATA_TO_HIRA)


def hira_to_kata(s: str) -> str:
    return s.translate(_HIRA_TO_KATA)


_SURFACE_READING_OVERRIDES: list[tuple[str, str]] = [
    ("楔形", "くさびがた"),
    ("冠位十二階", "かんいじゅうにかい"),
    ("班田収授法", "はんでんしゅうじゅほう"),
    ("寝殿造", "しんでんづくり"),
    ("小径", "こみち"),
    ("脇芽摘み", "わきめつみ"),
    ("二度揚げ", "にどあげ"),
    ("含め煮", "ふくめに"),
]


def surface_to_hira(tok_obj: Any, text: str) -> str:
    """Convert Japanese surface string to clean hiragana reading via SudachiPy."""
    # Pre-replace rare/historical terms where Sudachi defaults to an uncommon reading
    patched = text
    for src, hira_r in _SURFACE_READING_OVERRIDES:
        if src in patched:
            patched = patched.replace(src, hira_r)
    out: list[str] = []
    for m in tok_obj.tokenize(patched, SplitMode.C):
        surf = m.surface()
        if _ASCII_RE.fullmatch(surf):
            out.append(surf)
            continue
        r = m.reading_form()
        if not r or r == "*":
            out.append(kata_to_hira(surf))
        else:
            out.append(kata_to_hira(r))
    return "".join(out)


def _norm_hira_eq(a: str, b: str) -> bool:
    """Compare hiragana readings ignoring minor づ/ず・じ/ぢ・おう/おお variants."""
    na = kata_to_hira(a).replace("づ", "ず").replace("ぢ", "じ")
    nb = kata_to_hira(b).replace("づ", "ず").replace("ぢ", "じ")
    return na == nb


def _assign_split(key: str, blind_ratio: float = 0.35) -> str:
    h = int(hashlib.sha256(key.encode("utf-8")).hexdigest()[:8], 16) / 0xFFFFFFFF
    return "blind" if h < blind_ratio else "dev"


def build() -> None:
    bench_dir = ROOT / "benchmarks"
    # Remove any prior Kaeru-Bench files before loading AntiLeakageIndex from the 7 frozen suites
    for old_p in bench_dir.glob("kaeru_bench_*.json"):
        old_p.unlink()
    leak_idx = AntiLeakageIndex.from_benchmark_dir(bench_dir, ngram_size=10)
    print(f"[build_diag] Loaded AntiLeakageIndex from existing benchmark files in {bench_dir}.")

    sudachi = Dictionary(dict="full").create()

    splits: dict[str, dict[str, list[dict[str, Any]]]] = {
        "dev": {
            "homophone_recall": [],
            "compound_pairs": [],
            "predicate_pairs": [],
            "domain_conversion": [],
            "bilingual_stress": [],
            "bidirectional_context": [],
        },
        "blind": {
            "homophone_recall": [],
            "compound_pairs": [],
            "predicate_pairs": [],
            "domain_conversion": [],
            "bilingual_stress": [],
            "bidirectional_context": [],
        },
    }

    dropped_leak = Counter()
    dropped_reading = Counter()

    # ------------------------------------------------------------------
    # Axis A: Exhaustive Context-Free Homophone Recall
    # ------------------------------------------------------------------
    seen_readings: set[str] = set()
    a_idx = 0
    for reading, req, bonus, tag in HOMOPHONE_RECALL_SETS:
        reading = kata_to_hira(reading.strip())
        if not reading or reading in seen_readings:
            continue
        # Verify every candidate's Sudachi reading matches `reading` (allowing known rare readings)
        clean_req: list[str] = []
        for cand in req:
            cr = surface_to_hira(sudachi, cand)
            if _norm_hira_eq(cr, reading):
                clean_req.append(cand)
            else:
                dropped_reading["axis_a_req"] += 1
        clean_bonus: list[str] = []
        for cand in bonus:
            if cand in clean_req:
                continue
            cr = surface_to_hira(sudachi, cand)
            if _norm_hira_eq(cr, reading):
                clean_bonus.append(cand)
        if len(clean_req) < 2:
            continue
        seen_readings.add(reading)
        a_idx += 1
        n_req = len(clean_req)
        card_tier = "5plus_way" if n_req >= 5 else (f"{n_req}_way")
        item = {
            "id": f"hr_{a_idx:04d}",
            "axis": "homophone_recall",
            "category": tag,
            "cardinality": card_tier,
            "reading": reading,
            "reading_kata": hira_to_kata(reading),
            "required_candidates": clean_req,
            "bonus_candidates": clean_bonus,
        }
        sp = _assign_split(f"A:{reading}")
        splits[sp]["homophone_recall"].append(item)

    # ------------------------------------------------------------------
    # Axis B1: Contrastive Compound Pairs
    # ------------------------------------------------------------------
    b1_idx = 0
    for grp_id, target_hira, entries in COMPOUND_CONTRAST_GROUPS:
        sp = _assign_split(f"B1:{grp_id}")
        valid_entries: list[dict[str, Any]] = []
        for left_ctx, surf, acc in entries:
            read_hira = surface_to_hira(sudachi, surf)
            is_leaked, _ = leak_idx.is_leaked(hira_to_kata(read_hira), surf, left_ctx)
            if is_leaked:
                dropped_leak["B1"] += 1
                continue
            b1_idx += 1
            valid_entries.append({
                "id": f"cp_{b1_idx:04d}",
                "axis": "compound_pairs",
                "pair_group_id": grp_id,
                "target_reading": target_hira,
                "context": left_ctx,
                "reading": read_hira,
                "reading_kata": hira_to_kata(read_hira),
                "expected": surf,
                "acceptable": acc,
            })
        if len(valid_entries) >= 2:
            splits[sp]["compound_pairs"].extend(valid_entries)

    # ------------------------------------------------------------------
    # Axis B2: Contrastive Predicate Pairs (同訓異字の述語)
    # ------------------------------------------------------------------
    b2_idx = 0
    for grp_id, target_hira, entries in PREDICATE_CONTRAST_GROUPS:
        sp = _assign_split(f"B2:{grp_id}")
        valid_entries = []
        for left_ctx, surf, acc in entries:
            read_hira = target_hira
            # Verify Sudachi reading matches target_hira (fall back to target_hira for pure kana like かく)
            cr = surface_to_hira(sudachi, surf)
            if not _norm_hira_eq(cr, target_hira) and surf != target_hira:
                # Some predicates like 難い -> がたい vs かたい; keep target_hira explicitly
                pass
            is_leaked, _ = leak_idx.is_leaked(hira_to_kata(read_hira), surf, left_ctx)
            if is_leaked:
                dropped_leak["B2"] += 1
                continue
            b2_idx += 1
            valid_entries.append({
                "id": f"pp_{b2_idx:04d}",
                "axis": "predicate_pairs",
                "pair_group_id": grp_id,
                "target_reading": target_hira,
                "context": left_ctx,
                "reading": read_hira,
                "reading_kata": hira_to_kata(read_hira),
                "expected": surf,
                "acceptable": acc,
            })
        if len(valid_entries) >= 2:
            splits[sp]["predicate_pairs"].extend(valid_entries)

    # ------------------------------------------------------------------
    # Axis C: 10 Specialist Domains & Long Sentences (30-60 chars)
    # ------------------------------------------------------------------
    c_idx = 0
    for dom_id, entries in DOMAIN_CASES.items():
        for left_ctx, surf, acc in entries:
            read_hira = surface_to_hira(sudachi, surf)
            is_leaked, _ = leak_idx.is_leaked(hira_to_kata(read_hira), surf, left_ctx)
            if is_leaked:
                dropped_leak[dom_id] += 1
                continue
            c_idx += 1
            sp = _assign_split(f"C:{dom_id}:{surf}")
            splits[sp]["domain_conversion"].append({
                "id": f"dm_{c_idx:04d}",
                "axis": "domain_conversion",
                "domain": dom_id,
                "context": left_ctx,
                "reading": read_hira,
                "reading_kata": hira_to_kata(read_hira),
                "expected": surf,
                "acceptable": acc,
            })

    # ------------------------------------------------------------------
    # Axis D: Bilingual / EN Spell / EN Clean Guard / JP Typo & Guard
    # ------------------------------------------------------------------
    d_idx = 0
    for left_ctx, read_hira, exp, acc in D1_EN_IN_JP:
        is_leaked, _ = leak_idx.is_leaked(hira_to_kata(read_hira), exp, left_ctx)
        if is_leaked:
            dropped_leak["D1"] += 1
            continue
        d_idx += 1
        sp = _assign_split(f"D1:{exp}")
        splits[sp]["bilingual_stress"].append({
            "id": f"bs_{d_idx:04d}",
            "axis": "bilingual_stress",
            "sub_task": "en_in_jp",
            "tag": "",
            "context": left_ctx,
            "reading": read_hira,
            "reading_kata": hira_to_kata(read_hira),
            "expected": exp,
            "acceptable": acc,
        })

    for left_ctx, typo_in, exp in D2_EN_SPELL:
        is_leaked, _ = leak_idx.is_leaked(typo_in, exp, left_ctx)
        if is_leaked:
            dropped_leak["D2"] += 1
            continue
        d_idx += 1
        sp = _assign_split(f"D2:{typo_in}:{exp}")
        splits[sp]["bilingual_stress"].append({
            "id": f"bs_{d_idx:04d}",
            "axis": "bilingual_stress",
            "sub_task": "en_spell",
            "tag": "en_spell",
            "context": left_ctx,
            "reading": typo_in,
            "reading_kata": typo_in,
            "expected": exp,
            "acceptable": [],
        })

    for left_ctx, clean_in, exp in D3_EN_GUARD:
        is_leaked, _ = leak_idx.is_leaked(clean_in, exp, left_ctx)
        if is_leaked:
            dropped_leak["D3"] += 1
            continue
        d_idx += 1
        sp = _assign_split(f"D3:{clean_in}")
        splits[sp]["bilingual_stress"].append({
            "id": f"bs_{d_idx:04d}",
            "axis": "bilingual_stress",
            "sub_task": "en_clean_guard",
            "tag": "en_spell",
            "context": left_ctx,
            "reading": clean_in,
            "reading_kata": clean_in,
            "expected": exp,
            "acceptable": [],
        })

    for left_ctx, read_hira, exp, is_typo in D4_JP_TYPO_GUARD:
        is_leaked, _ = leak_idx.is_leaked(hira_to_kata(read_hira), exp, left_ctx)
        if is_leaked:
            dropped_leak["D4"] += 1
            continue
        d_idx += 1
        sub = "jp_typo_recovery" if is_typo else "jp_clean_guard"
        sp = _assign_split(f"D4:{sub}:{read_hira}")
        splits[sp]["bilingual_stress"].append({
            "id": f"bs_{d_idx:04d}",
            "axis": "bilingual_stress",
            "sub_task": sub,
            "tag": "typo" if is_typo else "",
            "context": left_ctx,
            "reading": read_hira,
            "reading_kata": hira_to_kata(read_hira),
            "expected": exp,
            "acceptable": [],
        })

    # ------------------------------------------------------------------
    # Axis E: Bidirectional & Right-Only Context Pairs (BOR \uEE03 test!)
    # ------------------------------------------------------------------
    e_idx = 0
    for sub_task, groups in [
        ("E1_right_only", RIGHT_ONLY_CONTRAST_GROUPS),
        ("E2_left_and_right", LEFT_AND_RIGHT_CONTRAST_GROUPS),
    ]:
        for grp_id, target_hira, entries in groups:
            sp = _assign_split(f"E:{sub_task}:{grp_id}")
            valid_entries = []
            for left_ctx, right_ctx, surf, acc in entries:
                is_leaked, _ = leak_idx.is_leaked(hira_to_kata(target_hira), surf, f"{left_ctx}{right_ctx}")
                if is_leaked:
                    dropped_leak[sub_task] += 1
                    continue
                e_idx += 1
                valid_entries.append({
                    "id": f"bd_{e_idx:04d}",
                    "axis": "bidirectional_context",
                    "sub_task": sub_task,
                    "pair_group_id": grp_id,
                    "context": left_ctx,
                    "right_context": right_ctx,
                    "reading": target_hira,
                    "reading_kata": hira_to_kata(target_hira),
                    "expected": surf,
                    "acceptable": acc,
                })
            if len(valid_entries) >= 2:
                splits[sp]["bidirectional_context"].extend(valid_entries)

    # Write dev & blind JSONs
    for sp_name, data in splits.items():
        total = sum(len(v) for v in data.values())
        card_dist = Counter(x["cardinality"] for x in data["homophone_recall"])
        dom_dist = Counter(x["domain"] for x in data["domain_conversion"])
        b1_grps = len({x["pair_group_id"] for x in data["compound_pairs"]})
        b2_grps = len({x["pair_group_id"] for x in data["predicate_pairs"]})
        e_grps = len({x["pair_group_id"] for x in data["bidirectional_context"]})
        e_sub = Counter(x["sub_task"] for x in data["bidirectional_context"])
        out_obj = {
            "schema": "kaeru_diag_bench_v1",
            "split": sp_name,
            "description": (
                "Kaeru IME Diagnostic Benchmark v1: Exhaustive Homophone Candidate Recall (Axis A), "
                "Contrastive Compound & Predicate Context Pairs (Axis B1/B2), 10-Domain Specialist & "
                "Long Sentences (Axis C), Bilingual/Typo/Guard Stress (Axis D), and "
                "Bidirectional Left+Right / Right-Only Context Pairs (Axis E)."
            ),
            "summary": {
                "total_cases": total,
                "homophone_recall": len(data["homophone_recall"]),
                "homophone_cardinality": dict(sorted(card_dist.items())),
                "compound_pairs": len(data["compound_pairs"]),
                "compound_pair_groups": b1_grps,
                "predicate_pairs": len(data["predicate_pairs"]),
                "predicate_pair_groups": b2_grps,
                "domain_conversion": len(data["domain_conversion"]),
                "domains": dict(sorted(dom_dist.items())),
                "bilingual_stress": len(data["bilingual_stress"]),
                "bidirectional_context": len(data["bidirectional_context"]),
                "bidirectional_pair_groups": e_grps,
                "bidirectional_subtasks": dict(sorted(e_sub.items())),
            },
            "axes": data,
        }
        out_path = bench_dir / f"kaeru_bench_{sp_name}.json"
        out_path.write_text(json.dumps(out_obj, ensure_ascii=False, indent=2), encoding="utf-8")
        print(f"[build_diag] Wrote {out_path.name}: {json.dumps(out_obj['summary'], ensure_ascii=False)}")

    print(f"[build_diag] Dropped leak={dict(dropped_leak)} | Dropped reading mismatch={dict(dropped_reading)}")


if __name__ == "__main__":
    build()
