"""Minimal PUA prompt formatting, kana helpers, and anti-leakage index for Kaeru-Bench."""

from __future__ import annotations

import json
import os
import unicodedata
from pathlib import Path
from typing import Any, Iterable

# PUA control tokens compatible with `crates/kaeru-engine/src/decoder.rs` (`PromptFormat::ZenzV3`)
# and `LlamaRuntime::is_zenz_model()`.
BOI = "\uee00"  # Beginning of Input reading
BOO = "\uee01"  # Beginning of Output surface
BOC = "\uee02"  # Beginning of Left Context
BOTAG = "\uee03"  # Optional legacy task/style/typo tag prefix
BOR = "\uee07"  # Beginning of Right Context
TAG_TYPO = "\uee09"  # Single-token typo-correction tag
TAG_PRED = "\uee0a"  # Single-token prediction/completion tag
TAG_EN = "\uee0b"  # Single-token English conversion/homophone tag
PUA_TOKENS: list[str] = [chr(0xEE00 + i) for i in range(16)]

_HIRA_START = ord("ぁ")
_HIRA_END = ord("ゖ")
_KATA_START = ord("ァ")
_KATA_END = ord("ヶ")
_KANA_OFFSET = _KATA_START - _HIRA_START


def hira_to_kata(text: str) -> str:
    """Convert hiragana characters to katakana, preserving everything else."""
    out: list[str] = []
    for ch in text:
        code = ord(ch)
        if _HIRA_START <= code <= _HIRA_END:
            out.append(chr(code + _KANA_OFFSET))
        else:
            out.append(ch)
    return "".join(out)


def kata_to_hira(text: str) -> str:
    """Convert katakana characters to hiragana, preserving everything else."""
    out: list[str] = []
    for ch in text:
        code = ord(ch)
        if _KATA_START <= code <= _KATA_END:
            out.append(chr(code - _KANA_OFFSET))
        else:
            out.append(ch)
    return "".join(out)


def normalize_text(text: str) -> str:
    """Canonical normalization for anti-leakage checks: NFKC + lowercase + hiragana + no spaces."""
    if not text:
        return ""
    s = unicodedata.normalize("NFKC", text)
    s = kata_to_hira(s).lower()
    return "".join(s.split())


def _has_single_pua_tags(tokenizer: Any | None) -> bool:
    if tokenizer is None:
        return False
    for ch in (TAG_TYPO, TAG_PRED, TAG_EN):
        ids = tokenizer.encode(ch, add_special_tokens=False)
        if len(ids) != 1:
            return False
    return True


def tokenizer_uses_bos(tokenizer: Any) -> bool:
    """Return False for BOS-less Kaeru tokenizers (`add_bos_token=False` or single PUA tags)."""
    add_bos = getattr(tokenizer, "add_bos_token", None)
    if add_bos is None and getattr(tokenizer, "init_kwargs", None):
        add_bos = tokenizer.init_kwargs.get("add_bos_token")
    if add_bos is False:
        return False
    if _has_single_pua_tags(tokenizer):
        return False
    return True


def resolve_pua_token_id(tokenizer: Any, pua_char: str) -> int | None:
    """Resolve a PUA control token ID safely for both raw-UTF8 and ByteLevel BPE tokenizers."""
    enc = tokenizer.encode(pua_char, add_special_tokens=False)
    if len(enc) == 1:
        return int(enc[0])
    tid = tokenizer.convert_tokens_to_ids(pua_char)
    if isinstance(tid, int) and tid >= 0 and tid != getattr(tokenizer, "unk_token_id", None):
        return tid
    return None


def resolve_all_pua_token_ids(tokenizer: Any) -> list[int]:
    """Return all single-token PUA IDs (`\\uEE00..\\uEE0F`) present in `tokenizer`."""
    ids: list[int] = []
    seen: set[int] = set()
    for ch in PUA_TOKENS:
        tid = resolve_pua_token_id(tokenizer, ch)
        if tid is not None and tid not in seen:
            seen.add(tid)
            ids.append(tid)
    return ids


def format_v3_prompt(
    left_context: str,
    reading_kata: str,
    right_context: str = "",
    tag: str = "",
) -> str:
    """Format a zenz-v3 compatible prompt ending with BOO (`\\uee01`)."""
    parts: list[str] = []
    if left_context:
        parts.append(f"{BOC}{left_context}")
    if right_context:
        parts.append(f"{BOR}{right_context}")
    if tag:
        parts.append(f"{BOTAG}{tag}")
    parts.append(f"{BOI}{hira_to_kata(reading_kata)}{BOO}")
    return "".join(parts)


