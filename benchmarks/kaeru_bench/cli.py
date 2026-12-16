"""Unified CLI for Kaeru-Bench v1 (`info`, `eval`, `compare`, `inspect`, `rebuild`)."""

from __future__ import annotations

import argparse
import json
import subprocess
import sys
from collections import Counter
from pathlib import Path
from typing import Any

from benchmarks.kaeru_bench import (
    BENCHMARKS_DIR,
    DOMAIN_LABELS,
    KAERU_BENCH_VERSION,
    RESULTS_DIR,
    SPLIT_PATHS,
)


def compute_composite_scores(report: dict[str, Any]) -> dict[str, float]:
    """Compute transparent Greedy & Beam composite scores (0-100 scale)."""
    a = report.get("axis_a_homophone_recall", {}).get("overall", {})
    b1 = report.get("axis_b1_compound_pairs", {})
    b2 = report.get("axis_b2_predicate_pairs", {})
    c = report.get("axis_c_domains", {}).get("overall", {})
    d = report.get("axis_d_bilingual_stress", {}).get("overall", {})
    e = report.get("axis_e_bidirectional_context", {}).get("overall", {})

    a_r10 = float(a.get("recall_at_10_pct", 0.0))

    # Greedy (pure single-pass argmax)
    b1_g = float(b1.get("greedy_top1_pct", 0.0))
    b2_g = float(b2.get("greedy_top1_pct", 0.0))
    c_g = float(c.get("greedy_top1_pct", 0.0))
    e_g = float(e.get("with_right_top1_pct", 0.0))
    d_g = float(d.get("top1_pct", 0.0))
    jp_core_greedy = 0.25 * a_r10 + 0.15 * b1_g + 0.15 * b2_g + 0.25 * c_g + 0.20 * e_g
    bilingual_greedy = 0.85 * jp_core_greedy + 0.15 * d_g

    # Beam (beam=4 Top-1 on B1/B2/C/D/E + beam=10 R@10 on A; graceful fallback for older JSONs)
    b1_b = float(b1.get("beam1_top1_pct", b1_g))
    b2_b = float(b2.get("beam1_top1_pct", b2_g))
    c_b = float(c.get("beam1_top1_pct", c_g))
    e_b = float(e.get("with_right_beam1_top1_pct", e_g))
    d_b = float(d.get("beam1_top1_pct", d_g))
    jp_core_beam = 0.25 * a_r10 + 0.15 * b1_b + 0.15 * b2_b + 0.25 * c_b + 0.20 * e_b
    bilingual_beam = 0.85 * jp_core_beam + 0.15 * d_b

    return {
        "jp_core": round(jp_core_greedy, 2),
        "bilingual_all": round(bilingual_greedy, 2),
        "jp_core_greedy": round(jp_core_greedy, 2),
        "bilingual_all_greedy": round(bilingual_greedy, 2),
        "jp_core_beam": round(jp_core_beam, 2),
        "bilingual_all_beam": round(bilingual_beam, 2),
    }


def _model_label(path: Path, report: dict[str, Any]) -> str:
    if report.get("model_name"):
        return str(report["model_name"])
    return path.stem


def _load_report(path: Path) -> tuple[str, dict[str, Any]]:
    data = json.loads(path.read_text(encoding="utf-8"))
    return _model_label(path, data), data


