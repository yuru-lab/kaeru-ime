# Self-contained Zero-to-Ready Installer for Kaeru IME on Windows 11 (TSF)
# Run directly (Administrator PowerShell) or double-click Install-KaeruIME.bat.
param(
    [string]$LexiconZip = "",
    [switch]$SkipModelDownload,
    [switch]$UpdateOnly
)
$ErrorActionPreference = "Stop"

$Here = $PSScriptRoot
$InstallDir = "C:\ProgramData\KaeruIME"
$DataHome = Join-Path $env:LOCALAPPDATA "KaeruIME"
$LexDst = Join-Path $DataHome "lexicon"
$ModelDir = Join-Path $DataHome "models"
$ModelDstDir = Join-Path $ModelDir "kaeru-v2-20m"

# Detect packaged Release ZIP layout vs source repository layout
$IsReleasePack = Test-Path (Join-Path $Here "kaeru_tsf.dll")
if ($UpdateOnly -and -not $IsReleasePack) {
    throw "Missing ZIP payload. Repair with the original Windows package."
}
if ($IsReleasePack) {
    $BinDir = $Here
    $DllSrc = Join-Path $Here "kaeru_tsf.dll"
    $DataSrc = Join-Path $Here "data"
    $LicSrc = Join-Path $Here "licenses"
    $ScriptDir = $Here
    $DownloadScript = Join-Path $Here "download-model.ps1"
    $RepoLexSrc = ""
} else {
    $RepoRoot = (Resolve-Path (Join-Path $Here "..\..\..")).Path
    $BinDir = Join-Path $RepoRoot "target\release"
    $DllSrc = Join-Path $RepoRoot "platforms\windows\kaeru-tsf\target\release\kaeru_tsf.dll"
    $DataSrc = Join-Path $RepoRoot "data"
    $LicSrc = Join-Path $RepoRoot "licenses"
    $ScriptDir = $Here
    $DownloadScript = Join-Path $RepoRoot "scripts\release\download-model.ps1"
    $RepoLexSrc = Join-Path $RepoRoot ".experiments\v2-assets\lexicon"
}

if (-not (Test-Path $DllSrc)) {
    throw "kaeru_tsf.dll not found at $DllSrc"
}

foreach ($exe in @("kaeru-ime.exe", "kaeru-settings.exe")) {
    if (-not (Test-Path -LiteralPath (Join-Path $BinDir $exe) -PathType Leaf)) {
        throw "Missing $exe in $BinDir. Rebuild with .\kaeru.ps1 build or extract the complete Windows ZIP before installing."
    }
}

Write-Host "[1/6] Checking the installation method and open files..."
$Identity = Join-Path $Here "install-identity.ps1"
$Channel = if ($IsReleasePack) { "WindowsZip" } else { "Source" }
if ($IsReleasePack) {
    $Version = (Get-Content -LiteralPath (Join-Path $Here "version.txt") -Raw).Trim()
    if ($Version -notmatch '^\d+\.\d+\.\d+$') { throw "Invalid ZIP version. Extract the complete official package." }
}
& $Identity -Channel $Channel -Root $InstallDir -RequireRecord:$UpdateOnly

Write-Host "[2/6] Installing binaries & runtime libraries to $InstallDir..."
New-Item -ItemType Directory -Force -Path $InstallDir, (Join-Path $InstallDir "data"), (Join-Path $InstallDir "licenses") | Out-Null

$DllDst = Join-Path $InstallDir "kaeru_tsf.dll"
Copy-Item -Force $DllSrc $DllDst

foreach ($exe in @("kaeru-ime.exe", "kaeru-settings.exe")) {
    Copy-Item -Force (Join-Path $BinDir $exe) $InstallDir
}

# Remove legacy native inference DLLs left over from pre-v0.4.0 upgrades so Pure Rust v2 stays clean
foreach ($legacy in @("llama.dll", "ggml*.dll")) {
    Get-ChildItem -LiteralPath $InstallDir -Filter $legacy -ErrorAction SilentlyContinue |
        Remove-Item -Force -ErrorAction SilentlyContinue
}

