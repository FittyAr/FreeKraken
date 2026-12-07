#!/bin/sh
# Instala o actualiza FreeKraken en Linux y macOS con la última versión
# estable publicada:
#
#   curl -fsSL https://raw.githubusercontent.com/FittyAr/FreeKraken/main/scripts/install.sh | sh
#
# Verifica la firma minisign del paquete si `minisign` está instalado (si no,
# comprueba el SHA256 y avisa). Instala para el usuario actual, sin sudo.
#
# Variables opcionales:
#   FREEKRAKEN_VERSION   versión concreta (por defecto, la última estable)
#   FREEKRAKEN_PREFIX    prefijo de instalación (por defecto ~/.local)
#   FREEKRAKEN_REQUIRE_SIGNATURE=1  falla si no se puede verificar la firma
#   FREEKRAKEN_AUTO_UPDATE=1|0  actualización automática sin preguntar (si no,
#                        se pregunta en la primera instalación; por defecto, sí)
#   FREEKRAKEN_DIST      carpeta local con los paquetes (pruebas del CI)
#   FREEKRAKEN_PUBKEY    otra clave pública (pruebas del CI)
set -eu

REPO="FittyAr/FreeKraken"
# Clave pública de las releases (la misma que packaging/minisign.pub).
PUBKEY_DEFAULT="RWTQF7xZNMuYlAvFsM0w7DlYzUdQq7oQRIhTF5mvWEVwyTpL48BbWTFa"
PUBKEY="${FREEKRAKEN_PUBKEY:-$PUBKEY_DEFAULT}"
PREFIX="${FREEKRAKEN_PREFIX:-$HOME/.local}"

say() { printf '%s\n' "freekraken: $*"; }
fail() { printf '%s\n' "freekraken: error: $*" >&2; exit 1; }
need() { command -v "$1" >/dev/null 2>&1 || fail "falta el comando '$1'"; }

need curl
need tar
need uname

os="$(uname -s)"
arch="$(uname -m)"
case "$arch" in
  x86_64 | amd64) arch="x86_64" ;;
  aarch64 | arm64) arch="aarch64" ;;
  *) fail "arquitectura no soportada: $arch" ;;
esac
case "$os" in
  Linux) target="$arch-unknown-linux-gnu" ;;
  # No se publican builds para macOS hasta la 1.0. Al volver, la línea es:
  # Darwin) target="$arch-apple-darwin" ;;
  Darwin) fail "todavía no hay builds para macOS: llegarán con la 1.0 (mientras tanto, se puede compilar desde el código)" ;;
  *) fail "sistema no soportado: $os (en Windows usa install.ps1)" ;;
esac

version="${FREEKRAKEN_VERSION:-}"
if [ -z "$version" ]; then
  if [ -n "${FREEKRAKEN_DIST:-}" ]; then
    fail "con FREEKRAKEN_DIST hay que indicar FREEKRAKEN_VERSION"
  fi
  # releases/latest devuelve la última release estable (ni borrador ni previa).
  tag="$(curl -fsSL "https://api.github.com/repos/$REPO/releases/latest" \
    | sed -n 's/.*"tag_name"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' | head -n 1)"
  [ -n "$tag" ] || fail "no se encontró ninguna release estable"
  version="${tag#v}"
fi

name="freekraken-$version-$target.tar.gz"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT INT TERM

fetch() {
  if [ -n "${FREEKRAKEN_DIST:-}" ]; then
    cp "$FREEKRAKEN_DIST/$1" "$tmp/$1" || fail "no está $1 en $FREEKRAKEN_DIST"
  else
    curl -fsSL -o "$tmp/$1" "https://github.com/$REPO/releases/download/v$version/$1" \
      || fail "no se pudo descargar $1"
  fi
}

say "descargando FreeKraken $version ($target)"
fetch "$name"
fetch "$name.minisig"
fetch "SHA256SUMS"

# Verificación: firma minisign (preferida) o SHA256.
if command -v minisign >/dev/null 2>&1 && [ "$PUBKEY" != "PENDIENTE" ]; then
  out="$(minisign -V -P "$PUBKEY" -m "$tmp/$name" -x "$tmp/$name.minisig")" \
    || fail "la firma de $name no es válida"
  printf '%s\n' "$out" | grep -q "file:$name version:$version" \
    || fail "la firma no corresponde a $name $version"
  say "firma minisign verificada"
