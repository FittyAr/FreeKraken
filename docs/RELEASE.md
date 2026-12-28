# Publicar una versión

## Cómo se distribuye

| Sistema | Instalación | Actualizaciones |
| --- | --- | --- |
| Linux | `curl -fsSL https://raw.githubusercontent.com/FittyAr/FreeKraken/main/scripts/install.sh \| sh` | La app se actualiza sola |
| macOS | En pausa hasta la 1.0: no se publican builds (se puede compilar desde el código). Entonces volverá a ser el mismo `install.sh`, que instala en `~/Applications` | — |
| Windows | Instalador `FreeKraken-X.Y.Z-setup.exe` (Inno Setup 7.1.1) o `irm https://raw.githubusercontent.com/FittyAr/FreeKraken/main/scripts/install.ps1 \| iex` | La app se actualiza sola |
| Microsoft Store (más adelante) | Paquete de la tienda, compilado con `--features msstore` | Lo hace la tienda: la app no incluye su actualizador |

Volver a ejecutar `install.sh` o `install.ps1` actualiza a la última versión estable.

### Actualización automática

La primera instalación pregunta si la app debe buscar e instalar sola la última versión estable al arrancar. Por defecto, sí. Al reinstalar se conserva lo elegido.

- **Instalador de Windows:** una casilla marcada por defecto. En modo silencioso se desmarca con `/MERGETASKS="!autoupdate"`.
- **`install.sh` e `install.ps1`:** preguntan en la terminal, y Enter es «sí». Con `FREEKRAKEN_AUTO_UPDATE=1` o `0` no preguntan. Sin terminal, o en CI, no preguntan y queda el valor por defecto.
- Los instaladores guardan la elección con `freekraken --auto-update on|off`, que escribe `updates.check` en `settings.toml` y termina sin abrir la ventana. Después se cambia en Preferencias.

## Firmas

Cada archivo de una release lleva su firma minisign (`archivo.minisig`). El comentario firmado es `file:<archivo> version:<versión>`, así no se puede hacer pasar el paquete de otra versión o de otro sistema por el bueno. También se publica `SHA256SUMS`, firmado igual.

- La **app** verifica la firma con la clave pública incluida al compilar (`packaging/minisign.pub`) antes de reemplazar su ejecutable.
- **`install.sh` e `install.ps1`** verifican la firma si `minisign` está instalado. Si no, comprueban el SHA256 y avisan. Con `FREEKRAKEN_REQUIRE_SIGNATURE=1` fallan si no pueden verificar la firma.
- Los ejecutables de Windows no llevan firma de Microsoft: la pondrá la tienda. Las builds de macOS están en pausa hasta la 1.0; cuando vuelvan, la app se firmará y notarizará en cuanto existan los secretos de Apple (ver abajo).

### Generar el par de claves (una sola vez)

Sin contraseña, para que el CI pueda firmar:

```sh
mkdir -p ~/.config/freekraken-release
minisign -G -W -p packaging/minisign.pub -s ~/.config/freekraken-release/minisign.key
gh secret set MINISIGN_SECRET_KEY -R FittyAr/FreeKraken < ~/.config/freekraken-release/minisign.key
```

Después, la segunda línea de `packaging/minisign.pub` (la clave en base64) se copia en `PUBKEY_DEFAULT` de `scripts/install.sh` y en `$PubKeyDefault` de `scripts/install.ps1`. Un test (`install_scripts_embed_the_release_key`) comprueba que coinciden. Guarda una copia de la clave secreta fuera del repositorio: sin ella no se pueden firmar versiones que las instalaciones existentes acepten.

### Firma y notarización de Apple

> **En pausa hasta la 1.0.** En `.github/workflows/release.yml` están comentadas las entradas `macos-15` de las matrices y los pasos de macOS, y en `.github/workflows/ci.yml` la entrada `macos-15` de los tests. `install.sh` avisa en macOS de que todavía no hay builds. Para volver a publicar para macOS, descomentar esas partes y la línea `Darwin) target=…` de `install.sh`.

El paso «Firmar y notarizar (macOS)» de `.github/workflows/release.yml` llama a `scripts/macos-sign.sh`. El script crea un llavero temporal, firma `FreeKraken.app` con *hardened runtime* y sello de tiempo, la envía a notarizar con `notarytool`, grapa el ticket (`stapler`) y comprueba el resultado con `spctl`. Si no encuentra los secretos, avisa en el registro del flujo y sigue sin firmar.

Secretos del repositorio (Settings → Secrets and variables → Actions):

