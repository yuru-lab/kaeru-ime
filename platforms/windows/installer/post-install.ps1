# Post-install hook executed by KaeruIME-Setup-x64.exe (Inno Setup)
param([string]$Version, [switch]$UpdateOnly)
$ErrorActionPreference = "Stop"
# Setup runs Windows PowerShell 5.1 even when launched by PowerShell 7.
$env:PSModulePath = "$PSHOME\Modules"

$InstallDir = $PSScriptRoot
$DllPath = Join-Path $InstallDir "kaeru_tsf.dll"
$ModelDir = Join-Path $InstallDir "models"
$ModelDstDir = Join-Path $ModelDir "kaeru-v2-20m"
$UserModelDir = Join-Path $env:LOCALAPPDATA "KaeruIME\models\kaeru-v2-20m"

# 1. Grant Read+Execute to ALL APPLICATION PACKAGES (S-1-15-2-1), LPAC (S-1-15-2-2: SearchHost/StartMenu), & Users (S-1-5-32-545)
#    so Windows 11 AppContainer / LPAC apps (Notepad, Edge, Search, StartMenu, Settings) can load kaeru_tsf.dll!
& icacls.exe $InstallDir /grant "*S-1-15-2-1:(OI)(CI)(RX)" "*S-1-15-2-2:(OI)(CI)(RX)" "*S-1-5-32-545:(OI)(CI)(RX)" | Out-Null

# 2. Register COM / Windows 11 TSF Japanese IME profile
$Registration = Start-Process -FilePath "$env:SystemRoot\System32\regsvr32.exe" -ArgumentList '/s', "`"$DllPath`"" -Wait -PassThru
if ($Registration.ExitCode -ne 0) {
    throw "TSF registration exited with $($Registration.ExitCode), expected 0. Check administrator access and retry the original installer."
}

if ($UpdateOnly) {
    & (Join-Path $InstallDir "install-identity.ps1") -Channel WindowsSetup -Root $InstallDir -Version $Version
    return
}

# 3. Add Kaeru IME to Windows 11 Win+Space language list
try {
    $TipId = "0411:{7E4A1B82-9D3C-4F61-B2A5-3C8E7F1029A1}{8F5B2C93-AE4D-4072-C3B6-4D9F80213AB2}"
    $langs = Get-WinUserLanguageList
    $ja = $langs | Where-Object { $_.LanguageTag -like "ja*" } | Select-Object -First 1
    if (-not $ja) {
        $langs.Add("ja-JP")
        $ja = $langs | Where-Object { $_.LanguageTag -like "ja*" } | Select-Object -First 1
    }
    if ($ja -and -not ($ja.InputMethodTips -contains $TipId)) {
        $ja.InputMethodTips.Add($TipId)
        Set-WinUserLanguageList $langs -Force
    }
} catch {}

# 4. Ensure official Kaeru v2 (kaeru-v2-20m) neural pack is present (reuse existing or download from Hugging Face)
New-Item -ItemType Directory -Force -Path $ModelDir | Out-Null
if (-not ((Test-Path (Join-Path $ModelDstDir "explorer.k3")) -and (Test-Path (Join-Path $ModelDstDir "charlm.kclm")))) {
    if ((Test-Path (Join-Path $UserModelDir "explorer.k3")) -and (Test-Path (Join-Path $UserModelDir "charlm.kclm"))) {
        New-Item -ItemType Directory -Force -Path $ModelDstDir | Out-Null
        Copy-Item -Force (Join-Path $UserModelDir "*") $ModelDstDir
    } else {
        $DlScript = Join-Path $InstallDir "download-model.ps1"
        if (Test-Path $DlScript) {
            & $DlScript -DestDir $ModelDstDir
        }
    }
}

# Re-apply read permissions after downloading model
& icacls.exe $ModelDir /grant "*S-1-15-2-1:(OI)(CI)(RX)" "*S-1-5-32-545:(OI)(CI)(RX)" | Out-Null

& (Join-Path $InstallDir "install-identity.ps1") -Channel WindowsSetup -Root $InstallDir -Version $Version
