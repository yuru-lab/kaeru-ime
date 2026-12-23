# Completely uninstall Kaeru IME from Windows 11 (TSF registration, shortcuts, and binaries)
# Pass -PurgeData to also delete %LOCALAPPDATA%\KaeruIME (lexicon & downloaded model).
param(
    [switch]$PurgeData
)
$ErrorActionPreference = "Stop"

$InstallDir = "C:\ProgramData\KaeruIME"
$DllDst = Join-Path $InstallDir "kaeru_tsf.dll"
$TipId = "0411:{7E4A1B82-9D3C-4F61-B2A5-3C8E7F1029A1}{8F5B2C93-AE4D-4072-C3B6-4D9F80213AB2}"

if (Test-Path -LiteralPath "C:\Program Files\KaeruIME Updater\pending") {
    throw "An IME update is in progress. Finish or recover it before uninstalling."
}

Write-Host "[1/4] Stopping Kaeru IME processes..."
Get-Process -Name "kaeru-ime" -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
Get-Process -Name "kaeru-settings" -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
Start-Sleep -Milliseconds 300

Write-Host "[2/4] Removing Kaeru IME from Windows 11 Win+Space language list..."
$langs = Get-WinUserLanguageList
$ja = $langs | Where-Object { $_.LanguageTag -like "ja*" } | Select-Object -First 1
if ($ja -and ($ja.InputMethodTips -contains $TipId)) {
    $null = $ja.InputMethodTips.Remove($TipId)
    Set-WinUserLanguageList $langs -Force
}

Write-Host "[3/4] Unregistering COM/TSF DLL & removing shortcuts..."
if (Test-Path $DllDst) {
    & regsvr32.exe /u /s $DllDst
}
foreach ($lnk in @(
    (Join-Path $env:APPDATA "Microsoft\Windows\Start Menu\Programs\Kaeru IME Settings.lnk"),
    (Join-Path $env:APPDATA "Microsoft\Windows\Start Menu\Programs\Startup\Kaeru IME Server.lnk")
)) {
    if (Test-Path $lnk) { Remove-Item -Force $lnk -ErrorAction SilentlyContinue }
}

Write-Host "[4/4] Cleaning install directory..."
if (Test-Path $InstallDir) {
    Remove-Item -Recurse -Force $InstallDir -ErrorAction SilentlyContinue
}
if ($PurgeData) {
    $DataHome = Join-Path $env:LOCALAPPDATA "KaeruIME"
    if (Test-Path $DataHome) {
        Remove-Item -Recurse -Force $DataHome -ErrorAction SilentlyContinue
    }
}

$Key = "HKLM:\SOFTWARE\KaeruIME"
if ((Test-Path $Key) -and -not (Test-Path $InstallDir)) {
    $Record = (Get-ItemProperty -LiteralPath $Key).Installation | ConvertFrom-Json
    if ($Record.channel -eq "WindowsZip" -and $Record.root -eq $InstallDir) {
        Remove-ItemProperty -LiteralPath $Key -Name Installation
    }
}

Write-Host "[OK] Kaeru IME uninstalled cleanly."
