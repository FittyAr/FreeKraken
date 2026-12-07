#!/usr/bin/env bash
# Firma y notariza FreeKraken.app con las credenciales de Apple que haya en el
# entorno. Lo usa el flujo de release; sin secretos no hace nada y avisa, para
# que los ensayos y los forks sigan funcionando. Ver docs/RELEASE.md.
#
# Uso: scripts/macos-sign.sh ruta/FreeKraken.app
#
# Firma (las tres hacen falta para firmar):
#   MACOS_CERTIFICATE           certificado «Developer ID Application» en .p12, en base64
#   MACOS_CERTIFICATE_PASSWORD  contraseña del .p12
#   MACOS_SIGN_IDENTITY         identidad, p. ej. "Developer ID Application: Nombre (EQUIPO)"
#
# Notarización (una de las dos formas; sin ellas la app queda firmada pero sin notarizar):
#   Clave de API de App Store Connect (recomendada):
#     MACOS_NOTARY_KEY          clave .p8 en base64
#     MACOS_NOTARY_KEY_ID       identificador de la clave
#     MACOS_NOTARY_ISSUER       identificador del emisor
#   Apple ID:
#     MACOS_NOTARY_APPLE_ID     correo de la cuenta
#     MACOS_NOTARY_TEAM_ID      identificador del equipo
#     MACOS_NOTARY_PASSWORD     contraseña específica de app
#
# MACOS_REQUIRE_NOTARIZATION=1 hace fallar el paso si falta algo.

set -euo pipefail

app="${1:?Uso: $0 ruta/FreeKraken.app}"
require="${MACOS_REQUIRE_NOTARIZATION:-0}"

missing() {
  if [[ "$require" == "1" ]]; then
    echo "::error::$1" >&2
    exit 1
  fi
  echo "::warning::$1" >&2
}

if [[ -z "${MACOS_CERTIFICATE:-}" || -z "${MACOS_CERTIFICATE_PASSWORD:-}" || -z "${MACOS_SIGN_IDENTITY:-}" ]]; then
  missing "Sin certificado de Apple: FreeKraken.app se publica sin firmar ni notarizar."
  exit 0
fi

work="$(mktemp -d)"
keychain="$work/firma.keychain-db"
keychain_password="$(uuidgen)"
cleanup() {
  security delete-keychain "$keychain" >/dev/null 2>&1 || true
  rm -rf "$work"
}
trap cleanup EXIT

# Llavero temporal solo para este paso: el certificado no toca el del sistema.
printf '%s' "$MACOS_CERTIFICATE" | base64 --decode > "$work/cert.p12"
security create-keychain -p "$keychain_password" "$keychain"
security set-keychain-settings -lut 21600 "$keychain"
security unlock-keychain -p "$keychain_password" "$keychain"
security import "$work/cert.p12" -k "$keychain" -P "$MACOS_CERTIFICATE_PASSWORD" \
  -T /usr/bin/codesign
security set-key-partition-list -S apple-tool:,apple: -s -k "$keychain_password" "$keychain" >/dev/null
security list-keychains -d user -s "$keychain" $(security list-keychains -d user | tr -d '"')

# Hardened runtime y sello de tiempo: los dos los exige la notarización.
codesign --force --options runtime --timestamp --keychain "$keychain" \
  --sign "$MACOS_SIGN_IDENTITY" "$app/Contents/MacOS/freekraken"
codesign --force --options runtime --timestamp --keychain "$keychain" \
  --sign "$MACOS_SIGN_IDENTITY" "$app"
codesign --verify --strict --verbose=2 "$app"
echo "FreeKraken.app firmada con «$MACOS_SIGN_IDENTITY»."

notary=()
if [[ -n "${MACOS_NOTARY_KEY:-}" && -n "${MACOS_NOTARY_KEY_ID:-}" && -n "${MACOS_NOTARY_ISSUER:-}" ]]; then
  printf '%s' "$MACOS_NOTARY_KEY" | base64 --decode > "$work/notary.p8"
  notary=(--key "$work/notary.p8" --key-id "$MACOS_NOTARY_KEY_ID" --issuer "$MACOS_NOTARY_ISSUER")
elif [[ -n "${MACOS_NOTARY_APPLE_ID:-}" && -n "${MACOS_NOTARY_TEAM_ID:-}" && -n "${MACOS_NOTARY_PASSWORD:-}" ]]; then
  notary=(--apple-id "$MACOS_NOTARY_APPLE_ID" --team-id "$MACOS_NOTARY_TEAM_ID"
    --password "$MACOS_NOTARY_PASSWORD")
else
  missing "Sin credenciales de notarización: FreeKraken.app queda firmada pero sin notarizar."
  exit 0
fi

ditto -c -k --keepParent "$app" "$work/notarize.zip"
if ! xcrun notarytool submit "$work/notarize.zip" "${notary[@]}" --wait --timeout 30m \
  --output-format json > "$work/result.json"; then
  cat "$work/result.json" >&2 || true
  exit 1
fi
status="$(plutil -extract status raw -o - "$work/result.json" 2>/dev/null || true)"
if [[ "$status" != "Accepted" ]]; then
  echo "::error::Apple rechazó la notarización (estado: ${status:-desconocido})." >&2
  id="$(plutil -extract id raw -o - "$work/result.json" 2>/dev/null || true)"
  [[ -n "$id" ]] && xcrun notarytool log "$id" "${notary[@]}" >&2 || true
  exit 1
fi

# El ticket grapado deja abrir la app sin conexión a los servidores de Apple.
xcrun stapler staple "$app"
xcrun stapler validate "$app"
spctl --assess --type execute --verbose=2 "$app"
echo "FreeKraken.app notarizada y con el ticket grapado."
