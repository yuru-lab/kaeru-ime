# Start Kaeru IME resident Named Pipe backend (`\\.\pipe\kaeru-ime-v2`) for Windows TSF
# Supports installed C:\ProgramData\KaeruIME, Release ZIP, and source repository layouts.
param(
    [switch]$Watch,
    [switch]$Restart,
    [switch]$ReportProcess,
    [switch]$ProbeAssets
)
$ErrorActionPreference = "Stop"

$DataHome = Join-Path $env:LOCALAPPDATA "KaeruIME"
$Here = $PSScriptRoot

function Test-UpdatePending {
    return ($Here -eq "C:\ProgramData\KaeruIME" -and (Test-Path -LiteralPath "C:\Program Files\KaeruIME Updater\pending"))
}
if (-not $ProbeAssets -and (Test-UpdatePending)) { return }

$ActiveModel = "kaeru_large"
$Threads = 4
$GpuLayers = 0
$CfgFile = Join-Path $env:APPDATA "kaeru-ime\config.json"
if (Test-Path $CfgFile) {
    try {
        $cfg = Get-Content $CfgFile -Raw -Encoding UTF8 | ConvertFrom-Json
        if ($cfg.active_model) { $ActiveModel = [string]$cfg.active_model }
        if ($cfg.v2_threads) { $Threads = [Math]::Max(1, [Math]::Min(8, [int]$cfg.v2_threads)) }
        if ($cfg.gpu_offload -eq $true) { $GpuLayers = 99 }
    } catch {}
}

# Preferred GGUF priority order for the selected Kaeru tier (Large / Medium / Small)
$TierFiles = switch ($ActiveModel) {
    { $_ -in @("kaeru_medium", "medium", "kaeru_amagaeru", "amagaeru") } {
        @(
            "kaeru-medium-Q5_K_M.gguf", "kaeru-medium-Q4_K_M.gguf", "kaeru-medium-Q8_0.gguf",
            "kaeru-large-Q5_K_M.gguf",  "kaeru-large-Q4_K_M.gguf",  "kaeru-large-Q8_0.gguf",
            "kaeru-small-Q4_K_M.gguf",  "kaeru-small-Q5_K_M.gguf",  "kaeru-small-Q8_0.gguf"
        )
    }
    { $_ -in @("kaeru_small", "small", "kaeru_otama", "otama", "otamajakushi") } {
        @(
            "kaeru-small-Q4_K_M.gguf",  "kaeru-small-Q5_K_M.gguf",  "kaeru-small-Q8_0.gguf",
            "kaeru-medium-Q5_K_M.gguf", "kaeru-medium-Q4_K_M.gguf", "kaeru-medium-Q8_0.gguf",
            "kaeru-large-Q5_K_M.gguf",  "kaeru-large-Q4_K_M.gguf",  "kaeru-large-Q8_0.gguf"
        )
    }
    default {
        @(
            "kaeru-large-Q5_K_M.gguf",  "kaeru-large-Q4_K_M.gguf",  "kaeru-large-Q8_0.gguf",
            "kaeru-medium-Q5_K_M.gguf", "kaeru-medium-Q4_K_M.gguf", "kaeru-medium-Q8_0.gguf",
            "kaeru-small-Q4_K_M.gguf",  "kaeru-small-Q5_K_M.gguf",  "kaeru-small-Q8_0.gguf"
        )
    }
}
$TierFiles += @("ggml-model-Q5_K_M.gguf", "zenz-v3.2-small-Q5_K_M.gguf")

function Find-FirstModel([string[]]$Dirs) {
    foreach ($f in $TierFiles) {
        foreach ($d in $Dirs) {
            if ($d) {
                $cand = Join-Path $d $f
                if (Test-Path $cand) { return $cand }
            }
        }
    }
    return $null
}

