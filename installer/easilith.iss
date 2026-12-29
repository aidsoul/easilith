; Inno Setup 6 installer script for Easilith
; Built by .github/workflows/release.yml via: iscc /DMyAppVersion=X.Y.Z installer/easilith.iss

#ifndef MyAppVersion
  #define MyAppVersion "1.7.0"
#endif

#define MyAppName "Easilith"
#define MyAppPublisher "AidSoul"
#define MyAppURL "https://github.com/aidsoul/easilith"
#define MyAppExeName "easilith.exe"
#define ReleaseDir "..\target\x86_64-pc-windows-msvc\release"

[Setup]
AppId={{7A9E4B1D-8C2F-4E53-9B6A-2D4C8F1E3A70}}
AppName={#MyAppName}
AppVersion={#MyAppVersion}
AppVerName={#MyAppName} {#MyAppVersion}
AppPublisher={#MyAppPublisher}
AppPublisherURL={#MyAppURL}
AppSupportURL={#MyAppURL}/issues
AppUpdatesURL={#MyAppURL}/releases
DefaultDirName={autopf}\{#MyAppName}
DefaultGroupName={#MyAppName}
DisableProgramGroupPage=yes
LicenseFile=..\LICENSE
OutputDir=..\dist
OutputBaseFilename=Easilith-Setup-{#MyAppVersion}
Compression=lzma2/ultra64
SolidCompression=yes
WizardStyle=modern
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
SetupIconFile=easilith.ico
UninstallDisplayIcon={app}\{#MyAppExeName}
AppMutex=Local\EasilithSingleInstanceMutex,Local\EasilithSettingsInstanceMutex,Local\EasilithHistoryInstanceMutex,Local\EasilithShotCaptureMutex,Local\EasilithShotEditorMutex,Local\EasilithImageViewerMutex
CloseApplications=yes
CloseApplicationsFilter=*.exe,*.dll
RestartApplications=no
VersionInfoVersion={#MyAppVersion}.0
VersionInfoProductVersion={#MyAppVersion}.0
VersionInfoCompany={#MyAppPublisher}
VersionInfoDescription=Easilith Setup
VersionInfoProductName={#MyAppName}
VersionInfoCopyright=Copyright (C) 2026 {#MyAppPublisher}

[Languages]
Name: "russian"; MessagesFile: "compiler:Languages\Russian.isl"
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "{#ReleaseDir}\easilith.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#ReleaseDir}\easilith-editor.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#ReleaseDir}\easilith-viewer.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#ReleaseDir}\easilith_core.dll"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\{#MyAppName}\{#MyAppName}"; Filename: "{app}\easilith.exe"; IconFilename: "{app}\easilith.exe"; IconIndex: 0
Name: "{autoprograms}\{#MyAppName}\{cm:EditorShortcutName}"; Filename: "{app}\easilith-editor.exe"; IconFilename: "{app}\easilith-editor.exe"; IconIndex: 0
Name: "{autoprograms}\{#MyAppName}\{cm:ViewerShortcutName}"; Filename: "{app}\easilith-viewer.exe"; IconFilename: "{app}\easilith-viewer.exe"; IconIndex: 0
Name: "{autodesktop}\{#MyAppName}"; Filename: "{app}\easilith.exe"; IconFilename: "{app}\easilith.exe"; IconIndex: 0; Tasks: desktopicon

[CustomMessages]
russian.EditorShortcutName=Редактор изображений Easilith
russian.ViewerShortcutName=Просмотр изображений Easilith
russian.LaunchApp=Запустить Easilith после установки
english.EditorShortcutName=Easilith Image Editor
english.ViewerShortcutName=Easilith Image Viewer
english.LaunchApp=Launch Easilith after installation

[Run]
Filename: "{app}\{#MyAppExeName}"; Description: "{cm:LaunchApp}"; Flags: nowait postinstall skipifsilent
Filename: "{app}\{#MyAppExeName}"; Parameters: "--post-update"; Flags: nowait runasoriginaluser; Check: ShouldPostUpdate
Filename: "{app}\{#MyAppExeName}"; Parameters: "--post-update-settings"; Flags: nowait runasoriginaluser; Check: ShouldPostUpdateSettings

[UninstallDelete]
Type: files; Name: "{app}\*.old"
Type: files; Name: "{app}\*.old.*"
Type: files; Name: "{app}\.easilith_new_*.tmp"
Type: files; Name: "{app}\.easilith_setup_*.exe"
Type: files; Name: "{app}\.easilith_verified_*.zip"
Type: filesandordirs; Name: "{app}\.easilith_extract_*"
Type: files; Name: "{app}\easilith.log"

[Code]
function ShouldPostUpdate: Boolean;
begin
  Result := ExpandConstant('{param:EASILITH_POST_UPDATE|0}') = '1';
end;

function ShouldPostUpdateSettings: Boolean;
begin
  Result := ExpandConstant('{param:EASILITH_POST_UPDATE|0}') = 'settings';
end;