# Copy BSD-3-Clause runtime TSV tables & licenses & helper scripts
foreach ($tsv in @("symbols.tsv", "itaiji_variants.tsv", "extra_dict.tsv")) {
    $src = Join-Path $DataSrc $tsv
    if (Test-Path $src) { Copy-Item -Force $src (Join-Path $InstallDir "data") }
}
if (Test-Path $LicSrc) {
    Copy-Item -Force (Join-Path $LicSrc "*") (Join-Path $InstallDir "licenses") -ErrorAction SilentlyContinue
}
foreach ($sc in @("start-kaeru-server.ps1", "uninstall-tsf.ps1", "Uninstall-KaeruIME.bat")) {
    $src = Join-Path $ScriptDir $sc
    if (Test-Path $src) { Copy-Item -Force $src $InstallDir }
}
if (Test-Path $DownloadScript) {
    Copy-Item -Force $DownloadScript $InstallDir
}

# Grant Read+Execute to ALL APPLICATION PACKAGES (S-1-15-2-1) & ALL RESTRICTED APPLICATION PACKAGES (S-1-15-2-2, LPAC: SearchHost/StartMenu)
icacls $InstallDir /grant "*S-1-15-2-1:(OI)(CI)(RX)" "*S-1-15-2-2:(OI)(CI)(RX)" "*S-1-5-32-545:(OI)(CI)(RX)" | Out-Null

