"""Self-contained evaluator for Kaeru-Bench v1 (`kaeru_bench_*.json`).

Measures:
  - Axis A (`homophone_recall`): Context-free beam=10 candidate generation ->
    Recall@5, Recall@8, Recall@10, Full-Set Hit@10 (broken down by 2/3/4/5+ way).
  - Axis B1 (`compound_pairs`) & B2 (`predicate_pairs`):
    Individual Top-1, Beam-4 Top-3, AND Contrastive Pair Exact (all meanings in a group right).
  - Axis C (`domain_conversion`):
    Per-domain Strict EM, Acceptable-Normalized EM, CER (sorted weakest -> strongest).
  - Axis D (`bilingual_stress`):
    EN-in-JP, EN spell correction, EN clean guard, JP typo recovery, JP clean guard.
  - Axis E (`bidirectional_context`):
    Right-only and left+right context disambiguation with WITH-BOR vs WITHOUT-BOR ablation.
"""

from __future__ import annotations

import argparse
import json
import time
import warnings
from collections import defaultdict
from pathlib import Path
from typing import Any

from benchmarks.kaeru_bench.prompting import (
    atomic_write_json,
    format_ime_prompt,
    resolve_all_pua_token_ids,
    tokenizer_uses_bos,
)


def _edit_distance(a: str, b: str) -> int:
    lb = len(b)
    dp = list(range(lb + 1))
    for i, ca in enumerate(a, 1):
        prev = dp[0]
        dp[0] = i
        for j, cb in enumerate(b, 1):
            cur = dp[j]
            dp[j] = prev if ca == cb else 1 + min(prev, dp[j], dp[j - 1])
            prev = cur
    return dp[lb]


def _greedy_generate_batch(
    model: Any,
    tokenizer: Any,
    device: str,
    prompts: list[str],
    reading_lens: list[int] | None = None,
    batch_size: int = 16,
    max_new_tokens_cap: int = 128,
) -> list[str]:
    """Run deterministic left-padded batched greedy decoding for `prompts`."""
    import torch

    if not prompts:
        return []

    bos_id = tokenizer.bos_token_id if tokenizer.bos_token_id is not None else 1
    eos_id = tokenizer.eos_token_id if tokenizer.eos_token_id is not None else 2
    pad_id = tokenizer.pad_token_id if tokenizer.pad_token_id is not None else 0
    use_bos = tokenizer_uses_bos(tokenizer)

    stop_ids: list[int] = [int(eos_id)]
    for pid in resolve_all_pua_token_ids(tokenizer):
        if int(pid) not in stop_ids:
            stop_ids.append(int(pid))
    stop_set = set(stop_ids)

    encoded: list[list[int]] = []
    for p in prompts:
        raw = [int(x) for x in tokenizer.encode(p, add_special_tokens=False)]
        ids = ([int(bos_id)] if use_bos else []) + raw
        if len(ids) > 240:
            ids = ([int(bos_id)] + ids[-239:]) if use_bos else ids[-240:]
        encoded.append(ids)

    order = sorted(range(len(prompts)), key=lambda i: len(encoded[i]))
    results = [""] * len(prompts)

    gen_cfg = getattr(model, "generation_config", None)
    if gen_cfg is not None:
        for attr in ("temperature", "top_p", "top_k"):
            if hasattr(gen_cfg, attr):
                setattr(gen_cfg, attr, None)

    with torch.inference_mode():
        for start in range(0, len(order), batch_size):
            chunk_idx = order[start : start + batch_size]
            chunk_seqs = [encoded[i] for i in chunk_idx]
            max_len = max(len(s) for s in chunk_seqs)

            if reading_lens is not None:
                chunk_rlen = max(reading_lens[i] for i in chunk_idx)
                chunk_new = min(max_new_tokens_cap, max(24, chunk_rlen + 16))
            else:
                chunk_new = min(max_new_tokens_cap, 64)

            padded_ids = [[pad_id] * (max_len - len(s)) + s for s in chunk_seqs]
            padded_mask = [[0] * (max_len - len(s)) + [1] * len(s) for s in chunk_seqs]

            t_ids = torch.tensor(padded_ids, dtype=torch.long, device=device)
            t_mask = torch.tensor(padded_mask, dtype=torch.long, device=device)

            with warnings.catch_warnings():
                warnings.simplefilter("ignore")
                out = model.generate(
                    input_ids=t_ids,
                    attention_mask=t_mask,
                    max_new_tokens=chunk_new,
                    do_sample=False,
                    pad_token_id=pad_id,
                    eos_token_id=stop_ids,
                    use_cache=True,
                )

            for k, orig_i in enumerate(chunk_idx):
                gen_tokens = out[k, max_len:].tolist()
                cut = len(gen_tokens)
                for pos, tok_id in enumerate(gen_tokens):
                    if int(tok_id) in stop_set:
                        cut = pos
                        break
                results[orig_i] = tokenizer.decode(gen_tokens[:cut], skip_special_tokens=True)

    return results


