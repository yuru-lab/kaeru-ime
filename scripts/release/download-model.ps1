# Download a local neural conversion model GGUF for Kaeru IME from Hugging Face.
#
# Official Kaeru 3-tier frog lineup (CC-BY-SA 4.0):
#   tonosama  (トノサマガエル ★★★ / 89M / Q5_K_M ~61 MB) — Flagship accuracy (default)
#   amagaeru  (アマガエル     ★★☆ / 48M / Q4_K_M ~28 MB) — Balanced & 2.2x faster
#   otama     (オタマジャクシ ★☆☆ / 29M / Q5_K_M ~21 MB) — Ultra-light & ~20ms latency
#   zenz      (zenz-v3.2-small       / 90M / Q5_K_M ~70 MB) — Upstream CC-BY-SA fallback
#
# Usage:
#   .\scripts\release\download-model.ps1 [-Tier tonosama|amagaeru|otama|zenz] [-Dest PATH]
param(
    [ValidateSet("tonosama", "amagaeru", "otama", "zenz")]
    [string]$Tier = "tonosama",
    [string]$Dest = "",
    [string]$HfRepo = $(if ($env:KAERU_HF_REPO) { $env:KAERU_HF_REPO } else { "Yurup/kaeru-models" })
)
$ErrorActionPreference = "Stop"
$ProgressPreference = "SilentlyContinue"

switch ($Tier) {
    "tonosama" {
        $File = "kaeru-tonosama-Q5_K_M.gguf"
        $ModelUrl = "https://huggingface.co/$HfRepo/resolve/main/$File"
        $Label = "トノサマガエル (kaeru-tonosama Q5_K_M, ~61 MB)"
        $License = "CC-BY-SA 4.0 (Kaeru IME)"
    }
    "amagaeru" {
        $File = "kaeru-amagaeru-Q4_K_M.gguf"
        $ModelUrl = "https://huggingface.co/$HfRepo/resolve/main/$File"
        $Label = "アマガエル (kaeru-amagaeru Q4_K_M, ~28 MB)"
        $License = "CC-BY-SA 4.0 (Kaeru IME)"
    }
    "otama" {
        $File = "kaeru-otama-Q5_K_M.gguf"
        $ModelUrl = "https://huggingface.co/$HfRepo/resolve/main/$File"
        $Label = "オタマジャクシ (kaeru-otama Q5_K_M, ~21 MB)"
        $License = "CC-BY-SA 4.0 (Kaeru IME)"
    }
    "zenz" {
        $File = "ggml-model-Q5_K_M.gguf"
        $ModelUrl = "https://huggingface.co/Miwa-Keita/zenz-v3.2-small-gguf/resolve/main/ggml-model-Q5_K_M.gguf"
        $Label = "zenz-v3.2-small Q5_K_M (~70.5 MB)"
        $License = "CC-BY-SA 4.0 (Keita Miwa)"
    }
}

if (-not $Dest) {
    $Dest = Join-Path $env:LOCALAPPDATA "KaeruIME\models\$File"
}
$Parent = Split-Path -Parent $Dest
New-Item -ItemType Directory -Force -Path $Parent | Out-Null

Write-Host "Downloading $Label..."
Write-Host "  URL:     $ModelUrl"
Write-Host "  License: $License"
Write-Host "  Dest:    $Dest"

$Tmp = "$Dest.part"
$CurlExe = Join-Path $env:SystemRoot "System32\curl.exe"
if (Test-Path $CurlExe) {
    & $CurlExe -fsSL --retry 3 $ModelUrl -o $Tmp
    if ($LASTEXITCODE -ne 0) { throw "curl.exe failed with exit code $LASTEXITCODE" }
} else {
    Invoke-WebRequest -Uri $ModelUrl -OutFile $Tmp -UseBasicParsing
}
Move-Item -Force $Tmp $Dest
Write-Host "[OK] Model saved to $Dest"
