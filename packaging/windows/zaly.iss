; Inno Setup 6 installer script for Zaly — a product by Muối
; (Windows x64 user-level install — zero UAC required)
; Installed into %LOCALAPPDATA%\Programs\Zaly so the built-in Rust auto-updater can swap binaries
; seamlessly without Administrator elevation prompts.

#ifndef MyAppVersion
  #define MyAppVersion "1.0.0"
#endif

[Setup]
AppId={{959BA99D-6D2E-48F7-8574-DF087CE96538}
AppName=Zaly
AppVersion={#MyAppVersion}
AppVerName=Zaly {#MyAppVersion}
AppPublisher=Muối
AppPublisherURL=https://github.com/zonprox/zaly
AppSupportURL=https://github.com/zonprox/zaly/issues
AppUpdatesURL=https://github.com/zonprox/zaly/releases
DefaultDirName={autopf}\Zaly
DefaultGroupName=Zaly
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
OutputDir=..\..\dist
OutputBaseFilename=Zaly-Setup-x64
SetupIconFile=..\..\assets\branding\zaly.ico
UninstallDisplayIcon={app}\zaly.exe
UninstallDisplayName=Zaly
Compression=lzma2/ultra64
SolidCompression=yes
WizardStyle=modern
CloseApplications=yes

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"

[InstallDelete]
Type: files; Name: "{app}\zaly.ico"
Type: files; Name: "{app}\zaly.png"

[Files]
Source: "..\..\target\release\zaly.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\README.md"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\Zaly"; Filename: "{app}\zaly.exe"; AppUserModelID: "vn.muoi.zaly"
Name: "{autodesktop}\Zaly"; Filename: "{app}\zaly.exe"; AppUserModelID: "vn.muoi.zaly"; Tasks: desktopicon

[Run]
Filename: "{app}\zaly.exe"; Description: "{cm:LaunchProgram,Zaly}"; Flags: nowait postinstall skipifsilent
