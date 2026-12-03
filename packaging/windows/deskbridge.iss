; Deskbridge installer for Windows (Inno Setup 6).
;
; Built by .github/workflows/release.yml. To build it by hand from the repository root:
;
;   cargo build --release -p deskbridge
;   iscc /DAppVersion=0.2.0 packaging\windows\deskbridge.iss
;
; Defines (all optional, /DName=value on the iscc command line):
;   AppVersion         the version shown to people, e.g. 0.2.0 or 0.3.0-beta.1 (default 0.0.0)
;   AppVersionNumeric  the numeric version for the file's version info, e.g. 0.3.0
;                      (default: AppVersion up to the first "-")
;   SourceExe          the deskbridge.exe to package (default target\release\deskbridge.exe)
;   OutputDir          where the setup .exe goes (default dist)

#ifndef AppVersion
  #define AppVersion "0.0.0"
#endif
#ifndef AppVersionNumeric
  #if Pos("-", AppVersion) > 0
    #define AppVersionNumeric Copy(AppVersion, 1, Pos("-", AppVersion) - 1)
  #else
    #define AppVersionNumeric AppVersion
  #endif
#endif
#define RepoRoot AddBackslash(SourcePath) + "..\.."
#ifndef SourceExe
  #define SourceExe RepoRoot + "\target\release\deskbridge.exe"
#endif
#ifndef OutputDir
  #define OutputDir RepoRoot + "\dist"
#endif

[Setup]
; Never change AppId: it is how upgrades find the installed copy.
AppId={{AE78CCA8-CA23-4D0F-89A8-760FAF8A62E6}
AppName=Deskbridge
AppVersion={#AppVersion}
AppVerName=Deskbridge {#AppVersion}
AppPublisher=Deskbridge contributors
AppPublisherURL=https://github.com/TrygveDev/deskbridge
AppSupportURL=https://github.com/TrygveDev/deskbridge/issues
AppUpdatesURL=https://github.com/TrygveDev/deskbridge/releases
AppCopyright=Copyright (c) 2026 the Deskbridge contributors
VersionInfoVersion={#AppVersionNumeric}
VersionInfoProductVersion={#AppVersionNumeric}
VersionInfoProductTextVersion={#AppVersion}
VersionInfoDescription=Deskbridge installer
; Per-machine, into Program Files\Deskbridge, 64-bit.
PrivilegesRequired=admin
DefaultDirName={autopf}\Deskbridge
DisableProgramGroupPage=yes
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
; The startup task writes to the installing user's HKCU on purpose.
UsedUserAreasWarning=no
; Close a running Deskbridge (it lives in {app}) before replacing or removing its files.
CloseApplications=force
RestartApplications=no
SetupIconFile=deskbridge.ico
UninstallDisplayIcon={app}\deskbridge.exe
UninstallDisplayName=Deskbridge
WizardStyle=modern
Compression=lzma2/max
SolidCompression=yes
OutputDir={#OutputDir}
OutputBaseFilename=Deskbridge-{#AppVersion}-windows-x64-setup

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked
Name: "startup"; Description: "Start Deskbridge when Windows starts"; GroupDescription: "Other:"; Flags: unchecked

[Files]
Source: "{#SourceExe}"; DestDir: "{app}"; DestName: "deskbridge.exe"; Flags: ignoreversion
Source: "{#RepoRoot}\LICENSE"; DestDir: "{app}"; DestName: "LICENSE.txt"; Flags: ignoreversion
Source: "{#RepoRoot}\README.md"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\Deskbridge"; Filename: "{app}\deskbridge.exe"; AppUserModelID: "Deskbridge"
Name: "{autodesktop}\Deskbridge"; Filename: "{app}\deskbridge.exe"; Tasks: desktopicon

[Registry]
; "Start Deskbridge when Windows starts": a Run value for the user who installs. Unticking the task
; on an upgrade removes it again; uninstalling always removes it.
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "Deskbridge"; ValueData: """{app}\deskbridge.exe"""; Flags: uninsdeletevalue; Tasks: startup
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: none; ValueName: "Deskbridge"; Flags: deletevalue uninsdeletevalue; Tasks: not startup

[Run]
; runasoriginaluser: start it as the person, not elevated like the installer.
Filename: "{app}\deskbridge.exe"; Description: "{cm:LaunchProgram,Deskbridge}"; Flags: nowait postinstall skipifsilent runasoriginaluser

; Settings in %APPDATA%\Deskbridge are left alone on uninstall, like most apps do.

[Code]
// Deskbridge also runs as viewer windows (deskbridge.exe --view ...), and an older copy may
// sit outside the Restart Manager's view, so end every deskbridge.exe before files change.
procedure EndDeskbridge();
var
  Code: Integer;
begin
  Exec(ExpandConstant('{sys}\taskkill.exe'), '/F /T /IM deskbridge.exe', '', SW_HIDE, ewWaitUntilTerminated, Code);
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  EndDeskbridge();
  Result := '';
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if CurUninstallStep = usUninstall then
    EndDeskbridge();
end;
