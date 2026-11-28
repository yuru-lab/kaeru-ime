# Package Windows x64 release archive (`dist\kaeru-ime-windows-x64.zip`).
# Bundles ONLY permissive-licensed binaries (`kaeru-ime.exe`, `kaeru_tsf.dll`, `kaeru-settings.exe`,
# `llama.dll` + `ggml*.dll`), `data\*.tsv`, one-click Install/Uninstall BATs, setup scripts, and licenses.
param(
    [string]$LlamaDir = ""
)
$ErrorActionPreference = "Stop"

$Root = (Resolve-Path (Join-Path $PSScriptRoot "..\..")).Path
if ([string]::IsNullOrEmpty($LlamaDir)) {
    $LlamaDir = Join-Path $Root ".experiments\llama-build-v2\bin\Release"
}
$OutDir = Join-Path $Root "dist"
$Stage = Join-Path $OutDir "kaeru-ime-windows-x64"
$ZipPath = Join-Path $OutDir "kaeru-ime-windows-x64.zip"

if (Test-Path $Stage) { Remove-Item -Recurse -Force $Stage }
New-Item -ItemType Directory -Force -Path $Stage, (Join-Path $Stage "data"), (Join-Path $Stage "licenses") | Out-Null

Copy-Item -Force (Join-Path $Root "target\release\kaeru-ime.exe") $Stage
Copy-Item -Force (Join-Path $Root "platforms\windows\kaeru-tsf\target\release\kaeru_tsf.dll") $Stage
if (Test-Path (Join-Path $Root "target\release\kaeru-settings.exe")) {
    Copy-Item -Force (Join-Path $Root "target\release\kaeru-settings.exe") $Stage
}
Copy-Item -Force (Join-Path $LlamaDir "llama.dll") $Stage
Copy-Item -Force (Join-Path $LlamaDir "ggml*.dll") $Stage

Copy-Item -Force (Join-Path $Root "data\symbols.tsv") (Join-Path $Stage "data")
Copy-Item -Force (Join-Path $Root "data\itaiji_variants.tsv") (Join-Path $Stage "data")
Copy-Item -Force (Join-Path $Root "data\modern_extra_dict.tsv") (Join-Path $Stage "data")

Copy-Item -Force (Join-Path $Root "platforms\windows\scripts\Install-KaeruIME.bat") $Stage
Copy-Item -Force (Join-Path $Root "platforms\windows\scripts\Uninstall-KaeruIME.bat") $Stage
Copy-Item -Force (Join-Path $Root "platforms\windows\scripts\install-tsf.ps1") $Stage
Copy-Item -Force (Join-Path $Root "platforms\windows\scripts\uninstall-tsf.ps1") $Stage
Copy-Item -Force (Join-Path $Root "platforms\windows\scripts\start-kaeru-server.ps1") $Stage
Copy-Item -Force (Join-Path $Root "scripts\release\download-model.ps1") $Stage

Copy-Item -Force (Join-Path $Root "LICENSE") $Stage
Copy-Item -Force (Join-Path $Root "THIRD_PARTY_NOTICES.md") $Stage
Copy-Item -Force (Join-Path $Root "licenses\llama.cpp-LICENSE.txt") (Join-Path $Stage "licenses")

if (Test-Path $ZipPath) { Remove-Item -Force $ZipPath }
Compress-Archive -Path $Stage -DestinationPath $ZipPath -CompressionLevel Optimal
Remove-Item -Recurse -Force $Stage

$Hash = (Get-FileHash -Algorithm SHA256 $ZipPath).Hash.ToLower()
Set-Content -Path (Join-Path $OutDir "kaeru-ime-windows-x64.sha256") -Value "$Hash  kaeru-ime-windows-x64.zip"
Get-Item $ZipPath | Select-Object Name, Length