def cmd_info(_args: argparse.Namespace) -> None:
    print(f"=== Kaeru-Bench v{KAERU_BENCH_VERSION} Suite Summary ===")
    grand_total = 0
    split_counts: dict[str, int] = {}

    for split_name, spath in SPLIT_PATHS.items():
        if not spath.is_file():
            print(f"[{split_name}] MISSING: {spath}")
            continue
        data = json.loads(spath.read_text(encoding="utf-8"))
        axes = data.get("axes", {})
        a = axes.get("homophone_recall", [])
        b1 = axes.get("compound_pairs", [])
        b2 = axes.get("predicate_pairs", [])
        c = axes.get("domain_conversion", [])
        d = axes.get("bilingual_stress", [])
        e = axes.get("bidirectional_context", [])
        total = len(a) + len(b1) + len(b2) + len(c) + len(d) + len(e)
        split_counts[split_name] = total
        grand_total += total

        print(f"\n[{split_name.upper()}] {spath.relative_to(BENCHMARKS_DIR.parent)} — {total:,} cases")
        arity_cnt = Counter(x.get("cardinality", "?") for x in a)
        print(
            f"  Axis A  Homophone Recall      : {len(a):4d}  "
            + ", ".join(f"{k}={arity_cnt[k]}" for k in ("2_way", "3_way", "4_way", "5plus_way") if arity_cnt[k])
        )
        b1_grps = len({x.get("pair_group_id") for x in b1})
        b2_grps = len({x.get("pair_group_id") for x in b2})
        print(f"  Axis B1 Compound Pairs        : {len(b1):4d}  ({b1_grps} contrastive groups)")
        print(f"  Axis B2 Predicate Pairs       : {len(b2):4d}  ({b2_grps} contrastive groups)")
        dom_cnt = Counter(x.get("domain", "?") for x in c)
        print(f"  Axis C  10 Domains + Long     : {len(c):4d}  ({len(dom_cnt)} domains)")
        if split_name == "dev":
            for dk in sorted(dom_cnt):
                lbl = DOMAIN_LABELS.get(dk, dk)
                print(f"            - {dk:22s} ({lbl}): {dom_cnt[dk]:2d}")
        d_cnt = Counter(x.get("sub_task", "?") for x in d)
        print(
            f"  Axis D  Bilingual / Stress    : {len(d):4d}  "
            + ", ".join(f"{k}={v}" for k, v in sorted(d_cnt.items()))
        )
        e_cnt = Counter(x.get("sub_task", "?") for x in e)
        e_grps = len({x.get("pair_group_id") for x in e})
        print(
            f"  Axis E  Bidirectional (BOR)   : {len(e):4d}  ({e_grps} groups: "
            + ", ".join(f"{k}={v}" for k, v in sorted(e_cnt.items()))
            + ")"
        )

    print(f"\nTotal Kaeru-Bench v{KAERU_BENCH_VERSION}: {grand_total:,} cases "
          f"(dev={split_counts.get('dev', 0):,}, blind={split_counts.get('blind', 0):,})")
    saved = sorted(RESULTS_DIR.glob("*.json")) if RESULTS_DIR.is_dir() else []
    print(f"Saved result reports in {RESULTS_DIR.relative_to(BENCHMARKS_DIR.parent)}: {len(saved)}")


