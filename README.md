# FreeKraken

Cliente Git de escritorio libre y multiplataforma, escrito en Rust con [GPUI](https://www.gpui.rs/).

Une un flujo de trabajo guiado (staging por línea, stash automático, deshacer, integración con PRs) con una interfaz visual centrada en el grafo de commits (pestañas, arrastrar y soltar, rebase interactivo visual, herramienta de conflictos de tres paneles).

> **Estado:** versiones 0.x para Linux y Windows. Las funciones previstas para la 1.0 están hechas; lo que falta es validarlas con cuentas reales de los proveedores y volver a publicar para macOS. Ver la [hoja de ruta](docs/PLAN.md#12-hoja-de-ruta).

## Instalar

Linux:

```bash
curl -fsSL https://raw.githubusercontent.com/FittyAr/FreeKraken/main/scripts/install.sh | sh
```

Windows: el instalador de la [última versión](https://github.com/FittyAr/FreeKraken/releases/latest), o en PowerShell:

```powershell
irm https://raw.githubusercontent.com/FittyAr/FreeKraken/main/scripts/install.ps1 | iex
```

## Documentación

- [Catálogo de funciones](docs/FEATURES.md)
- [Interfaz y atajos de teclado](docs/UI.md)
- [Plugins](docs/PLUGINS.md): usarlos, escribirlos y publicarlos
- [Privacidad y telemetría](docs/TELEMETRIA.md)
- [Plan maestro](docs/PLAN.md): arquitectura, decisiones y hoja de ruta
- [Publicar una versión](docs/RELEASE.md) y [pruebas con cuentas reales](docs/HOSTING-E2E.md)

## Requisitos para compilar

- Rust (la versión se fija en `rust-toolchain.toml`; `rustup` la instala sola).
- `git` ≥ 2.45.
- Linux: `clang`, `fontconfig`, `wayland`, `libxkbcommon`, `libx11`/`libxcb`, `vulkan-icd-loader` y un driver Vulkan. Para elegir carpetas y archivos, `xdg-desktop-portal` con el portal del escritorio (`-gtk`, `-kde`…).
- macOS (sin builds publicadas hasta la 1.0): Xcode y sus herramientas de línea de comandos.
- Windows: MSVC (Visual Studio 2022 con el workload de C++).

## Compilar y ejecutar

```bash
cargo run
```

Modo portable (configuración y datos en una carpeta propia):

```bash
cargo run -- --data-dir ./.freekraken-dev
```

Para ver imágenes AVIF en el diff, compilar con la feature `avif` (necesita `libdav1d` y `pkg-config` en el sistema):

```bash
cargo run --features avif
```

## Tests y calidad

```bash
cargo nextest run --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all --check
cargo deny check
cargo machete
typos
```

## Estructura

| Crate | Responsabilidad |
|---|---|
| `crates/app` | Binario: CLI, arranque, ventana principal |
| `crates/workspace` | Vista raíz: pestañas, barras, paneles, acciones y atajos |
| `crates/ui` | Capa de diseño sobre gpui-kit: tema, iconos y widgets compartidos |
| `crates/graph_view` | Grafo de commits: columnas, carriles, etiquetas y nodo WIP |
| `crates/diff_view` | Diff unificado o dividido, con resaltado e imágenes |
| `crates/history_view` | Historial y blame de archivos |
| `crates/editor_view` | Editor integrado con codificaciones y vista previa de Markdown |
| `crates/terminal_view` | Terminal integrada sobre un PTY |
| `crates/jj_view` | Vista de repos Jujutsu |
| `crates/repo_state` | Estado de cada repo abierto: snapshot, carga en segundo plano y vigilancia |
| `crates/git` | Tipos de dominio Git, trait de lectura y errores (sin GPUI) |
| `crates/git_gix` | Lecturas rápidas con gitoxide |
| `crates/git_cli` | Mutaciones con el binario `git` |
| `crates/jj_cli` | Operaciones con el binario `jj` |
| `crates/graph` | Layout de carriles del grafo (puro) |
| `crates/hosting` | Cuentas, PRs, issues y repos remotos de los proveedores |
| `crates/net` | Conexiones HTTP con el proxy de las preferencias |
| `crates/keychain` | Llavero del sistema (Secret Service, Keychain, Credential Manager) |
| `crates/askpass` | Credenciales de git y ssh pedidas a la ventana |
| `crates/ai` | Asistente de IA opcional con clave propia |
| `crates/avatars` | Avatares de autores con caché en disco |
| `crates/fuzzy` | Búsqueda difusa |
| `crates/complete` | Autocompletado de usuarios, issues y emoji |
| `crates/spell` | Corrector ortográfico del mensaje de commit |
| `crates/plugins` | Plugins Lua: registro, permisos y ejecución |
| `crates/launcher` | Apps externas, enlaces `freekraken://` e instancia única |
| `crates/settings` | Preferencias en TOML con capas y recarga en caliente |
| `crates/db` | SQLite con Diesel: repos, Activity Log, auditoría, cola de telemetría |
| `crates/telemetry` | Logs, Activity Log, auditoría, telemetría y reportes de errores (opt-in) |
| `crates/updater` | Actualizador con verificación de firma minisign |
| `crates/i18n` | Traducciones (`locales/*.yml`) |
| `crates/test_support` | Repos Git deterministas para tests |

## Privacidad

La telemetría de uso y los reportes de errores están **desactivados** hasta que se aceptan explícitamente. Van a Atalaya, el servidor del proyecto, y nunca incluyen rutas, URLs, nombres de ramas, contenido de los repositorios ni identificadores. [docs/TELEMETRIA.md](docs/TELEMETRIA.md) detalla qué se envía y qué no.

## Licencia

Doble licencia [MIT](LICENSE-MIT) o [Apache-2.0](LICENSE-APACHE), a elección.
