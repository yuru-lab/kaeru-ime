# Start Kaeru IME resident Named Pipe backend (`\\.\pipe\kaeru-ime-v2`) for Windows TSF
# 100% Pure Rust v2 engine — supports C:\ProgramData\KaeruIME, Release ZIP, and source repo layouts.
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

function Find-V2ModelDir([string[]]$Dirs) {
    foreach ($d in $Dirs) {
        if ($d -and (Test-Path -LiteralPath (Join-Path $d "explorer.k3") -PathType Leaf) -and (Test-Path -LiteralPath (Join-Path $d "charlm.kclm") -PathType Leaf)) {
            return $d
        }
    }
    return $null
}

if (Test-Path (Join-Path $Here "kaeru-ime.exe")) {
    # Installed (C:\ProgramData\KaeruIME) or Release ZIP layout
    $WorkDir = $Here
    $Exe = Join-Path $Here "kaeru-ime.exe"
    $LexDir = if (Test-Path (Join-Path $Here "lexicon\vocab_trie.klex")) { Join-Path $Here "lexicon" } else { Join-Path $DataHome "lexicon" }
    $ModelDir = Find-V2ModelDir @(
        $env:KAERU_MODEL_DIR,
        (Join-Path $Here "models\kaeru-v2-20m"),
        (Join-Path $DataHome "models\kaeru-v2-20m")
    )
} else {
    # Source repository layout
    $RepoRoot = (Resolve-Path (Join-Path $Here "..\..\..")).Path
    $WorkDir = $RepoRoot
    $Exe = Join-Path $RepoRoot "target\release\kaeru-ime.exe"
    $LexDir = if ($env:KAERU_LEXICON_DIR) { $env:KAERU_LEXICON_DIR } else { Join-Path $RepoRoot ".experiments\v2-assets\lexicon" }
    $ModelDir = Find-V2ModelDir @(
        $env:KAERU_MODEL_DIR,
        (Join-Path $RepoRoot "models\kaeru-v2-20m"),
        (Join-Path $DataHome "models\kaeru-v2-20m")
    )
}

if (-not (Test-Path $Exe)) { throw "kaeru-ime.exe not found at $Exe" }
if (-not (Test-Path (Join-Path $LexDir "vocab_trie.klex"))) {
    throw "Lexicon assets not found in $LexDir"
}

if ($ProbeAssets) {
    [Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
    [Console]::WriteLine((@{ model_dir = $ModelDir; lexicon = $LexDir } | ConvertTo-Json -Compress))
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

# Always pass --model-dir when the pack exists on disk; kaeru-ime honours active_model="none"
# lazily inside ResidentEngine::Disabled so toggling AI back on in Settings works live without restart.
$serverArgs = @("tsf-server", "--lexicon-dir", $LexDir)
if ($ModelDir) {
    $serverArgs += @("--model-dir", $ModelDir)
}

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
