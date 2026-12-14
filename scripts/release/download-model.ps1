# Download a local neural conversion model GGUF for Kaeru IME from Hugging Face.
#
# Official Kaeru 3-tier model lineup (CC-BY-SA 4.0):
#   large   (Kaeru Large  ★★★ / 97.7M / Q5_K_M ~67.3 MiB) — Flagship accuracy (default)
#   medium  (Kaeru Medium ★★☆ / 55.9M / Q5_K_M ~40.0 MiB) — Balanced speed & accuracy
#   small   (Kaeru Small  ★☆☆ / 33.6M / Q4_K_M ~22.0 MiB) — Ultra-light & fastest
#   zenz    (zenz-v3.2-small  / ~90M  / Q5_K_M ~70.5 MiB) — Upstream CC-BY-SA fallback
#
# Usage:
#   .\scripts\release\download-model.ps1 [-Tier large|medium|small|zenz] [-Dest PATH]
param(
    [ValidateSet("large", "medium", "small", "tonosama", "amagaeru", "otama", "zenz")]
    [string]$Tier = "large",
    [string]$Dest = "",
    [string]$HfRepo = $(if ($env:KAERU_HF_REPO) { $env:KAERU_HF_REPO } else { "Yurup/kaeru-models" })
)
$ErrorActionPreference = "Stop"
$ProgressPreference = "SilentlyContinue"

switch ($Tier) {
    { $_ -in @("large", "tonosama") } {
        $File = "kaeru-large-Q5_K_M.gguf"
        $ModelUrl = "https://huggingface.co/$HfRepo/resolve/main/$File"
        $Label = "Kaeru Large (kaeru-large Q5_K_M, ~67.3 MiB)"
        $License = "CC-BY-SA 4.0 (Kaeru IME)"
    }
    { $_ -in @("medium", "amagaeru") } {
        $File = "kaeru-medium-Q5_K_M.gguf"
        $ModelUrl = "https://huggingface.co/$HfRepo/resolve/main/$File"
        $Label = "Kaeru Medium (kaeru-medium Q5_K_M, ~40.0 MiB)"
        $License = "CC-BY-SA 4.0 (Kaeru IME)"
    }
    { $_ -in @("small", "otama") } {
        $File = "kaeru-small-Q4_K_M.gguf"
        $ModelUrl = "https://huggingface.co/$HfRepo/resolve/main/$File"
        $Label = "Kaeru Small (kaeru-small Q4_K_M, ~22.0 MiB)"
        $License = "CC-BY-SA 4.0 (Kaeru IME)"
    }
    "zenz" {
        $File = "ggml-model-Q5_K_M.gguf"
        $ModelUrl = "https://huggingface.co/Miwa-Keita/zenz-v3.2-small-gguf/resolve/main/ggml-model-Q5_K_M.gguf"
        $Label = "zenz-v3.2-small Q5_K_M (~70.5 MiB)"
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
