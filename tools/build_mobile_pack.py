#!/usr/bin/env python3
"""Build a compact <= 48 MiB mobile asset pack for Kaeru IME (iOS Keyboard Extension / Android).

Inputs:
  - `--lexicon-dir`: directory containing `vocab_trie.klex` (KRUVOC01) and `kanji_readings.klex` (KRUKLX01)
  - `--model-dir`:   directory containing `explorer.k3` (KRUPH3SL) and `charlm.kclm` (KRCLM001)

Outputs into `--out-dir`:
  - `vocab_trie.klex`          (pruned KRUVOC01 trie preserving core grammar, homophones, and everyday vocab)
  - `kanji_readings.klex`      (full KRUKLX01 — 100% Joyo Kanji & single-kanji readings preserved)
  - `explorer.k3`              (Pure Rust v2 Stage-1 BiGRU)
  - `charlm.kclm`              (Pure Rust v2 Stage-2 Q8_32 Dual-Mode Transformer)
  - `mobile_pack_manifest.json` (exact byte sizes, SHA-256 hashes, pruning parameters, budget verification)

Why pruning `vocab_trie.klex` is safe on mobile:
  - Full desktop `vocab_trie.klex` (~103 MiB) carries hundreds of thousands of rare proper nouns
    and high-cost SudachiDict tail entries.
  - Pruning rare high-cost proper nouns and tail entries shrinks the entire uncompressed mobile pack
    (models + lexicons) to <= 48 MiB on disk while keeping read-only mmap lexicons at ~0 MiB dirty RAM.
"""
from __future__ import annotations

import argparse
import hashlib
import json
import shutil
import struct
import sys
import tempfile
import time
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parent.parent
if str(REPO_ROOT / "tools") not in sys.path:
    sys.path.insert(0, str(REPO_ROOT / "tools"))

from build_lexicon import write_vocab_trie_klex  # noqa: E402

DEFAULT_MAX_TOTAL_MIB = 48.0
CORE_GRAMMAR_POS = {4, 5, 6, 7}  # adj, adv/conj, particle, aux_verb
VERB_POS = 3
PROPER_NOUN_POS = 2

EXPECTED_MAGICS: dict[str, bytes] = {
    "kanji_readings.klex": b"KRUKLX01",
    "vocab_trie.klex": b"KRUVOC01",
    "explorer.k3": b"KRUPH3SL",
    "charlm.kclm": b"KRCLM001",
}


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def verify_magic(path: Path, expected: bytes) -> None:
    if not path.is_file():
        raise FileNotFoundError(f"required asset not found: {path}")
    with path.open("rb") as f:
        magic = f.read(len(expected))
    if magic != expected:
        raise ValueError(
            f"invalid magic in {path}: expected {expected!r}, got {magic!r}"
        )


def read_vocab_trie_klex(
    klex_path: Path,
) -> dict[str, list[tuple[str, int, int, int]]]:
    """Decode all `(reading -> [(surface, cost, pos_cat, flags), ...])` entries from KRUVOC01."""
    data = klex_path.read_bytes()
    if len(data) < 24 or data[:8] != b"KRUVOC01":
        raise ValueError(
            f"invalid vocab_trie.klex header in {klex_path}: "
            f"expected magic KRUVOC01, got {data[:8]!r} (size={len(data)} bytes)"
        )
    num_nodes, num_edges, num_entries, pool_len = struct.unpack_from("<IIII", data, 8)
    nodes_off = 24
    edges_off = nodes_off + num_nodes * 16
    entries_off = edges_off + num_edges * 8
    pool_off = entries_off + num_entries * 12
    expected_len = pool_off + pool_len
    if expected_len > len(data):
        raise ValueError(
            f"truncated KRUVOC01 file {klex_path}: expected >= {expected_len} bytes, got {len(data)}"
        )
    if num_nodes == 0:
        return {}

    pool = data[pool_off : pool_off + pool_len]

    # Parse nodes/edges/entries lazily via explicit iterative DFS to avoid Python recursion limits.
    out: dict[str, list[tuple[str, int, int, int]]] = {}
    stack: list[tuple[int, str]] = [(0, "")]
    visited = bytearray(num_nodes)

    while stack:
        node_idx, reading = stack.pop()
        if node_idx >= num_nodes:
            raise ValueError(f"node index {node_idx} out of range (num_nodes={num_nodes})")
        if visited[node_idx]:
            raise ValueError(f"cycle detected in KRUVOC01 trie at node {node_idx}")
        visited[node_idx] = 1

        edge_start, edge_count, entry_count, entry_start, _best_cost = struct.unpack_from(
            "<IHHIi", data, nodes_off + node_idx * 16
        )
        if edge_start + edge_count > num_edges:
            raise ValueError(
                f"edge slice [{edge_start}..{edge_start + edge_count}] out of bounds (num_edges={num_edges})"
            )
        if entry_start + entry_count > num_entries:
            raise ValueError(
                f"entry slice [{entry_start}..{entry_start + entry_count}] out of bounds (num_entries={num_entries})"
            )

        if entry_count > 0 and reading:
            items: list[tuple[str, int, int, int]] = []
            for j in range(entry_count):
                soff, sln, cost, pcat, flags, _pad = struct.unpack_from(
                    "<IHhBBH", data, entries_off + (entry_start + j) * 12
                )
                if soff + sln > pool_len:
                    raise ValueError(
                        f"pool slice [{soff}..{soff + sln}] out of bounds (pool_len={pool_len})"
                    )
                surf = pool[soff : soff + sln].decode("utf-8")
                items.append((surf, cost, pcat, flags))
            out[reading] = items

        # Push children in reverse so popped order stays sorted.
        for j in range(edge_count - 1, -1, -1):
            cp, child_idx = struct.unpack_from("<II", data, edges_off + (edge_start + j) * 8)
            if cp > 0x10FFFF or (0xD800 <= cp <= 0xDFFF):
                raise ValueError(f"invalid edge codepoint 0x{cp:X} at node {node_idx}")
            stack.append((child_idx, reading + chr(cp)))

    return out