| Secreto | Qué es |
| --- | --- |
| `MACOS_CERTIFICATE` | Certificado «Developer ID Application» exportado como `.p12`, en base64 (`base64 -i cert.p12 \| pbcopy`) |
| `MACOS_CERTIFICATE_PASSWORD` | Contraseña con la que se exportó el `.p12` |
| `MACOS_SIGN_IDENTITY` | Nombre de la identidad: `Developer ID Application: Nombre (EQUIPO)` (`security find-identity -v -p codesigning`) |

Para notarizar, una de estas dos formas. Se recomienda la primera, porque no depende de una persona ni de su contraseña:

| Secreto | Qué es |
| --- | --- |
| `MACOS_NOTARY_KEY` | Clave de API de App Store Connect (`AuthKey_XXXX.p8`) en base64. Rol «Developer» |
| `MACOS_NOTARY_KEY_ID` | Identificador de esa clave |
| `MACOS_NOTARY_ISSUER` | Identificador del emisor (Issuer ID) de App Store Connect |

| Secreto | Qué es |
| --- | --- |
| `MACOS_NOTARY_APPLE_ID` | Correo de la cuenta Apple Developer |
| `MACOS_NOTARY_TEAM_ID` | Identificador del equipo (10 caracteres) |
| `MACOS_NOTARY_PASSWORD` | Contraseña específica de app creada en appleid.apple.com |

Con solo los tres primeros, la app queda firmada pero sin notarizar. Cuando estén todos, conviene crear la **variable** del repositorio `MACOS_REQUIRE_NOTARIZATION=1`: así una etiqueta falla en vez de publicar una app sin notarizar si un secreto caduca o desaparece. Los ensayos con `workflow_dispatch` nunca la exigen.

La actualización automática reemplaza el paquete `FreeKraken.app` entero, no solo el ejecutable: extrae el `.app` nuevo junto al instalado, aparta el viejo, pone el nuevo en su sitio y borra el viejo (si algo falla a medias, el viejo vuelve a su sitio). Así el sello de la firma (`Contents/_CodeSignature`) y el `Info.plist` son siempre los de la misma versión y `codesign --verify` sigue pasando. Si la app se abre desde el enlace que `install.sh` deja en el PATH, el actualizador sigue el enlace hasta el paquete. Lo cubren los tests de `crates/updater` (`macos_updates_replace_the_whole_app_bundle` y siguientes), que simulan el paquete en cualquier sistema. Falta comprobarlo en un Mac con una app firmada de verdad: con los secretos puestos, instalar una versión con `install.sh`, publicar la siguiente, dejar que la app se actualice y ejecutar `codesign --verify --deep --strict ~/Applications/FreeKraken.app` y `spctl --assess --type execute ~/Applications/FreeKraken.app`.

## Pasos

1. Subir la versión en `Cargo.toml` (`[workspace.package] version`) y hacer commit.
2. Ensayo opcional: `gh workflow run release.yml`. Hace todo con una clave de usar y tirar y no publica nada.
3. Etiquetar y subir: `git tag vX.Y.Z && git push origin vX.Y.Z`.

El flujo compila para Linux (x86_64 y aarch64) y Windows x86_64 (macOS aarch64, en pausa hasta la 1.0), y hace estas comprobaciones antes de publicar:

- Comprueba que la etiqueta coincide con la versión de `Cargo.toml`.
- Firma los archivos y verifica cada firma.
- Prueba `install.sh` en Linux, incluido que rechaza un paquete alterado (y en macOS cuando vuelvan sus builds).
- Prueba `install.ps1` y el instalador en Windows: el ejecutable, el enlace `freekraken://` y la versión registrada.

Los artefactos intermedios del flujo (`dist-*` y `release`) se borran solos a los 7 días; los archivos publicados en la release no caducan. El paquete de la tienda (`msstore-*`) conserva el plazo por defecto de GitHub, porque no se publica en ningún otro sitio.

## Variante para la tienda de Microsoft

```sh
cargo build --release -p freekraken --features msstore
```

Esta variante no incluye el actualizador propio e ignora `[updates] check`.

El flujo de release la empaqueta como MSIX con `scripts/msix.ps1` (manifiesto en `packaging/windows/msix/AppxManifest.xml`: registra `freekraken://` y el alias de ejecución `freekraken.exe`, que pone la CLI en el PATH) y la sube como artefacto `msstore-<target>`, sin publicarla en la release: el paquete se entrega a la tienda, que lo firma. La identidad del paquete sale de las variables del repositorio `MSIX_IDENTITY`, `MSIX_PUBLISHER` (el `CN=…` que da el Partner Center) y `MSIX_PUBLISHER_NAME`; sin ellas se usan valores de prueba. Para generarlo a mano en Windows (necesita `makeappx.exe` del SDK):

```powershell
cargo build --release --locked -p freekraken --features msstore
./scripts/msix.ps1 -Version X.Y.Z -Exe target\release\freekraken.exe -OutDir dist-msix
```