def _render_single_markdown(name: str, report: dict[str, Any]) -> str:
    comp = compute_composite_scores(report)
    a = report["axis_a_homophone_recall"]["overall"]
    b1 = report["axis_b1_compound_pairs"]
    b2 = report["axis_b2_predicate_pairs"]
    c = report["axis_c_domains"]
    c_ov = c["overall"]
    d = report["axis_d_bilingual_stress"]
    e = report.get("axis_e_bidirectional_context", {})
    e_ov = e.get("overall", {})

    lines = [
        f"# Kaeru-Bench v{KAERU_BENCH_VERSION} Report: `{name}`",
        "",
        f"- **Split**: `{report.get('split', 'dev')}` | **Elapsed**: `{report.get('elapsed_s', 0)}s`",
        f"- **Greedy**: JP-Core **`{comp['jp_core_greedy']:.2f}`** / Bilingual-All **`{comp['bilingual_all_greedy']:.2f}`**",
        f"- **Beam**: JP-Core **`{comp['jp_core_beam']:.2f}`** / Bilingual-All **`{comp['bilingual_all_beam']:.2f}`**",
        "",
        "## 5-Axis Overview (Greedy vs Beam)",
        "",
        "| Axis | Greedy（貪欲） | Beam（`beam=4` / `beam=10`） |",
        "| :--- | :--- | :--- |",
        f"| **A. 同音異義語網羅** (`n={a['n']}`) | *(多候補生成専用)* | R@5 `{a['recall_at_5_pct']:.1f}%` / R@8 `{a['recall_at_8_pct']:.1f}%` / **R@10 `{a['recall_at_10_pct']:.1f}%`** / FullSet@10 `{a['full_set_hit_at_10_pct']:.1f}%` |",
        f"| **B1. 熟語ペア** (`n={b1['n_cases']}`, {b1['n_groups']} grp) | Top-1 **`{b1['greedy_top1_pct']:.1f}%`** (Pair `{b1['greedy_pair_exact_pct']:.1f}%`) | Beam-1 **`{b1['beam1_top1_pct']:.1f}%`** (Pair `{b1['beam1_pair_exact_pct']:.1f}%`) / Top-3 **`{b1['beam3_pct']:.1f}%`** |",
        f"| **B2. 述語ペア** (`n={b2['n_cases']}`, {b2['n_groups']} grp) | Top-1 **`{b2['greedy_top1_pct']:.1f}%`** (Pair `{b2['greedy_pair_exact_pct']:.1f}%`) | Beam-1 **`{b2['beam1_top1_pct']:.1f}%`** (Pair `{b2['beam1_pair_exact_pct']:.1f}%`) / Top-3 **`{b2['beam3_pct']:.1f}%`** |",
        f"| **C. 10分野＋長文** (`n={c_ov['n']}`) | Top-1 **`{c_ov['greedy_top1_pct']:.1f}%`** (CER `{c_ov['greedy_cer_pct']:.2f}%`) | Beam-1 **`{c_ov['beam1_top1_pct']:.1f}%`** (CER `{c_ov['beam1_cer_pct']:.2f}%`) / Top-3 **`{c_ov['beam3_pct']:.1f}%`** |",
        f"| **D. 日英・スペル** (`n={d['overall']['n']}`) | EnJP `{d.get('en_in_jp', {}).get('top1_pct', 0):.1f}%` / EnSp `{d.get('en_spell', {}).get('top1_pct', 0):.1f}%` / Guard `{d.get('en_clean_guard', {}).get('top1_pct', 0):.1f}%` | Beam-1 `{d['overall'].get('beam1_top1_pct', d['overall']['top1_pct']):.1f}%` / Top-3 `{d['overall'].get('beam3_pct', 0):.1f}%` |",
    ]
    if e_ov:
        e_b1 = e_ov.get("with_right_beam1_top1_pct")
        e_b1_str = f"Beam-1 **`{e_b1:.1f}%`** / " if e_b1 is not None else ""
        lines.append(
            f"| **E. 左右文脈 BOR** (`n={e_ov['n_cases']}`, {e_ov['n_groups']} grp) | With-R **`{e_ov['with_right_top1_pct']:.1f}%`** (Pair `{e_ov['with_right_pair_exact_pct']:.1f}%`, Gain `{e_ov['right_context_gain_pt']:+.1f}pt`) | {e_b1_str}Top-3 **`{e_ov['with_right_top3_pct']:.1f}%`** |"
        )
    lines.extend([
        "",
        "## Axis C Per-Domain Breakdown (Weakest → Strongest by Greedy)",
        "",
        "| Domain | Label | n | Greedy Top-1 (CER↓) | Beam-1 Top-1 (CER↓) | Top-3 |",
        "| :--- | :--- | ---: | ---: | ---: | ---: |",
    ])
    doms = [(k, v) for k, v in c.items() if k != "overall"]
    doms.sort(key=lambda kv: kv[1]["greedy_top1_pct"])
    for dk, dv in doms:
        lines.append(
            f"| `{dk}` | {DOMAIN_LABELS.get(dk, dk)} | {dv['n']} | `{dv['greedy_top1_pct']:.1f}%` ({dv['greedy_cer_pct']:.2f}%) | `{dv['beam1_top1_pct']:.1f}%` ({dv['beam1_cer_pct']:.2f}%) | `{dv['beam3_pct']:.1f}%` |"
        )
    lines.append("")
    return "\n".join(lines)