else
  [ "${FREEKRAKEN_REQUIRE_SIGNATURE:-0}" = "1" ] \
    && fail "no se puede verificar la firma (instala minisign)"
  expected="$(grep " $name\$" "$tmp/SHA256SUMS" | cut -d' ' -f1)"
  [ -n "$expected" ] || fail "$name no aparece en SHA256SUMS"
  if command -v sha256sum >/dev/null 2>&1; then
    actual="$(sha256sum "$tmp/$name" | cut -d' ' -f1)"
  else
    actual="$(shasum -a 256 "$tmp/$name" | cut -d' ' -f1)"
  fi
  [ "$expected" = "$actual" ] || fail "el SHA256 de $name no coincide"
  say "aviso: SHA256 comprobado pero no la firma (instala minisign para verificarla)"
fi

# Actualización automática: la variable manda; si no, se pregunta solo en la
# primera instalación (al actualizar se conserva lo elegido). Se lee de la
# terminal porque con `curl | sh` la entrada estándar es el propio script.
auto_update="${FREEKRAKEN_AUTO_UPDATE:-}"
if [ -z "$auto_update" ] && [ ! -e "$PREFIX/bin/freekraken" ] \
  && { : </dev/tty; } 2>/dev/null; then
  printf '%s' "freekraken: ¿buscar e instalar actualizaciones automáticamente al abrir FreeKraken? (solo descarga, no envía datos) [S/n] " >/dev/tty
  answer=""
  read -r answer </dev/tty || answer=""
  case "$answer" in
    n* | N*) auto_update=0 ;;
    *) auto_update=1 ;;
  esac
fi

mkdir -p "$tmp/pkg" "$PREFIX/bin"
tar -xzf "$tmp/$name" -C "$tmp/pkg"

if [ "$os" = "Darwin" ]; then
  apps="$HOME/Applications"
  mkdir -p "$apps"
  rm -rf "$apps/FreeKraken.app"
  mv "$tmp/pkg/FreeKraken.app" "$apps/"
  ln -sf "$apps/FreeKraken.app/Contents/MacOS/freekraken" "$PREFIX/bin/freekraken"
  # Registra el esquema freekraken:// del Info.plist.
  lsregister="/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister"
  [ -x "$lsregister" ] && "$lsregister" -f "$apps/FreeKraken.app" || true
  say "instalado en $apps/FreeKraken.app"
else
  install -m 755 "$tmp/pkg/freekraken" "$PREFIX/bin/freekraken"
  data="${XDG_DATA_HOME:-$HOME/.local/share}"
  mkdir -p "$data/applications" "$data/icons/hicolor/scalable/apps"
  sed "s|^Exec=freekraken|Exec=$PREFIX/bin/freekraken|" \
    "$tmp/pkg/dev.freekraken.FreeKraken.desktop" > "$data/applications/dev.freekraken.FreeKraken.desktop"
  cp "$tmp/pkg/freekraken.svg" "$data/icons/hicolor/scalable/apps/dev.freekraken.FreeKraken.svg"
  command -v update-desktop-database >/dev/null 2>&1 \
    && update-desktop-database "$data/applications" >/dev/null 2>&1 || true
  command -v xdg-mime >/dev/null 2>&1 \
    && xdg-mime default dev.freekraken.FreeKraken.desktop x-scheme-handler/freekraken >/dev/null 2>&1 || true
  say "instalado en $PREFIX/bin/freekraken"
fi

case "$auto_update" in
  0) "$PREFIX/bin/freekraken" --auto-update off && say "actualización automática desactivada" ;;
  1) "$PREFIX/bin/freekraken" --auto-update on && say "actualización automática activada" ;;
  *) ;;
esac

case ":$PATH:" in
  *":$PREFIX/bin:"*) ;;
  *) say "añade $PREFIX/bin a tu PATH para usar 'freekraken' desde la terminal" ;;
esac
say "listo: FreeKraken $version"