def format_ime_prompt(
    left_context: str,
    input_text: str,
    right_context: str = "",
    tag: str = "",
    *,
    tokenizer: Any | None = None,
    use_single_pua_tags: bool | None = None,
    convert_kana: bool = True,
) -> str:
    """Format an IME prompt for Kaeru Models (`[\\uee09|\\uee0a|\\uee0b]\\uee02<left>[\\uee07<right>]\\uee00<input>\\uee01`)
    as well as zenz-compatible models (`\\uee03<tag>`)."""
    single_pua = _has_single_pua_tags(tokenizer) if use_single_pua_tags is None else bool(use_single_pua_tags)
    tag_low = (tag or "").strip().lower()
    is_en = tag_low in ("en", "en_spell", "en_predict", "pred_en")
    if single_pua:
        pua_tag = ""
        if tag_low in ("typo",):
            pua_tag = TAG_TYPO
        elif tag_low in ("pred", "prefix_predict", "en_predict", "pred_en"):
            pua_tag = TAG_PRED
        elif tag_low in ("en", "en_spell"):
            pua_tag = TAG_EN
        left = left_context
        if is_en and left and not left[-1].isspace():
            left = left + " "
        body = input_text if (is_en or not convert_kana) else hira_to_kata(input_text)
        parts: list[str] = []
        if pua_tag:
            parts.append(pua_tag)
        if left:
            parts.append(f"{BOC}{left}")
        if right_context:
            parts.append(f"{BOR}{right_context}")
        parts.append(f"{BOI}{body}{BOO}")
        return "".join(parts)

    if is_en:
        parts = [f"{BOC}{left_context}" if left_context else ""]
        if right_context:
            parts.append(f"{BOR}{right_context}")
        parts.append(f"{BOTAG}en{BOI}{input_text}{BOO}")
        return "".join(parts)
    compat_tag = "pred" if tag_low in ("pred", "prefix_predict") else tag
    return format_v3_prompt(left_context, input_text, right_context=right_context, tag=compat_tag)


def atomic_write_json(path: Path, payload: Any) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    tmp = path.with_suffix(path.suffix + ".tmp")
    tmp.write_text(json.dumps(payload, ensure_ascii=False, indent=2), encoding="utf-8")
    os.replace(tmp, path)


def _char_ngrams(text: str, n: int) -> Iterable[str]:
    if len(text) < n:
        return ()
    return (text[i : i + n] for i in range(len(text) - n + 1))


