# Start Kaeru IME resident Named Pipe backend (`\\.\pipe\kaeru-ime-v2`) for Windows TSF
# Supports installed C:\ProgramData\KaeruIME, Release ZIP, and source repository layouts.
param(
    [switch]$Watch
)
$ErrorActionPreference = "Stop"

$DataHome = Join-Path $env:LOCALAPPDATA "KaeruIME"
$Here = $PSScriptRoot

if (Test-Path (Join-Path $Here "kaeru-ime.exe")) {
    # Installed (C:\ProgramData\KaeruIME) or Release ZIP layout
    $WorkDir = $Here
    $Exe = Join-Path $Here "kaeru-ime.exe"
    $Dylib = Join-Path $Here "llama.dll"
    $LexDir = if (Test-Path (Join-Path $Here "lexicon\vocab_trie.klex")) { Join-Path $Here "lexicon" } else { Join-Path $DataHome "lexicon" }
    $Model = @(
        (Join-Path $Here "models\kaeru-tonosama-v2.2-Q5_K_M.gguf"),
        (Join-Path $DataHome "models\kaeru-tonosama-v2.2-Q5_K_M.gguf"),
        (Join-Path $Here "models\kaeru-tonosama-v2.2-Q4_K_M.gguf"),
        (Join-Path $DataHome "models\kaeru-tonosama-v2.2-Q4_K_M.gguf"),
        (Join-Path $Here "models\kaeru-tonosama-v2.1-Q5_K_M.gguf"),
        (Join-Path $DataHome "models\kaeru-tonosama-v2.1-Q5_K_M.gguf"),
        (Join-Path $Here "models\kaeru-tonosama-v2.1-Q4_K_M.gguf"),
        (Join-Path $DataHome "models\kaeru-tonosama-v2.1-Q4_K_M.gguf"),
        (Join-Path $Here "models\kaeru-v2.1-6l-Q5_K_M.gguf"),
        (Join-Path $Here "models\kaeru-v2.1-6l-Q4_K_M.gguf"),
        (Join-Path $Here "models\kaeru-otama-v2-Q5_K_M.gguf"),
        (Join-Path $Here "models\kaeru-otama-v2-Q4_K_M.gguf"),
        (Join-Path $Here "models\kaeru-tonosama-v2-Q5_K_M.gguf"),
        (Join-Path $DataHome "models\kaeru-tonosama-v2-Q5_K_M.gguf"),
        (Join-Path $Here "models\kaeru-tonosama-v2-Q4_K_M.gguf"),
        (Join-Path $DataHome "models\kaeru-tonosama-v2-Q4_K_M.gguf"),
        (Join-Path $Here "models\kaeru-v2-6l-Q5_K_M.gguf"),
        (Join-Path $Here "models\kaeru-v2-6l-Q4_K_M.gguf"),
        (Join-Path $Here "models\ggml-model-Q5_K_M.gguf"),
        (Join-Path $DataHome "models\ggml-model-Q5_K_M.gguf")
    ) | Where-Object { Test-Path $_ } | Select-Object -First 1
    if (-not $Model) { $Model = Join-Path $DataHome "models\ggml-model-Q5_K_M.gguf" }
} else {
    # Source repository layout
    $RepoRoot = (Resolve-Path (Join-Path $Here "..\..\..")).Path
    $WorkDir = $RepoRoot
    $Exe = Join-Path $RepoRoot "target\release\kaeru-ime.exe"
    $Dylib = Join-Path $RepoRoot ".experiments\llama-build-v2\bin\Release\llama.dll"
    $LexDir = Join-Path $RepoRoot ".experiments\v2-assets\lexicon"
    $Model = @(
        (Join-Path $RepoRoot "models\kaeru-tonosama-v2.2-Q5_K_M.gguf"),
        (Join-Path $RepoRoot "models\kaeru-tonosama-v2.2-Q4_K_M.gguf"),
        (Join-Path $RepoRoot "models\kaeru-tonosama-v2.1-Q5_K_M.gguf"),
        (Join-Path $RepoRoot "models\kaeru-tonosama-v2.1-Q4_K_M.gguf"),
        (Join-Path $RepoRoot "models\kaeru-v2.1-6l-Q5_K_M.gguf"),
        (Join-Path $RepoRoot "models\kaeru-v2.1-6l-Q4_K_M.gguf"),
        (Join-Path $RepoRoot "models\kaeru-otama-v2-Q5_K_M.gguf"),
        (Join-Path $RepoRoot "models\kaeru-otama-v2-Q4_K_M.gguf"),
        (Join-Path $RepoRoot "models\kaeru-tonosama-v2-Q5_K_M.gguf"),
        (Join-Path $RepoRoot "models\kaeru-tonosama-v2-Q4_K_M.gguf"),
        (Join-Path $RepoRoot "models\kaeru-v2-6l-Q5_K_M.gguf"),
        (Join-Path $RepoRoot "models\kaeru-v2-6l-Q4_K_M.gguf"),
        (Join-Path $RepoRoot ".experiments\v2-assets\models\zenz-v3.2-small-gguf\ggml-model-Q5_K_M.gguf"),
        (Join-Path $RepoRoot "models\zenz-v3.2-small-Q5_K_M.gguf")
    ) | Where-Object { Test-Path $_ } | Select-Object -First 1
    if (-not $Model) { $Model = Join-Path $RepoRoot "models\kaeru-tonosama-v2.2-Q5_K_M.gguf" }
}

