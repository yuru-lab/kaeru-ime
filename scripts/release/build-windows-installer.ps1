# Build the official single-file Windows GUI Setup Installer (`dist\KaeruIME-Setup-0.3.4-x64.exe`)
# using Inno Setup 6. Bundles ONLY permissive-licensed binaries, lexicon, graph, and upstream licenses.
param(
    [string]$Version = "0.3.4",
    [string]$LlamaDir = "",
    [string]$LexDir = ""
)
$ErrorActionPreference = "Stop"

$Root = (Resolve-Path (Join-Path $PSScriptRoot "..\..")).Path
if ([string]::IsNullOrEmpty($LlamaDir)) {
    $expLlama = Join-Path $Root ".experiments\llama-build-v2\bin\Release"
    if (Test-Path (Join-Path $expLlama "llama.dll")) {
        $LlamaDir = $expLlama
    } elseif (Test-Path "C:\ProgramData\KaeruIME\llama.dll") {
        $LlamaDir = "C:\ProgramData\KaeruIME"
    } else {
        $LlamaDir = $expLlama
    }
}
if ([string]::IsNullOrEmpty($LexDir)) {
    $expLex = Join-Path $Root ".experiments\v2-assets\lexicon"
    $progLex = "C:\ProgramData\KaeruIME\lexicon"
    $localLex = Join-Path $env:LOCALAPPDATA "KaeruIME\lexicon"
    if (Test-Path (Join-Path $expLex "vocab_trie.klex")) {
        $LexDir = $expLex
    } elseif (Test-Path (Join-Path $progLex "vocab_trie.klex")) {
        $LexDir = $progLex
    } elseif (Test-Path (Join-Path $localLex "vocab_trie.klex")) {
        $LexDir = $localLex
    } else {
        $LexDir = $expLex
    }
}

$IsccCandidates = @(
    "C:\Program Files (x86)\Inno Setup 6\ISCC.exe",
    "C:\Program Files\Inno Setup 6\ISCC.exe",
    "$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe"
)
$Iscc = $IsccCandidates | Where-Object { Test-Path $_ } | Select-Object -First 1
if (-not $Iscc) {
    $cmd = Get-Command iscc -ErrorAction SilentlyContinue
    if ($cmd) { $Iscc = $cmd.Source }
}
if (-not $Iscc) {
    throw "Inno Setup 6 (ISCC.exe) not found. Install via: winget install JRSoftware.InnoSetup"
}

$OutDir = Join-Path $Root "dist"
$Stage = Join-Path $OutDir "inno-stage"
if (Test-Path $Stage) { Remove-Item -Recurse -Force $Stage }
New-Item -ItemType Directory -Force -Path $Stage, (Join-Path $Stage "data"), (Join-Path $Stage "lexicon"), (Join-Path $Stage "licenses") | Out-Null

# 1. Core binaries & DLLs
Copy-Item -Force (Join-Path $Root "target\release\kaeru-ime.exe") $Stage
Copy-Item -Force (Join-Path $Root "platforms\windows\kaeru-tsf\target\release\kaeru_tsf.dll") $Stage
Copy-Item -Force (Join-Path $Root "target\release\kaeru-settings.exe") $Stage
Copy-Item -Force (Join-Path $LlamaDir "llama.dll") $Stage
Copy-Item -Force (Join-Path $LlamaDir "ggml*.dll") $Stage

# 2. Runtime data tables (BSD-3-Clause)
foreach ($f in @("symbols.tsv", "itaiji_variants.tsv", "extra_dict.tsv")) {
    Copy-Item -Force (Join-Path $Root "data\$f") (Join-Path $Stage "data")
}

# 3. Permissive lexicon & Micro-GraphRAG assets (Apache-2.0 / ODC-By 1.0 / MIT)
foreach ($f in @("vocab_trie.klex", "kanji_readings.klex", "knowledge.kgraph", "english_freq.tsv", "english_bigram.tsv")) {
    $src = Join-Path $LexDir $f
    if (-not (Test-Path $src)) { throw "Missing lexicon asset: $src" }
    Copy-Item -Force $src (Join-Path $Stage "lexicon")
}
foreach ($f in @("english_extra_freq.tsv", "english_extra_bigram.tsv", "english_typos.tsv")) {
    $src = Join-Path $LexDir $f
    if (Test-Path $src) { Copy-Item -Force $src (Join-Path $Stage "lexicon") }
}

# 4. Licenses & NOTICE.txt
Copy-Item -Force (Join-Path $Root "LICENSE") $Stage
Copy-Item -Force (Join-Path $Root "THIRD_PARTY_NOTICES.md") $Stage
Copy-Item -Force (Join-Path $Root "licenses\*") (Join-Path $Stage "licenses")

@"
Kaeru IME Windows Installer (Permissive Bundle)
===============================================
Included components:
- Kaeru IME & data/*.tsv: BSD-3-Clause (see LICENSE)
- vocab_trie.klex, kanji_readings.klex: Compiled from SudachiDict (Apache-2.0 + LEGAL) and Kaeru IME extra_dict.tsv
- knowledge.kgraph: Derived from FineWeb-2 jpn_Jpan (ODC-By 1.0) + SudachiPy (Apache-2.0)
- english_freq.tsv, english_bigram.tsv: SymSpell (MIT, Copyright (c) 2018 Wolf Garbe)
- llama.dll & ggml*.dll: llama.cpp (MIT)
See licenses\ directory for full upstream LICENSE and LEGAL notices.

External neural models (Kaeru Large / Medium / Small, CC-BY-SA 4.0) are NOT bundled in this installer
and are downloaded directly from Hugging Face during setup.
"@ | Set-Content -Encoding UTF8 (Join-Path $Stage "NOTICE.txt")

# 5. Helper scripts
Copy-Item -Force (Join-Path $Root "platforms\windows\scripts\install-identity.ps1") $Stage
Copy-Item -Force (Join-Path $Root "platforms\windows\scripts\start-kaeru-server.ps1") $Stage
Copy-Item -Force (Join-Path $Root "scripts\release\download-model.ps1") $Stage
Copy-Item -Force (Join-Path $Root "platforms\windows\installer\post-install.ps1") $Stage
Copy-Item -Force (Join-Path $Root "platforms\windows\installer\pre-uninstall.ps1") $Stage

# 6. Compile Inno Setup GUI Installer EXE
$IssPath = Join-Path $Root "platforms\windows\installer\kaeru-ime.iss"
& $Iscc "/DAppVersion=$Version" "/DStageDir=$Stage" "/DOutputDir=$OutDir" $IssPath
if ($LASTEXITCODE -ne 0) { throw "ISCC failed with exit code $LASTEXITCODE" }

Remove-Item -Recurse -Force $Stage

$ExeName = "KaeruIME-Setup-$Version-x64.exe"
$ExePath = Join-Path $OutDir $ExeName
$Hash = (Get-FileHash -Algorithm SHA256 $ExePath).Hash.ToLower()
Set-Content -Path (Join-Path $OutDir "$ExeName.sha256") -Value "$Hash  $ExeName"
Get-Item $ExePath | Select-Object Name, Length
