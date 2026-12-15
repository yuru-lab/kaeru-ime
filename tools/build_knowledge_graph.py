#!/usr/bin/env python3
"""Build `knowledge.kgraph` (KRUGPH01): Pure-Rust Zero-Copy mmap Micro-GraphRAG for Kaeru IME.

100% Clean Permissive Stack:
  - Corpus: ODC-By 1.0 FineWeb-2 (`jpn_Jpan/train/000_00000.parquet`), strictly anti-leakage filtered
    against ALL frozen benchmarks (`ajimee_bench_v1.json`, `suite_extended.json`, `candidate_ranking_cases.json`, `suite_bilingual.json`).
  - Analyzer: Apache-2.0 SudachiPy (`SplitMode.C`) + adjacent noun/proper-noun compound merging.

Memory-Safe 2-Pass Design (<800 MiB RAM, GPU-free so it runs safely alongside GPU training):
  Pass 1: Stream N docs, discover top `max_nodes` salient entities (atomic nouns + real compounds) & readings.
  Pass 2: Re-stream N docs, accumulate compact uint64 co-occurrence pairs within 2-sentence windows,
          compute PPMI * log-freq edge weights, keep top `max_deg` neighbors per node, and write `KRUGPH01`.
"""
from __future__ import annotations

import argparse
import gc
import json
import math
import os
import random
import re
import struct
import sys
import time
from collections import Counter, defaultdict
from pathlib import Path

import pyarrow.parquet as pq
import sudachipy

ROOT = Path(__file__).resolve().parents[1]
FINEWEB_TRAIN = ROOT / ".experiments/v2-data/fineweb2/data/jpn_Jpan/train/000_00000.parquet"
FINEWEB_EDU_JP_DIR = ROOT / ".experiments/v2-data/fineweb2_edu_jp/sample_10BT"
EVAL_FILES = [
    ROOT / "benchmarks/ajimee_bench_v1.json",
    ROOT / "benchmarks/suite_extended.json",
    ROOT / "benchmarks/candidate_ranking_cases.json",
    ROOT / "benchmarks/suite_bilingual.json",
]

URL_RE = re.compile(r"https?://|www\.|@[A-Za-z0-9_]+")
SENT_SPLIT_RE = re.compile(r"(?<=[。！？\n])")
KANJI_RE = re.compile(r"[\u4E00-\u9FFF]")
KATA_RE = re.compile(r"[\u30A1-\u30F6]")
HIRA_RE = re.compile(r"[\u3041-\u3096]")
BAD_CHARS_RE = re.compile(r"[\x00-\x08\x0b-\x1f\uFFFD■◆●★☆▼▲▽△※【】\[\]<>|{}]")


def kata_to_hira(s: str) -> str:
    return "".join(chr(ord(c) - 0x60) if 0x30A1 <= ord(c) <= 0x30F6 else c for c in s)


def extract_clean_sentences(doc: str) -> list[str]:
    out: list[str] = []
    for raw in SENT_SPLIT_RE.split(doc):
        s = raw.strip()
        if not (8 <= len(s) <= 120):
            continue
        if URL_RE.search(s) or BAD_CHARS_RE.search(s):
            continue
        if not HIRA_RE.search(s) or not (KANJI_RE.search(s) or KATA_RE.search(s)):
            continue
        jp_cnt = sum(
            1
            for c in s
            if ("\u3040" <= c <= "\u30FF")
            or ("\u4E00" <= c <= "\u9FFF")
            or c in "、。！？「」（）・ー0123456789０１２３４５６７８９"
        )
        if jp_cnt / len(s) < 0.80:
            continue
        out.append(s)
    return out


