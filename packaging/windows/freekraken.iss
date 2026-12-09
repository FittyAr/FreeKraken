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
; La carpeta del programa se añade al PATH (tarea «addtopath»).
ChangesEnvironment=yes
CloseApplications=yes

[Languages]
Name: "spanish"; MessagesFile: "compiler:Languages\Spanish.isl"
Name: "english"; MessagesFile: "compiler:Default.isl"

[CustomMessages]
spanish.UpdatesGroup=Actualizaciones:
spanish.AutoUpdate=Buscar e instalar la última versión estable al abrir FreeKraken (solo descarga, no envía datos)
english.UpdatesGroup=Updates:
english.AutoUpdate=Check for and install the latest stable version when FreeKraken starts (download only, sends no data)
spanish.CommandLineGroup=Línea de comandos:
spanish.AddToPath=Añadir FreeKraken al PATH (para usar «freekraken» desde una terminal)
english.CommandLineGroup=Command line:
english.AddToPath=Add FreeKraken to PATH (to run “freekraken” from a terminal)

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked
; Marcada por defecto. Al reinstalar, Inno Setup recuerda lo elegido la vez
; anterior. En modo silencioso se cambia con /MERGETASKS="!autoupdate".
Name: "autoupdate"; Description: "{cm:AutoUpdate}"; GroupDescription: "{cm:UpdatesGroup}"
; Marcada por defecto; en modo silencioso se quita con /MERGETASKS="!addtopath".
Name: "addtopath"; Description: "{cm:AddToPath}"; GroupDescription: "{cm:CommandLineGroup}"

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
; Nombre e icono de los avisos: los registra la app con el primero.
Root: HKA; Subkey: "Software\Classes\AppUserModelId\dev.freekraken.FreeKraken"; Flags: dontcreatekey uninsdeletekey
; PATH del usuario (o del sistema si se instala para todos). Solo se añade
; si no estaba; al desinstalar se quita (ver [Code]).
Root: HKA; Subkey: "{code:EnvironmentKey}"; ValueType: expandsz; ValueName: "Path"; ValueData: "{olddata};{app}"; Tasks: addtopath; Check: NeedsAddPath(ExpandConstant('{app}'))

[Run]
; Guarda la elección en las preferencias del usuario (sin abrir la ventana).
Filename: "{app}\freekraken.exe"; Parameters: "--auto-update on"; Tasks: autoupdate; Flags: runhidden waituntilterminated
Filename: "{app}\freekraken.exe"; Parameters: "--auto-update off"; Tasks: not autoupdate; Flags: runhidden waituntilterminated
Filename: "{app}\freekraken.exe"; Description: "{cm:LaunchProgram,FreeKraken}"; Flags: nowait postinstall skipifsilent

[Code]
{ Clave del entorno: la del usuario o, si se instala para todos, la del sistema. }
function EnvironmentKey(Param: String): String;
begin
  if IsAdminInstallMode then
    Result := 'SYSTEM\CurrentControlSet\Control\Session Manager\Environment'
  else
    Result := 'Environment';
end;

function EnvironmentRoot: Integer;
begin
  if IsAdminInstallMode then
    Result := HKEY_LOCAL_MACHINE
  else
    Result := HKEY_CURRENT_USER;
end;

{ Si Dir no está ya en el PATH (sin distinguir mayúsculas ni la barra final). }
function NeedsAddPath(Dir: String): Boolean;
var
  Path: String;
begin
  if not RegQueryStringValue(EnvironmentRoot, EnvironmentKey(''), 'Path', Path) then
  begin
    Result := True;
    exit;
  end;
  Result := Pos(';' + Uppercase(RemoveBackslashUnlessRoot(Dir)) + ';',
    ';' + Uppercase(Path) + ';') = 0;
end;

{ Quita Dir del PATH al desinstalar. }
procedure RemovePath(Dir: String);
var
  Path, Item, Kept: String;
  P: Integer;
begin
  if not RegQueryStringValue(EnvironmentRoot, EnvironmentKey(''), 'Path', Path) then
    exit;
  Kept := '';
  Path := Path + ';';
  while Path <> '' do
  begin
    P := Pos(';', Path);
    Item := Copy(Path, 1, P - 1);
    Delete(Path, 1, P);
    if (Item <> '') and
       (CompareText(RemoveBackslashUnlessRoot(Item), RemoveBackslashUnlessRoot(Dir)) <> 0) then
    begin
      if Kept <> '' then
        Kept := Kept + ';';
      Kept := Kept + Item;
    end;
  end;
  RegWriteExpandStringValue(EnvironmentRoot, EnvironmentKey(''), 'Path', Kept);
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if CurUninstallStep = usPostUninstall then
    RemovePath(ExpandConstant('{app}'));
end;
