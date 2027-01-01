# Third-Party Notices

This repository contains original Kaeru IME source code and auxiliary data tables (`data/*.tsv`) licensed under **BSD-3-Clause** (see [`LICENSE`](LICENSE)).

All binary release archives produced by `scripts/release/` bundle **only permissive-licensed components** (BSD-3-Clause / Apache-2.0 / MIT) together with their full upstream license texts under `licenses/`. External neural model weights are **never** bundled in this repository or in permissive release archives and are downloaded directly by users from Hugging Face.

---

## Bundled / Redistributable Components (Permissive Licenses)

- **SudachiDict** (`WorksApplications/SudachiDict`)
  - **License**: Apache-2.0 (`licenses/Apache-2.0.txt`) + upstream `LEGAL` notices (`licenses/SudachiDict-LEGAL.txt`, including UniDic BSD-3-Clause and NEologd / Hatena Keyword / Japan Post / Station / Personal Name attributions).
  - **Usage**: Compiled offline by `tools/build_lexicon.py` into zero-copy binary indexes (`vocab_trie.klex`, `kanji_readings.klex`) distributed in `kaeru-lexicon`.

- **SymSpell English Frequency & Bigram Dictionaries** (`wolfgarbe/SymSpell`)
  - **License**: MIT (`licenses/SymSpell-LICENSE.txt`, Copyright (c) 2018 Wolf Garbe)
  - **Usage**: Compiled into `english_freq.tsv` and `english_bigram.tsv` for Pure Rust English spell correction and contextual word completion (`crates/kaeru-engine/src/english.rs`).

- **Rust & Desktop Dependencies** (`Cargo.toml` / `apps/kaeru-settings/` / `platforms/windows/kaeru-tsf/`)
  - [`rfd`](licenses/rfd-MIT.txt): MIT, native save dialog for dictionary export.
  - `ndarray`, `serde`, `serde_json`, `libc`, `tauri`, `windows`, `windows-core`: Dual-licensed under `MIT OR Apache-2.0`.

## Dynamically Loaded System Libraries (Not Redistributed)

- **IBus** (`libibus-1.0.so.5`, Linux)
  - **License**: LGPL-2.1-or-later
  - **Usage**: Dynamically loaded at runtime via `dlopen` on Linux (`src/ibus/linux_ffi.rs`); not linked or redistributed.

## External Model Weights (Downloaded Separately — Not Redistributed)

- **Kaeru v2 (`Yurup/kaeru-models-v2` — `kaeru-v2-20m`)**
  - **Per-file licenses**:
    - `explorer.k3` (1.47 MiB) & `charlm.kclm` (18.39 MiB): **CC-BY-SA-4.0** (trained on `HuggingFaceFW/fineweb-2` under ODC-By 1.0, Japanese Wikipedia under CC-BY-SA 4.0, SudachiDict under Apache-2.0, and Mozc under BSD-3-Clause; see `licenses/ODC-By-1.0.txt` and the Hugging Face model card at `https://huggingface.co/Yurup/kaeru-models-v2`).
    - `words.klex` & `bilingual_spare.klex`: **Apache-2.0** (derived from SudachiDict).
    - `reserve.klex`: **BSD-3-Clause** (derived from Mozc dictionary).
  - **Usage**: Downloaded directly from Hugging Face via Kaeru Settings, `scripts/release/download-model.sh`, or `scripts/release/download-model.ps1`. Kaeru IME source code and lexicon archives remain strictly separate under their respective permissive licenses.