def load_v7_eval_blocklist() -> tuple[set[str], set[str]]:
    exact: set[str] = set()
    grams: set[str] = set()

    def add_text(s: str) -> None:
        s = s.strip()
        if not s:
            return
        exact.add(s)
        if len(s) >= 10:
            for i in range(0, len(s) - 9, 3):
                grams.add(s[i : i + 10])

    for p in EVAL_FILES:
        if not p.is_file():
            continue
        data = json.loads(p.read_text(encoding="utf-8"))
        if isinstance(data, list):
            for row in data:
                if isinstance(row, dict):
                    for k in ("expected_output", "expected", "preferred_variants"):
                        v = row.get(k)
                        if isinstance(v, list):
                            for x in v:
                                if isinstance(x, str):
                                    add_text(x)
                    for k in ("primary_gold", "gold", "context_text", "before"):
                        v = row.get(k)
                        if isinstance(v, str):
                            add_text(v)
        elif isinstance(data, dict):
            for vals in data.values():
                if isinstance(vals, list):
                    for row in vals:
                        if isinstance(row, dict):
                            for k in ("expected", "expected_any"):
                                v = row.get(k)
                                if isinstance(v, list):
                                    for x in v:
                                        if isinstance(x, str):
                                            add_text(x)
                            if isinstance(row.get("context"), str):
                                add_text(row["context"])
    return exact, grams


def is_leaked(text: str, exact: set[str], grams: set[str]) -> bool:
    if text in exact:
        return True
    if len(text) >= 10:
        for i in range(0, len(text) - 9, 3):
            if text[i : i + 10] in grams:
                return True
    return False


import glob  # noqa: E402

# High-value 1-char Kanji homophones to preserve as graph nodes
SINGLE_KANJI_KEEP = set(
    "橋箸端雨飴雲亀仲中席咳木気目芽歯葉絵柄巣酢詩死胃意池息川山海空星花鳥魚犬猫馬牛"
    "車駅道城寺社塔門島村町市県国都京本紙筆墨剣刀銃弓矢船港飛行機銀金銅鉄石土砂火水風雪"
)

STOP_SURFACES = {
    "こと", "もの", "ため", "よう", "ところ", "とき", "ひと", "これ", "それ", "あれ",
    "ここ", "そこ", "どこ", "いつ", "なに", "なん", "すべて", "ほか", "ほう", "わけ",
    "もの", "こと", "さん", "ちゃん", "くん", "など", "まで", "から", "より", "ほど",
    "場合", "必要", "可能", "方法", "理由", "結果", "状態", "問題", "時間",
    "日本", "世界", "現在", "今回", "昨年", "今年", "来年", "毎日", "最近", "当時",
    "自分", "相手", "人間", "会社", "仕事", "生活", "情報", "利用", "使用", "確認",
    "対応", "実施", "作成", "設定", "変更", "追加", "削除", "表示", "入力", "出力",
}

VALID_READING_RE = re.compile(r"^[\u3041-\u3096ー]+$")
ASCII_TECH_RE = re.compile(r"^[A-Za-z][A-Za-z0-9_+.#-]{1,15}$")


def is_salient_surface(surf: str, pos0: str, pos1: str) -> bool:
    if not surf or surf in STOP_SURFACES:
        return False
    n = len(surf)
    if n == 1:
        return surf in SINGLE_KANJI_KEEP
    if not (2 <= n <= 14):
        return False
    if ASCII_TECH_RE.match(surf):
        return pos0 == "名詞"
    if not (KANJI_RE.search(surf) or KATA_RE.search(surf)):
        return False
    if pos0 == "名詞" and pos1 in ("普通名詞", "固有名詞"):
        return True
    return False