def cmd_eval(args: argparse.Namespace) -> None:
    from benchmarks.kaeru_bench.evaluator import evaluate_diag

    bench_path = Path(args.bench_json) if args.bench_json else SPLIT_PATHS[args.split]
    ckpt = Path(args.model)
    tok_dir = Path(args.tokenizer) if args.tokenizer else ckpt
    out_json = Path(args.out) if args.out else None

    report = evaluate_diag(
        ckpt_dir=ckpt,
        tokenizer_dir=tok_dir,
        bench_json=bench_path,
        out_json=None,
        device=args.device,
        batch_size=args.batch_size,
        recall_beams=args.recall_beams,
    )
    model_name = args.name or (ckpt.name if ckpt.exists() else str(args.model).replace("/", "_"))
    report["kaeru_bench_version"] = KAERU_BENCH_VERSION
    report["model_name"] = model_name
    report["kaeru_bench_score"] = compute_composite_scores(report)

    if out_json is not None:
        out_json.parent.mkdir(parents=True, exist_ok=True)
        out_json.write_text(json.dumps(report, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
        print(f"[kaeru-bench] Saved JSON report -> {out_json}")

    comp = report["kaeru_bench_score"]
    print(f"[kaeru-bench] {model_name}: JP-Core={comp['jp_core']:.2f} | Bilingual-All={comp['bilingual_all']:.2f}")

    if args.md:
        md_path = Path(args.md)
        md_path.parent.mkdir(parents=True, exist_ok=True)
        md_path.write_text(_render_single_markdown(model_name, report), encoding="utf-8")
        print(f"[kaeru-bench] Saved Markdown card -> {md_path}")


def _build_compare_markdown(
    entries: list[tuple[str, dict[str, Any]]],
    include_domains: bool = False,
    sort_by: str = "bilingual_all",
) -> str:
    rows = []
    for name, rep in entries:
        comp = compute_composite_scores(rep)
        rows.append((comp[sort_by], comp, name, rep))
    rows.sort(key=lambda x: x[0], reverse=True)

    split_label = rows[0][3].get("split", "dev") if rows else "dev"
    lines = [
        f"# Kaeru-Bench v{KAERU_BENCH_VERSION} Leaderboard (`{split_label}` split)",
        "",
        "> Pure BF16 model capability (no external reranker or lexicon assist), evaluated on 1,073 `dev` cases across 5 axes.",
        ">",
        "> - **JP-Core** = `0.25·A(R@10) + 0.15·B1 + 0.15·B2 + 0.25·C + 0.20·E(With-R)` (Japanese-only composite)",
        "> - **Bilingual-All** = `0.85·JP-Core + 0.15·D(Overall)` (D includes 38 JP+EN cases, not just `EnSp`/`Guard`)",
        "> - **Metrics**: `R@10`/`FullSet` = top-10 homophone recall / all-homophone hit rate; `Pair` = all cases in a homophone group correct; `CER↓` = character error rate; `EnSp`/`Guard` = EN spell repair (8) / clean EN guard (15); `With-R`/`Gain` = right-context Top-1 / gain over no right context; `G/B1/T3` = Greedy / Beam-1 / Top-3.",
        "",
        "## 1. Greedy",
        "",
        "| Rank | Model | **JP-Core** | **Bilingual-All** | **A: 同音網羅**<br>R@10 / FullSet | **B1: 熟語**<br>Greedy (Pair) | **B2: 述語**<br>Greedy (Pair) | **C: 10分野**<br>Greedy (CER↓) | **C10: 長文**<br>Greedy (CER↓) | **D: 日英**<br>EnSp / Guard | **E: 左右文脈**<br>With-R (Pair / Gain) |",
        "| ---: | :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |",
    ]
    for rank, (_, comp, name, rep) in enumerate(rows, start=1):
        a = rep["axis_a_homophone_recall"]["overall"]
        b1 = rep["axis_b1_compound_pairs"]
        b2 = rep["axis_b2_predicate_pairs"]
        c_ov = rep["axis_c_domains"]["overall"]
        c10 = rep["axis_c_domains"].get("C10_long_30_60", {})
        d = rep["axis_d_bilingual_stress"]
        e_ov = rep.get("axis_e_bidirectional_context", {}).get("overall", {})
        ensp = d.get("en_spell", {}).get("top1_pct", 0.0)
        engd = d.get("en_clean_guard", {}).get("top1_pct", 0.0)
        e_cell = (
            f"`{e_ov['with_right_top1_pct']:.1f}%` ({e_ov['with_right_pair_exact_pct']:.1f} / {e_ov['right_context_gain_pt']:+.1f}pt)"
            if e_ov
            else "—"
        )
        lines.append(
            f"| {rank} | **`{name}`** | **`{comp['jp_core_greedy']:.1f}`** | **`{comp['bilingual_all_greedy']:.1f}`** "
            f"| `{a['recall_at_10_pct']:.1f}` / `{a['full_set_hit_at_10_pct']:.1f}%` "
            f"| `{b1['greedy_top1_pct']:.1f}%` ({b1['greedy_pair_exact_pct']:.1f}) "
            f"| `{b2['greedy_top1_pct']:.1f}%` ({b2['greedy_pair_exact_pct']:.1f}) "
            f"| `{c_ov['greedy_top1_pct']:.1f}%` ({c_ov['greedy_cer_pct']:.2f}%) "
            f"| `{c10.get('greedy_top1_pct', 0):.1f}%` ({c10.get('greedy_cer_pct', 0):.2f}%) "
            f"| `{ensp:.1f}` / `{engd:.1f}%` "
            f"| {e_cell} |"
        )

    beam_sort_key = "jp_core_beam" if sort_by == "jp_core" else "bilingual_all_beam"
    beam_rows = sorted(rows, key=lambda x: x[1][beam_sort_key], reverse=True)
    lines.extend([
        "",
        "## 2. Beam (`Beam-1 / Top-3`)",
        "",
        "| Rank | Model | **JP-Core (Beam)** | **Bilingual (Beam)** | **A: 同音網羅**<br>R@5 / R@10 / FullSet | **B1: 熟語**<br>Beam1 (Pair / Top3) | **B2: 述語**<br>Beam1 (Pair / Top3) | **C: 10分野**<br>Beam1 (CER↓ / Top3) | **C10: 長文**<br>Beam1 (CER↓ / Top3) | **E: 左右文脈**<br>Beam1 / Top3 |",
        "| ---: | :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |",
    ])
    for rank, (_, comp, name, rep) in enumerate(beam_rows, start=1):
        a = rep["axis_a_homophone_recall"]["overall"]
        b1 = rep["axis_b1_compound_pairs"]
        b2 = rep["axis_b2_predicate_pairs"]
        c_ov = rep["axis_c_domains"]["overall"]
        c10 = rep["axis_c_domains"].get("C10_long_30_60", {})
        e_ov = rep.get("axis_e_bidirectional_context", {}).get("overall", {})
        if e_ov:
            eb1 = e_ov.get("with_right_beam1_top1_pct")
            eb1_s = f"`{eb1:.1f}%`" if eb1 is not None else f"`{e_ov['with_right_top1_pct']:.1f}%`*"
            e_cell = f"{eb1_s} / **`{e_ov['with_right_top3_pct']:.1f}%`**"
        else:
            e_cell = "—"
        lines.append(
            f"| {rank} | **`{name}`** | **`{comp['jp_core_beam']:.1f}`** | **`{comp['bilingual_all_beam']:.1f}`** "
            f"| `{a['recall_at_5_pct']:.1f}` / `{a['recall_at_10_pct']:.1f}` / `{a['full_set_hit_at_10_pct']:.1f}%` "
            f"| `{b1['beam1_top1_pct']:.1f}%` ({b1['beam1_pair_exact_pct']:.1f} / `{b1['beam3_pct']:.1f}%`) "
            f"| `{b2['beam1_top1_pct']:.1f}%` ({b2['beam1_pair_exact_pct']:.1f} / `{b2['beam3_pct']:.1f}%`) "
            f"| `{c_ov['beam1_top1_pct']:.1f}%` ({c_ov['beam1_cer_pct']:.2f}% / `{c_ov['beam3_pct']:.1f}%`) "
            f"| `{c10.get('beam1_top1_pct', 0):.1f}%` ({c10.get('beam1_cer_pct', 0):.2f}% / `{c10.get('beam3_pct', 0):.1f}%`) "
            f"| {e_cell} |"
        )
    lines.append("")
    lines.append("> `*` Models without Beam-1 right-context scores show Greedy With-R Top-1 alongside Beam Top-3 (and substitute Greedy D/E scores in the Beam composites).")

    if include_domains and rows:
        domain_keys = sorted(k for k in rows[0][3]["axis_c_domains"].keys() if k != "overall")
        lines.extend([
            "",
            "## 3. Axis C: 10-Domain Breakdown (`Greedy / Beam-1`)",
            "",
            "| Model | " + " | ".join(f"{DOMAIN_LABELS.get(k, k)}" for k in domain_keys) + " | **Overall (G / B1 / T3)** |",
            "| :--- | " + " | ".join("---:" for _ in domain_keys) + " | ---: |",
        ])
        for _, _, name, rep in rows:
            cd = rep["axis_c_domains"]
            vals = " | ".join(
                f"`{cd.get(k, {}).get('greedy_top1_pct', 0):.0f}/{cd.get(k, {}).get('beam1_top1_pct', 0):.0f}`"
                for k in domain_keys
            )
            ov = cd["overall"]
            lines.append(
                f"| `{name}` | {vals} | **`{ov['greedy_top1_pct']:.1f} / {ov['beam1_top1_pct']:.1f} / {ov['beam3_pct']:.1f}%`** |"
            )

    lines.append("")
    return "\n".join(lines)


def cmd_compare(args: argparse.Namespace) -> None:
    paths: list[Path] = [Path(p) for p in args.files] if args.files else sorted(RESULTS_DIR.glob("*.json"))
    if not paths:
        print(f"No result JSON files found (checked {RESULTS_DIR}).", file=sys.stderr)
        sys.exit(1)

    entries = [_load_report(p) for p in paths]
    md = _build_compare_markdown(entries, include_domains=args.domains, sort_by=args.sort_by)
    print(md)
    if args.md:
        out = Path(args.md)
        out.parent.mkdir(parents=True, exist_ok=True)
        out.write_text(md, encoding="utf-8")
        print(f"[kaeru-bench] Wrote leaderboard -> {out}")


def cmd_inspect(args: argparse.Namespace) -> None:
    path = Path(args.result)
    name, rep = _load_report(path)
    if str(rep.get("split", "")).lower() == "blind":
        print(
            "[kaeru-bench] Anti-leakage guard: refusing to inspect raw failure cases from the `blind` split.",
            file=sys.stderr,
        )
        sys.exit(2)

    comp = compute_composite_scores(rep)
    print(f"=== Kaeru-Bench Inspect: {name} (JP-Core={comp['jp_core']:.2f}, Bilingual-All={comp['bilingual_all']:.2f}) ===")
    axes_to_show = [args.axis.upper()] if args.axis else ["A", "B1", "B2", "C", "D", "E"]
    lim = args.limit

    if "A" in axes_to_show:
        print("\n[Axis A] Worst Homophone Recall Misses:")
        for item in rep.get("axis_a_worst_samples", [])[:lim]:
            print(f"  reading={item.get('reading')} | missing={item.get('missing')} | got={item.get('got', [])[:5]}")

    if "B1" in axes_to_show:
        print("\n[Axis B1] Compound Pair Misses:")
        for m in rep.get("axis_b1_compound_pairs", {}).get("sample_misses", [])[:lim]:
            print(f"  ctx='{m.get('ctx')}' reading='{m.get('reading')}' | gold='{m.get('expected')}' | greedy='{m.get('greedy')}' | top3={m.get('top3')}")

    if "B2" in axes_to_show:
        print("\n[Axis B2] Predicate Pair Misses:")
        for m in rep.get("axis_b2_predicate_pairs", {}).get("sample_misses", [])[:lim]:
            print(f"  ctx='{m.get('ctx')}' reading='{m.get('reading')}' | gold='{m.get('expected')}' | greedy='{m.get('greedy')}' | top3={m.get('top3')}")

    if "C" in axes_to_show:
        print("\n[Axis C] Domain Conversion Misses:")
        cd = rep.get("axis_c_domains", {})
        doms = [args.domain] if args.domain else sorted(k for k in cd if k != "overall")
        for dk in doms:
            dv = cd.get(dk)
            if not dv:
                continue
            misses = dv.get("sample_misses", [])
            if not misses:
                continue
            print(f"  -- {dk} ({DOMAIN_LABELS.get(dk, dk)}): Top-1={dv['greedy_top1_pct']:.1f}% CER={dv['greedy_cer_pct']:.2f}% --")
            for m in misses[:lim]:
                print(f"     gold='{m.get('expected')}' | greedy='{m.get('greedy')}'")

    if "D" in axes_to_show:
        print("\n[Axis D] Bilingual / Stress Misses:")
        for sk, sv in sorted(rep.get("axis_d_bilingual_stress", {}).items()):
            if sk == "overall":
                continue
            misses = sv.get("sample_misses", [])
            if misses:
                print(f"  -- {sk} (Top-1={sv['top1_pct']:.1f}%) --")
                for m in misses[:lim]:
                    print(f"     in='{m.get('in')}' | gold='{m.get('expected')}' | pred='{m.get('pred')}'")

    if "E" in axes_to_show:
        print("\n[Axis E] Bidirectional / Right-Context (BOR) Misses:")
        for ek in ("E1_right_only", "E2_left_and_right"):
            ev = rep.get("axis_e_bidirectional_context", {}).get(ek)
            if not ev:
                continue
            misses = ev.get("sample_misses", [])
            if misses:
                print(f"  -- {ek} (With-R={ev['with_right_top1_pct']:.1f}%, Gain={ev['right_context_gain_pt']:+.1f}pt) --")
                for m in misses[:lim]:
                    print(f"     '{m.get('left')}' [{m.get('reading')}] '{m.get('right')}' | gold='{m.get('expected')}' | with_R='{m.get('pred_with_right')}' | no_R='{m.get('pred_no_right')}'")


def cmd_rebuild(_args: argparse.Namespace) -> None:
    builder = PACKAGE_DIR / "builder.py"
    subprocess.run([sys.executable, str(builder)], check=True)


def build_parser() -> argparse.ArgumentParser:
    ap = argparse.ArgumentParser(
        prog="kaeru-bench",
        description=f"Kaeru-Bench v{KAERU_BENCH_VERSION} — 5-Axis Japanese & Bilingual IME Diagnostic Benchmark CLI",
    )
    sub = ap.add_subparsers(dest="command", required=True)

    p_info = sub.add_parser("info", help="Show Kaeru-Bench suite counts, axes, and saved reports")
    p_info.set_defaults(func=cmd_info)

    p_eval = sub.add_parser("eval", help="Evaluate a HuggingFace / local causal IME model on Kaeru-Bench")
    p_eval.add_argument("model", help="Local checkpoint directory or HuggingFace model ID")
    p_eval.add_argument("--name", default=None, help="Display label for the model in reports/leaderboards")
    p_eval.add_argument("--split", choices=["dev", "blind"], default="dev", help="Benchmark split (default: dev)")
    p_eval.add_argument("--bench-json", default=None, help="Custom benchmark JSON path (overrides --split)")
    p_eval.add_argument("--tokenizer", default=None, help="Tokenizer dir/ID (defaults to model path)")
    p_eval.add_argument("--out", default=None, help="Output JSON report path")
    p_eval.add_argument("--md", default=None, help="Optional Markdown report card output path")
    p_eval.add_argument("--device", default=None, help="cuda or cpu (auto-detected if omitted)")
    p_eval.add_argument("--batch-size", type=int, default=64)
    p_eval.add_argument("--recall-beams", type=int, default=10)
    p_eval.set_defaults(func=cmd_eval)

    p_cmp = sub.add_parser("compare", help="Compare multiple result JSONs and generate a leaderboard")
    p_cmp.add_argument("files", nargs="*", help="Result JSON paths (defaults to benchmarks/kaeru_bench/results/*.json)")
    p_cmp.add_argument("--domains", action="store_true", help="Include 10-domain (C01-C10) heatmap table")
    p_cmp.add_argument("--sort-by", choices=["bilingual_all", "jp_core"], default="bilingual_all")
    p_cmp.add_argument("--md", default=None, help="Write Markdown leaderboard to file")
    p_cmp.set_defaults(func=cmd_compare)

    p_insp = sub.add_parser("inspect", help="Inspect failure cases from a Dev result JSON (blocks blind split)")
    p_insp.add_argument("result", help="Path to a Kaeru-Bench result JSON file")
    p_insp.add_argument("--axis", choices=["A", "B1", "B2", "C", "D", "E", "a", "b1", "b2", "c", "d", "e"], default=None)
    p_insp.add_argument("--domain", default=None, help="Filter Axis C to a specific domain (e.g. C07_daily_cooking)")
    p_insp.add_argument("--limit", type=int, default=10, help="Max failure samples per section")
    p_insp.set_defaults(func=cmd_inspect)

    p_reb = sub.add_parser("rebuild", help="Rebuild and re-verify Dev/Blind JSONs with Sudachi-Full")
    p_reb.set_defaults(func=cmd_rebuild)

    return ap


def main() -> None:
    parser = build_parser()
    args = parser.parse_args()
    args.func(args)