def _beam_generate_topk(
    model: Any,
    tokenizer: Any,
    device: str,
    prompts: list[str],
    reading_lens: list[int],
    num_beams: int = 10,
    batch_size: int = 32,
    max_new_tokens_cap: int = 96,
) -> list[list[str]]:
    import torch

    if not prompts:
        return []
    bos_id = tokenizer.bos_token_id if tokenizer.bos_token_id is not None else 1
    eos_id = tokenizer.eos_token_id if tokenizer.eos_token_id is not None else 2
    pad_id = tokenizer.pad_token_id if tokenizer.pad_token_id is not None else 0
    use_bos = tokenizer_uses_bos(tokenizer)

    stop_ids: list[int] = [int(eos_id)]
    for pid in resolve_all_pua_token_ids(tokenizer):
        if int(pid) not in stop_ids:
            stop_ids.append(int(pid))
    stop_set = set(stop_ids)

    encoded: list[list[int]] = []
    for p in prompts:
        raw = [int(x) for x in tokenizer.encode(p, add_special_tokens=False)]
        ids = ([int(bos_id)] if use_bos else []) + raw
        if len(ids) > 220:
            ids = ([int(bos_id)] + ids[-219:]) if use_bos else ids[-220:]
        encoded.append(ids)

    order = sorted(range(len(prompts)), key=lambda i: len(encoded[i]))
    results: list[list[str]] = [[] for _ in range(len(prompts))]

    gen_cfg = getattr(model, "generation_config", None)
    if gen_cfg is not None:
        for attr in ("temperature", "top_p", "top_k"):
            if hasattr(gen_cfg, attr):
                setattr(gen_cfg, attr, None)

    with torch.inference_mode():
        for start in range(0, len(order), batch_size):
            chunk_idx = order[start : start + batch_size]
            chunk_seqs = [encoded[i] for i in chunk_idx]
            max_len = max(len(s) for s in chunk_seqs)
            chunk_rlen = max(reading_lens[i] for i in chunk_idx)
            chunk_new = min(max_new_tokens_cap, max(16, chunk_rlen + 12))

            padded_ids = [[pad_id] * (max_len - len(s)) + s for s in chunk_seqs]
            padded_mask = [[0] * (max_len - len(s)) + [1] * len(s) for s in chunk_seqs]
            t_ids = torch.tensor(padded_ids, dtype=torch.long, device=device)
            t_mask = torch.tensor(padded_mask, dtype=torch.long, device=device)

            with warnings.catch_warnings():
                warnings.simplefilter("ignore")
                out = model.generate(
                    input_ids=t_ids,
                    attention_mask=t_mask,
                    max_new_tokens=chunk_new,
                    num_beams=num_beams,
                    num_return_sequences=num_beams,
                    do_sample=False,
                    early_stopping=True,
                    pad_token_id=pad_id,
                    eos_token_id=stop_ids,
                    use_cache=True,
                )

            for k, orig_i in enumerate(chunk_idx):
                cands: list[str] = []
                seen_c: set[str] = set()
                for b in range(num_beams):
                    gen_tokens = out[k * num_beams + b, max_len:].tolist()
                    cut = len(gen_tokens)
                    for pos, tok_id in enumerate(gen_tokens):
                        if int(tok_id) in stop_set:
                            cut = pos
                            break
                    txt = tokenizer.decode(gen_tokens[:cut], skip_special_tokens=True)
                    if txt and txt not in seen_c:
                        seen_c.add(txt)
                        cands.append(txt)
                results[orig_i] = cands
    return results


