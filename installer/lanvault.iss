; Lanvault Windows In-Place Upgrade Installer (Inno Setup)
; Fixed AppId ensures newer releases upgrade smoothly over older versions
; WITHOUT needing to uninstall first, while preserving %APPDATA%\Lanvault config.

#ifndef AppVersion
  #define AppVersion "1.0.0"
#endif

[Setup]
; Permanent GUID — NEVER change this between releases so Windows upgrades in-place!
AppId={{8C9B7F5E-2B6D-4F92-9A74-E1C8D54B3A90}
AppName=Lanvault
AppVersion={#AppVersion}
AppVerName=Lanvault {#AppVersion}
AppPublisher=IkramulHasanSohan
AppPublisherURL=https://github.com/IkramulHasanSohan/Lanvault
AppSupportURL=https://github.com/IkramulHasanSohan/Lanvault/issues
AppUpdatesURL=https://github.com/IkramulHasanSohan/Lanvault/releases
DefaultDirName={autopf}\Lanvault
DefaultGroupName=Lanvault
DisableProgramGroupPage=yes
; Allow installing per-user without admin UAC prompt, or system-wide if elevated
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
OutputDir=Output
OutputBaseFilename=Lanvault-v{#AppVersion}-windows-x64-setup
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
; Smooth in-place update: automatically close running Lanvault and restart after upgrade
CloseApplications=yes
CloseApplicationsFilter=*.exe
RestartApplications=yes
UsePreviousAppDir=yes
UsePreviousGroup=yes
ArchitecturesInstallIn64BitMode=x64compatible

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "..\target\release\lanvault.exe"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{group}\Lanvault"; Filename: "{app}\lanvault.exe"
Name: "{group}\Uninstall Lanvault"; Filename: "{uninstallexe}"
Name: "{autodesktop}\Lanvault"; Filename: "{app}\lanvault.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\lanvault.exe"; Description: "Launch Lanvault"; Flags: nowait postinstall skipifsilent
