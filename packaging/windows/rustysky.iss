; Inno Setup script. Installs for the current user, without administrator rights.
; iscc /DVersion=1.2.3 /DPrograms=<folder with the built programs> rustysky.iss

[Setup]
AppId={{6F0B5C1E-3B7D-4E0B-9C52-7A1D5E2F8B44}
AppName=RustySky
AppVersion={#Version}
AppPublisher=RustySky contributors
AppPublisherURL=https://github.com/8monish/RustySky
AppSupportURL=https://github.com/8monish/RustySky/issues
VersionInfoVersion={#Version}
DefaultDirName={autopf}\RustySky
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
DisableProgramGroupPage=yes
DisableReadyPage=yes
WizardStyle=modern
SetupIconFile=..\icons\rustysky.ico
UninstallDisplayIcon={app}\rustysky-app.exe
Compression=lzma2/max
SolidCompression=yes
OutputDir=..\..\dist
OutputBaseFilename=RustySky-windows-x64-setup

[Tasks]
Name: startup; Description: "Start RustySky when I sign in"; Flags: unchecked
Name: desktopicon; Description: "Add an icon to the desktop"; Flags: unchecked

[Files]
Source: "{#Programs}\rustysky.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Programs}\rustysky-app.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Programs}\rustysky-settings.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\LICENSE-MIT"; DestDir: "{app}"
Source: "..\..\LICENSE-APACHE"; DestDir: "{app}"
Source: "..\..\NOTICE"; DestDir: "{app}"
Source: "..\..\THIRD_PARTY_LICENSES\*"; DestDir: "{app}\THIRD_PARTY_LICENSES"; Flags: recursesubdirs
; Install only portable planner files. setup.py creates the local virtual environment.
Source: "..\..\engine\freefall\bridge.py"; DestDir: "{app}\engine\freefall"
Source: "..\..\engine\freefall\setup.py"; DestDir: "{app}\engine\freefall"
Source: "..\..\engine\freefall\requirements.txt"; DestDir: "{app}\engine\freefall"
Source: "..\..\engine\freefall\upstream.zip"; DestDir: "{app}\engine\freefall"
Source: "..\..\engine\freefall\README.md"; DestDir: "{app}\engine\freefall"

[Icons]
Name: "{autoprograms}\RustySky"; Filename: "{app}\rustysky-app.exe"
Name: "{autodesktop}\RustySky"; Filename: "{app}\rustysky-app.exe"; Tasks: desktopicon
Name: "{userstartup}\RustySky"; Filename: "{app}\rustysky-app.exe"; Tasks: startup

[Run]
Filename: "{app}\rustysky-app.exe"; Description: "Start RustySky"; Flags: nowait postinstall skipifsilent

[Code]
// A running copy would keep its files locked.
procedure StopRustySky;
var
  Code: Integer;
  Engine: String;
begin
  Engine := ExpandConstant('{app}\rustysky.exe');
  if FileExists(Engine) then
    Exec(Engine, 'daemon stop', '', SW_HIDE, ewWaitUntilTerminated, Code);
  // The settings window, consoles, and copies that other AI apps started.
  Exec(ExpandConstant('{sys}\taskkill.exe'), '/f /im rustysky-settings.exe /im rustysky.exe', '',
    SW_HIDE, ewWaitUntilTerminated, Code);
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  StopRustySky;
  Result := '';
end;

procedure CurUninstallStepChanged(Step: TUninstallStep);
begin
  if Step = usUninstall then
    StopRustySky;
end;