def prune_vocab_entries(
    vocab: dict[str, list[tuple[str, int, int, int]]],
    max_cost: int,
    proper_noun_max_cost: int,
    max_per_reading: int,
    verb_max_cost: int = 24000,
    short_reading_max_per_reading: int = 12,
    max_reading_len: int = 10,
) -> dict[str, list[tuple[str, int, int, int]]]:
    """Prune rare/tail entries while protecting core grammar, conjugated verbs, and short homophones."""
    pruned: dict[str, list[tuple[str, int, int, int]]] = {}
    for reading, items in vocab.items():
        rlen = len(reading)
        if rlen == 0 or rlen > max_reading_len:
            continue
        cap = short_reading_max_per_reading if rlen <= 3 else max_per_reading
        kept: list[tuple[str, int, int, int]] = []
        for surf, cost, pcat, flags in items:
            if pcat in CORE_GRAMMAR_POS:
                # Always protect Japanese grammar glue (particles, aux verbs, adjs, adverbs)
                cutoff = 32767
            elif pcat == VERB_POS:
                # SudachiDict assigns everyday conjugated verbs higher base costs (12k-24k)
                cutoff = verb_max_cost
            elif pcat == PROPER_NOUN_POS:
                cutoff = proper_noun_max_cost
            elif rlen <= 2:
                # Protect everyday 1-2 kana homophones
                cutoff = max(max_cost + 1200, 12500)
            else:
                cutoff = max_cost
            if cost <= cutoff:
                kept.append((surf, cost, pcat, flags))
        if kept:
            kept.sort(key=lambda x: (x[1], x[0]))
            pruned[reading] = kept[:cap]
    return pruned


