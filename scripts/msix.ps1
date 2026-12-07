# Empaqueta FreeKraken como MSIX para la tienda de Microsoft.
#
#   ./scripts/msix.ps1 -Version 1.2.3 -Exe target\release\freekraken.exe -OutDir dist-msix
#
# El ejecutable debe ser la variante `--features msstore` (sin actualizador
# propio: la tienda lo actualiza). La identidad y el editor los asigna el
# Partner Center; sin ellos se usan valores de prueba y el paquete solo sirve
# para comprobar que se arma. La tienda firma el paquete al publicarlo.
param(
    [Parameter(Mandatory)] [string] $Version,
    [Parameter(Mandatory)] [string] $Exe,
    [string] $OutDir = 'dist-msix',
    [string] $Identity = $(if ($env:MSIX_IDENTITY) { $env:MSIX_IDENTITY } else { 'FreeKraken.Prueba' }),
    [string] $Publisher = $(if ($env:MSIX_PUBLISHER) { $env:MSIX_PUBLISHER } else { 'CN=FreeKraken' }),
    [string] $PublisherName = $(if ($env:MSIX_PUBLISHER_NAME) { $env:MSIX_PUBLISHER_NAME } else { 'FreeKraken' })
)
$ErrorActionPreference = 'Stop'
$Root = Split-Path -Parent $PSScriptRoot

# MSIX exige cuatro números y el último a 0 en la tienda.
if ($Version -notmatch '^(\d+)\.(\d+)\.(\d+)$') { throw "Versión no válida: $Version" }
$MsixVersion = "$Version.0"

$Stage = Join-Path ([IO.Path]::GetTempPath()) ("freekraken-msix-" + [Guid]::NewGuid())
$Assets = Join-Path $Stage 'Assets'
New-Item -ItemType Directory -Force -Path $Assets, $OutDir | Out-Null
Copy-Item $Exe (Join-Path $Stage 'freekraken.exe')
Copy-Item (Join-Path $Root 'LICENSE-MIT'), (Join-Path $Root 'LICENSE-APACHE') $Stage

# Logos a partir del icono del proyecto.
Add-Type -AssemblyName System.Drawing
$Icon = [Drawing.Image]::FromFile((Join-Path $Root 'packaging\icons\freekraken.png'))
function Save-Logo([string] $Name, [int] $Width, [int] $Height) {
    $Bitmap = New-Object Drawing.Bitmap $Width, $Height
    $G = [Drawing.Graphics]::FromImage($Bitmap)
    $G.InterpolationMode = [Drawing.Drawing2D.InterpolationMode]::HighQualityBicubic
    $G.Clear([Drawing.Color]::Transparent)
    $Side = [Math]::Min($Width, $Height)
    $G.DrawImage($Icon, [int](($Width - $Side) / 2), [int](($Height - $Side) / 2), $Side, $Side)
    $G.Dispose()
    $Bitmap.Save((Join-Path $Assets $Name), [Drawing.Imaging.ImageFormat]::Png)
    $Bitmap.Dispose()
}
Save-Logo 'StoreLogo.png' 50 50
Save-Logo 'Square44x44Logo.png' 44 44
Save-Logo 'Square150x150Logo.png' 150 150
Save-Logo 'Wide310x150Logo.png' 310 150
$Icon.Dispose()

$Manifest = Get-Content -Raw (Join-Path $Root 'packaging\windows\msix\AppxManifest.xml')
$Manifest = $Manifest.Replace('__VERSION__', $MsixVersion).
    Replace('__IDENTITY__', $Identity).
    Replace('__PUBLISHER__', [Security.SecurityElement]::Escape($Publisher)).
    Replace('__PUBLISHER_NAME__', [Security.SecurityElement]::Escape($PublisherName))
Set-Content -Path (Join-Path $Stage 'AppxManifest.xml') -Value $Manifest -Encoding UTF8

# makeappx.exe del SDK de Windows más reciente instalado.
$MakeAppx = Get-ChildItem 'C:\Program Files (x86)\Windows Kits\10\bin\*\x64\makeappx.exe' -ErrorAction SilentlyContinue |
    Sort-Object { [version]$_.Directory.Parent.Name } -Descending | Select-Object -First 1
if (-not $MakeAppx) { throw 'No se encontró makeappx.exe (SDK de Windows)' }

$Package = Join-Path $OutDir "FreeKraken-$Version-x64.msix"
& $MakeAppx.FullName pack /o /d $Stage /p $Package
if ($LASTEXITCODE -ne 0) { throw "makeappx falló ($LASTEXITCODE)" }

# Comprobación: el paquete se desempaqueta y trae el manifiesto con la versión.
$Check = Join-Path $Stage 'check'
& $MakeAppx.FullName unpack /o /p $Package /d $Check
if ($LASTEXITCODE -ne 0) { throw "makeappx unpack falló ($LASTEXITCODE)" }
[xml] $Unpacked = Get-Content -Raw (Join-Path $Check 'AppxManifest.xml')
if ($Unpacked.Package.Identity.Version -ne $MsixVersion) { throw 'Versión inesperada en el paquete' }
if (-not (Test-Path (Join-Path $Check 'freekraken.exe'))) { throw 'Falta freekraken.exe en el paquete' }
Remove-Item -Recurse -Force $Stage
Write-Output "Paquete MSIX: $Package"
