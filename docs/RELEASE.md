# Publicar una versión

## Cómo se distribuye

| Sistema | Instalación | Actualizaciones |
| --- | --- | --- |
| Linux | `curl -fsSL https://raw.githubusercontent.com/FittyAr/FreeKraken/main/scripts/install.sh \| sh` | La app se actualiza sola |
| macOS | El mismo `install.sh` (instala en `~/Applications`) | La app se actualiza sola |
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
- Los ejecutables de Windows y macOS **no** llevan firma de Microsoft ni de Apple. La de Apple está preparada y comentada en `.github/workflows/release.yml`. La de Windows la pondrá la tienda de Microsoft.

### Generar el par de claves (una sola vez)

Sin contraseña, para que el CI pueda firmar:

```sh
mkdir -p ~/.config/freekraken-release
minisign -G -W -p packaging/minisign.pub -s ~/.config/freekraken-release/minisign.key
gh secret set MINISIGN_SECRET_KEY -R FittyAr/FreeKraken < ~/.config/freekraken-release/minisign.key
```

Después, la segunda línea de `packaging/minisign.pub` (la clave en base64) se copia en `PUBKEY_DEFAULT` de `scripts/install.sh` y en `$PubKeyDefault` de `scripts/install.ps1`. Un test (`install_scripts_embed_the_release_key`) comprueba que coinciden. Guarda una copia de la clave secreta fuera del repositorio: sin ella no se pueden firmar versiones que las instalaciones existentes acepten.

## Pasos

1. Subir la versión en `Cargo.toml` (`[workspace.package] version`) y hacer commit.
2. Ensayo opcional: `gh workflow run release.yml`. Hace todo con una clave de usar y tirar y no publica nada.
3. Etiquetar y subir: `git tag v1.0.0 && git push origin v1.0.0`.

El flujo compila para Linux (x86_64 y aarch64), Windows x86_64 y macOS aarch64, y hace estas comprobaciones antes de publicar:

- Comprueba que la etiqueta coincide con la versión de `Cargo.toml`.
- Firma los archivos y verifica cada firma.
- Prueba `install.sh` en Linux y macOS, incluido que rechaza un paquete alterado.
- Prueba `install.ps1` y el instalador en Windows: el ejecutable, el enlace `freekraken://` y la versión registrada.

## Variante para la tienda de Microsoft

```sh
cargo build --release -p freekraken --features msstore
```

Esta variante no incluye el actualizador propio e ignora `[updates] check`.
