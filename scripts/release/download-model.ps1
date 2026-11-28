# Download the default local neural conversion model (zenz-v3.2-small Q5_K_M GGUF)
# directly from Hugging Face.
#
# Model License: CC-BY-SA 4.0 (Keita Miwa / Miwa-Keita/zenz-v3.2-small-gguf)
# Downloaded separately so Kaeru IME binaries & lexicon packs remain 100% permissive-licensed.
param(
    [string]$Dest = (Join-Path $env:LOCALAPPDATA "KaeruIME\models\ggml-model-Q5_K_M.gguf")
)
$ErrorActionPreference = "Stop"
$ProgressPreference = "SilentlyContinue"

$ModelUrl = "https://huggingface.co/Miwa-Keita/zenz-v3.2-small-gguf/resolve/main/ggml-model-Q5_K_M.gguf"
$Parent = Split-Path -Parent $Dest
New-Item -ItemType Directory -Force -Path $Parent | Out-Null

Write-Host "Downloading zenz-v3.2-small Q5_K_M (~70.5 MB) from Hugging Face..."
Write-Host "  URL:     $ModelUrl"
Write-Host "  License: CC-BY-SA 4.0 (Keita Miwa, https://huggingface.co/Miwa-Keita/zenz-v3.2-small-gguf)"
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
