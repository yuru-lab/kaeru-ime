# Run from the installer payload. Publish one machine value only after registration.
param(
    [ValidateSet("WindowsSetup","WindowsZip","Source")][string]$Channel,
    [string]$Root,
    [string]$Version,
    [switch]$RequireRecord
)
$ErrorActionPreference = "Stop"
# Setup runs Windows PowerShell 5.1 even when launched by PowerShell 7.
if ($Channel -eq "WindowsSetup") { $env:PSModulePath = "$PSHOME\Modules" }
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
$Updater = "C:\Program Files\KaeruIME Updater"
function Assert-Protected([string]$Path, [switch]$DetectLegacy) {
    $legacy = $false
    if ((Get-Item -LiteralPath $Path -Force).Attributes -band [IO.FileAttributes]::ReparsePoint) {
        throw "Link at $Path. Repair the machine installation before retrying."
    }
    $acl = Get-Acl -LiteralPath $Path
    $trusted = "S-1-5-18", "S-1-5-32-544", "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464"
    if ($acl.GetOwner([Security.Principal.SecurityIdentifier]).Value -notin $trusted) {
        throw "Unexpected owner for $Path. Restore administrator ownership before retrying."
    }
    foreach ($entry in $acl.GetAccessRules($true, $true, [Security.Principal.SecurityIdentifier])) {
        $sid = $entry.IdentityReference.Value
        if ($entry.AccessControlType -ne 'Allow' -or $sid -in $trusted) { continue }
        if ($sid -eq "S-1-3-0" -and ($entry.PropagationFlags -band [Security.AccessControl.PropagationFlags]::InheritOnly)) { continue }
        if ($entry.FileSystemRights -band 0x500D0156) {
            if ($DetectLegacy -and $sid -eq "S-1-5-32-545" -and $entry.IsInherited -and
                $entry.FileSystemRights -eq "Write" -and $entry.InheritanceFlags -eq "ContainerInherit" -and
                $entry.PropagationFlags -eq "None") {
                $legacy = $true
                continue
            }
            throw "Non-administrator write access to $Path. Repair machine permissions before retrying."
        }
    }
    if ($DetectLegacy) { return $legacy }
}
if (-not $Version) {
    # Setup hides the PowerShell console. Report the failed check to its localized dialog.
    trap {
        if ($Channel -eq "WindowsSetup") {
            [Console]::Error.WriteLine($_.Exception.Message)
            exit $checkCode
        }
        break
    }
    $checkCode = 20
    if ($RequireRecord -ne (Test-Path -LiteralPath "$Updater\pending" -PathType Container)) {
        throw "Update gate differs from requested operation. Finish or recover the current update first."
    }
    $checkCode = 21
    $paths = $Files | ForEach-Object { Join-Path $Root $_ }
    $unregistered = $Channel -in "WindowsSetup","WindowsZip" -and -not $RequireRecord -and
        $null -eq $Record -and -not $Setup -and -not $Registered -and -not $Active
    if ($unregistered -and (Test-Path -LiteralPath $Root) -and (Assert-Protected $Root -DetectLegacy)) {
        # Never bless or reuse files from a previously writable directory.
        if ($paths | Where-Object { Test-Path -LiteralPath $_ }) {
            throw "Found Kaeru binaries in an unprotected directory. Repair the original installation first."
        }
        $backup = "$Root.legacy-$([guid]::NewGuid().ToString('N'))"
        $checkCode = 22
        [IO.Directory]::Move($Root, $backup)
        $checkCode = 21
        Write-Host "Preserved the old installation directory at $backup"
    }
    if (-not (Test-Path -LiteralPath $Root)) {
        # Do not inherit ProgramData's create rights on a new machine installation.
        $acl = New-Object System.Security.AccessControl.DirectorySecurity
        $acl.SetSecurityDescriptorSddlForm("O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;GRGX;;;BU)")
        if ($PSVersionTable.PSEdition -eq "Core") {
            [System.IO.FileSystemAclExtensions]::Create([IO.DirectoryInfo]::new($Root), $acl)
        } else {
            [System.IO.Directory]::CreateDirectory($Root, $acl) | Out-Null
        }
    }
    Assert-Protected $Root
    if ($Channel -eq "WindowsSetup" -and -not $Setup -and (Test-Path -LiteralPath $Dll)) {
        throw "Existing TSF DLL without Setup registration. Check the original installation method."
    }
    foreach ($Path in $paths) {
        if (-not (Test-Path -LiteralPath $Path)) { continue }
        Assert-Protected $Path
        $checkCode = 23
        try { [IO.File]::Open($Path, 'Open', 'ReadWrite', 'None').Dispose() }
        catch { throw "Cannot replace $Path. Finish input and close Kaeru and affected clients before retrying. $_" }
        $checkCode = 21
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
$WorkerHome = Join-Path $Updater $Version
$Worker = Join-Path $WorkerHome "kaeru-updater.exe"
foreach ($Folder in $Updater,$WorkerHome) {
    if (-not (Test-Path -LiteralPath $Folder)) { New-Item -ItemType Directory -Path $Folder | Out-Null }
    Assert-Protected $Folder
}
Assert-Protected $Root
Assert-Protected (Join-Path $Root "kaeru-settings.exe")
if (-not (Test-Path -LiteralPath $Worker)) {
    [IO.File]::Copy((Join-Path $Root "kaeru-settings.exe"), $Worker, $false)
}
Assert-Protected $Worker
if ((Get-FileHash -Algorithm SHA256 -LiteralPath $Worker).Hash -ne $Hashes[1]) {
    throw "Installed update worker differs from Settings. Restore the official package."
}
if (-not $Record -or -not [Microsoft.Win32.Registry]::GetValue($Key, "UpdateId", $null)) {
    [Microsoft.Win32.Registry]::SetValue($Key, "UpdateId", [guid]::NewGuid().ToString("N"))
}
$Json = [ordered]@{ channel=$Channel; version=$Version; root=$Root; hashes=$Hashes } | ConvertTo-Json -Compress
[Microsoft.Win32.Registry]::SetValue($Key, "Installation", $Json)
