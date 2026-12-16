; -- inglorious.iss --
; Inno Setup 7 script for Inglorious (x64 Windows 10/11).

[Setup]
AppId={{8E6B3E7C-5D2B-4B9E-9B42-7A1E4F9D3C01}
AppName=Inglorious
AppVersion=0.7.0-rc
AppPublisher=jerkin-it
AppPublisherURL=https://github.com/jerkin-it/Inglorious
AppSupportURL=https://github.com/jerkin-it/Inglorious/issues
AppUpdatesURL=https://github.com/jerkin-it/Inglorious/releases
WizardStyle=modern dynamic
DefaultDirName={autopf}\Inglorious
DefaultGroupName=Inglorious
UninstallDisplayIcon={app}\inglorious.exe
LicenseFile=LICENSE
Compression=lzma2/ultra64
SolidCompression=yes
OutputDir=dist
OutputBaseFilename=Inglorious-Setup-0.7.0-rc-x64
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
AppMutex=Local\Inglorious.Instance
CloseApplications=yes

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked
Name: "autostart"; Description: "Start Inglorious with Windows (minimized to system tray)"; GroupDescription: "Startup:"; Flags: unchecked
Name: "cli"; Description: "Install gdpi.exe command-line tool"; GroupDescription: "Components:"

[Files]
Source: "target\release\inglorious.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "target\release\gdpi.exe"; DestDir: "{app}"; Tasks: cli; Flags: ignoreversion
Source: "README.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "LICENSE"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{group}\Inglorious"; Filename: "{app}\inglorious.exe"
Name: "{group}\Uninstall Inglorious"; Filename: "{uninstallexe}"
Name: "{autodesktop}\Inglorious"; Filename: "{app}\inglorious.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\inglorious.exe"; Parameters: "--autostart on"; Tasks: autostart; Flags: runhidden
Filename: "{app}\inglorious.exe"; Description: "{cm:LaunchProgram,Inglorious}"; Flags: nowait postinstall skipifsilent

[UninstallRun]
Filename: "{app}\inglorious.exe"; Parameters: "--autostart off"; Flags: runhidden; RunOnceId: "RemoveAutostart"
