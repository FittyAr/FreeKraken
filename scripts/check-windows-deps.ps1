# Comprueba que un ejecutable de Windows no dependa del runtime de Visual C++
# (VCRUNTIME140.dll, MSVCP140.dll…), que no viene con Windows ni lo traen el
# instalador ni el MSIX. Lee la tabla de importaciones del PE, incluidas las
# diferidas, y falla si encuentra alguna de esas DLL.
#
#   ./scripts/check-windows-deps.ps1 target\release\freekraken.exe
param([Parameter(Mandatory)] [string] $Exe)
$ErrorActionPreference = 'Stop'

$Bytes = [IO.File]::ReadAllBytes((Resolve-Path $Exe))
function U16([int] $At) { [BitConverter]::ToUInt16($Bytes, $At) }
function U32([int] $At) { [BitConverter]::ToUInt32($Bytes, $At) }

$Pe = [int](U32 0x3C)
if ((U32 $Pe) -ne 0x4550) { throw "$Exe no es un ejecutable PE" }
$Coff = $Pe + 4
$SectionCount = U16 ($Coff + 2)
$Optional = $Coff + 20
$Directories = $Optional + $(if ((U16 $Optional) -eq 0x20B) { 112 } else { 96 })
$Sections = $Optional + (U16 ($Coff + 16))

# Dirección virtual relativa → posición en el archivo.
function Offset([uint32] $Rva) {
    for ($i = 0; $i -lt $SectionCount; $i++) {
        $S = $Sections + 40 * $i
        $Start = U32 ($S + 12)
        $Size = [Math]::Max((U32 ($S + 8)), (U32 ($S + 16)))
        if ($Rva -ge $Start -and $Rva -lt $Start + $Size) { return [int]($Rva - $Start + (U32 ($S + 20))) }
    }
    throw "RVA fuera de las secciones: $Rva"
}
function Name([uint32] $Rva) {
    $At = Offset $Rva
    $End = [Array]::IndexOf($Bytes, [byte]0, $At)
    [Text.Encoding]::ASCII.GetString($Bytes, $At, $End - $At)
}

$Dlls = @()
# Importaciones normales (directorio 1, descriptores de 20 bytes, nombre en +12)
# y diferidas (directorio 13, descriptores de 32 bytes, nombre en +4).
foreach ($Table in @(@{ Index = 1; Size = 20; Name = 12 }, @{ Index = 13; Size = 32; Name = 4 })) {
    $Rva = U32 ($Directories + 8 * $Table.Index)
    if ($Rva -eq 0) { continue }
    $At = Offset $Rva
    while ($true) {
        $NameRva = U32 ($At + $Table.Name)
        if ($NameRva -eq 0) { break }
        $Dlls += Name $NameRva
        $At += $Table.Size
    }
}

$Dlls = $Dlls | Sort-Object -Unique
Write-Output "DLL importadas por ${Exe}:"
$Dlls | ForEach-Object { Write-Output "  $_" }
$Runtime = $Dlls | Where-Object { $_ -match '^(vcruntime|msvcp|concrt|vccorlib|vcomp)\d' }
if ($Runtime) { throw "El ejecutable depende del runtime de Visual C++: $($Runtime -join ', ')" }
