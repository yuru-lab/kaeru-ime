"""Kaeru-Bench v1 — Comprehensive 5-Axis Japanese & Bilingual IME Diagnostic Benchmark."""

from pathlib import Path

KAERU_BENCH_VERSION = "1.0"
BENCHMARKS_DIR = Path(__file__).resolve().parent.parent
PACKAGE_DIR = Path(__file__).resolve().parent
RESULTS_DIR = PACKAGE_DIR / "results"

SPLIT_PATHS = {
    "dev": BENCHMARKS_DIR / "cases_v11_diag_dev.json",
    "blind": BENCHMARKS_DIR / "cases_v11_diag_blind.json",
}

DOMAIN_LABELS = {
    "C01_it_ai": "IT・AI・開発",
    "C02_business_finance": "ビジネス・金融",
    "C03_law_politics": "法律・政治",
    "C04_medical_bio": "医療・生物",
    "C05_science_eng": "理工・数学",
    "C06_history_culture": "歴史・文化",
    "C07_daily_cooking": "日常・料理",
    "C08_slang_colloquial": "口語・ネット",
    "C09_modern_proper": "現代固有名詞",
    "C10_long_30_60": "現代長文(30-60字)",
}
