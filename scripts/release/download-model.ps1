# Download the official Kaeru v2 Pure Rust neural model pack from Hugging Face.
#
# Official Kaeru v2 model pack (Apache-2.0 / CC-BY-SA-4.0 / BSD-3-Clause; see THIRD_PARTY_NOTICES.md):
#   kaeru-v2-20m (explorer.k3 1.47 MiB + charlm.kclm 18.39 MiB + neural lexicons, ~98.1 MiB compressed)
#
# Usage:
#   .\scripts\release\download-model.ps1 [-DestDir PATH]
param(
    [string]$DestDir = "",
    [string]$HfRepo = $(if ($env:KAERU_HF_REPO) { $env:KAERU_HF_REPO } else { "Yurup/kaeru-models-v2" }),
    [string]$HfRev = $(if ($env:KAERU_HF_REV) { $env:KAERU_HF_REV } else { "8807fcceccfba83110e106421c2127c7d380d7a9" })
)
$ErrorActionPreference = "Stop"
$ProgressPreference = "SilentlyContinue"

$PackUrl = if ($env:KAERU_MODEL_URL) {
    $env:KAERU_MODEL_URL
} else {
    "https://huggingface.co/$HfRepo/resolve/$HfRev/kaeru-v2-20m/kaeru-v2-20m-pack.tar.gz"
}
$ExpectedSha256 = "aab5f981995f04399ad4e8b7a26ef225d6c5517ceac747ca8cce3293f243d1ce"

if (-not $DestDir) {
    $DestDir = Join-Path $env:LOCALAPPDATA "KaeruIME\models\kaeru-v2-20m"
}
$Parent = Split-Path -Parent $DestDir
New-Item -ItemType Directory -Force -Path $Parent | Out-Null

$Stage = Join-Path $Parent (".kaeru-v2-download-" + [Guid]::NewGuid().ToString("N"))
$Extract = Join-Path $Stage "extract"
New-Item -ItemType Directory -Force -Path $Extract | Out-Null

try {
    $Archive = Join-Path $Stage "kaeru-v2-20m-pack.tar.gz"
    Write-Host "Downloading Kaeru v2 (kaeru-v2-20m, Pure Rust neural pack, ~98.1 MiB compressed / ~288 MiB unpacked)..."
    Write-Host "  License: Apache-2.0 / CC-BY-SA-4.0 / BSD-3-Clause (see THIRD_PARTY_NOTICES.md)"
    Write-Host "  URL:     $PackUrl"
    Write-Host "  Dest:    $DestDir"

    $CurlExe = Join-Path $env:SystemRoot "System32\curl.exe"
    if (Test-Path $CurlExe) {
        & $CurlExe -fsSL --retry 3 $PackUrl -o $Archive
        if ($LASTEXITCODE -ne 0) { throw "curl.exe failed with exit code $LASTEXITCODE" }
    } else {
        Invoke-WebRequest -Uri $PackUrl -OutFile $Archive -UseBasicParsing
    }

    $ActualSha256 = (Get-FileHash -Algorithm SHA256 -LiteralPath $Archive).Hash.ToLowerInvariant()
    if (-not $env:KAERU_MODEL_URL -and $ActualSha256 -ne $ExpectedSha256) {
        throw "SHA-256 mismatch for kaeru-v2-20m-pack.tar.gz (expected $ExpectedSha256, actual $ActualSha256)"
    }

    $TarExe = Join-Path $env:SystemRoot "System32\tar.exe"
    if (-not (Test-Path $TarExe)) {
        throw "System tar.exe not found at $TarExe"
    }
    & $TarExe -xzf $Archive -C $Extract
    if ($LASTEXITCODE -ne 0) { throw "tar.exe extraction failed with exit code $LASTEXITCODE" }

    $Required = @("explorer.k3", "charlm.kclm", "words.klex", "bilingual_spare.klex", "reserve.klex")
    foreach ($f in $Required) {
        if (-not (Test-Path -LiteralPath (Join-Path $Extract $f) -PathType Leaf)) {
            throw "Downloaded archive is missing required file: $f"
        }
    }

    New-Item -ItemType Directory -Force -Path $DestDir | Out-Null
    foreach ($f in $Required) {
        Move-Item -Force (Join-Path $Extract $f) (Join-Path $DestDir $f)
    }

    Write-Host "[OK] Kaeru v2 model pack saved to $DestDir"
} finally {
    if (Test-Path -LiteralPath $Stage) {
        Remove-Item -Recurse -Force $Stage -ErrorAction SilentlyContinue
    }
}
