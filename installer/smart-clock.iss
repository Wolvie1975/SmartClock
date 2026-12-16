; Inno Setup script for Smart Clock on Windows.
; Build with scripts\build-windows-installer.ps1, which passes AppVersion and writes
; releases\smart-clock-<version>-setup.exe.

#ifndef AppVersion
  #define AppVersion "0.0.0"
#endif

#define AppName "Smart Clock"
#define AppExe "smart-clock.exe"

[Setup]
; Keep this AppId fixed: upgrades and uninstall find the existing install by it.
AppId={{6C1B9E2A-4F4D-4C51-9A7E-2D3B8F0E5A11}
AppName={#AppName}
AppVersion={#AppVersion}
AppVerName={#AppName} {#AppVersion}
AppPublisher=Smart Clock
DefaultDirName={autopf}\{#AppName}
DefaultGroupName={#AppName}
DisableProgramGroupPage=yes
; Installs for the current user without admin rights; the user can choose all users instead.
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
OutputDir=..\releases
OutputBaseFilename=smart-clock-{#AppVersion}-setup
SetupIconFile=..\data\icons\smart-clock.ico
UninstallDisplayIcon={app}\{#AppExe}
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
; Close a running clock before replacing its files.
CloseApplications=yes
RestartApplications=no

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"
Name: "startup"; Description: "Start Smart Clock when I sign in"; GroupDescription: "Startup:"; Flags: unchecked

[Files]
Source: "..\target\release\{#AppExe}"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{group}\{#AppName}"; Filename: "{app}\{#AppExe}"
Name: "{group}\{#AppName} (in a Window)"; Filename: "{app}\{#AppExe}"; Parameters: "--windowed"
Name: "{autodesktop}\{#AppName}"; Filename: "{app}\{#AppExe}"; Tasks: desktopicon
Name: "{userstartup}\{#AppName}"; Filename: "{app}\{#AppExe}"; Tasks: startup

[Run]
Filename: "{app}\{#AppExe}"; Parameters: "--windowed"; Description: "{cm:LaunchProgram,{#AppName}} (in a window)"; Flags: nowait postinstall skipifsilent unchecked

; Uninstalling leaves %APPDATA%\smart-clock (timers, reminders, countdowns, settings) and the saved
; keys in Credential Manager in place, like the Linux packages do.