class AntiLeakageIndex:
    """Exact + 10-gram leakage detector across all frozen benchmark suites."""

    def __init__(self, ngram_size: int = 10) -> None:
        self.ngram_size = ngram_size
        self.exact_surfaces: set[str] = set()
        self.exact_readings: set[str] = set()
        self.surface_ngrams: set[str] = set()
        self.reading_ngrams: set[str] = set()
        self.source_counts: dict[str, int] = {}

    def add_surface(self, text: str, source: str = "benchmark") -> None:
        norm = normalize_text(text)
        if not norm:
            return
        self.exact_surfaces.add(norm)
        for ng in _char_ngrams(norm, self.ngram_size):
            self.surface_ngrams.add(ng)
        self.source_counts[source] = self.source_counts.get(source, 0) + 1

    def add_reading(self, reading: str, source: str = "benchmark") -> None:
        norm = normalize_text(reading)
        if not norm:
            return
        if len(norm) >= 4:
            self.exact_readings.add(norm)
        for ng in _char_ngrams(norm, self.ngram_size):
            self.reading_ngrams.add(ng)
        self.source_counts[source] = self.source_counts.get(source, 0) + 1

    def ingest_benchmark_dir(self, bench_dir: Path) -> None:
        ajimee_path = bench_dir / "ajimee_bench_v1.json"
        if ajimee_path.is_file():
            items = json.loads(ajimee_path.read_text(encoding="utf-8"))
            for it in items:
                self.add_reading(it.get("input", ""), "ajimee")
                for exp in it.get("expected_output", []):
                    self.add_surface(exp, "ajimee")
                if it.get("original_text"):
                    self.add_surface(it["original_text"], "ajimee")
                if it.get("context_text"):
                    ctx = it["context_text"]
                    for exp in it.get("expected_output", []):
                        self.add_surface(ctx + exp, "ajimee")

        rank_path = bench_dir / "candidate_ranking_cases.json"
        if rank_path.is_file():
            items = json.loads(rank_path.read_text(encoding="utf-8"))
            for it in items:
                reading = it.get("reading", "")
                gold = it.get("primary_gold", "")
                before = it.get("before", "")
                self.add_reading(reading, "rank20")
                self.add_surface(gold, "rank20")
                if before and gold:
                    self.add_surface(before + gold, "rank20")
                for var in it.get("preferred_variants", []):
                    self.add_surface(var, "rank20")

        ext_path = bench_dir / "suite_extended.json"
        if ext_path.is_file():
            data = json.loads(ext_path.read_text(encoding="utf-8"))
            for _section, rows in data.items():
                if not isinstance(rows, list):
                    continue
                for row in rows:
                    self.add_reading(row.get("reading") or row.get("prefix_reading") or "", "extended")
                    ctx = row.get("context", "")
                    for exp in row.get("expected") or row.get("expected_any") or []:
                        self.add_surface(exp, "extended")
                        if ctx:
                            self.add_surface(ctx + exp, "extended")

        bi_path = bench_dir / "suite_bilingual.json"
        if bi_path.is_file():
            data = json.loads(bi_path.read_text(encoding="utf-8"))
            for _section, rows in data.items():
                if not isinstance(rows, list):
                    continue
                for row in rows:
                    self.add_reading(
                        row.get("reading") or row.get("input") or row.get("prefix") or "",
                        "bilingual",
                    )
                    ctx = row.get("context", "")
                    for exp in row.get("expected") or row.get("expected_any") or []:
                        self.add_surface(exp, "bilingual")
                        if ctx:
                            self.add_surface(ctx + exp, "bilingual")

        sp_path = bench_dir / "suite_sweet_plus.json"
        if sp_path.is_file():
            data = json.loads(sp_path.read_text(encoding="utf-8"))
            cats = data.get("categories", {})
            if isinstance(cats, dict):
                for _section, rows in cats.items():
                    if not isinstance(rows, list):
                        continue
                    for row in rows:
                        self.add_reading(row.get("reading", ""), "sweet_plus")
                        ctx = row.get("context", "")
                        for exp in list(row.get("expected") or []) + list(row.get("relaxed") or []):
                            self.add_surface(exp, "sweet_plus")
                            if ctx:
                                self.add_surface(ctx + exp, "sweet_plus")

        for fname, source in (
            ("suite_unseen_holdout.json", "unseen_holdout"),
            ("suite_blind_holdout.json", "blind_holdout"),
        ):
            p = bench_dir / fname
            if p.is_file():
                data = json.loads(p.read_text(encoding="utf-8"))
                cats = data.get("categories", {})
                if isinstance(cats, dict):
                    for section, rows in cats.items():
                        if not isinstance(rows, list):
                            continue
                        for row in rows:
                            r = row.get("reading") or row.get("input") or row.get("prefix") or ""
                            if len(r) >= 4:
                                self.add_reading(r, source)
                            ctx = row.get("context", "")
                            for exp in list(row.get("expected") or []) + list(row.get("expected_any") or []):
                                es = str(exp)
                                if len(es) >= 4 and (" " in es or section.startswith("jp_")):
                                    self.add_surface(es, source)
                                if ctx and es:
                                    self.add_surface(ctx + es, source)
                                    self.add_surface(ctx.rstrip() + " " + es, source)

    @classmethod
    def from_benchmark_dir(
        cls,
        bench_dir: Path,
        extra_jsonl_paths: list[Path] | None = None,
        ngram_size: int = 10,
    ) -> "AntiLeakageIndex":
        idx = cls(ngram_size=ngram_size)
        idx.ingest_benchmark_dir(bench_dir)
        for p in extra_jsonl_paths or []:
            if p.is_file():
                with p.open("r", encoding="utf-8") as f:
                    for line in f:
                        line = line.strip()
                        if not line:
                            continue
                        obj = json.loads(line)
                        reading = obj.get("reading_kata") or obj.get("reading") or obj.get("input") or ""
                        gold = obj.get("gold") or obj.get("output") or ""
                        left_ctx = obj.get("left_context") or obj.get("context") or ""
                        idx.add_reading(reading, p.stem)
                        idx.add_surface(gold, p.stem)
                        if left_ctx and gold:
                            idx.add_surface(left_ctx + gold, p.stem)
        return idx

    def is_leaked(
        self,
        reading: str,
        surface: str,
        left_context: str = "",
    ) -> tuple[bool, str]:
        norm_surf = normalize_text(surface)
        norm_read = normalize_text(reading)
        norm_full = normalize_text(left_context + surface) if left_context else norm_surf

        if norm_surf and norm_surf in self.exact_surfaces:
            return True, "exact_surface"
        if norm_read and len(norm_read) >= 4 and norm_read in self.exact_readings:
            return True, "exact_reading"
        if norm_full != norm_surf and norm_full in self.exact_surfaces:
            return True, "exact_context_surface"

        for ng in _char_ngrams(norm_surf, self.ngram_size):
            if ng in self.surface_ngrams:
                return True, "ngram_surface"
        if norm_full != norm_surf:
            for ng in _char_ngrams(norm_full, self.ngram_size):
                if ng in self.surface_ngrams:
                    return True, "ngram_context_surface"
        for ng in _char_ngrams(norm_read, self.ngram_size):
            if ng in self.reading_ngrams:
                return True, "ngram_reading"
        return False, ""

    def summary(self) -> dict[str, Any]:
        return {
            "exact_surfaces": len(self.exact_surfaces),
            "exact_readings": len(self.exact_readings),
            "surface_ngrams": len(self.surface_ngrams),
            "reading_ngrams": len(self.reading_ngrams),
            "sources": dict(self.source_counts),
        }
