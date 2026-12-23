# Pre-uninstall hook executed by Windows "Apps & Features" / unins000.exe (Inno Setup)
$ErrorActionPreference = "SilentlyContinue"

$InstallDir = $PSScriptRoot
$DllPath = Join-Path $InstallDir "kaeru_tsf.dll"
$TipId = "0411:{7E4A1B82-9D3C-4F61-B2A5-3C8E7F1029A1}{8F5B2C93-AE4D-4072-C3B6-4D9F80213AB2}"

Get-Process -Name "kaeru-ime" -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
Get-Process -Name "kaeru-settings" -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
Start-Sleep -Milliseconds 300

try {
    $langs = Get-WinUserLanguageList
    $ja = $langs | Where-Object { $_.LanguageTag -like "ja*" } | Select-Object -First 1
    if ($ja -and ($ja.InputMethodTips -contains $TipId)) {
        $null = $ja.InputMethodTips.Remove($TipId)
        Set-WinUserLanguageList $langs -Force
    }
} catch {}

if (Test-Path $DllPath) {
    & regsvr32.exe /u /s $DllPath
}

$Key = "HKLM:\SOFTWARE\KaeruIME"
if (Test-Path $Key) {
    $Record = (Get-ItemProperty -LiteralPath $Key).Installation | ConvertFrom-Json
    if ($Record.channel -eq "WindowsSetup" -and $Record.root -eq $InstallDir) {
        Remove-ItemProperty -LiteralPath $Key -Name Installation
    }
}
