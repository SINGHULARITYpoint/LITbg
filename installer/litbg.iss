; LITbg Windows installer (Inno Setup 6). Per-user, no admin rights needed.
; Build:  ISCC /DAppVersion=0.1.0 installer\litbg.iss   (after `cargo build --release --workspace`)
#ifndef AppVersion
  #define AppVersion "0.0.0"
#endif

[Setup]
AppId={{6B1B3E52-5C0E-4B0B-9C57-1D7A9C2E4F10}
AppName=LITbg
AppVersion={#AppVersion}
AppPublisher=LITbg contributors
AppPublisherURL=https://github.com/SINGHULARITYpoint/LITbg
AppSupportURL=https://github.com/SINGHULARITYpoint/LITbg/issues
DefaultDirName={autopf}\LITbg
DefaultGroupName=LITbg
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
OutputDir=..\dist
OutputBaseFilename=LITbg-{#AppVersion}-windows-x64-setup
SetupIconFile=..\crates\litbg-ui\icons\icon.ico
UninstallDisplayIcon={app}\litbg-app.exe
LicenseFile=..\LICENSE
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
CloseApplications=yes
RestartApplications=no

[Tasks]
Name: "desktopicon"; Description: "Create a &desktop shortcut"; Flags: unchecked
Name: "addpath"; Description: "Add the &litbg command to PATH"; Flags: checkedonce

[Files]
Source: "..\target\release\litbg-app.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\target\release\litbg-engine.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\target\release\litbg-web.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\target\tap\litbg_tap.dll"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\target\release\litbg.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\README.md"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{group}\LITbg"; Filename: "{app}\litbg-app.exe"
Name: "{group}\Uninstall LITbg"; Filename: "{uninstallexe}"
Name: "{autodesktop}\LITbg"; Filename: "{app}\litbg-app.exe"; Tasks: desktopicon

[Registry]
Root: HKA; Subkey: "Environment"; ValueType: expandsz; ValueName: "Path"; ValueData: "{olddata};{app}"; Tasks: addpath; Check: NeedsPath(ExpandConstant('{app}'))

[Run]
Filename: "{app}\litbg-app.exe"; Description: "Open LITbg"; Flags: nowait postinstall skipifsilent

[UninstallRun]
Filename: "{app}\litbg.exe"; Parameters: "quit"; Flags: runhidden; RunOnceId: "StopEngine"
; If the engine crashed, Windows' own auto-hide setting for the taskbar may still be changed.
Filename: "{app}\litbg-engine.exe"; Parameters: "--restore-taskbar"; Flags: runhidden; RunOnceId: "RestoreTaskbar"

[UninstallDelete]
Type: filesandordirs; Name: "{app}"

[Code]
function NeedsPath(Dir: string): Boolean;
var
  Path: string;
begin
  if not RegQueryStringValue(HKA, 'Environment', 'Path', Path) then
  begin
    Result := True;
    exit;
  end;
  Result := Pos(';' + Lowercase(Dir) + ';', ';' + Lowercase(Path) + ';') = 0;
end;

// Stop a running engine before files are replaced, and never leave the wallpaper behind.
procedure StopEngine();
var
  Code: Integer;
begin
  if FileExists(ExpandConstant('{app}\litbg.exe')) then
    Exec(ExpandConstant('{app}\litbg.exe'), 'quit', '', SW_HIDE, ewWaitUntilTerminated, Code);
end;

function PrepareToInstall(var NeedsRestart: Boolean): string;
begin
  StopEngine();
  Result := '';
end;

procedure RemoveFromPath(Dir: string);
var
  Path, Needle: string;
  P: Integer;
begin
  if not RegQueryStringValue(HKA, 'Environment', 'Path', Path) then exit;
  Needle := ';' + Lowercase(Dir);
  P := Pos(Needle, Lowercase(Path));
  if P > 0 then
  begin
    Delete(Path, P, Length(Needle));
    RegWriteExpandStringValue(HKA, 'Environment', 'Path', Path);
  end;
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if CurUninstallStep = usUninstall then
  begin
    RegDeleteValue(HKCU, 'Software\Microsoft\Windows\CurrentVersion\Run', 'LITbg');
    RemoveFromPath(ExpandConstant('{app}'));
  end;
end;
