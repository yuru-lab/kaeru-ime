; Kaeru IME Official Windows 11 Setup Script (Inno Setup 6)
; Produces a standard, single-file GUI installer (`KaeruIME-Setup-0.1.0-x64.exe`)
; with Japanese/English wizard UI, Windows "Apps & Features" uninstall integration,
; TSF registration, Win+Space setup, and automatic Hugging Face model download.

#ifndef AppVersion
  #define AppVersion "0.1.0"
#endif
#ifndef StageDir
  #define StageDir "..\..\..\dist\inno-stage"
#endif
#ifndef OutputDir
  #define OutputDir "..\..\..\dist"
#endif
#ifndef IconFile
  #define IconFile "..\..\..\apps\kaeru-settings\src-tauri\icons\icon.ico"
#endif

[Setup]
AppId={{7E4A1B82-9D3C-4F61-B2A5-3C8E7F1029A1}
AppName=Kaeru IME
AppVersion={#AppVersion}
AppVerName=Kaeru IME {#AppVersion}
AppPublisher=yuru-lab / Kaeru IME Contributors
AppPublisherURL=https://github.com/yuru-lab/kaeru-ime
AppSupportURL=https://github.com/yuru-lab/kaeru-ime/issues
DefaultDirName={commonappdata}\KaeruIME
DisableDirPage=yes
DefaultGroupName=Kaeru IME
DisableProgramGroupPage=yes
LicenseFile={#StageDir}\LICENSE
OutputDir={#OutputDir}
OutputBaseFilename=KaeruIME-Setup-{#AppVersion}-x64
SetupIconFile={#IconFile}
UninstallDisplayIcon={app}\kaeru-settings.exe
UninstallDisplayName=Kaeru IME {#AppVersion}
Compression=lzma2/normal
SolidCompression=yes
WizardStyle=modern
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
PrivilegesRequired=admin
CloseApplications=no
RestartApplications=no

[Languages]
Name: "japanese"; MessagesFile: "compiler:Languages\Japanese.isl"
Name: "english"; MessagesFile: "compiler:Default.isl"

[CustomMessages]
japanese.PostInstallStatus=TSF IME の登録および AI モデル (Kaeru Large / kaeru-large, CC-BY-SA 4.0) のセットアップを実行しています...
english.PostInstallStatus=Registering Windows TSF IME and setting up neural model (kaeru-large, CC-BY-SA 4.0)...
japanese.SettingsShortcut=Kaeru IME 設定
english.SettingsShortcut=Kaeru IME Settings
japanese.UninstallShortcut=Kaeru IME をアンインストール
english.UninstallShortcut=Uninstall Kaeru IME
japanese.LaunchSettings=Kaeru IME 設定を開く
english.LaunchSettings=Open Kaeru IME Settings

[Files]
; Core binaries & runtime DLLs (BSD-3-Clause / MIT)
Source: "{#StageDir}\kaeru-ime.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#StageDir}\kaeru_tsf.dll"; DestDir: "{app}"; Flags: ignoreversion restartreplace
Source: "{#StageDir}\kaeru-settings.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#StageDir}\llama.dll"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#StageDir}\ggml*.dll"; DestDir: "{app}"; Flags: ignoreversion

; Runtime TSV data tables (BSD-3-Clause)
Source: "{#StageDir}\data\*"; DestDir: "{app}\data"; Flags: ignoreversion recursesubdirs createallsubdirs

; Permissive lexicon & Micro-GraphRAG pack (Apache-2.0 / ODC-By 1.0 / MIT)
Source: "{#StageDir}\lexicon\*"; DestDir: "{app}\lexicon"; Flags: ignoreversion recursesubdirs createallsubdirs

; Full upstream LICENSE & LEGAL notices
Source: "{#StageDir}\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#StageDir}\THIRD_PARTY_NOTICES.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#StageDir}\NOTICE.txt"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#StageDir}\licenses\*"; DestDir: "{app}\licenses"; Flags: ignoreversion recursesubdirs createallsubdirs

; Helper scripts for TSF lifecycle, background server, and HF model download
Source: "{#StageDir}\start-kaeru-server.ps1"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#StageDir}\download-model.ps1"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#StageDir}\post-install.ps1"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#StageDir}\pre-uninstall.ps1"; DestDir: "{app}"; Flags: ignoreversion

[Dirs]
Name: "{app}\models"

[Icons]
Name: "{group}\{cm:SettingsShortcut}"; Filename: "{app}\kaeru-settings.exe"; WorkingDir: "{app}"
Name: "{group}\{cm:UninstallShortcut}"; Filename: "{uninstallexe}"
Name: "{commonstartup}\Kaeru IME Server"; Filename: "powershell.exe"; Parameters: "-NoProfile -WindowStyle Hidden -ExecutionPolicy Bypass -File ""{app}\start-kaeru-server.ps1"""; WorkingDir: "{app}"; Comment: "Kaeru IME Resident Engine"

[Run]
Filename: "powershell.exe"; Parameters: "-NoProfile -ExecutionPolicy Bypass -File ""{app}\post-install.ps1"""; StatusMsg: "{cm:PostInstallStatus}"; Flags: runhidden waituntilterminated
Filename: "powershell.exe"; Parameters: "-NoProfile -WindowStyle Hidden -ExecutionPolicy Bypass -File ""{app}\start-kaeru-server.ps1"""; Flags: runhidden nowait runasoriginaluser
Filename: "{app}\kaeru-settings.exe"; Description: "{cm:LaunchSettings}"; Flags: nowait postinstall skipifsilent runasoriginaluser

[UninstallRun]
Filename: "powershell.exe"; Parameters: "-NoProfile -ExecutionPolicy Bypass -File ""{app}\pre-uninstall.ps1"""; Flags: runhidden waituntilterminated; RunOnceId: "KaeruImePreUninstall"

[UninstallDelete]
Type: filesandordirs; Name: "{app}\models"
Type: files; Name: "{app}\kaeru_tsf.dll.old*"
Type: dirifempty; Name: "{app}"

[Code]
function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  ResultCode: Integer;
  DllPath, OldDllPath: String;
  FindRec: TFindRec;
begin
  Result := '';
  // Stop any running kaeru-ime / kaeru-settings before replacing binaries
  Exec('powershell.exe', '-NoProfile -WindowStyle Hidden -Command "Get-Process -Name kaeru-ime,kaeru-settings -ErrorAction SilentlyContinue | Stop-Process -Force"', '', SW_HIDE, ewWaitUntilTerminated, ResultCode);

  // Best-effort cleanup of stale hot-swapped DLL backups from previous installs
  if FindFirst(ExpandConstant('{app}\kaeru_tsf.dll.old*'), FindRec) then
  begin
    try
      repeat
        DeleteFile(ExpandConstant('{app}\') + FindRec.Name);
      until not FindNext(FindRec);
    finally
      FindClose(FindRec);
    end;
  end;

  // Rename locked in-use kaeru_tsf.dll before copying the new DLL so Inno Setup never demands a reboot.
  // Windows allows renaming loaded DLLs; processes pick up the new DLL on next launch without restart.
  DllPath := ExpandConstant('{app}\kaeru_tsf.dll');
  if FileExists(DllPath) then
  begin
    OldDllPath := DllPath + '.old.' + GetDateTimeString('yyyymmddhhnnss', '-', '-');
    RenameFile(DllPath, OldDllPath);
  end;
end;
