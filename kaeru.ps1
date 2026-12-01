<#
.SYNOPSIS
    Unified Kaeru IME entrypoint for Windows (build / install / installer / server / test).
#>
[CmdletBinding()]
param(
    [Parameter(Position = 0)]
    [ValidateSet("help", "build", "install", "installer", "uninstall", "server", "model", "test")]
    [string]$Command = "help",
    [switch]$WithSettings,
    [switch]$Run,
    [switch]$Watch,
    [switch]$SkipModelDownload
)
$ErrorActionPreference = "Stop"

$Root = $PSScriptRoot

function Show-KaeruHelp {
    Write-Host @"
Kaeru IME (Windows) - Unified Entrypoint

Usage:
  .\kaeru.ps1 <command> [options]

Commands:
  build [-WithSettings]                 Build release kaeru-ime.exe & kaeru_tsf.dll
                                        (auto-reuses C:\ProgramData\KaeruIME\kaeru-settings.exe
                                         unless missing or -WithSettings is passed)
  install [-SkipModelDownload]          Build & hot-swap into C:\ProgramData\KaeruIME (no reboot)
  installer [-WithSettings] [-Run]      Build single-file GUI Setup EXE in dist\ (runs if -Run)
  uninstall                             Uninstall Kaeru IME TSF & services
  server [-Watch]                       Start resident tsf-server (-Watch auto-restarts on exit)
  model                                 Download default neural model (zenz-v3.2-small)
  test                                  Run Rust workspace tests
  help                                  Show this help message

Key Locations:
  Output GUI Setup EXE  : dist\KaeruIME-Setup-0.1.0-x64.exe
  Inno Setup Source     : platforms\windows\installer\kaeru-ime.iss
  TSF COM DLL Source    : platforms\windows\kaeru-tsf\
  Installed Directory   : C:\ProgramData\KaeruIME\
  User Lexicon / Models : %LOCALAPPDATA%\KaeruIME\
"@
}

function Invoke-KaeruSettingsBuild {
    $distIndex = Join-Path $Root "apps\kaeru-settings\dist\index.html"
    if (-not (Test-Path $distIndex) -or $WithSettings) {
        Write-Host "[kaeru.ps1] Building Kaeru Settings frontend (apps\kaeru-settings)..." -ForegroundColor Cyan
        Push-Location (Join-Path $Root "apps\kaeru-settings")
        try {
            & npm install
            if ($LASTEXITCODE -ne 0) { throw "npm install failed with exit code $LASTEXITCODE" }
            & npm run build
            if ($LASTEXITCODE -ne 0) { throw "npm run build failed with exit code $LASTEXITCODE" }
        } finally {
            Pop-Location
        }
    }
    Write-Host "[kaeru.ps1] Building kaeru-settings.exe..." -ForegroundColor Cyan
    & cargo build --release -p kaeru-settings
    if ($LASTEXITCODE -ne 0) { throw "cargo build kaeru-settings failed with exit code $LASTEXITCODE" }
}

function Invoke-KaeruBuild {
    Push-Location $Root
    try {
        Write-Host "[kaeru.ps1] Building kaeru-ime.exe..." -ForegroundColor Cyan
        & cargo build --release --bin kaeru-ime
        if ($LASTEXITCODE -ne 0) { throw "cargo build kaeru-ime failed with exit code $LASTEXITCODE" }

        Write-Host "[kaeru.ps1] Building kaeru_tsf.dll..." -ForegroundColor Cyan
        & cargo build --release --manifest-path "platforms\windows\kaeru-tsf\Cargo.toml"
        if ($LASTEXITCODE -ne 0) { throw "cargo build kaeru-tsf failed with exit code $LASTEXITCODE" }

        $settingsExe = Join-Path $Root "target\release\kaeru-settings.exe"
        $installedSettings = "C:\ProgramData\KaeruIME\kaeru-settings.exe"
        if ($WithSettings) {
            Invoke-KaeruSettingsBuild
        } elseif (-not (Test-Path $settingsExe)) {
            if (Test-Path $installedSettings) {
                New-Item -ItemType Directory -Force -Path (Split-Path $settingsExe) | Out-Null
                Copy-Item -Force $installedSettings $settingsExe
                Write-Host "[kaeru.ps1] Reused existing $installedSettings -> $settingsExe" -ForegroundColor DarkGray
            } else {
                Invoke-KaeruSettingsBuild
            }
        }
    } finally {
        Pop-Location
    }
}

switch ($Command) {
    "help" {
        Show-KaeruHelp
    }
    "build" {
        Invoke-KaeruBuild
    }
    "install" {
        Invoke-KaeruBuild
        $installScript = Join-Path $Root "platforms\windows\scripts\install-tsf.ps1"
        if ($SkipModelDownload) {
            & $installScript -SkipModelDownload
        } else {
            & $installScript
        }
    }
    "installer" {
        Invoke-KaeruBuild
        $builder = Join-Path $Root "scripts\release\build-windows-installer.ps1"
        & $builder
        $setupExe = Join-Path $Root "dist\KaeruIME-Setup-0.1.0-x64.exe"
        Write-Host ""
        Write-Host "[kaeru.ps1] Installer ready: $setupExe" -ForegroundColor Green
        if ($Run) {
            & $setupExe
        }
    }
    "uninstall" {
        & (Join-Path $Root "platforms\windows\scripts\uninstall-tsf.ps1")
    }
    "server" {
        $installedServer = "C:\ProgramData\KaeruIME\start-kaeru-server.ps1"
        $repoServer = Join-Path $Root "platforms\windows\scripts\start-kaeru-server.ps1"
        $serverScript = if (Test-Path $installedServer) { $installedServer } else { $repoServer }
        if ($Watch) {
            & $serverScript -Watch
        } else {
            & $serverScript
        }
    }
    "model" {
        & (Join-Path $Root "scripts\release\download-model.ps1")
    }
    "test" {
        Push-Location $Root
        try {
            & cargo test --workspace
            if ($LASTEXITCODE -ne 0) { throw "cargo test failed with exit code $LASTEXITCODE" }
        } finally {
            Pop-Location
        }
    }
}
