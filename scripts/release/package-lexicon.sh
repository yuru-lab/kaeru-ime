#!/usr/bin/env bash
# Package OS-independent permissive lexicon & Micro-GraphRAG assets for GitHub Releases:
#   - dist/kaeru-lexicon-v2.tar.gz
#   - dist/kaeru-lexicon-v2.zip
#
# All bundled assets are 100% permissive (Apache-2.0 / BSD-3-Clause / ODC-By 1.0 / MIT)
# with full upstream LICENSE / LEGAL notices included.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
LEX_DIR="${1:-$ROOT/.experiments/v2-assets/lexicon}"
OUT_DIR="$ROOT/dist"
STAGE="$(mktemp -d)"
trap 'rm -rf "$STAGE"' EXIT

REQUIRED=(
  "vocab_trie.klex"
  "kanji_readings.klex"
  "knowledge.kgraph"
  "english_freq.tsv"
  "english_bigram.tsv"
)

for f in "${REQUIRED[@]}"; do
  if [[ ! -f "$LEX_DIR/$f" ]]; then
    echo "Missing required lexicon asset: $LEX_DIR/$f" >&2
    exit 1
  fi
done

PACK_DIR="$STAGE/kaeru-lexicon-v2"
mkdir -p "$PACK_DIR/licenses" "$OUT_DIR"

for f in "${REQUIRED[@]}"; do
  cp -f "$LEX_DIR/$f" "$PACK_DIR/$f"
done

cp -f "$ROOT/LICENSE" "$PACK_DIR/LICENSE"
cp -f "$ROOT/licenses/Apache-2.0.txt" "$PACK_DIR/licenses/"
cp -f "$ROOT/licenses/SudachiDict-LEGAL.txt" "$PACK_DIR/licenses/"
cp -f "$ROOT/licenses/ODC-By-1.0.txt" "$PACK_DIR/licenses/"
cp -f "$ROOT/licenses/SymSpell-LICENSE.txt" "$PACK_DIR/licenses/"

cat > "$PACK_DIR/NOTICE.txt" <<'EOF'
Kaeru IME Lexicon & Micro-GraphRAG Asset Pack (v2)
==================================================

This archive contains ONLY permissive-licensed binary lexicons and graph indexes.
Neural model weights (zenz-v3.2-small, CC-BY-SA 4.0) are NOT bundled here and are
downloaded separately via download-model.sh / download-model.ps1.

Included Assets & Upstream Licenses:
1. vocab_trie.klex, kanji_readings.klex
   - Compiled from SudachiDict (Apache-2.0, Copyright Works Applications Co., Ltd.)
     and Kaeru IME data/modern_extra_dict.tsv (BSD-3-Clause).
   - Modification notice: Transformed offline by tools/build_lexicon.py into zero-copy
     mmap binary indexes (KRUVOC01 / KRUKLX01).
   - Includes required upstream notices from SudachiDict LEGAL (UniDic BSD-3-Clause,
     NEologd / Hatena Keyword / Japan Post / Station / Personal Name attributions).
   - See: licenses/Apache-2.0.txt and licenses/SudachiDict-LEGAL.txt

2. knowledge.kgraph
   - Co-occurrence Micro-GraphRAG index (KRUGPH01) built offline by
     tools/build_knowledge_graph.py from FineWeb-2 jpn_Jpan (ODC-By 1.0,
     HuggingFaceFW/fineweb-2) analyzed with SudachiPy (Apache-2.0).
   - See: licenses/ODC-By-1.0.txt, licenses/Apache-2.0.txt, licenses/SudachiDict-LEGAL.txt

3. english_freq.tsv, english_bigram.tsv
   - Compiled from wolfgarbe/SymSpell (MIT License, Copyright (c) 2018 Wolf Garbe).
   - See: licenses/SymSpell-LICENSE.txt
EOF

tar -C "$STAGE" -czf "$OUT_DIR/kaeru-lexicon-v2.tar.gz" kaeru-lexicon-v2
if command -v zip >/dev/null 2>&1; then
  (cd "$STAGE" && zip -qr "$OUT_DIR/kaeru-lexicon-v2.zip" kaeru-lexicon-v2)
fi

(cd "$OUT_DIR" && sha256sum kaeru-lexicon-v2.* > kaeru-lexicon-v2.sha256)
ls -lh "$OUT_DIR"/kaeru-lexicon-v2.*
