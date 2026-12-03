; Deskbridge installer for Windows (Inno Setup 6.6 or later).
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
;
; Installs for the current user by default (%LOCALAPPDATA%\Programs\Deskbridge, no administrator
; rights), so updates never show a UAC prompt. /ALLUSERS, or the choice in the first dialog,
; installs for everyone into Program Files instead.
;
; The in-app updater runs this installer as
;
;   Deskbridge-X-windows-x64-setup.exe /VERYSILENT /SUPPRESSMSGBOXES /NORESTART /UPDATE
;
; With /UPDATE it keeps the previous install's folder, mode and task choices, leaves the
; "open when I sign in" setting (which the app also changes) alone, and starts
; "deskbridge.exe --updated" when it's done.

#if Ver < EncodeVer(6, 6, 0)
  #error Deskbridge's installer needs Inno Setup 6.6 or later (dynamic wizard style, PNG wizard images)
#endif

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
; Per user by default; all users stays possible (dialog or /ALLUSERS). An upgrade defaults to
; the mode of the copy already installed (UsePreviousPrivileges).
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog commandline
DefaultDirName={autopf}\Deskbridge
DisableProgramGroupPage=yes
DisableWelcomePage=no
DisableReadyPage=yes
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
; The startup task writes to the installing user's HKCU on purpose, also in all-users mode.
UsedUserAreasWarning=no
; Close a running Deskbridge (it lives in {app}) before replacing or removing its files.
CloseApplications=force
RestartApplications=no
; A log in %TEMP% (Setup Log *.txt) for every run, so a failed silent update can be diagnosed.
SetupLogging=yes
SetupIconFile=deskbridge.ico
UninstallDisplayIcon={app}\deskbridge.exe
UninstallDisplayName=Deskbridge
; Follows the Windows light or dark setting. The artwork (packaging/icon/make_icon.py) comes in
; one file per DPI scale; Setup picks the closest.
WizardStyle=modern dynamic
WizardImageFile=wizard\large-*.png
WizardSmallImageFile=wizard\small-*.png
WizardImageFileDynamicDark=wizard\large-*.png
WizardSmallImageFileDynamicDark=wizard\small-*.png
Compression=lzma2/max
SolidCompression=yes
OutputDir={#OutputDir}
OutputBaseFilename=Deskbridge-{#AppVersion}-windows-x64-setup

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Messages]
SetupAppTitle=Install Deskbridge
SetupWindowTitle=Install %1
PrivilegesRequiredOverrideTitle=Install Deskbridge
PrivilegesRequiredOverrideInstruction=Who will use Deskbridge on this computer?
PrivilegesRequiredOverrideText1=Install it for everyone on this computer, which needs administrator rights, or just for you.
PrivilegesRequiredOverrideText2=Install it just for you, which needs no administrator rights, or for everyone on this computer.
PrivilegesRequiredOverrideAllUsers=For &everyone
PrivilegesRequiredOverrideAllUsersRecommended=For &everyone (recommended)
PrivilegesRequiredOverrideCurrentUser=Just for &me
PrivilegesRequiredOverrideCurrentUserRecommended=Just for &me (recommended)
ExitSetupTitle=Cancel installation
ExitSetupMessage=Deskbridge isn't installed yet. You can run this installer again at any time.%n%nCancel the installation?
WelcomeLabel1=Install Deskbridge
WelcomeLabel2=Use your other computers from this one, over Tailscale.%n%nThis installs [name/ver]. If Deskbridge is open, it closes first.
ClickNext=Click Next to continue.
WizardSelectDir=Folder
SelectDirDesc=Where should Deskbridge go?
SelectDirLabel3=Deskbridge will be installed in this folder.
SelectDirBrowseLabel=Click Next to continue, or Browse to choose another folder.
WizardSelectTasks=Options
SelectTasksDesc=A few things you can change later.
SelectTasksLabel2=Choose what you'd like, then click Install.
WizardPreparing=Getting ready
PreparingDesc=Getting ready to install Deskbridge.
WizardInstalling=Installing
InstallingLabel=Installing Deskbridge. This only takes a moment.
FinishedHeadingLabel=Deskbridge is installed
FinishedLabelNoIcons=Deskbridge is ready to use.
FinishedLabel=Deskbridge is ready to use. You'll find it in the Start menu.
ClickFinish=Click Finish to close this window.
ConfirmUninstall=Remove %1 from this computer? Your settings are kept.
UninstallStatusLabel=Removing %1.
UninstalledAll=%1 was removed from this computer.

[CustomMessages]
TailscaleDownloadTitle=Downloading Tailscale
TailscaleDownloadDesc=Deskbridge connects your computers through Tailscale.
TailscaleInstalling=Installing Tailscale...
TailscaleLater=Deskbridge will offer to install it again when it opens.
TailscaleDownloadFailed=Tailscale couldn't be downloaded. Check that this computer is online.
TailscaleCancelled=Tailscale wasn't installed.
TailscaleFailed=Tailscale's installer stopped (code %1).

[Tasks]
; Only when Tailscale isn't installed, and never on updates. Downloads Tailscale's installer
; (about 170 MB) and runs it after Deskbridge is installed; it asks Windows for permission itself.
Name: "installtailscale"; Description: "Install Tailscale (needed to connect)"; Check: OfferTailscale
Name: "desktopicon"; Description: "Add a shortcut to the desktop"; Flags: unchecked
; Same switch as "Open when I sign in" in the app (crates/app/src/autostart.rs).
Name: "startup"; Description: "Open Deskbridge when I sign in"; Flags: unchecked

[Files]
Source: "{#SourceExe}"; DestDir: "{app}"; DestName: "deskbridge.exe"; Flags: ignoreversion
Source: "{#RepoRoot}\LICENSE"; DestDir: "{app}"; DestName: "LICENSE.txt"; Flags: ignoreversion
Source: "{#RepoRoot}\README.md"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\Deskbridge"; Filename: "{app}\deskbridge.exe"; AppUserModelID: "Deskbridge"
Name: "{autodesktop}\Deskbridge"; Filename: "{app}\deskbridge.exe"; Tasks: desktopicon

[Registry]
; "Open Deskbridge when I sign in": the same Run value the app writes (autostart.rs: value name
; Deskbridge, "<exe>" --minimized). Updates leave it alone, because the app's own switch may have
; changed it since; uninstalling always removes it.
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "Deskbridge"; ValueData: """{app}\deskbridge.exe"" --minimized"; Flags: uninsdeletevalue; Tasks: startup; Check: not IsUpdate
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: none; ValueName: "Deskbridge"; Flags: deletevalue uninsdeletevalue; Tasks: not startup; Check: not IsUpdate

[Run]
; runasoriginaluser: start it as the person, not elevated if Setup was.
; After an update (/UPDATE), always, even though the install is silent.
Filename: "{app}\deskbridge.exe"; Parameters: "--updated"; Flags: nowait runasoriginaluser; Check: IsUpdate
Filename: "{app}\deskbridge.exe"; Description: "Open Deskbridge"; Flags: nowait postinstall skipifsilent runasoriginaluser; Check: not IsUpdate

; Settings in %APPDATA%\Deskbridge are left alone on uninstall, like most apps do.

[Code]
const
  RunKey = 'Software\Microsoft\Windows\CurrentVersion\Run';

var
  TasksPageShown: Boolean;
  DownloadPage: TDownloadWizardPage;
  TailscaleMsi: String;
  TailscaleTried: Boolean;

// /UPDATE on the command line: the in-app updater is running us.
function IsUpdate(): Boolean;
var
  I: Integer;
begin
  Result := False;
  for I := 1 to ParamCount do
    if CompareText(ParamStr(I), '/UPDATE') = 0 then
      Result := True;
end;

function TailscaleInstalled(): Boolean;
begin
  Result := FileExists(ExpandConstant('{commonpf64}\Tailscale\tailscale.exe')) or
    FileExists(ExpandConstant('{commonpf32}\Tailscale\tailscale.exe'));
end;

function OfferTailscale(): Boolean;
begin
  Result := not IsUpdate and not TailscaleInstalled;
end;

// The same installers the app's own "Install Tailscale" button uses (tailscale_setup.rs).
function TailscaleUrl(): String;
begin
  if IsArm64 then
    Result := 'https://pkgs.tailscale.com/stable/tailscale-setup-latest-arm64.msi'
  else
    Result := 'https://pkgs.tailscale.com/stable/tailscale-setup-latest-amd64.msi';
end;

function OnDownloadProgress(const Url, FileName: String; const Progress, ProgressMax: Int64): Boolean;
begin
  Result := True;
end;

procedure InitializeWizard();
begin
  DownloadPage := CreateDownloadPage(CustomMessage('TailscaleDownloadTitle'), CustomMessage('TailscaleDownloadDesc'), @OnDownloadProgress);
  DownloadPage.ShowBaseNameInsteadOfUrl := True;
end;

// Downloads Tailscale's installer on the last page before installing, if that task is ticked.
// A failure is said and skipped: the app offers the same install.
procedure DownloadTailscale();
begin
  if TailscaleTried or not WizardIsTaskSelected('installtailscale') then
    Exit;
  TailscaleTried := True;
  DownloadPage.Clear;
  DownloadPage.Add(TailscaleUrl, 'tailscale-setup.msi', '');
  DownloadPage.Show;
  try
    try
      DownloadPage.Download;
      TailscaleMsi := ExpandConstant('{tmp}\tailscale-setup.msi');
    except
      Log('Tailscale download failed: ' + GetExceptionMessage);
      if not DownloadPage.AbortedByUser then
        SuppressibleMsgBox(CustomMessage('TailscaleDownloadFailed') + #13#10#13#10 +
          CustomMessage('TailscaleLater'), mbInformation, MB_OK, IDOK);
    end;
  finally
    DownloadPage.Hide;
  end;
end;

function NextButtonClick(CurPageID: Integer): Boolean;
begin
  if (CurPageID = wpSelectTasks) or (CurPageID = wpReady) then
    DownloadTailscale;
  Result := True;
end;

// Runs the downloaded installer once Deskbridge is in place: /passive shows only a progress bar;
// Windows asks for permission first.
procedure InstallTailscale();
var
  Code: Integer;
  Msg: String;
begin
  if TailscaleMsi = '' then
    Exit;
  WizardForm.StatusLabel.Caption := CustomMessage('TailscaleInstalling');
  if not Exec(ExpandConstant('{sys}\msiexec.exe'), '/i "' + TailscaleMsi + '" /passive /norestart', '',
    SW_SHOW, ewWaitUntilTerminated, Code) then
    Code := -1;
  Log(Format('Tailscale installer exit code: %d', [Code]));
  case Code of
    0, 1641, 3010: Exit;
    1602, 1223: Msg := CustomMessage('TailscaleCancelled');
  else
    Msg := FmtMessage(CustomMessage('TailscaleFailed'), [IntToStr(Code)]);
  end;
  SuppressibleMsgBox(Msg + #13#10#13#10 + CustomMessage('TailscaleLater'), mbInformation, MB_OK, IDOK);
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if CurStep = ssPostInstall then
    InstallTailscale;
end;

// Ends every deskbridge.exe started from {app} (the app and its viewer windows), and waits for
// them, so their files can be replaced. Copies elsewhere (a portable one, say) are left alone.
procedure EndDeskbridge(Dir: String);
var
  Code: Integer;
  Script: String;
begin
  StringChangeEx(Dir, '''', '''''', True);
  Script := '$d = ''' + AddBackslash(Dir) + '''; $p = @(Get-Process deskbridge -ErrorAction SilentlyContinue | ' +
    'Where-Object { $_.Path -and $_.Path.StartsWith($d, [StringComparison]::OrdinalIgnoreCase) }); ' +
    '$p | Stop-Process -Force -ErrorAction SilentlyContinue; ' +
    '$p | Wait-Process -Timeout 10 -ErrorAction SilentlyContinue';
  Exec(ExpandConstant('{sys}\WindowsPowerShell\v1.0\powershell.exe'),
    '-NoProfile -NonInteractive -ExecutionPolicy Bypass -Command "' + Script + '"',
    '', SW_HIDE, ewWaitUntilTerminated, Code);
  Log(Format('Ended Deskbridge processes in %s (exit code %d)', [Dir, Code]));
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  EndDeskbridge(ExpandConstant('{app}'));
  Result := '';
end;

// The options page is the last before installing (there's no Ready page), so its button says
// Install. The first time it shows, the startup option starts out as it is now, so it agrees with
// the app's own switch, and Tailscale is ticked if it's offered. Only when someone sees the
// page: silent installs take /TASKS, or the previous install's choices.
procedure CurPageChanged(CurPageID: Integer);
begin
  if CurPageID = wpSelectTasks then
    WizardForm.NextButton.Caption := SetupMessage(msgButtonInstall);
  if (CurPageID = wpSelectTasks) and not TasksPageShown and not WizardSilent then
  begin
    TasksPageShown := True;
    if RegValueExists(HKEY_CURRENT_USER, RunKey, 'Deskbridge') then
      WizardSelectTasks('startup')
    else
      WizardSelectTasks('!startup');
    if OfferTailscale then
      WizardSelectTasks('installtailscale');
  end;
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if CurUninstallStep = usUninstall then
    EndDeskbridge(ExpandConstant('{app}'));
end;
