# Instala o actualiza FreeKraken en Windows con la última versión estable
# publicada:
#
#   irm https://raw.githubusercontent.com/FittyAr/FreeKraken/main/scripts/install.ps1 | iex
#
# Descarga el instalador, verifica la firma minisign si `minisign.exe` está en
# el PATH (si no, comprueba el SHA256 y avisa) y lo ejecuta en silencio para
# el usuario actual, sin permisos de administrador.
#
# Variables de entorno opcionales:
#   FREEKRAKEN_VERSION   versión concreta (por defecto, la última estable)
#   FREEKRAKEN_REQUIRE_SIGNATURE=1  falla si no se puede verificar la firma
#   FREEKRAKEN_AUTO_UPDATE=1|0  actualización automática sin preguntar
#                        (si no, se pregunta en la primera instalación; por
#                        defecto, sí)
#   FREEKRAKEN_DIST      carpeta local con los paquetes (pruebas del CI)
#   FREEKRAKEN_PUBKEY    otra clave pública (pruebas del CI)

$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'

$Repo = 'FittyAr/FreeKraken'
# Clave pública de las releases (la misma que packaging/minisign.pub).
$PubKeyDefault = 'RWTQF7xZNMuYlAvFsM0w7DlYzUdQq7oQRIhTF5mvWEVwyTpL48BbWTFa'
$PubKey = if ($env:FREEKRAKEN_PUBKEY) { $env:FREEKRAKEN_PUBKEY } else { $PubKeyDefault }

function Say($Text) { Write-Host "freekraken: $Text" }
function Fail($Text) { throw "freekraken: error: $Text" }

if (-not [Environment]::Is64BitOperatingSystem) { Fail 'solo hay versión de 64 bits' }

$Version = $env:FREEKRAKEN_VERSION
if (-not $Version) {
    if ($env:FREEKRAKEN_DIST) { Fail 'con FREEKRAKEN_DIST hay que indicar FREEKRAKEN_VERSION' }
    # releases/latest devuelve la última release estable (ni borrador ni previa).
    $Latest = Invoke-RestMethod -UseBasicParsing "https://api.github.com/repos/$Repo/releases/latest"
    if (-not $Latest.tag_name) { Fail 'no se encontró ninguna release estable' }
    $Version = $Latest.tag_name.TrimStart('v')
}

$Name = "FreeKraken-$Version-setup.exe"
$Tmp = Join-Path ([IO.Path]::GetTempPath()) ("freekraken-" + [Guid]::NewGuid())
New-Item -ItemType Directory -Path $Tmp | Out-Null

function Fetch($File) {
    $Target = Join-Path $Tmp $File
    if ($env:FREEKRAKEN_DIST) {
        Copy-Item (Join-Path $env:FREEKRAKEN_DIST $File) $Target
    } else {
        Invoke-WebRequest -UseBasicParsing -OutFile $Target `
            "https://github.com/$Repo/releases/download/v$Version/$File"
    }
    return $Target
}

try {
    Say "descargando FreeKraken $Version"
    $Setup = Fetch $Name
    $Sig = Fetch "$Name.minisig"
    $Sums = Fetch 'SHA256SUMS'

    $Minisign = Get-Command minisign -ErrorAction SilentlyContinue
    if ($Minisign -and $PubKey -ne 'PENDIENTE') {
        $Out = & $Minisign.Source -V -P $PubKey -m $Setup -x $Sig
        if ($LASTEXITCODE -ne 0) { Fail "la firma de $Name no es válida" }
        if (-not (($Out -join "`n") -match [regex]::Escape("file:$Name version:$Version"))) {
            Fail "la firma no corresponde a $Name $Version"
        }
        Say 'firma minisign verificada'
    } else {
        if ($env:FREEKRAKEN_REQUIRE_SIGNATURE -eq '1') { Fail 'no se puede verificar la firma (instala minisign)' }
        $Line = Get-Content $Sums | Where-Object { $_ -match " $([regex]::Escape($Name))$" } | Select-Object -First 1
        if (-not $Line) { Fail "$Name no aparece en SHA256SUMS" }
        $Expected = ($Line -split '\s+')[0].ToLower()
        $Actual = (Get-FileHash -Algorithm SHA256 $Setup).Hash.ToLower()
        if ($Expected -ne $Actual) { Fail "el SHA256 de $Name no coincide" }
        Say 'aviso: SHA256 comprobado pero no la firma (instala minisign para verificarla)'
    }

    # Actualización automática: la variable manda; si no, se pregunta solo
    # en la primera instalación (al reinstalar, el instalador recuerda lo
    # elegido). Enter o cualquier cosa que no sea «n» es que sí.
    $Installed = Test-Path (Join-Path $env:LOCALAPPDATA 'Programs\FreeKraken\freekraken.exe')
    $AutoUpdate = $env:FREEKRAKEN_AUTO_UPDATE
    if (-not $AutoUpdate -and -not $Installed -and [Environment]::UserInteractive -and -not $env:CI) {
        $Answer = Read-Host 'freekraken: ¿buscar e instalar actualizaciones automáticamente al abrir FreeKraken? (solo descarga, no envía datos) [S/n]'
        $AutoUpdate = if ($Answer -match '^\s*[nN]') { '0' } else { '1' }
    }
    $SetupArgs = @('/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART', '/CURRENTUSER')
    if ($AutoUpdate -eq '0') { $SetupArgs += '/MERGETASKS=!autoupdate' }
    elseif ($AutoUpdate) { $SetupArgs += '/MERGETASKS=autoupdate' }

    Say 'instalando'
    $Process = Start-Process -Wait -PassThru -FilePath $Setup -ArgumentList $SetupArgs
    if ($Process.ExitCode -ne 0) { Fail "el instalador terminó con código $($Process.ExitCode)" }
    Say "listo: FreeKraken $Version"
} finally {
    Remove-Item -Recurse -Force $Tmp -ErrorAction SilentlyContinue
}
