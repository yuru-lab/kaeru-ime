; Kaeru IME Official Windows 11 Setup Script (Inno Setup 6)
; Produces a standard, single-file GUI installer (`KaeruIME-Setup-0.4.1-x64.exe`)
; with Japanese/English wizard UI, Windows "Apps & Features" uninstall integration,
; TSF registration, Win+Space setup, and automatic Hugging Face model download.

#ifndef AppVersion
  #define AppVersion "0.4.1"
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
japanese.PendingUpdate=Kaeru IME の更新状態が一致しません。進行中の更新または復旧を完了してください。
english.PendingUpdate=The Kaeru update state does not match. Finish the current update or recovery before retrying.
japanese.UnsafeFolder=C:\ProgramData\KaeruIME の権限またはファイルを確認できません。元の導入方法とフォルダの所有者を確認してください。
english.UnsafeFolder=Cannot verify permissions or files in C:\ProgramData\KaeruIME. Check the folder owner and original installation method.
japanese.BackupFailed=以前のフォルダを退避できません。C:\ProgramData\KaeruIME を使用中のアプリを閉じて再試行してください。
english.BackupFailed=Cannot preserve the previous folder. Close apps using C:\ProgramData\KaeruIME and retry.
japanese.FilesBusy=Kaeru IME のファイルを置き換えられません。入力を確定し、Kaeru と使用中のアプリを閉じて再試行してください。
english.FilesBusy=Cannot replace Kaeru files. Finish input, close Kaeru and affected apps, then retry.
japanese.PostInstallStatus=TSF IME の登録および Kaeru v2 モデル (kaeru-v2-20m) のセットアップを実行しています...
english.PostInstallStatus=Registering Windows TSF IME and setting up Kaeru v2 model (kaeru-v2-20m)...
japanese.SettingsShortcut=Kaeru IME 設定
english.SettingsShortcut=Kaeru IME Settings
japanese.UninstallShortcut=Kaeru IME をアンインストール
english.UninstallShortcut=Uninstall Kaeru IME
japanese.LaunchSettings=Kaeru IME 設定を開く
english.LaunchSettings=Open Kaeru IME Settings

[InstallDelete]
; Remove legacy native inference DLLs and deprecated knowledge graph left over from pre-v0.4.0 installations
Type: files; Name: "{app}\llama.dll"
Type: files; Name: "{app}\ggml*.dll"
Type: files; Name: "{app}\lexicon\knowledge.kgraph"

[Files]
; Core Pure Rust binaries & TSF COM DLL (BSD-3-Clause)
Source: "{#StageDir}\kaeru-ime.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#StageDir}\kaeru_tsf.dll"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#StageDir}\kaeru-settings.exe"; DestDir: "{app}"; Flags: ignoreversion

; Runtime TSV data tables (BSD-3-Clause)
Source: "{#StageDir}\data\*"; DestDir: "{app}\data"; Flags: ignoreversion recursesubdirs createallsubdirs

; Permissive lexicon pack (Apache-2.0 / MIT)
Source: "{#StageDir}\lexicon\*"; DestDir: "{app}\lexicon"; Flags: ignoreversion recursesubdirs createallsubdirs

; Full upstream LICENSE & LEGAL notices
Source: "{#StageDir}\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#StageDir}\THIRD_PARTY_NOTICES.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#StageDir}\NOTICE.txt"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#StageDir}\licenses\*"; DestDir: "{app}\licenses"; Flags: ignoreversion recursesubdirs createallsubdirs

; Helper scripts for TSF lifecycle, background server, and HF model download
Source: "{#StageDir}\start-kaeru-server.ps1"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#StageDir}\download-model.ps1"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#StageDir}\install-identity.ps1"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#StageDir}\post-install.ps1"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#StageDir}\pre-uninstall.ps1"; DestDir: "{app}"; Flags: ignoreversion

[Dirs]
Name: "{app}\models"

[Icons]
Name: "{group}\{cm:SettingsShortcut}"; Filename: "{app}\kaeru-settings.exe"; WorkingDir: "{app}"
Name: "{group}\{cm:UninstallShortcut}"; Filename: "{uninstallexe}"
Name: "{commonstartup}\Kaeru IME Server"; Filename: "powershell.exe"; Parameters: "-NoProfile -WindowStyle Hidden -ExecutionPolicy Bypass -File ""{app}\start-kaeru-server.ps1"""; WorkingDir: "{app}"; Comment: "Kaeru IME Resident Engine"

[Run]
Filename: "powershell.exe"; Parameters: "-NoProfile -WindowStyle Hidden -ExecutionPolicy Bypass -File ""{app}\start-kaeru-server.ps1"""; Flags: runhidden nowait runasoriginaluser; BeforeInstall: RegisterKaeru; Check: not Updating; StatusMsg: "{cm:PostInstallStatus}"
Filename: "{app}\kaeru-settings.exe"; Description: "{cm:LaunchSettings}"; Flags: nowait postinstall skipifsilent runasoriginaluser; Check: not Updating

[UninstallRun]
Filename: "powershell.exe"; Parameters: "-NoProfile -ExecutionPolicy Bypass -File ""{app}\pre-uninstall.ps1"""; Flags: runhidden waituntilterminated; RunOnceId: "KaeruImePreUninstall"

[UninstallDelete]
Type: filesandordirs; Name: "{app}\models"
Type: files; Name: "{app}\kaeru_tsf.dll.old*"
Type: dirifempty; Name: "{app}"

[Code]
function InitializeUninstall(): Boolean;
begin
  Result := not DirExists('C:\Program Files\KaeruIME Updater\pending');
  if not Result then MsgBox('Finish or recover the current Kaeru update before uninstalling.', mbError, MB_OK);
end;

function Updating: Boolean;
begin
  Result := ExpandConstant('{param:KAERUUPDATE|0}') = '1';
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  ResultCode: Integer;
  Extra: String;
begin
  Result := '';
  Extra := '';
  if Updating then Extra := ' -RequireRecord';
  ExtractTemporaryFile('install-identity.ps1');
  if not Exec(ExpandConstant('{sys}\WindowsPowerShell\v1.0\powershell.exe'),
      ExpandConstant('-NoProfile -ExecutionPolicy Bypass -File "{tmp}\install-identity.ps1" -Channel WindowsSetup -Root "{app}"') + Extra,
      '', SW_HIDE, ewWaitUntilTerminated, ResultCode) then
    Result := SysErrorMessage(ResultCode)
  else
    case ResultCode of
      0: Exit;
      20: Result := CustomMessage('PendingUpdate');
      21: Result := CustomMessage('UnsafeFolder');
      22: Result := CustomMessage('BackupFailed');
      23: Result := CustomMessage('FilesBusy');
    else
      Result := Format('Installation check failed (PowerShell code %d). Check the original installation method and TSF registration.', [ResultCode]);
    end;
end;

procedure RegisterKaeru;
var
  ResultCode: Integer;
  Extra: String;
begin
  Extra := '';
  if Updating then Extra := ' -UpdateOnly';
  if not Exec(ExpandConstant('{sys}\WindowsPowerShell\v1.0\powershell.exe'),
      ExpandConstant('-NoProfile -ExecutionPolicy Bypass -File "{app}\post-install.ps1" -Version "{#AppVersion}"') + Extra,
      '', SW_HIDE, ewWaitUntilTerminated, ResultCode) or (ResultCode <> 0) then
    RaiseException('Kaeru setup failed. Check TSF registration and the model download before retrying.');
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if (CurStep = ssPostInstall) and Updating then RegisterKaeru;
end;
