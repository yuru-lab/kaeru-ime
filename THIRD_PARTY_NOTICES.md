# Third-Party Notices

This repository contains original Kaeru IME source code and auxiliary data tables (`data/*.tsv`) licensed under **BSD-3-Clause** (see [`LICENSE`](LICENSE)).

All binary release archives produced by `scripts/release/` bundle **only permissive-licensed components** (BSD-3-Clause / Apache-2.0 / MIT / ODC-By 1.0) together with their full upstream license texts under `licenses/`. Neural model weights licensed under CC-BY-SA 4.0 are **never** bundled in this repository or in permissive release archives and are downloaded directly by users from Hugging Face.

---

## Bundled / Redistributable Components (Permissive Licenses)

- **llama.cpp** (`ggml-org/llama.cpp`)
  - **License**: MIT (`licenses/llama.cpp-LICENSE.txt`)
  - **Usage**: Local CPU/GPU inference runtime (`libllama.so` / `libllama.dylib` / `llama.dll` + `ggml*`) dynamically loaded via `dlopen` / `LoadLibraryExW` (`crates/kaeru-engine/src/llama_ffi.rs`).

- **SudachiDict** (`WorksApplications/SudachiDict`)
  - **License**: Apache-2.0 (`licenses/Apache-2.0.txt`) + upstream `LEGAL` notices (`licenses/SudachiDict-LEGAL.txt`, including UniDic BSD-3-Clause and NEologd / Hatena Keyword / Japan Post / Station / Personal Name attributions).
  - **Usage**: Compiled offline by `tools/build_lexicon.py` into zero-copy binary indexes (`vocab_trie.klex`, `kanji_readings.klex`) distributed in `kaeru-lexicon`.

- **FineWeb-2 (`jpn_Jpan`)** (`HuggingFaceFW/fineweb-2`)
  - **License**: ODC-By 1.0 (`licenses/ODC-By-1.0.txt`)
  - **Usage**: Used offline by `tools/build_knowledge_graph.py` (with SudachiPy, Apache-2.0) to construct the compact co-occurrence Micro-GraphRAG index (`knowledge.kgraph`) distributed in `kaeru-lexicon`.

- **SymSpell English Frequency & Bigram Dictionaries** (`wolfgarbe/SymSpell`)
  - **License**: MIT (`licenses/SymSpell-LICENSE.txt`, Copyright (c) 2018 Wolf Garbe)
  - **Usage**: Compiled into `english_freq.tsv` and `english_bigram.tsv` for Pure-Rust English spell correction and contextual word completion (`crates/kaeru-engine/src/english.rs`).

- **Rust & Desktop Dependencies** (`Cargo.toml` / `apps/kaeru-settings/` / `platforms/windows/kaeru-tsf/`)
  - [`rfd`](licenses/rfd-MIT.txt): MIT, native save dialog for dictionary export.
  - `serde`, `serde_json`, `libc`, `tauri`, `windows`, `windows-core`: Dual-licensed under `MIT OR Apache-2.0`.

## Dynamically Loaded System Libraries (Not Redistributed)

- **IBus** (`libibus-1.0.so.5`, Linux)
  - **License**: LGPL-2.1-or-later
  - **Usage**: Dynamically loaded at runtime via `dlopen` on Linux (`src/ibus/linux_ffi.rs`); not linked or redistributed.

## External Model Weights (Downloaded Separately — Not Redistributed)

- **Kaeru Models (`kaeru-large` / `kaeru-medium` / `kaeru-small`)**
  - **License**: **CC-BY-SA 4.0**
  - **Training Data & Attributions**: Trained from scratch on Japanese Wikipedia (CC-BY-SA 4.0), `HuggingFaceFW/fineweb-2` & `fineweb-edu` (ODC-By 1.0), `Miwa-Keita/zenz-v2.5-dataset` (CC-BY-SA 4.0, Keita Miwa), Japanese Wikipedia Typo Dataset v2 (CC-BY-SA 3.0, Kyoto University), `nu-dialogue/real-persona-chat` (CC-BY-SA 4.0), Tatoeba (CC-BY 2.0), `OpenAssistant/oasst1` (Apache-2.0), StackExchange (CC-BY-SA 4.0), Wikipedia Common Misspellings (CC-BY-SA 4.0), and Birkbeck/Aspell spelling error corpora (Roger Mitton).
  - **Usage**: Downloaded directly from Hugging Face via `scripts/release/download-model.sh` or `scripts/release/download-model.ps1`. Kaeru IME source code and lexicon archives remain strictly separate under their respective permissive licenses.

- **zenz-v3.2-small-gguf** (`Miwa-Keita/zenz-v3.2-small-gguf`, optional fallback)
  - **License**: **CC-BY-SA 4.0** (derived from `ku-nlp/gpt2-small-japanese-char` CC-BY-SA 4.0 and `Miwa-Keita/zenz-v2.5-dataset`).
  - **Attribution**: Keita Miwa (`Miwa-Keita/zenz-*`), Kyoto University Kurohashi-Chu-Murawaki Lab (`ku-nlp/gpt2-small-japanese-char`).