if (Test-Path (Join-Path $Here "kaeru-ime.exe")) {
    # Installed (C:\ProgramData\KaeruIME) or Release ZIP layout
    $WorkDir = $Here
    $Exe = Join-Path $Here "kaeru-ime.exe"
    $Dylib = Join-Path $Here "llama.dll"
    $LexDir = if (Test-Path (Join-Path $Here "lexicon\vocab_trie.klex")) { Join-Path $Here "lexicon" } else { Join-Path $DataHome "lexicon" }
    $Model = Find-FirstModel @((Join-Path $Here "models"), (Join-Path $DataHome "models"))
    if (-not $Model) { $Model = Join-Path $DataHome "models\kaeru-large-Q5_K_M.gguf" }
} else {
    # Source repository layout
    $RepoRoot = (Resolve-Path (Join-Path $Here "..\..\..")).Path
    $WorkDir = $RepoRoot
    $Exe = Join-Path $RepoRoot "target\release\kaeru-ime.exe"
    $Dylib = Join-Path $RepoRoot ".experiments\llama-build-v2\bin\Release\llama.dll"
    $LexDir = Join-Path $RepoRoot ".experiments\v2-assets\lexicon"
    $Model = Find-FirstModel @(
        (Join-Path $RepoRoot "models"),
        (Join-Path $DataHome "models"),
        (Join-Path $RepoRoot ".experiments\v2-assets\models\zenz-v3.2-small-gguf")
    )
    if (-not $Model) { $Model = Join-Path $RepoRoot "models\kaeru-large-Q5_K_M.gguf" }
}

if (-not (Test-Path $Exe)) { throw "kaeru-ime.exe not found at $Exe" }
if (-not (Test-Path $Dylib)) { throw "llama.dll not found at $Dylib" }
if (-not (Test-Path (Join-Path $LexDir "vocab_trie.klex"))) {
    throw "Lexicon assets not found in $LexDir"
}
if (-not (Test-Path $Model)) {
    throw "Model GGUF not found at $Model (run scripts\release\download-model.ps1 first)"
}

if ($ProbeAssets) {
    [Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
    [Console]::WriteLine((@{ model = $Model; lexicon = $LexDir } | ConvertTo-Json -Compress))
    return
}
if (Test-UpdatePending) { return }
$Running = Get-Process -Name "kaeru-ime" -ErrorAction SilentlyContinue
if ($Running) {
    if ($ReportProcess) {
        $Session = (Get-Process -Id $PID).SessionId
        $Running | Where-Object { $_.SessionId -eq $Session -and $_.Path -eq $Exe } | ForEach-Object { $_.Id }
        return
    }
    if (-not $Restart) {
        Write-Warning "Kaeru IME is already running. Finish input and exit it before starting another server."
        return
    }
    # Only Settings requests a restart of its own session's installed engine.
    $Session = (Get-Process -Id $PID).SessionId
    $Running | Where-Object { $_.SessionId -eq $Session -and $_.Path -eq $Exe } | Stop-Process -Force
    Start-Sleep -Milliseconds 200
}

$serverArgs = @("tsf-server", "--model", $Model, "--lexicon-dir", $LexDir, "--llama-dylib", $Dylib, "--threads", "$Threads", "--gpu-layers", "$GpuLayers")

if ($ReportProcess) {
    $serverArgs = $serverArgs | ForEach-Object { '"' + $_ + '"' }
    $proc = Start-Process -FilePath $Exe -ArgumentList $serverArgs -WorkingDirectory $WorkDir -WindowStyle Hidden -PassThru
    $proc.Id
    return
}

if ($Watch) {
    Write-Host "[WATCH] Starting Kaeru IME tsf-server watchdog on \\.\pipe\kaeru-ime-v2" -ForegroundColor Cyan
    while (-not (Test-UpdatePending)) {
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
    return
}

$proc = Start-Process -FilePath $Exe `
    -ArgumentList $serverArgs `
    -WorkingDirectory $WorkDir `
    -WindowStyle Hidden `
    -PassThru

Write-Host "[OK] Kaeru IME tsf-server started (PID=$($proc.Id)) on \\.\pipe\kaeru-ime-v2"