def build_mobile_pack(
    lexicon_dir: Path,
    model_dir: Path,
    out_dir: Path,
    max_total_mib: float = DEFAULT_MAX_TOTAL_MIB,
    initial_max_cost: int = 11500,
    initial_verb_max_cost: int = 24000,
    initial_proper_max_cost: int = 4500,
    max_per_reading: int = 8,
) -> dict:
    """Build and verify a <= `max_total_mib` mobile asset pack in `out_dir`."""
    t0 = time.time()
    max_total_bytes = int(max_total_mib * 1024 * 1024)

    kanji_src = lexicon_dir / "kanji_readings.klex"
    vocab_src = lexicon_dir / "vocab_trie.klex"
    explorer_src = model_dir / "explorer.k3"
    charlm_src = model_dir / "charlm.kclm"

    for path, name in [
        (kanji_src, "kanji_readings.klex"),
        (vocab_src, "vocab_trie.klex"),
        (explorer_src, "explorer.k3"),
        (charlm_src, "charlm.kclm"),
    ]:
        verify_magic(path, EXPECTED_MAGICS[name])

    fixed_bytes = (
        kanji_src.stat().st_size
        + explorer_src.stat().st_size
        + charlm_src.stat().st_size
    )
    vocab_budget = max_total_bytes - fixed_bytes
    if vocab_budget <= 0:
        raise ValueError(
            f"fixed mobile assets already exceed budget: "
            f"fixed={fixed_bytes} bytes ({fixed_bytes / (1024 * 1024):.2f} MiB) > "
            f"budget={max_total_bytes} bytes ({max_total_mib:.2f} MiB). "
            "Reduce model/kanji_readings size or raise --max-total-mib."
        )

    full_vocab = read_vocab_trie_klex(vocab_src)
    full_readings = len(full_vocab)
    full_entries = sum(len(v) for v in full_vocab.values())

    # Try progressively tighter cost cutoffs (never loosening caller-provided initial overrides)
    # in a staging directory so failed builds never leave partial/over-budget files in `out_dir`.
    raw_schedules = [
        (initial_max_cost, initial_verb_max_cost, initial_proper_max_cost, max_per_reading, 12, 10),
        (10500, 20000, 4200, max_per_reading, 12, 10),
        (9500, 16000, 3800, 8, 10, 10),
        (8200, 13000, 3200, 6, 10, 9),
        (6800, 10500, 2600, 6, 8, 8),
        (5400, 9000, 2000, 6, 8, 8),
    ]
    schedules = [
        (
            min(initial_max_cost, mc),
            min(initial_verb_max_cost, vmc),
            min(initial_proper_max_cost, pmc),
            min(max_per_reading, mpr),
            smpr,
            rlen,
        )
        for mc, vmc, pmc, mpr, smpr, rlen in raw_schedules
    ]

    chosen_params = None
    trie_stats = None
    pruned_readings = 0
    pruned_entries = 0

    with tempfile.TemporaryDirectory(prefix="kaeru-mobile-pack-stage-") as stage_raw:
        stage_dir = Path(stage_raw)
        vocab_stage = stage_dir / "vocab_trie.klex"

        for mc, vmc, pmc, mpr, smpr, rlen in schedules:
            pruned = prune_vocab_entries(
                full_vocab,
                max_cost=mc,
                verb_max_cost=vmc,
                proper_noun_max_cost=pmc,
                max_per_reading=mpr,
                short_reading_max_per_reading=smpr,
                max_reading_len=rlen,
            )
            stats = write_vocab_trie_klex(vocab_stage, pruned)
            v_bytes = vocab_stage.stat().st_size
            chosen_params = {
                "max_cost": mc,
                "verb_max_cost": vmc,
                "proper_noun_max_cost": pmc,
                "max_per_reading": mpr,
                "short_reading_max_per_reading": smpr,
                "max_reading_len": rlen,
            }
            trie_stats = stats
            pruned_readings = len(pruned)
            pruned_entries = sum(len(v) for v in pruned.values())
            if v_bytes <= vocab_budget:
                break
        else:
            v_bytes = vocab_stage.stat().st_size
            raise ValueError(
                f"pruned vocab_trie.klex ({v_bytes} bytes) still exceeds remaining mobile budget "
                f"({vocab_budget} bytes; total={(fixed_bytes + v_bytes) / (1024 * 1024):.2f} MiB > {max_total_mib:.2f} MiB)"
            )

        out_dir.mkdir(parents=True, exist_ok=True)
        for src, dst_name in [
            (kanji_src, "kanji_readings.klex"),
            (explorer_src, "explorer.k3"),
            (charlm_src, "charlm.kclm"),
        ]:
            shutil.copy2(src, out_dir / dst_name)
        vocab_dst = out_dir / "vocab_trie.klex"
        shutil.copy2(vocab_stage, vocab_dst)

    files_info = {}
    total_bytes = 0
    for name in ("vocab_trie.klex", "kanji_readings.klex", "explorer.k3", "charlm.kclm"):
        p = out_dir / name
        sz = p.stat().st_size
        total_bytes += sz
        files_info[name] = {
            "bytes": sz,
            "mib": round(sz / (1024 * 1024), 3),
            "sha256": sha256_file(p),
        }

    manifest = {
        "schema": "kaeru-mobile-pack-v1",
        "budget_mib": max_total_mib,
        "total_bytes": total_bytes,
        "total_mib": round(total_bytes / (1024 * 1024), 3),
        "within_budget": total_bytes <= max_total_bytes,
        "source_vocab": {
            "bytes": vocab_src.stat().st_size,
            "readings": full_readings,
            "entries": full_entries,
        },
        "pruned_vocab": {
            "bytes": vocab_dst.stat().st_size,
            "readings": pruned_readings,
            "entries": pruned_entries,
            **(trie_stats or {}),
        },
        "pruning_params": chosen_params,
        "files": files_info,
        "elapsed_seconds": round(time.time() - t0, 2),
    }
    (out_dir / "mobile_pack_manifest.json").write_text(
        json.dumps(manifest, indent=2, ensure_ascii=False) + "\n",
        encoding="utf-8",
    )
    return manifest


def main() -> None:
    ap = argparse.ArgumentParser(
        description="Build a <= 48 MiB Kaeru IME mobile asset pack (lexicons + Pure Rust v2 models)."
    )
    ap.add_argument("--lexicon-dir", type=Path, required=True)
    ap.add_argument("--model-dir", type=Path, required=True)
    ap.add_argument("--out-dir", type=Path, required=True)
    ap.add_argument("--max-total-mib", type=float, default=DEFAULT_MAX_TOTAL_MIB)
    ap.add_argument("--max-cost", type=int, default=11500)
    ap.add_argument("--verb-max-cost", type=int, default=24000)
    ap.add_argument("--proper-max-cost", type=int, default=4500)
    ap.add_argument("--max-per-reading", type=int, default=8)
    args = ap.parse_args()

    try:
        manifest = build_mobile_pack(
            lexicon_dir=args.lexicon_dir,
            model_dir=args.model_dir,
            out_dir=args.out_dir,
            max_total_mib=args.max_total_mib,
            initial_max_cost=args.max_cost,
            initial_verb_max_cost=args.verb_max_cost,
            initial_proper_max_cost=args.proper_max_cost,
            max_per_reading=args.max_per_reading,
        )
    except (OSError, ValueError) as exc:
        print(f"ERROR: failed to build mobile pack: {exc}", file=sys.stderr)
        sys.exit(1)

    print(json.dumps(manifest, indent=2, ensure_ascii=False))


if __name__ == "__main__":
    main()