def extract_entities_from_sentence(stok, sent: str) -> list[tuple[str, str, int]]:
    """Extract `(surface, hiragana_reading, flags)` including merged noun/proper-noun compounds!"""
    ms = list(stok.tokenize(sent))
    out: list[tuple[str, str, int]] = []
    n = len(ms)

    def clean_reading(m) -> str | None:
        s = m.surface()
        if ASCII_TECH_RE.match(s):
            return s.lower()
        rf = m.reading_form()
        if not rf or rf == "*":
            if KANJI_RE.search(s):
                return None
            rf = s
        h = kata_to_hira(rf)
        if not h or not VALID_READING_RE.match(h):
            return None
        return h

    # 1. Atomic salient nouns & proper nouns
    tok_info: list[tuple[str, str, str, str | None]] = []
    for m in ms:
        pos = m.part_of_speech()
        p0 = pos[0] if len(pos) > 0 else ""
        p1 = pos[1] if len(pos) > 1 else ""
        surf = m.surface()
        rd = clean_reading(m)
        tok_info.append((surf, p0, p1, rd))
        if rd and is_salient_surface(surf, p0, p1):
            flags = (1 if p1 == "固有名詞" else 0) | (2 if KANJI_RE.search(surf) else 0)
            out.append((surf, rd, flags))

    # 2. Adjacent compound merging: (接頭辞? + 名詞 + (名詞|接尾辞){1..2})
    #    Directly captures `棟方志功`, `骨董品`, `直交座標`, `不逮捕特権`, `首席補佐官`, `水平安定板`!
    i = 0
    while i < n:
        s0, p0, p1, r0 = tok_info[i]
        if r0 is None or not ((p0 == "名詞" and p1 in ("普通名詞", "固有名詞")) or (p0 == "接頭辞" and len(s0) == 1)):
            i += 1
            continue
        # Try 2-token and 3-token noun/affix compounds
        comb_s = s0
        comb_r = r0
        is_prop = p1 == "固有名詞"
        for step in (1, 2):
            j = i + step
            if j >= n:
                break
            sj, pj0, pj1, rj = tok_info[j]
            if rj is None:
                break
            ok_next = (pj0 == "名詞" and pj1 in ("普通名詞", "固有名詞")) or (
                pj0 == "接尾辞" and pj1 == "名詞的" and len(sj) <= 2
            )
            if not ok_next:
                break
            comb_s += sj
            comb_r += rj
            if pj1 == "固有名詞":
                is_prop = True
            if 3 <= len(comb_s) <= 10 and 3 <= len(comb_r) <= 14 and comb_s not in STOP_SURFACES:
                if KANJI_RE.search(comb_s) or KATA_RE.search(comb_s):
                    flags = 1 | (2 if KANJI_RE.search(comb_s) else 0)
                    if is_prop:
                        flags |= 4
                    out.append((comb_s, comb_r, flags))
        i += 1

    # Deduplicate preserving order within sentence
    seen: set[str] = set()
    uniq: list[tuple[str, str, int]] = []
    for item in out:
        if item[0] not in seen:
            seen.add(item[0])
            uniq.append(item)
    return uniq


def iter_clean_docs(
    edu_rgs: list[tuple[Path, int]],
    pf_fw: pq.ParquetFile,
    fw_rg_ids: list[int],
    max_docs: int,
):
    edu_target = int(max_docs * 0.70) if edu_rgs else 0
    yielded = 0
    for fpath, rg_id in edu_rgs:
        if yielded >= edu_target:
            break
        tbl = pq.ParquetFile(fpath).read_row_group(rg_id, columns=["text"])
        for t in tbl["text"].to_pylist():
            if yielded >= edu_target:
                break
            if not t or len(t) < 40:
                continue
            yielded += 1
            yield t
    for rg_id in fw_rg_ids:
        if yielded >= max_docs:
            return
        tbl = pf_fw.read_row_group(rg_id, columns=["text", "language_score"])
        texts = tbl["text"].to_pylist()
        scores = tbl["language_score"].to_pylist()
        for t, sc in zip(texts, scores):
            if yielded >= max_docs:
                return
            if not t or (sc is not None and sc < 0.96):
                continue
            yielded += 1
            yield t