if (-not (Test-Path $Exe)) { throw "kaeru-ime.exe not found at $Exe" }
if (-not (Test-Path $Dylib)) { throw "llama.dll not found at $Dylib" }
if (-not (Test-Path (Join-Path $LexDir "vocab_trie.klex"))) {
    throw "Lexicon assets not found in $LexDir"
}
if (-not (Test-Path $Model)) {
    throw "Model GGUF not found at $Model (run download-model.ps1 first)"
}

$Threads = 4
$GpuLayers = 0
$CfgFile = Join-Path $env:APPDATA "kaeru-ime\config.json"
if (Test-Path $CfgFile) {
    try {
        $cfg = Get-Content $CfgFile -Raw -Encoding UTF8 | ConvertFrom-Json
        if ($cfg.v2_threads) { $Threads = [Math]::Max(1, [Math]::Min(8, [int]$cfg.v2_threads)) }
        if ($cfg.gpu_offload -eq $true) { $GpuLayers = 99 }
    } catch {}
}

Get-Process -Name "kaeru-ime" -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
Start-Sleep -Milliseconds 200

$serverArgs = @("tsf-server", "--v2-model", $Model, "--v2-lexicon-dir", $LexDir, "--v2-llama-dylib", $Dylib, "--v2-threads", "$Threads", "--v2-gpu-layers", "$GpuLayers")

if ($Watch) {
    Write-Host "[WATCH] Starting Kaeru IME tsf-server watchdog on \\.\pipe\kaeru-ime-v2" -ForegroundColor Cyan
    while ($true) {
        $proc = Start-Process -FilePath $Exe `
            -ArgumentList $serverArgs `
            -WorkingDirectory $WorkDir `
            -WindowStyle Hidden `
            -PassThru
        Write-Host "[OK] Kaeru IME tsf-server started (PID=$($proc.Id)) on \\.\pipe\kaeru-ime-v2"
        $proc.WaitForExit()
        Write-Warning "kaeru-ime tsf-server exited (code=$($proc.ExitCode)); restarting in 2s..."
        Start-Sleep -Seconds 2
    }
}

$proc = Start-Process -FilePath $Exe `
    -ArgumentList $serverArgs `
    -WorkingDirectory $WorkDir `
    -WindowStyle Hidden `
    -PassThru

Write-Host "[OK] Kaeru IME tsf-server started (PID=$($proc.Id)) on \\.\pipe\kaeru-ime-v2"