function Register-KaeruTsf {
    $Registration = Start-Process -FilePath "$env:SystemRoot\System32\regsvr32.exe" -ArgumentList '/s', "`"$DllDst`"" -Wait -PassThru
    if ($Registration.ExitCode -ne 0) {
        throw "TSF registration exited with $($Registration.ExitCode), expected 0. Check administrator access and retry the original installer."
    }
}

if ($UpdateOnly) {
    Register-KaeruTsf
    & $Identity -Channel $Channel -Root $InstallDir -Version $Version
    return
}

Write-Host "[3/6] Setting up lexicon assets in $LexDst..."
New-Item -ItemType Directory -Force -Path $LexDst, $ModelDir | Out-Null
if (-not (Test-Path (Join-Path $LexDst "vocab_trie.klex"))) {
    # Locate bundled lexicon directory or kaeru-lexicon.zip beside installer
    $ZipCandidates = @()
    if (-not [string]::IsNullOrEmpty($LexiconZip)) { $ZipCandidates += $LexiconZip }
    $ZipCandidates += (Join-Path $Here "kaeru-lexicon.zip")
    $ZipCandidates += (Join-Path (Split-Path -Parent $Here) "kaeru-lexicon.zip")
    $ZipCandidates += (Join-Path $Here "kaeru-lexicon-v2.zip")
    $ZipCandidates += (Join-Path (Split-Path -Parent $Here) "kaeru-lexicon-v2.zip")

    $FoundZip = $ZipCandidates | Where-Object { Test-Path $_ } | Select-Object -First 1
    if (Test-Path (Join-Path $Here "lexicon\vocab_trie.klex")) {
        Copy-Item -Force (Join-Path $Here "lexicon\*") $LexDst
    } elseif ($FoundZip) {
        Write-Host "  Extracting lexicon pack: $FoundZip"
        $TmpExt = Join-Path $env:TEMP ("kaeru_lex_" + [Guid]::NewGuid().ToString("N"))
        Expand-Archive -Path $FoundZip -DestinationPath $TmpExt -Force
        $Inner = if (Test-Path (Join-Path $TmpExt "kaeru-lexicon")) {
            Join-Path $TmpExt "kaeru-lexicon"
        } elseif (Test-Path (Join-Path $TmpExt "kaeru-lexicon-v2")) {
            Join-Path $TmpExt "kaeru-lexicon-v2"
        } else {
            $TmpExt
        }
        Copy-Item -Recurse -Force (Join-Path $Inner "*") $LexDst
        Remove-Item -Recurse -Force $TmpExt
    } elseif ($RepoLexSrc -and (Test-Path (Join-Path $RepoLexSrc "vocab_trie.klex"))) {
        Write-Host "  Copying lexicon assets from repository..."
        Copy-Item -Force (Join-Path $RepoLexSrc "*") $LexDst
    } else {
        Write-Warning "Lexicon pack (kaeru-lexicon.zip) not found beside installer. Extract it into $LexDst before starting the server."
    }
}

Write-Host "[4/6] Checking Pure Rust v2 neural model pack (kaeru-v2-20m)..."
if (-not ((Test-Path (Join-Path $ModelDstDir "explorer.k3")) -and (Test-Path (Join-Path $ModelDstDir "charlm.kclm")))) {
    $RepoModelDir = if (-not $IsReleasePack) { Join-Path $RepoRoot "models\kaeru-v2-20m" } else { "" }
    if ($RepoModelDir -and (Test-Path (Join-Path $RepoModelDir "explorer.k3")) -and (Test-Path (Join-Path $RepoModelDir "charlm.kclm"))) {
        New-Item -ItemType Directory -Force -Path $ModelDstDir | Out-Null
        Copy-Item -Force (Join-Path $RepoModelDir "*") $ModelDstDir
    } elseif (-not $SkipModelDownload -and (Test-Path (Join-Path $InstallDir "download-model.ps1"))) {
        & (Join-Path $InstallDir "download-model.ps1") -DestDir $ModelDstDir
    }
}

Write-Host "[5/6] Registering Windows 11 TSF IME & Start Menu / Startup shortcuts..."
Register-KaeruTsf

$TipId = "0411:{7E4A1B82-9D3C-4F61-B2A5-3C8E7F1029A1}{8F5B2C93-AE4D-4072-C3B6-4D9F80213AB2}"
$langs = Get-WinUserLanguageList
$ja = $langs | Where-Object { $_.LanguageTag -like "ja*" } | Select-Object -First 1
if ($ja -and -not ($ja.InputMethodTips -contains $TipId)) {
    $ja.InputMethodTips.Add($TipId)
    Set-WinUserLanguageList $langs -Force
}

$ws = New-Object -ComObject WScript.Shell
$SettingsExe = Join-Path $InstallDir "kaeru-settings.exe"
if (Test-Path $SettingsExe) {
    $StartMenu = Join-Path $env:APPDATA "Microsoft\Windows\Start Menu\Programs\Kaeru IME Settings.lnk"
    $sc = $ws.CreateShortcut($StartMenu)
    $sc.TargetPath = $SettingsExe
    $sc.WorkingDirectory = $InstallDir
    $sc.Description = "Kaeru IME Settings"
    $sc.Save()
}

$StartupLink = Join-Path $env:APPDATA "Microsoft\Windows\Start Menu\Programs\Startup\Kaeru IME Server.lnk"
$sc2 = $ws.CreateShortcut($StartupLink)
$sc2.TargetPath = "powershell.exe"
$sc2.Arguments = "-NoProfile -WindowStyle Hidden -ExecutionPolicy Bypass -File `"$InstallDir\start-kaeru-server.ps1`""
$sc2.WorkingDirectory = $InstallDir
$sc2.Description = "Kaeru IME Background Engine"
$sc2.Save()

if ($IsReleasePack) {
    & $Identity -Channel $Channel -Root $InstallDir -Version $Version
}

Write-Host "[6/6] Starting Kaeru IME resident engine..."
if (Test-Path (Join-Path $LexDst "vocab_trie.klex")) {
    & (Join-Path $InstallDir "start-kaeru-server.ps1")
}

Write-Host "[OK] Kaeru IME installed cleanly at $InstallDir!"
Write-Host "     - Press Win+Space to select 'Kaeru IME'"
Write-Host "     - Right-click the taskbar IME icon ('あ'/'A') -> 'Kaeru IME 設定...' to open Settings"