def load_curated_entity_tsv(
    paths: list[Path],
    exact_blk: set[str],
) -> tuple[dict[str, list[str]], list[tuple[str, str]], set[str]]:
    """Load curated grouped TSV (`reading\\tsurface\\tcategory\\thub1,hub2`).

    Returns:
      - `surf_readings`: surface -> list of readings (deduplicated)
      - `curated_edges`: list of `(u_surface, v_surface)` pairs to boost in the graph
      - `curated_nodes`: set of all curated entity & hub surfaces
    """
    surf_readings: dict[str, list[str]] = defaultdict(list)
    curated_edges: list[tuple[str, str]] = []
    curated_nodes: set[str] = set()
    for p in paths:
        if not p.is_file():
            continue
        for raw in p.read_text(encoding="utf-8").splitlines():
            line = raw.strip()
            if not line or line.startswith("#"):
                continue
            parts = line.split("\t")
            if len(parts) < 2:
                continue
            rd = kata_to_hira(parts[0].strip())
            surf = parts[1].strip()
            if not rd or not surf:
                continue
            if surf in exact_blk:
                continue
            curated_nodes.add(surf)
            if rd not in surf_readings[surf]:
                surf_readings[surf].append(rd)
            if len(parts) >= 4 and parts[3].strip():
                hubs = [h.strip() for h in parts[3].split(",") if h.strip() and h.strip() not in exact_blk]
                for h in hubs:
                    curated_nodes.add(h)
                    if h != surf:
                        curated_edges.append((surf, h))
                # Connect co-listed hubs lightly too (e.g. ドジャース <-> MLB <-> 野球)
                for i in range(len(hubs)):
                    for j in range(i + 1, len(hubs)):
                        if hubs[i] != hubs[j]:
                            curated_edges.append((hubs[i], hubs[j]))
    return surf_readings, curated_edges, curated_nodes


def write_krugph01(
    out_path: Path,
    nodes: list[tuple[str, str, int, int]],  # (surface, reading, count, flags) sorted by surface UTF-8
    adj: list[list[tuple[int, int]]],  # per-node [(neighbor_id, weight_u16)] sorted by neighbor_id
    extra_readings: dict[str, list[str]] | None = None,
) -> dict:
    pool = bytearray()
    pool_map: dict[str, tuple[int, int]] = {}

    def intern(s: str) -> tuple[int, int]:
        if s in pool_map:
            return pool_map[s]
        b = s.encode("utf-8")
        off = len(pool)
        pool.extend(b)
        val = (off, len(b))
        pool_map[s] = val
        return val

    num_nodes = len(nodes)
    node_buf = bytearray()
    edge_buf = bytearray()
    edge_cursor = 0

    # Reading -> list of (count, node_id)
    read_to_nodes: dict[str, list[tuple[int, int]]] = defaultdict(list)

    for nid, (surf, rd, cnt, flags) in enumerate(nodes):
        soff, slen = intern(surf)
        df_log = min(65535, int(round(100.0 * math.log2(1.0 + cnt))))
        nbrs = adj[nid]
        node_buf.extend(struct.pack("<IHH IHH", soff, slen, df_log, edge_cursor, len(nbrs), flags))
        for nb_id, w in nbrs:
            edge_buf.extend(struct.pack("<IH", nb_id, w))
        edge_cursor += len(nbrs)
        if rd:
            read_to_nodes[rd].append((cnt, nid))
        if extra_readings and surf in extra_readings:
            for erd in extra_readings[surf]:
                if erd and erd != rd:
                    read_to_nodes[erd].append((cnt, nid))

    # Build sorted Reading Index (sorted by UTF-8 bytes of reading for Rust binary search!)
    sorted_readings = sorted(read_to_nodes.keys(), key=lambda s: s.encode("utf-8"))
    read_idx_buf = bytearray()
    posting_buf = bytearray()
    post_cursor = 0
    for rd in sorted_readings:
        roff, rlen = intern(rd)
        items = read_to_nodes[rd]
        items.sort(key=lambda x: -x[0])
        items = items[:24]  # cap postings per reading
        read_idx_buf.extend(struct.pack("<IHHI", roff, rlen, len(items), post_cursor))
        for _, nid in items:
            posting_buf.extend(struct.pack("<I", nid))
        post_cursor += len(items)

    header = struct.pack(
        "<8sIIIIII",
        b"KRUGPH01",
        num_nodes,
        edge_cursor,
        len(sorted_readings),
        post_cursor,
        len(pool),
        0,
    )
    out_path.parent.mkdir(parents=True, exist_ok=True)
    with out_path.open("wb") as f:
        f.write(header)
        f.write(node_buf)
        f.write(edge_buf)
        f.write(read_idx_buf)
        f.write(posting_buf)
        f.write(pool)

    size_mib = out_path.stat().st_size / (1024.0 * 1024.0)
    return {
        "nodes": num_nodes,
        "edges": edge_cursor,
        "readings": len(sorted_readings),
        "postings": post_cursor,
        "size_mib": round(size_mib, 2),
    }


