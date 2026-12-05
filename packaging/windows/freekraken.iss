; Instalador de FreeKraken para Windows (Inno Setup 7.1.1).
; Compilar con: ISCC.exe /DAppVersion=1.2.3 /DSourceDir=<carpeta con freekraken.exe> freekraken.iss
; Por defecto instala para el usuario actual (sin permisos de administrador),
; así el actualizador propio puede reemplazar el ejecutable.

#ifndef AppVersion
  #define AppVersion "0.0.0"
#endif
#ifndef SourceDir
  #define SourceDir "..\..\target\release"
#endif
#ifndef OutputDir
  #define OutputDir "..\..\dist"
#endif

[Setup]
AppId={{5B0C2E7A-3F4D-4C1E-9A57-6E2B8F0D1C42}
AppName=FreeKraken
AppVersion={#AppVersion}
AppPublisher=FreeKraken
AppPublisherURL=https://github.com/FittyAr/FreeKraken
AppSupportURL=https://github.com/FittyAr/FreeKraken/issues
AppUpdatesURL=https://github.com/FittyAr/FreeKraken/releases
DefaultDirName={autopf}\FreeKraken
DefaultGroupName=FreeKraken
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
SetupArchitecture=x64
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
OutputDir={#OutputDir}
OutputBaseFilename=FreeKraken-{#AppVersion}-setup
SetupIconFile=..\icons\freekraken.ico
UninstallDisplayIcon={app}\freekraken.exe
LicenseFile=..\..\LICENSE-MIT
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
ChangesAssociations=yes
CloseApplications=yes

[Languages]
Name: "spanish"; MessagesFile: "compiler:Languages\Spanish.isl"
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "{#SourceDir}\freekraken.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\icons\freekraken.ico"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\LICENSE-MIT"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\LICENSE-APACHE"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\FreeKraken"; Filename: "{app}\freekraken.exe"; IconFilename: "{app}\freekraken.ico"
Name: "{autodesktop}\FreeKraken"; Filename: "{app}\freekraken.exe"; IconFilename: "{app}\freekraken.ico"; Tasks: desktopicon

[Registry]
; Enlaces freekraken:// (abrir, clonar y traer al frente).
Root: HKA; Subkey: "Software\Classes\freekraken"; ValueType: string; ValueName: ""; ValueData: "URL:FreeKraken"; Flags: uninsdeletekey
Root: HKA; Subkey: "Software\Classes\freekraken"; ValueType: string; ValueName: "URL Protocol"; ValueData: ""
Root: HKA; Subkey: "Software\Classes\freekraken\DefaultIcon"; ValueType: string; ValueName: ""; ValueData: "{app}\freekraken.ico"
Root: HKA; Subkey: "Software\Classes\freekraken\shell\open\command"; ValueType: string; ValueName: ""; ValueData: """{app}\freekraken.exe"" ""%1"""

[Run]
Filename: "{app}\freekraken.exe"; Description: "{cm:LaunchProgram,FreeKraken}"; Flags: nowait postinstall skipifsilent
