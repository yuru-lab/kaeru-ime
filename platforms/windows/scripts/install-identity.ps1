# Run from the installer payload. Publish one machine value only after registration.
param(
    [ValidateSet("WindowsSetup","WindowsZip","Source")][string]$Channel,
    [string]$Root,
    [string]$Version,
    [switch]$RequireRecord
)
$ErrorActionPreference = "Stop"
if (-not [Environment]::Is64BitProcess -or $Root -ne "C:\ProgramData\KaeruIME") {
    throw "Expected 64-bit PowerShell and C:\ProgramData\KaeruIME. Use the standard x64 installer."
}
$Id = "{7E4A1B82-9D3C-4F61-B2A5-3C8E7F1029A1}"
$Machine = [Microsoft.Win32.Registry]::LocalMachine
$Setup = $Machine.OpenSubKey("SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\${Id}_is1")
$Location = if ($Setup) { ([string]$Setup.GetValue("InstallLocation")).TrimEnd('\') }
$Files = "kaeru-ime.exe", "kaeru-settings.exe", "kaeru_tsf.dll"
$Dll = Join-Path $Root "kaeru_tsf.dll"
$Key = "HKEY_LOCAL_MACHINE\SOFTWARE\KaeruIME"
$Record = [Microsoft.Win32.Registry]::GetValue($Key, "Installation", $null)
$TsKey = "CLSID\$Id\InprocServer32"
$Registered = [Microsoft.Win32.Registry]::GetValue("HKEY_LOCAL_MACHINE\SOFTWARE\Classes\$TsKey", "", $null)
$Active = [Microsoft.Win32.Registry]::GetValue("HKEY_CLASSES_ROOT\$TsKey", "", $null)
if (($Setup -and ($Channel -ne "WindowsSetup" -or $Location -ne $Root)) -or
    ($Registered -and $Registered -ne $Dll) -or ($Active -and $Active -ne $Dll)) {
    throw "Conflicting Inno Setup or TSF registration. Repair the original installation first."
}
if ($RequireRecord -and (-not $Record -or $Registered -ne $Dll -or $Active -ne $Dll)) {
    throw "Missing installation identity or TSF registration. Repair with the original installer."
}
if ($null -ne $Record) {
    $Previous = $Record | ConvertFrom-Json
    if ($Previous.channel -ne $Channel -or $Previous.root -ne $Root) {
        throw "Installation method or directory differs from the machine record. Use the original installer."
    }
}
if (-not $Version) {
    if ($Channel -eq "WindowsSetup" -and -not $Setup -and (Test-Path -LiteralPath $Dll)) {
        throw "Existing TSF DLL without Setup registration. Check the original installation method."
    }
    foreach ($Path in @($Root) + @($Files | ForEach-Object { Join-Path $Root $_ })) {
        if (-not (Test-Path -LiteralPath $Path)) { continue }
        if ((Get-Item -LiteralPath $Path -Force).Attributes -band [IO.FileAttributes]::ReparsePoint) {
            throw "Unexpected link at $Path. Repair the installation before retrying."
        }
        if ($Path -ne $Root) {
            try { [IO.File]::Open($Path, 'Open', 'ReadWrite', 'None').Dispose() }
            catch { throw "Cannot replace $Path. Finish input and close Kaeru and affected clients before retrying. $_" }
        }
    }
    return
}

if ($Registered -ne $Dll -or $Active -ne $Dll -or
    ($Channel -eq "WindowsSetup" -and (-not $Setup -or $Setup.GetValue("DisplayVersion") -ne $Version))) {
    throw "Registration does not match $Channel $Version at $Root. Repair using the original installer."
}
if ($Version -notmatch '^\d+\.\d+\.\d+$' -or $Channel -eq "Source") {
    throw "Missing release identity. Extract the official package again."
}
$Hashes = foreach ($File in $Files) {
    (Get-FileHash -Algorithm SHA256 -LiteralPath (Join-Path $Root $File)).Hash
}
if ($Hashes.Count -ne $Files.Count -or ($Hashes -notmatch '^[0-9A-F]{64}$')) {
    throw "Missing installation hashes. Check all three Kaeru binaries and retry."
}
$Json = [ordered]@{ channel=$Channel; version=$Version; root=$Root; hashes=$Hashes } | ConvertTo-Json -Compress
[Microsoft.Win32.Registry]::SetValue($Key, "Installation", $Json)