def main() -> None:
    ap = argparse.ArgumentParser()
    ap.add_argument("--out", type=Path, default=ROOT / ".experiments/v2-assets/lexicon/knowledge.kgraph")
    ap.add_argument("--extra-tsv", type=Path, action="append", default=None)
    ap.add_argument("--max-docs", type=int, default=220000)
    ap.add_argument("--max-nodes", type=int, default=120000)
    ap.add_argument("--max-deg", type=int, default=24)
    ap.add_argument("--min-node-freq", type=int, default=5)
    ap.add_argument("--min-edge-freq", type=int, default=3)
    ap.add_argument("--seed", type=int, default=7007)
    args = ap.parse_args()

    t0 = time.time()
    exact_blk, gram_blk = load_v7_eval_blocklist()
    print(f"Loaded strict 4-benchmark anti-leakage blocklist: {len(exact_blk)} exact, {len(gram_blk)} 10-grams", flush=True)

    extra_tsvs = args.extra_tsv if args.extra_tsv else [ROOT / "data/extra_dict.tsv"]
    curated_readings, curated_edges, curated_nodes = load_curated_entity_tsv(extra_tsvs, exact_blk)
    print(
        f"Loaded curated modern entities: {len(curated_nodes):,} nodes, "
        f"{len(curated_readings):,} with readings, {len(curated_edges):,} group edges",
        flush=True,
    )

    rng_s = random.Random(args.seed)
    edu_rgs: list[tuple[Path, int]] = []
    for fp in sorted(Path(p) for p in glob.glob(str(FINEWEB_EDU_JP_DIR / "*.parquet"))):
        epf = pq.ParquetFile(fp)
        for ri in range(epf.num_row_groups):
            edu_rgs.append((fp, ri))
    rng_s.shuffle(edu_rgs)

    pf = pq.ParquetFile(FINEWEB_TRAIN)
    n_rgs = pf.num_row_groups
    rg_ids = list(range(n_rgs))
    rng_s.shuffle(rg_ids)

    try:
        sdict = sudachipy.Dictionary(dict="full")
        print("Using Apache-2.0 sudachidict_full for Micro-GraphRAG!", flush=True)
    except Exception:
        sdict = sudachipy.Dictionary(dict="small")
    stok = sdict.tokenizer(sudachipy.SplitMode.C)

    # ---------------- PASS 1: Entity Vocabulary Discovery ----------------
    print(f"[Pass 1] Discovering salient entities & compounds from {args.max_docs:,} clean docs (edu_rgs={len(edu_rgs)})...", flush=True)
    surf_cnt: Counter[str] = Counter()
    surf_read: dict[str, Counter[str]] = {}
    surf_flags: dict[str, int] = {}
    docs_seen = 0
    leaked_skipped = 0

    for doc in iter_clean_docs(edu_rgs, pf, rg_ids, args.max_docs):
        docs_seen += 1
        for sent in extract_clean_sentences(doc):
            if is_leaked(sent, exact_blk, gram_blk):
                leaked_skipped += 1
                continue
            for surf, rd, fl in extract_entities_from_sentence(stok, sent):
                surf_cnt[surf] += 1
                if surf not in surf_read:
                    surf_read[surf] = Counter()
                surf_read[surf][rd] += 1
                surf_flags[surf] = surf_flags.get(surf, 0) | fl

        if docs_seen % 40000 == 0:
            # Periodic singleton pruning to keep RAM < 450 MiB!
            drop = [k for k, v in surf_cnt.items() if v <= 1]
            for k in drop:
                del surf_cnt[k]
                surf_read.pop(k, None)
                surf_flags.pop(k, None)
            gc.collect()
            print(
                f"  [Pass 1] docs={docs_seen:,}/{args.max_docs:,} active_vocab={len(surf_cnt):,} "
                f"leaked_skipped={leaked_skipped:,} elapsed={time.time()-t0:.1f}s",
                flush=True,
            )

    # Freeze top `max_nodes` entities with freq >= min_node_freq, PLUS guaranteed curated modern nodes!
    kept_map: dict[str, int] = {}
    kept_list = [(s, c) for s, c in surf_cnt.items() if c >= args.min_node_freq]
    kept_list.sort(key=lambda x: -x[1])
    for s, c in kept_list[: args.max_nodes]:
        kept_map[s] = c
    curated_added = 0
    for s in sorted(curated_nodes):
        if s not in kept_map:
            kept_map[s] = max(args.min_node_freq, surf_cnt.get(s, 20))
            curated_added += 1
        elif kept_map[s] < 20:
            kept_map[s] = 20
    # Sort lexicographically by UTF-8 bytes so Rust binary search works directly!
    kept = sorted(kept_map.items(), key=lambda x: x[0].encode("utf-8"))

    nodes: list[tuple[str, str, int, int]] = []
    surf_to_id: dict[str, int] = {}
    node_freq: list[int] = []
    for nid, (surf, cnt) in enumerate(kept):
        if surf in curated_readings and curated_readings[surf]:
            rd = curated_readings[surf][0]
            fl = surf_flags.get(surf, 0) | 1 | 4 | (2 if KANJI_RE.search(surf) else 0)
        elif surf in surf_read and surf_read[surf]:
            rd = surf_read[surf].most_common(1)[0][0]
            fl = surf_flags.get(surf, 0)
        else:
            rd = ""
            fl = surf_flags.get(surf, 0) | 1 | 4 | (2 if KANJI_RE.search(surf) else 0)
        nodes.append((surf, rd, cnt, fl))
        surf_to_id[surf] = nid
        node_freq.append(cnt)

    del surf_cnt, surf_read, surf_flags, kept, kept_map, kept_list
    gc.collect()
    print(
        f"[Pass 1 COMPLETE] Frozen {len(nodes):,} graph nodes (+{curated_added} curated) in {time.time()-t0:.1f}s",
        flush=True,
    )

    # ---------------- PASS 2: Sliding-Window Co-Occurrence Graph ----------------
    t2 = time.time()
    print(f"[Pass 2] Building co-occurrence PPMI graph over {args.max_docs:,} docs...", flush=True)
    pair_cnt: Counter[int] = Counter()
    total_windows = 0
    docs_seen = 0

    for doc in iter_clean_docs(edu_rgs, pf, rg_ids, args.max_docs):
        docs_seen += 1
        prev_ids: list[int] = []
        for sent in extract_clean_sentences(doc):
            if is_leaked(sent, exact_blk, gram_blk):
                prev_ids = []
                continue
            cur_ids = sorted(
                {surf_to_id[s] for s, _, _ in extract_entities_from_sentence(stok, sent) if s in surf_to_id},
                key=lambda nid: node_freq[nid],
            )[:12]
            cur_ids.sort()
            # Intra-sentence co-occurrence (strongest signal!)
            m = len(cur_ids)
            if m >= 2:
                total_windows += 1
                for a in range(m):
                    u = cur_ids[a]
                    for b in range(a + 1, m):
                        v = cur_ids[b]
                        pair_cnt[(u << 20) | v] += 2
            # Cross-sentence (prev -> cur) co-occurrence (mirrors left_context -> reading!)
            if prev_ids and cur_ids:
                for u in prev_ids[:8]:
                    for v in cur_ids[:8]:
                        if u == v:
                            continue
                        a, b = (u, v) if u < v else (v, u)
                        pair_cnt[(a << 20) | b] += 1
            prev_ids = cur_ids

        if docs_seen % 8000 == 0:
            # Strict RAM bound (<400 MiB): prune low-count edges while preserving genuine 1-hop pairs!
            if len(pair_cnt) > 1_800_000:
                drop = [k for k, v in pair_cnt.items() if v <= 2]
                for k in drop:
                    del pair_cnt[k]
                if len(pair_cnt) > 2_200_000:
                    drop2 = [k for k, v in pair_cnt.items() if v <= 4]
                    for k in drop2:
                        del pair_cnt[k]
                gc.collect()
            print(
                f"  [Pass 2] docs={docs_seen:,}/{args.max_docs:,} active_edges={len(pair_cnt):,} "
                f"elapsed={time.time()-t2:.1f}s",
                flush=True,
            )

    # Compute PPMI * log-freq weights and keep top `max_deg` neighbors per node
    print(f"[Pass 2] Scoring {len(pair_cnt):,} candidate edges with PPMI...", flush=True)
    raw_adj: list[list[tuple[int, int]]] = [[] for _ in range(len(nodes))]
    denom = float(max(1, total_windows))
    min_w_cnt = args.min_edge_freq * 2  # intra-sentence counts +2

    for key, cnt in pair_cnt.items():
        if cnt < min_w_cnt:
            continue
        u = key >> 20
        v = key & ((1 << 20) - 1)
        su = nodes[u][0]
        sv = nodes[v][0]
        # Ban trivial self-substring edges (`地球 <-> 地球規模`, `工程 <-> 製造工程`, `ギャラリー <-> アートギャラリー`)
        # so all 24 neighbor slots hold genuine semantic co-occurrences!
        if su in sv or sv in su:
            continue
        fu = float(node_freq[u])
        fv = float(node_freq[v])
        pmi = math.log2((cnt * 0.5 * denom) / max(1.0, fu * fv))
        if pmi <= 0.5:
            continue
        # Combine PPMI with mild log-count confidence so ultra-rare noise doesn't dominate
        score = pmi * min(1.5, math.log2(1.0 + cnt * 0.5) / 3.0)
        w16 = max(1, min(65535, int(round(score * 1000.0))))
        raw_adj[u].append((v, w16))
        raw_adj[v].append((u, w16))

    del pair_cnt
    gc.collect()

    # Inject curated symmetric entity<->hub edges (high PPMI weight=9500) so modern works,
    # characters, VTubers, public figures, and tech stacks connect cleanly in 1-hop & 2-hop GraphRAG!
    curated_injected = 0
    for su, sv in curated_edges:
        u = surf_to_id.get(su)
        v = surf_to_id.get(sv)
        if u is None or v is None or u == v:
            continue
        if su in sv or sv in su:
            continue
        w_cur = 9500
        raw_adj[u].append((v, w_cur))
        raw_adj[v].append((u, w_cur))
        curated_injected += 1
    print(f"[Pass 2] Injected {curated_injected:,} curated modern entity<->hub edges", flush=True)

    adj: list[list[tuple[int, int]]] = []
    for nbrs in raw_adj:
        if nbrs:
            dedup: dict[int, int] = {}
            for nb, w in nbrs:
                if w > dedup.get(nb, 0):
                    dedup[nb] = w
            nbrs = list(dedup.items())
        if len(nbrs) > args.max_deg:
            nbrs.sort(key=lambda x: -x[1])
            nbrs = nbrs[: args.max_deg]
        # Sort by neighbor_id for O(log deg) lookup in Rust!
        nbrs.sort(key=lambda x: x[0])
        adj.append(nbrs)

    tmp_out = args.out.with_suffix(".kgraph.tmp")
    stats = write_krugph01(tmp_out, nodes, adj, extra_readings=curated_readings)
    os.replace(tmp_out, args.out)
    print(f"\nWrote {args.out} ({stats}) in {time.time()-t0:.1f}s!", flush=True)


if __name__ == "__main__":
    main()
