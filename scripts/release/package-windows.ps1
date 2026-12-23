# Package Windows x64 release archive (`dist\kaeru-ime-windows-x64.zip`).
# Bundles ONLY permissive-licensed binaries (`kaeru-ime.exe`, `kaeru_tsf.dll`, `kaeru-settings.exe`,
# `llama.dll` + `ggml*.dll`), `data\*.tsv`, one-click Install/Uninstall BATs, setup scripts, and licenses.
param(
    [string]$LlamaDir = "",
    [string]$LexDir = ""
)
$ErrorActionPreference = "Stop"

$Root = (Resolve-Path (Join-Path $PSScriptRoot "..\..")).Path
if ([string]::IsNullOrEmpty($LlamaDir)) {
    $LlamaDir = if ($env:KAERU_LLAMA_DIR) { $env:KAERU_LLAMA_DIR } else { Join-Path $Root ".experiments\llama-build-v2\bin\Release" }
}
if ([string]::IsNullOrEmpty($LexDir)) {
    $LexDir = if ($env:KAERU_LEXICON_DIR) { $env:KAERU_LEXICON_DIR } else { Join-Path $Root ".experiments\v2-assets\lexicon" }
}
$OutDir = Join-Path $Root "dist"
$Stage = Join-Path $OutDir "kaeru-ime-windows-x64"
$ZipPath = Join-Path $OutDir "kaeru-ime-windows-x64.zip"

if (Test-Path $Stage) { Remove-Item -Recurse -Force $Stage }
New-Item -ItemType Directory -Force -Path $Stage, (Join-Path $Stage "data"), (Join-Path $Stage "licenses") | Out-Null

Copy-Item -Force (Join-Path $Root "target\release\kaeru-ime.exe") $Stage
Copy-Item -Force (Join-Path $Root "platforms\windows\kaeru-tsf\target\release\kaeru_tsf.dll") $Stage
Copy-Item -Force (Join-Path $Root "target\release\kaeru-settings.exe") $Stage
Copy-Item -Force (Join-Path $LlamaDir "llama.dll") $Stage
Copy-Item -Force (Join-Path $LlamaDir "ggml*.dll") $Stage

Copy-Item -Force (Join-Path $Root "data\symbols.tsv") (Join-Path $Stage "data")
Copy-Item -Force (Join-Path $Root "data\itaiji_variants.tsv") (Join-Path $Stage "data")
Copy-Item -Force (Join-Path $Root "data\extra_dict.tsv") (Join-Path $Stage "data")

if (Test-Path (Join-Path $LexDir "vocab_trie.klex")) {
    New-Item -ItemType Directory -Force -Path (Join-Path $Stage "lexicon") | Out-Null
    foreach ($f in @("vocab_trie.klex", "kanji_readings.klex", "knowledge.kgraph", "english_freq.tsv", "english_bigram.tsv", "english_extra_freq.tsv", "english_extra_bigram.tsv", "english_typos.tsv")) {
        $src = Join-Path $LexDir $f
        if (Test-Path $src) { Copy-Item -Force $src (Join-Path $Stage "lexicon") }
    }
}

Copy-Item -Force (Join-Path $Root "platforms\windows\scripts\Install-KaeruIME.bat") $Stage
Copy-Item -Force (Join-Path $Root "platforms\windows\scripts\Uninstall-KaeruIME.bat") $Stage
Copy-Item -Force (Join-Path $Root "platforms\windows\scripts\install-tsf.ps1") $Stage
Copy-Item -Force (Join-Path $Root "platforms\windows\scripts\uninstall-tsf.ps1") $Stage
$Metadata = cargo metadata --no-deps --format-version 1 --manifest-path (Join-Path $Root "Cargo.toml") | ConvertFrom-Json
$Version = ($Metadata.packages | Where-Object name -eq "kaeru-ime").version
if (-not $Version) { throw "Missing kaeru-ime version. Check Cargo.toml before packaging." }
Set-Content -Path (Join-Path $Stage "version.txt") -Encoding ASCII -Value $Version
Copy-Item -Force (Join-Path $Root "platforms\windows\scripts\install-identity.ps1") $Stage
Copy-Item -Force (Join-Path $Root "platforms\windows\scripts\start-kaeru-server.ps1") $Stage
Copy-Item -Force (Join-Path $Root "scripts\release\download-model.ps1") $Stage

Copy-Item -Force (Join-Path $Root "LICENSE") $Stage
Copy-Item -Force (Join-Path $Root "THIRD_PARTY_NOTICES.md") $Stage
Copy-Item -Force (Join-Path $Root "licenses\*") (Join-Path $Stage "licenses")

if (Test-Path $ZipPath) { Remove-Item -Force $ZipPath }
Compress-Archive -Path $Stage -DestinationPath $ZipPath -CompressionLevel Optimal
Remove-Item -Recurse -Force $Stage

$Hash = (Get-FileHash -Algorithm SHA256 $ZipPath).Hash.ToLower()
Set-Content -Path (Join-Path $OutDir "kaeru-ime-windows-x64.sha256") -Value "$Hash  kaeru-ime-windows-x64.zip"
Get-Item $ZipPath | Select-Object Name, Length