def _fmt(item: dict[str, Any], tokenizer: Any, include_right: bool = True) -> str:
    ctx = str(item.get("context", ""))
    rctx = str(item.get("right_context", "")) if include_right else ""
    tag = str(item.get("tag", ""))
    if tag in ("en_spell", "en_predict"):
        return format_ime_prompt(ctx, str(item["reading"]), right_context=rctx, tag=tag, tokenizer=tokenizer, convert_kana=False)
    return format_ime_prompt(ctx, str(item["reading_kata"]), right_context=rctx, tag=tag, tokenizer=tokenizer, convert_kana=True)


def _is_hit(pred: str, item: dict[str, Any]) -> bool:
    accepted = [item["expected"]] + list(item.get("acceptable") or [])
    return pred in accepted


def evaluate_diag(
    ckpt_dir: Path,
    tokenizer_dir: Path,
    bench_json: Path,
    out_json: Path | None = None,
    device: str | None = None,
    batch_size: int = 64,
    recall_beams: int = 10,
) -> dict[str, Any]:
    import torch
    from transformers import AutoModelForCausalLM, AutoTokenizer

    t0 = time.perf_counter()
    if device is None:
        device = "cuda" if torch.cuda.is_available() else "cpu"
    use_bf16 = device.startswith("cuda") and torch.cuda.is_bf16_supported()
    dtype = torch.bfloat16 if use_bf16 else torch.float32

    data = json.loads(bench_json.read_text(encoding="utf-8"))
    axes = data["axes"]

    tokenizer = AutoTokenizer.from_pretrained(str(tokenizer_dir), trust_remote_code=True)
    model = AutoModelForCausalLM.from_pretrained(str(ckpt_dir), dtype=dtype).to(device).eval()

    # Axis A: Exhaustive Context-Free Homophone Candidate Recall (beam=10)
    a_items = axes["homophone_recall"]
    a_prompts = [format_ime_prompt("", x["reading_kata"], tokenizer=tokenizer, convert_kana=True) for x in a_items]
    a_rlens = [len(x["reading_kata"]) for x in a_items]
    a_cands = _beam_generate_topk(
        model, tokenizer, device, a_prompts, a_rlens,
        num_beams=recall_beams, batch_size=max(8, batch_size // 2), max_new_tokens_cap=24,
    )

    a_by_tier: dict[str, dict[str, Any]] = defaultdict(lambda: {"n": 0, "req_tot": 0, "r5": 0, "r8": 0, "r10": 0, "full5": 0, "full10": 0})
    a_worst: list[dict[str, Any]] = []
    for item, cands in zip(a_items, a_cands):
        req = item["required_candidates"]
        c5, c8, c10 = set(cands[:5]), set(cands[:8]), set(cands[:10])
        h5 = sum(1 for r in req if r in c5)
        h8 = sum(1 for r in req if r in c8)
        h10 = sum(1 for r in req if r in c10)
        for key in ("overall", item["cardinality"], item["category"]):
            st = a_by_tier[key]
            st["n"] += 1
            st["req_tot"] += len(req)
            st["r5"] += h5
            st["r8"] += h8
            st["r10"] += h10
            st["full5"] += int(h5 == len(req))
            st["full10"] += int(h10 == len(req))
        if h10 < len(req):
            a_worst.append({
                "reading": item["reading"],
                "cardinality": item["cardinality"],
                "missing_at_10": [r for r in req if r not in c10],
                "top10": cands[:10],
            })

    a_summary: dict[str, Any] = {}
    for k, st in sorted(a_by_tier.items()):
        rt = max(st["req_tot"], 1)
        nn = max(st["n"], 1)
        a_summary[k] = {
            "n": st["n"],
            "recall_at_5_pct": round(100.0 * st["r5"] / rt, 2),
            "recall_at_8_pct": round(100.0 * st["r8"] / rt, 2),
            "recall_at_10_pct": round(100.0 * st["r10"] / rt, 2),
            "full_set_hit_at_5_pct": round(100.0 * st["full5"] / nn, 2),
            "full_set_hit_at_10_pct": round(100.0 * st["full10"] / nn, 2),
        }

    # Axis B1 & B2: Contrastive Compound & Predicate Context Pairs
    def _eval_pair_axis(items: list[dict[str, Any]]) -> dict[str, Any]:
        prompts = [_fmt(x, tokenizer) for x in items]
        rlens = [len(x["reading_kata"]) for x in items]
        greedy = _greedy_generate_batch(model, tokenizer, device, prompts, rlens, batch_size=batch_size, max_new_tokens_cap=96)
        beams = _beam_generate_topk(model, tokenizer, device, prompts, rlens, num_beams=4, batch_size=max(8, batch_size // 2), max_new_tokens_cap=96)

        grp_greedy: dict[str, list[bool]] = defaultdict(list)
        grp_beam1: dict[str, list[bool]] = defaultdict(list)
        hits_g = hits_b1 = hits_b3 = 0
        misses: list[dict[str, Any]] = []
        for x, g_pred, b_list in zip(items, greedy, beams):
            ok_g = _is_hit(g_pred, x)
            b1 = b_list[0] if b_list else g_pred
            ok_b1 = _is_hit(b1, x)
            ok_b3 = any(_is_hit(c, x) for c in b_list[:3])
            hits_g += int(ok_g)
            hits_b1 += int(ok_b1)
            hits_b3 += int(ok_b3)
            grp_greedy[x["pair_group_id"]].append(ok_g)
            grp_beam1[x["pair_group_id"]].append(ok_b1)
            if not ok_g:
                misses.append({
                    "id": x["id"],
                    "group": x["pair_group_id"],
                    "ctx": x["context"],
                    "reading": x["reading"],
                    "expected": x["expected"],
                    "greedy": g_pred,
                    "beam_top3": b_list[:3],
                })
        n = max(len(items), 1)
        ng = max(len(grp_greedy), 1)
        pair_g = sum(1 for v in grp_greedy.values() if all(v))
        pair_b1 = sum(1 for v in grp_beam1.values() if all(v))
        return {
            "n_cases": len(items),
            "n_groups": len(grp_greedy),
            "greedy_top1_pct": round(100.0 * hits_g / n, 2),
            "beam1_top1_pct": round(100.0 * hits_b1 / n, 2),
            "beam3_pct": round(100.0 * hits_b3 / n, 2),
            "greedy_pair_exact_pct": round(100.0 * pair_g / ng, 2),
            "beam1_pair_exact_pct": round(100.0 * pair_b1 / ng, 2),
            "sample_misses": misses[:25],
        }

    b1_res = _eval_pair_axis(axes["compound_pairs"])
    b2_res = _eval_pair_axis(axes["predicate_pairs"])

    # Axis C: 10 Specialist Domains + Long Sentences (30-60 chars)
    c_items = axes["domain_conversion"]
    c_prompts = [_fmt(x, tokenizer) for x in c_items]
    c_rlens = [len(x["reading_kata"]) for x in c_items]
    c_greedy = _greedy_generate_batch(model, tokenizer, device, c_prompts, c_rlens, batch_size=batch_size, max_new_tokens_cap=128)
    c_beams = _beam_generate_topk(model, tokenizer, device, c_prompts, c_rlens, num_beams=4, batch_size=max(8, batch_size // 2), max_new_tokens_cap=128)

    c_dom: dict[str, dict[str, Any]] = defaultdict(lambda: {"n": 0, "g_hit": 0, "b1_hit": 0, "b3_hit": 0, "g_ed": 0, "b1_ed": 0, "chars": 0, "misses": []})
    for x, g_pred, b_list in zip(c_items, c_greedy, c_beams):
        exp = x["expected"]
        b1 = b_list[0] if b_list else g_pred
        ok_g = _is_hit(g_pred, x)
        ok_b1 = _is_hit(b1, x)
        ok_b3 = any(_is_hit(c, x) for c in b_list[:3])
        ed_g = 0 if ok_g else min(_edit_distance(g_pred, e) for e in [exp] + list(x.get("acceptable") or []))
        ed_b1 = 0 if ok_b1 else min(_edit_distance(b1, e) for e in [exp] + list(x.get("acceptable") or []))
        for dk in ("overall", x["domain"]):
            st = c_dom[dk]
            st["n"] += 1
            st["g_hit"] += int(ok_g)
            st["b1_hit"] += int(ok_b1)
            st["b3_hit"] += int(ok_b3)
            st["g_ed"] += ed_g
            st["b1_ed"] += ed_b1
            st["chars"] += max(len(exp), 1)
            if not ok_g and dk != "overall" and len(st["misses"]) < 5:
                st["misses"].append({"ctx": x["context"], "expected": exp, "greedy": g_pred, "beam1": b1})

    c_summary: dict[str, Any] = {}
    for dk, st in sorted(c_dom.items()):
        nn = max(st["n"], 1)
        ch = max(st["chars"], 1)
        c_summary[dk] = {
            "n": st["n"],
            "greedy_top1_pct": round(100.0 * st["g_hit"] / nn, 2),
            "beam1_top1_pct": round(100.0 * st["b1_hit"] / nn, 2),
            "beam3_pct": round(100.0 * st["b3_hit"] / nn, 2),
            "greedy_cer_pct": round(100.0 * st["g_ed"] / ch, 2),
            "beam1_cer_pct": round(100.0 * st["b1_ed"] / ch, 2),
            "sample_misses": st["misses"],
        }

    # Axis D: Bilingual / EN Spell / Clean Guard / JP Typo & Guard
    d_items = axes["bilingual_stress"]
    d_prompts = [_fmt(x, tokenizer) for x in d_items]
    d_rlens = [len(x["reading_kata"]) for x in d_items]
    d_greedy = _greedy_generate_batch(model, tokenizer, device, d_prompts, d_rlens, batch_size=batch_size, max_new_tokens_cap=96)
    d_beams = _beam_generate_topk(model, tokenizer, device, d_prompts, d_rlens, num_beams=4, batch_size=max(8, batch_size // 2), max_new_tokens_cap=96)
    d_sub: dict[str, dict[str, Any]] = defaultdict(lambda: {"n": 0, "hits": 0, "b1_hits": 0, "b3_hits": 0, "misses": []})
    for x, g_pred, b_list in zip(d_items, d_greedy, d_beams):
        ok = _is_hit(g_pred, x)
        b1 = b_list[0] if b_list else g_pred
        ok_b1 = _is_hit(b1, x)
        ok_b3 = any(_is_hit(c, x) for c in b_list[:3])
        for sk in ("overall", x["sub_task"]):
            st = d_sub[sk]
            st["n"] += 1
            st["hits"] += int(ok)
            st["b1_hits"] += int(ok_b1)
            st["b3_hits"] += int(ok_b3)
            if not ok and sk != "overall" and len(st["misses"]) < 5:
                st["misses"].append({"ctx": x["context"], "in": x["reading"], "expected": x["expected"], "pred": g_pred, "beam1": b1})
    d_summary = {
        sk: {
            "n": st["n"],
            "top1_pct": round(100.0 * st["hits"] / max(st["n"], 1), 2),
            "beam1_top1_pct": round(100.0 * st["b1_hits"] / max(st["n"], 1), 2),
            "beam3_pct": round(100.0 * st["b3_hits"] / max(st["n"], 1), 2),
            "sample_misses": st["misses"],
        }
        for sk, st in sorted(d_sub.items())
    }

    # Axis E: Bidirectional & Right-Only Context (WITH BOR vs WITHOUT BOR ablation)
    e_items = axes.get("bidirectional_context") or []
    e_summary: dict[str, Any] = {}
    if e_items:
        e_rlens = [len(x["reading_kata"]) for x in e_items]
        p_with_r = [_fmt(x, tokenizer, include_right=True) for x in e_items]
        p_no_r = [_fmt(x, tokenizer, include_right=False) for x in e_items]
        g_with_r = _greedy_generate_batch(model, tokenizer, device, p_with_r, e_rlens, batch_size=batch_size, max_new_tokens_cap=48)
        g_no_r = _greedy_generate_batch(model, tokenizer, device, p_no_r, e_rlens, batch_size=batch_size, max_new_tokens_cap=48)
        b_with_r = _beam_generate_topk(model, tokenizer, device, p_with_r, e_rlens, num_beams=4, batch_size=max(8, batch_size // 2), max_new_tokens_cap=48)

        for sub_key in ("overall", "E1_right_only", "E2_left_and_right"):
            sub_idx = [i for i, x in enumerate(e_items) if sub_key == "overall" or x["sub_task"] == sub_key]
            if not sub_idx:
                continue
            hg_r = hg_no = hb1 = hb3 = 0
            grp_r: dict[str, list[bool]] = defaultdict(list)
            grp_no: dict[str, list[bool]] = defaultdict(list)
            grp_b1: dict[str, list[bool]] = defaultdict(list)
            misses_e: list[dict[str, Any]] = []
            for i in sub_idx:
                x = e_items[i]
                ok_r = _is_hit(g_with_r[i], x)
                ok_no = _is_hit(g_no_r[i], x)
                b1_r = b_with_r[i][0] if b_with_r[i] else g_with_r[i]
                ok_b1 = _is_hit(b1_r, x)
                ok_b3 = any(_is_hit(c, x) for c in b_with_r[i][:3])
                hg_r += int(ok_r)
                hg_no += int(ok_no)
                hb1 += int(ok_b1)
                hb3 += int(ok_b3)
                grp_r[x["pair_group_id"]].append(ok_r)
                grp_no[x["pair_group_id"]].append(ok_no)
                grp_b1[x["pair_group_id"]].append(ok_b1)
                if not ok_r and len(misses_e) < 12:
                    misses_e.append({
                        "left": x["context"],
                        "reading": x["reading"],
                        "right": x["right_context"],
                        "expected": x["expected"],
                        "pred_with_right": g_with_r[i],
                        "beam1_with_right": b1_r,
                        "pred_no_right": g_no_r[i],
                    })
            nn = max(len(sub_idx), 1)
            ng = max(len(grp_r), 1)
            e_summary[sub_key] = {
                "n_cases": len(sub_idx),
                "n_groups": len(grp_r),
                "with_right_top1_pct": round(100.0 * hg_r / nn, 2),
                "with_right_beam1_top1_pct": round(100.0 * hb1 / nn, 2),
                "no_right_ablation_top1_pct": round(100.0 * hg_no / nn, 2),
                "right_context_gain_pt": round(100.0 * (hg_r - hg_no) / nn, 2),
                "with_right_pair_exact_pct": round(100.0 * sum(1 for v in grp_r.values() if all(v)) / ng, 2),
                "with_right_beam1_pair_exact_pct": round(100.0 * sum(1 for v in grp_b1.values() if all(v)) / ng, 2),
                "no_right_pair_exact_pct": round(100.0 * sum(1 for v in grp_no.values() if all(v)) / ng, 2),
                "with_right_top3_pct": round(100.0 * hb3 / nn, 2),
                "sample_misses": misses_e,
            }

    report = {
        "ckpt": str(ckpt_dir),
        "bench": str(bench_json),
        "split": data.get("split"),
        "elapsed_s": round(time.perf_counter() - t0, 1),
        "axis_a_homophone_recall": a_summary,
        "axis_a_worst_samples": a_worst[:25],
        "axis_b1_compound_pairs": b1_res,
        "axis_b2_predicate_pairs": b2_res,
        "axis_c_domains": c_summary,
        "axis_d_bilingual_stress": d_summary,
        "axis_e_bidirectional_context": e_summary,
    }
    if out_json:
        atomic_write_json(out_json, report)

    print("\n================ KAERU DIAGNOSTIC BENCHMARK v1 RADAR ================")
    ov_a = a_summary["overall"]
    print(f"[Axis A] Homophone Recall (n={ov_a['n']}): R@5={ov_a['recall_at_5_pct']:.1f}% | R@8={ov_a['recall_at_8_pct']:.1f}% | R@10={ov_a['recall_at_10_pct']:.1f}% | FullSet@10={ov_a['full_set_hit_at_10_pct']:.1f}%")
    for tier in ("2_way", "3_way", "4_way", "5plus_way"):
        if tier in a_summary:
            t = a_summary[tier]
            print(f"    {tier:10s} (n={t['n']:3d}): R@5={t['recall_at_5_pct']:5.1f}% | R@8={t['recall_at_8_pct']:5.1f}% | R@10={t['recall_at_10_pct']:5.1f}% | FullSet@10={t['full_set_hit_at_10_pct']:5.1f}%")
    print(f"[Axis B1] Compound Pairs  (n={b1_res['n_cases']}, {b1_res['n_groups']} grps): Greedy={b1_res['greedy_top1_pct']:.1f}% (Pair={b1_res['greedy_pair_exact_pct']:.1f}%) | Beam1={b1_res['beam1_top1_pct']:.1f}% (Pair={b1_res['beam1_pair_exact_pct']:.1f}%) | Top3={b1_res['beam3_pct']:.1f}%")
    print(f"[Axis B2] Predicate Pairs (n={b2_res['n_cases']}, {b2_res['n_groups']} grps): Greedy={b2_res['greedy_top1_pct']:.1f}% (Pair={b2_res['greedy_pair_exact_pct']:.1f}%) | Beam1={b2_res['beam1_top1_pct']:.1f}% (Pair={b2_res['beam1_pair_exact_pct']:.1f}%) | Top3={b2_res['beam3_pct']:.1f}%")
    print("[Axis C] 10 Domains (sorted WEAKEST -> STRONGEST by Greedy Top-1):")
    dom_rows = [(k, v) for k, v in c_summary.items() if k != "overall"]
    dom_rows.sort(key=lambda kv: kv[1]["greedy_top1_pct"])
    for dk, dv in dom_rows:
        print(f"    {dk:22s} (n={dv['n']:2d}): Greedy={dv['greedy_top1_pct']:5.1f}% (CER={dv['greedy_cer_pct']:4.2f}%) | Beam1={dv['beam1_top1_pct']:5.1f}% (CER={dv['beam1_cer_pct']:4.2f}%) | Top3={dv['beam3_pct']:5.1f}%")
    ov_c = c_summary["overall"]
    print(f"    {'OVERALL':22s} (n={ov_c['n']:2d}): Greedy={ov_c['greedy_top1_pct']:5.1f}% (CER={ov_c['greedy_cer_pct']:4.2f}%) | Beam1={ov_c['beam1_top1_pct']:5.1f}% (CER={ov_c['beam1_cer_pct']:4.2f}%) | Top3={ov_c['beam3_pct']:5.1f}%")
    print("[Axis D] Bilingual / Stress:")
    for sk, sv in d_summary.items():
        if sk != "overall":
            print(f"    {sk:22s} (n={sv['n']:2d}): Greedy={sv['top1_pct']:5.1f}% | Beam1={sv['beam1_top1_pct']:5.1f}% | Top3={sv['beam3_pct']:5.1f}%")
    if e_summary:
        print("[Axis E] Bidirectional / Right-Context (WITH BOR vs WITHOUT BOR ablation):")
        for ek in ("E1_right_only", "E2_left_and_right", "overall"):
            if ek in e_summary:
                ev = e_summary[ek]
                print(f"    {ek:22s} (n={ev['n_cases']:3d}, {ev['n_groups']:2d} grps): Greedy={ev['with_right_top1_pct']:5.1f}% (Pair={ev['with_right_pair_exact_pct']:5.1f}%) | Beam1={ev['with_right_beam1_top1_pct']:5.1f}% (Pair={ev['with_right_beam1_pair_exact_pct']:5.1f}%) | NO_R={ev['no_right_ablation_top1_pct']:5.1f}% (Gain={ev['right_context_gain_pt']:+5.1f}pt) | Top3={ev['with_right_top3_pct']:5.1f}%")
    print(f"===================================================================== ({report['elapsed_s']}s)\n")
    return report


def main() -> None:
    ap = argparse.ArgumentParser(description="Evaluate model on Kaeru Diagnostic Benchmark v1")
    ap.add_argument("--ckpt", type=Path, required=True)
    ap.add_argument("--tokenizer-dir", type=Path, required=True)
    ap.add_argument("--bench-json", type=Path, default=Path("benchmarks/kaeru_bench_dev.json"))
    ap.add_argument("--out-json", type=Path, default=None)
    ap.add_argument("--device", type=str, default=None)
    ap.add_argument("--batch-size", type=int, default=64)
    ap.add_argument("--recall-beams", type=int, default=10)
    args = ap.parse_args()
    evaluate_diag(
        ckpt_dir=args.ckpt,
        tokenizer_dir=args.tokenizer_dir,
        bench_json=args.bench_json,
        out_json=args.out_json,
        device=args.device,
        batch_size=args.batch_size,
        recall_beams=args.recall_beams,
    )


if __name__ == "__main__":
    main()
