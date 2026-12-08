# FreeKraken — Plan maestro

> Estado: **borrador para aprobación** · Fecha: 2026-12-04
> Documentos relacionados: [FEATURES.md](FEATURES.md) (catálogo funcional completo) · [UI.md](UI.md) (especificación de interfaz)

---

## 1. Visión

FreeKraken es un cliente Git de escritorio, libre y multiplataforma (Linux, Windows, macOS), escrito en Rust con GPUI. Une en una sola aplicación:

- **Flujo guiado y seguro** para el trabajo diario: staging por archivo/hunk/línea, commits con co-autores, stash automático al cambiar de rama, deshacer, descartar a la papelera, avisos antes de operaciones destructivas, integración profunda con proveedores de hosting (PRs, checks, forks, notificaciones).
- **Interfaz visual avanzada** centrada en el grafo de commits: pestañas de repos, panel izquierdo de referencias, grafo con avatares y carriles de color, nodo WIP, arrastrar-y-soltar ramas para merge/rebase, rebase interactivo visual, herramienta de conflictos de tres paneles, blame/historial, paleta de comandos, terminal integrada.

Todas las funciones son gratuitas. No existen funciones "pro" ni dependencias de un servidor propio.

### Principios

1. **No reinventar la rueda.** Para todo lo transversal (ORM, logs, telemetría, auditoría, errores, tests, empaquetado, actualizaciones, fuzzy, i18n) se usa una librería madura del ecosistema.
2. **Git real como fuente de verdad.** Las mutaciones y la red pasan por el binario `git` del sistema. Así se respetan hooks, firmas, credential helpers, `includeIf` y LFS exactamente como el usuario espera.
3. **Nada se pierde.** Toda operación que mueva refs queda en un diario de operaciones con deshacer. Descartar envía archivos a la papelera del SO. Los force-push usan `--force-with-lease`.
4. **Rápido en repos enormes.** Lecturas en Rust puro (gix), listas virtualizadas y carga perezosa del grafo. Objetivo: 60 fps al desplazar.
5. **Privacidad por defecto.** La telemetría es opt-in, nunca envía rutas, remotos ni contenido, y se puede inspeccionar localmente.
6. **Capas aisladas.** La lógica Git, la persistencia y las integraciones no dependen de GPUI y se testean sin interfaz.

---

## 2. Requisitos previos (Fase 0)

- **Rust no está instalado en esta máquina.** Instalar `rustup` y fijar la toolchain en `rust-toolchain.toml` (estable reciente, ≥ 1.95, que exige gix).
- Dependencias de sistema en Linux (CachyOS/Arch): `base-devel clang fontconfig wayland libxkbcommon libx11 vulkan-icd-loader vulkan-driver openssl zstd`, más `git` ≥ 2.45 y `git-lfs`.
- Herramientas cargo: `cargo-nextest`, `cargo-deny`, `cargo-audit`, `cargo-machete`, `cargo-llvm-cov`, `cargo-fuzz`, `typos-cli`, `diesel_cli` (solo para generar migraciones).

---

## 3. Stack tecnológico

Versiones verificadas en crates.io el 2026-12-04. Se fijan con `[workspace.dependencies]` al crear el proyecto.

| Área | Elección | Versión | Motivo / notas |
|---|---|---|---|
| UI framework | **GPUI** vía `gpui-kit` (re-exporta `gpui-pre`) | 0.12 | GPUI oficial en crates.io (0.2.2) está desactualizado; el paquete standalone aún no salió. gpui-kit trae GPUI fijado y compatible |
| Componentes UI | `gpui-kit` | 0.12 | Lista/VirtualList, Table, Tree, Input, Editor (tree-sitter), Diff, Dock, Resizable, Tabs, Menu, Command palette, Notification, TitleBar, StatusBar, temas JSON, AccessKit. Apache-2.0 |
| Git (lectura) | `gix` (gitoxide) | 0.91 | Status, refs, revwalk, diffs de árboles, blobs, config. Rust puro, rápido, cancelable |
| Git (escritura y red) | binario `git` del sistema | ≥ 2.45 | Commit, merge, rebase, cherry-pick, stash, push/fetch/pull, worktree, submodule, LFS, firma. Salida porcelain v2 / NUL |
| Diff | `imara-diff` + `similar` | 0.2 / 3.2 | imara para hunks; similar para diff intra-línea y merge de 3 vías |
| Resaltado | tree-sitter (vía gpui-kit) | 0.26/0.27 | Fallback `syntect` + `two-face` para lenguajes sin gramática |
| **ORM / BD** | **Diesel** (`sqlite`) + `diesel_migrations` + `libsqlite3-sys` (`bundled`) | 2.4 | ORM síncrono, consultas verificadas en compilación, migraciones embebidas en el binario. Encaja con `background_spawn` de GPUI sin tokio |
| Configuración | `serde`, `toml`/`toml_edit`, `figment2`, `schemars`, `directories` | — | Capas: defaults → usuario → repo → env. `toml_edit` conserva comentarios |
| Logs | `tracing`, `tracing-subscriber`, `tracing-appender` | 0.1 / 0.3 / 0.2 | Logs rotativos diarios, nivel ajustable en caliente |
| Telemetría | `opentelemetry`, `opentelemetry_sdk`, `opentelemetry-otlp` (logs) | 0.33 | Opt-in, eventos cerrados a Atalaya por OTLP/HTTP, cola local |
| Crash reporting | `sentry` | 0.49 | Opt-in; solo panics, depurados con lista blanca |
| Auditoría | `Auditor` (llamada explícita) → tabla `audit_log` (Diesel) | — | Append-only, garantizado con triggers de SQLite. Registra cada comando git, sus argumentos redactados, código de salida y OIDs antes/después. No pasa por filtros de logs, así que ninguna configuración puede descartar una entrada |
| Errores | `thiserror` (librerías), `anyhow` (app) | 2 / 1 | Errores tipados que se traducen a diálogos con acciones |
| Async / red | executor de GPUI + `tokio` en un puente aislado (`async_bridge`) | 1.54 | tokio solo para clientes HTTP |
| HTTP | `reqwest` (rustls) | 0.13 | |
| GitHub | `octocrab` | 0.55 | |
| GitLab | `gitlab` | 0.19xx | |
| Azure DevOps | `azure_devops_rust_api` | 0.39 | |
| Forgejo/Gitea | `forgejo-api` | 0.12 | |
| Bitbucket | cliente fino propio sobre `reqwest` | — | No existe crate mantenido |
| OAuth | `oauth2` (device flow + PKCE) | 5.0 | |
| Credenciales | `keyring` / `keyring-core` + stores por SO | 4.x / 1.x | Llavero del SO (Secret Service, Keychain, Credential Manager). Verificar los nombres de los crates de store al crear el proyecto |
| IPC askpass / instancia única | `interprocess` | — | Socket local para el shim de askpass/credential helper y para reenviar argumentos a la instancia abierta |
| Vigilar archivos | `notify` + `notify-debouncer-full` | 9 / 0.8 | `.git/` (HEAD, refs, index) y el árbol de trabajo |
| Papelera | `trash` | — | Descartar cambios de forma recuperable |
| Fuzzy | `nucleo-matcher` | 0.3 | Paleta, buscador de archivos, ramas y repos |
| i18n | `rust-i18n` | 4.2 | Ya lo usa gpui-kit. Idiomas iniciales: es, en |
| Fechas | `jiff` | 1.1 | |
| Terminal integrada | `alacritty_terminal` | 0.26 | El renderizador GPUI es propio |
| Diff de imágenes | `image` (+ `image-compare`) | 0.25 | |
| Notificaciones SO | `notify-rust` | — | |
| Abrir archivos/URLs | `open`, `which` | — | `which` detecta editores y shells |
| CLI | `clap` | 4 | `freekraken [ruta]`, `freekraken clone …` |
| IA (opcional) | `genai` tras el trait `CommitMessageGenerator`, feature-gated | 0.7 | BYOK: OpenAI, Anthropic, Gemini, Ollama/LM Studio, endpoint compatible con OpenAI |
| Auto-update + instaladores | Actualizador propio (crate `updater`: `minisign-verify`, `self-replace`, `semver`) + Inno Setup 7.1.1 | — | Paquete completo verificado con minisign. Instalador por usuario en Windows; `install.sh` / `install.ps1` instalan o actualizan a la última versión estable |
| Paquetes Linux extra | `cargo-packager` (deb/rpm), Flatpak más adelante | 0.11 | |

### Testing y calidad

| Herramienta | Uso |
|---|---|
| `cargo-nextest` | Runner por defecto (aislamiento por proceso) |
| `insta` | Snapshots de parsers porcelain, layout del grafo, hunks y planes de rebase |
| `proptest` | Invariantes del layout de carriles, round-trip de parches parciales |
| `rstest` | Fixtures y tests parametrizados |
| `mockall` | Mock de `GitBackend` y `HostingProvider` en tests de UI y estado |
| `tempfile`, `assert_fs` | Repos de prueba efímeros |
| `gpui::TestAppContext` (`#[gpui::test]`) | Tests de vistas: acciones, foco, teclado, scheduling determinista |
| `criterion` | Benchmarks: status, revwalk y layout del grafo sobre repos grandes |
| `cargo-llvm-cov` | Cobertura (objetivo ≥ 80 % en crates sin UI) |
| `cargo-fuzz` | Fuzzing de parsers (status, log, diff, progreso, `merge-tree`) |
| `cargo-deny` | Licencias (**bloquea GPL**: los crates `ui`/`git`/`theme` de Zed son GPL), advisories, fuentes |
| `cargo-audit`, `cargo-machete`, `typos`, `clippy` pedantic | Higiene en CI |

---

## 4. Arquitectura

### 4.1 Workspace de cargo

```
FreeKraken/
├── Cargo.toml                 # [workspace] resolver=3, edition 2024, deps y lints centralizados
├── rust-toolchain.toml
├── deny.toml · typos.toml · clippy.toml · .config/nextest.toml
├── crates/
│   ├── app/            bin: main, CLI (clap), instancia única, deep links, init de logs/telemetría/sentry, auto-update
│   ├── workspace/      vista raíz: pestañas, dock, paneles, paleta, registro de acciones y keymap
│   ├── ui/             capa de diseño sobre gpui-kit: tokens de tema, iconos, widgets compartidos (único crate que importa widgets de gpui-kit)
│   ├── graph/          layout de carriles (puro, sin GPUI) + elemento canvas para pintarlo
│   ├── graph_view/     vista del grafo: columnas, etiquetas de refs, WIP, ghost labels, hide/solo, drag & drop
│   ├── changes_view/   panel de staging, mensaje de commit, co-autores
│   ├── diff_view/      diff virtualizado hunk/inline/split, staging por línea, diff de imágenes y binarios
│   ├── merge_view/     herramienta de conflictos de 3 paneles
│   ├── rebase_view/    rebase interactivo y cherry-pick múltiple
│   ├── blame_view/     blame e historial de archivo
│   ├── terminal_view/  terminal integrada (alacritty_terminal + render GPUI)
│   ├── launchpad_view/ PRs, issues y WIPs de todos los repos
│   ├── repo_state/     entidades GPUI: Repository, watcher, refresco en segundo plano, cola de operaciones, deshacer/rehacer
│   ├── git/            trait GitBackend, tipos de dominio, errores tipados (sin GPUI)
│   ├── git_gix/        implementación de lectura con gix
│   ├── git_cli/        ejecutor de git: parsers, progreso, askpass, hooks, interactive rebase
│   ├── jj_cli/         backend Jujutsu por el binario jj: trait JjBackend, plantillas propias y parseo (sin GPUI)
│   ├── jj_view/        vista jj: grafo de changes, operation log, detalle y mutaciones
│   ├── askpass/        bin pequeño: credential helper + SSH_ASKPASS que habla con la app por socket
│   ├── hosting/        trait HostingProvider + github/gitlab/bitbucket/azure/forgejo, parseo de URLs remotas, OAuth
│   ├── credentials/    wrapper del llavero
│   ├── integrations/   detección de editores, shells, herramientas de diff/merge externas por SO
│   ├── db/             esquema Diesel, migraciones embebidas, repositorios de datos
│   ├── settings/       tipos serde+schemars, capas figment2, recarga en caliente
│   ├── telemetry/      eventos tipados opt-in, OTel, Sentry, capa de auditoría
│   ├── ai/             (feature `ai`) generación de mensajes, explicaciones y resolución de conflictos
│   ├── async_bridge/   runtime tokio aislado ↔ executor GPUI
│   ├── i18n/           locales rust-i18n
│   └── test_support/   constructores de repos de prueba, helpers GPUI
├── assets/             iconos (Lucide, ISC), fuentes (Inter, JetBrains Mono, OFL), temas JSON
├── fuzz/
├── benches/
└── docs/
```

**Reglas de dependencias**, verificadas en CI con `cargo deny` y un test de grafo de crates:

- `git`, `git_gix`, `git_cli`, `jj_cli`, `graph` (layout), `db`, `settings`, `hosting`, `credentials`, `telemetry` y `ai` **no dependen de GPUI**.
- Solo `app`, `workspace`, `ui`, `*_view` y `repo_state` tocan GPUI. Cuando salga el GPUI standalone oficial, la migración queda acotada a esos crates.

### 4.2 Estrategia Git híbrida

Todo pasa por `trait GitBackend` (en `git`), con dos implementaciones combinadas en `repo_state`:

| Operación | Backend |
|---|---|
| Descubrir repo, refs, ramas, tags, stashes, remotos, config | gix |
| Revwalk del grafo (paginado, perezoso) | gix |
| Status del árbol de trabajo e índice | gix. Fallback `git status --porcelain=v2 -z` si gix no soporta algo del repo (sparse, fsmonitor) |
| Diffs de árbol/blob/índice | gix + imara-diff |
| Blame | `git blame --incremental --porcelain` (más rápido en archivos grandes); gix como opción |
| Staging parcial (hunk/línea) | parche generado + `git apply --cached --unidiff-zero` |
| Commit, amend, firma, hooks | `git commit -F -` |
| Merge, rebase, cherry-pick, revert, reset, checkout | git CLI |
| Rebase interactivo / reordenar / squash / fixup | `git rebase -i` con `GIT_SEQUENCE_EDITOR` que copia un todo generado y `GIT_EDITOR=:` |
| Predicción de conflictos | `git merge-tree --write-tree --name-only` |
| Fetch / pull / push / clone | git CLI con `--progress` y parseo de progreso ponderado por etapas |
| Stash (incluido parcial) | git CLI (`stash push -- <paths>`, `stash push -p` vía parche) |
| Worktrees, submódulos, LFS, sparse checkout | git CLI |

**Entorno de cada invocación:**

- `GIT_TERMINAL_PROMPT=0`, `--no-optional-locks` en lecturas, `--literal-pathspecs` / `--end-of-options`.
- `GIT_ASKPASS` y `SSH_ASKPASS` apuntan al bin `askpass`, que pide credenciales a la app por socket con un token por operación. La app responde desde el llavero o abre un diálogo. Las operaciones en segundo plano nunca muestran diálogos.
- El credential helper se inyecta con `GIT_CONFIG_PARAMETERS` (no con `-c`), para que filtros y LFS lo hereden. Opción de preferir Git Credential Manager si está instalado.
- El proxy del sistema se exporta como `http_proxy`/`https_proxy` sin pisar `http.proxy` del usuario.

**Concurrencia por repo:** una cola de operaciones serializa las mutaciones; las lecturas son concurrentes. Las lecturas se cancelan al cambiar de selección (gix `interrupt` y `Task` de GPUI al hacer drop).

### 4.3 Modelo de refresco

- **Watcher** (`notify`, debounce de ~100 ms) sobre `.git/HEAD`, `.git/refs/**`, `.git/packed-refs`, `.git/index` y el árbol de trabajo (respeta `.gitignore`). Recalcula solo lo afectado: refs, status o grafo.
- Refresco completo al recuperar el foco de la ventana y tras cada operación propia.
- **Auto-fetch** configurable (por defecto 5 min, con jitter), con `--prune`. Después, fast-forward opcional de las ramas locales que siguen a su upstream sin estar en checkout.
- **Indicadores de repos no activos** (cambios y ahead/behind) cada 15 min, en pausa sin foco.
- **Hosting:** lista de PRs cada 10 min (incremental con `since`/ETag), estado de checks del PR actual cada 3 min, notificaciones por polling con ETag (o WebSocket si el proveedor lo ofrece).
- **Poda automática de ramas locales** (opt-in): ramas mergeadas en la principal, con upstream eliminado y sin checkout en 14 días. Nunca poda ramas protegidas.

### 4.4 Estado y flujo de datos (GPUI)

- `Workspace` (Entity) → `Vec<RepoTab>` → cada pestaña tiene un `Entity<Repository>` (en `repo_state`) con un snapshot inmutable (`Arc<RepoSnapshot>`: refs, status, cabecera del grafo, operación en curso).
- Las vistas observan el `Repository` (`cx.observe`) y re-renderizan. Los cálculos caros (layout del grafo, diff, resaltado) corren en `cx.background_spawn`.
- **Acciones GPUI** (`actions!`) para todo comando. La paleta, los menús, los atajos y los menús contextuales disparan las mismas acciones. Keymap en TOML editable por el usuario, con contextos (`CommitGraph`, `Staging`, `Diff`, `MergeTool`, `Rebase`).
- **Grafo:** el layout de carriles se calcula de forma incremental por páginas (2 000 commits iniciales, carga perezosa al desplazar). `uniform_list` pinta solo las filas visibles; cada fila dibuja su segmento de carriles con `canvas` + `PathBuilder` (curvas Bézier en merges y forks).

### 4.5 Deshacer / rehacer

`repo_state` mantiene un **diario de operaciones** (tabla `operation_journal`). Cada operación que mueve refs guarda:

- HEAD simbólico y su OID.
- Los OIDs de las refs afectadas antes y después.
- Un `stash create` del árbol de trabajo cuando la operación lo modifica (checkout, reset hard, descartar).

Deshacer restaura refs e índice con `update-ref` y `read-tree`, y reaplica el stash. Cubre: commit, amend, checkout, reset, merge, rebase (incluido el interactivo), cherry-pick, revert, squash, borrar rama, borrar remoto, descartar. El historial tiene varios niveles por repo y se puede ver en el Activity Log. Rehacer vuelve a aplicar el estado "después".

### 4.6 Errores

`GitError` tipado (`AuthRequired`, `Conflict`, `NonFastForward`, `HookFailed`, `LockFileExists`, `ProtectedBranch`, `NotARepo`, `SafeDirectory`, `LfsMissing`, `PushRejectedSecret`, …), con el stderr original. `workspace` mapea cada variante a un diálogo o notificación con acciones: «Autenticar», «Hacer pull y reintentar», «Resolver conflictos», «Eliminar index.lock», «Marcar como safe.directory», «Ver salida del hook».

### 4.7 Backend Jujutsu

jj es un backend alternativo que no toca el camino Git: no hay un trait común con `GitBackend`, sino un `trait JjBackend` propio (en `jj_cli`) y una vista aparte (`jj_view`) que la pestaña alterna con la vista Git del mismo repo.

- **Solo repos colocados** (`.jj` junto a `.git`, con la raíz de jj igual al árbol de trabajo de Git). Se detectan al abrir el repo mirando el disco, sin ejecutar `jj`, y se ofrece la vista.
- **Todo por el binario `jj`**, lecturas incluidas: jj-lib es Apache-2.0, pero su formato interno cambia entre versiones y el binario ya resuelve snapshots del working copy, operaciones concurrentes y exportación a Git. Versión mínima 0.36; `$FREEKRAKEN_JJ` permite elegir otro binario.
- **Lectura con plantillas propias** (`jj log -T`, `jj operation log -T`, `jj bookmark list -T`) que emiten un objeto JSON por línea con `escape_json()`, así el parseo no depende del formato visible ni del idioma; los campos desconocidos se ignoran.
- **Cada invocación** lleva `--no-pager --color=never` y fija `ui.editor`, `ui.diff-editor` y `ui.merge-editor` a un comando inexistente, para que nada interactivo quede esperando; el push añade `git.confirm-before-push=never` (la app confirma antes). Se hereda el entorno de `git` de la app y `GIT_TERMINAL_PROMPT=0`.
- **Diffs** con el lector `gix` del repo: los commits de jj son commits de Git en el repo colocado, así que la vista de diff se reutiliza tal cual (contra el primer padre).
- **Deshacer:** con la vista jj a la vista, Deshacer y Rehacer de la app llaman a `jj undo` y `jj redo`, y el operation log permite restaurar o revertir cualquier operación. El diario de §4.5 no interviene. Tras cada operación de jj se recarga el `Repository`, porque jj exporta sus cambios a las refs de Git.
- **Una operación a la vez** por vista; mientras corre, los botones de mutación se desactivan.

---

## 5. Persistencia (SQLite + Diesel)

Ubicación: `directories::ProjectDirs` → `data_dir/freekraken.db`. Migraciones embebidas (`embed_migrations!`) que se ejecutan al arrancar. Antes de cada migración se hace un backup automático.

| Tabla | Contenido |
|---|---|
| `profiles` | Perfiles (identidad git, tema, pestañas abiertas, integraciones activas) |
| `repositories` | Ruta, alias, color, favorito, faltante, gitdir, worktree principal, cuenta asignada, comportamiento de fork, último uso |
| `repo_groups`, `repo_group_members` | Grupos del gestor de repos (orden, color, oculto) |
| `workspaces`, `workspace_repos` | Workspaces locales (conjuntos de repos con acciones masivas) |
| `session_tabs` | Pestañas abiertas por perfil, orden, alias y grupo de worktrees |
| `repo_ui_state` | Columnas del grafo (orden, ancho, visibles), refs ocultas/solo, rama fijada a la izquierda, modo de diff, tamaño de paneles, filtros |
| `commit_drafts` | Borradores de mensaje de commit por repo y rama |
| `accounts` | Cuentas de hosting (proveedor, endpoint, login, avatar). **Los tokens van en el llavero, nunca en la BD** |
| `hosted_repos` | Caché de metadatos remotos (permisos, fork padre, rama por defecto, archivado) |
| `pull_requests`, `pr_checks` | Caché de PRs y estados para el panel y el Launchpad |
| `issues` | Caché de issues para autocompletado `#` y para el panel |
| `mentionables` | Usuarios para autocompletado `@` y co-autores (con ETag) |
| `avatars` | Metadatos de la caché de avatares (los archivos van en `cache_dir`) |
| `launchpad_items` | Fijados y pospuestos (pin/snooze) |
| `operation_journal` | Diario para deshacer/rehacer (§4.5) |
| `activity_log` | Eventos visibles para el usuario: operación, duración, salida de hooks |
| `audit_log` | Append-only: timestamp, repo, operación, comando git, args redactados, exit code, OIDs antes/después, origen (usuario, auto-fetch, IA) |
| `telemetry_queue` | Eventos opt-in pendientes, inspeccionables desde Preferencias |
| `ai_usage` | Uso local de IA por proveedor y modelo (sin contenido) |

Retención configurable: `activity_log` 30 días, `audit_log` 180 días. Ambos se pueden exportar a JSONL.

---

## 6. Configuración

- `config_dir/settings.toml`: preferencias globales (esquema publicado con `schemars`, autocompletado en editores).
- `config_dir/keymap.toml`: atajos del usuario sobre los defaults.
- `config_dir/themes/*.json`: temas en el formato de gpui-kit.
- `<repo>/.git/freekraken.toml`: ajustes por repo (plantilla de commit, hooks, LFS, gitflow, encoding, auto-push, modo de commit).
- Precedencia: defaults compilados → `settings.toml` → perfil → repo → variables `FREEKRAKEN_*`.
- Recarga en caliente con `notify`. Las escrituras desde la UI usan `toml_edit` para conservar comentarios.

---

## 7. Observabilidad: logs, telemetría, auditoría y crashes

| Señal | Implementación | Por defecto |
|---|---|---|
| **Logs técnicos** | `tracing` + `tracing-appender` rotativo diario en `data_dir/logs/` (7 días). JSON opcional. Spans por operación git con duración | Siempre activos, nivel `info` |
| **Activity Log** (visible para el usuario) | Capa `tracing` → tabla `activity_log`, con pestañas Aplicación y Repositorio | Siempre activo |
| **Auditoría** | `Auditor::record` → `audit_log`. Triggers impiden UPDATE y el borrado de entradas de menos de un día; la purga por retención borra solo las antiguas | Siempre activa, local |
| **Telemetría de uso** | Eventos tipados (`UsageEvent`) → `telemetry_queue` → logs OTLP con `opentelemetry-otlp` a Atalaya (`atalaya.fitty.ar`). Sin identificadores; nunca rutas, URLs, nombres de rama ni contenido. Ver `docs/TELEMETRIA.md` | **Desactivada (opt-in)**, consentimiento con fecha |
| **Métricas de rendimiento** | Histogramas OTel: duración de status, revwalk, layout, primer pintado, fps del grafo | Locales; se exportan solo con opt-in |
| **Crashes** | `sentry` con el protocolo de Sentry hacia Atalaya. Solo panics; el evento se reconstruye con lista blanca (mensaje depurado, pila con rutas relativas, versión y sistema) | **Desactivado (opt-in)** |
| **Errores y rendimiento visibles** | Entradas de la paleta: «Ver logs», «Ver errores», «Ver rendimiento», «Exportar paquete de soporte» (logs y config redactada) | — |

---

## 8. Seguridad

- Los tokens OAuth/PAT, las contraseñas HTTPS, las passphrases SSH y las API keys de IA van **solo** en el llavero del SO.
- El shim `askpass` usa un socket local con un token aleatorio por operación y nunca escribe secretos en disco.
- Verificación de claves de host SSH desconocidas con diálogo y huella.
- Certificados autofirmados: confiar por sesión o de forma persistente por host, siempre de forma explícita.
- La IA es opt-in por función. Antes de enviar, se muestra el diff redactado (sin archivos que coinciden con patrones de secretos: `.env`, `*.pem`, …). No hay proveedor por defecto.
- Escaneo local de secretos opcional antes del commit y del push: patrones comunes, avisa sin bloquear. Los rechazos de push protection del proveedor se muestran con sus ubicaciones.
- `cargo-deny` y `cargo-audit` en CI. Releases firmadas (Authenticode, notarización de Apple, firma GPG de los artefactos Linux).

---

## 9. Estrategia de testing

| Nivel | Qué cubre | Herramientas |
|---|---|---|
| Unitario puro | Parsers porcelain v2, log, diff, progreso, `merge-tree`, URLs remotas, sanitizado de nombres de rama, generación de parches parciales, todo de rebase | `rstest`, `insta`, `proptest` |
| Layout del grafo | Asignación de carriles, colores estables, merges octopus, ramas huérfanas, paginación incremental (mismo resultado que el cálculo completo) | `proptest` + `insta` (snapshot ASCII del grafo) |
| Integración Git | Cada operación de `GitBackend` contra repos reales generados en `TempDir`, con fechas y autores fijos (`GIT_AUTHOR_DATE`, …). Incluye conflictos, hooks que fallan, LFS, submódulos, worktrees, sparse y shallow | `test_support`, `tempfile`, nextest |
| Red / hosting | Proveedores contra un servidor HTTP falso; push/fetch contra un remoto bare local y `git daemon` | `wiremock`, `mockall` |
| BD | Migraciones arriba/abajo, compatibilidad con la versión anterior | Diesel + SQLite en memoria |
| UI | Acciones, navegación por teclado, drag & drop simulado, estados vacíos y de error | `#[gpui::test]`, `TestAppContext`, `mockall` de `GitBackend` |
| Visual (no bloqueante al principio) | Capturas de las vistas principales comparadas contra referencias | contexto de test visual de GPUI (macOS) + `image-compare` |
| Rendimiento | Status, revwalk y layout sobre linux.git y un repo sintético de 1M commits. Regresiones > 10 % fallan en CI nocturno | `criterion` |
| Fuzzing | Parsers y aplicación de parches | `cargo-fuzz` (nocturno) |
| Cobertura | ≥ 80 % en crates sin UI | `cargo-llvm-cov` |

---

## 10. CI/CD, empaquetado y distribución

- **GitHub Actions**, matriz Linux / Windows / macOS (x86_64 + aarch64):
  - `fmt --check`, `clippy -D warnings`, `nextest`, `deny`, `audit`, `machete`, `typos`, `llvm-cov`.
  - Nocturno: benchmarks y fuzzing.
- **Releases:** se disparan por tag (ver `docs/RELEASE.md`): paquetes por sistema, instalador de Windows con Inno Setup 7.1.1, firmas minisign con el comentario `file:… version:…`, `SHA256SUMS`, y pruebas de los instaladores antes de publicar. Solo canal estable. La variante para la tienda de Microsoft (`--features msstore`) no lleva actualizador propio.
- **Linux:** `tar.gz` instalado con `install.sh` (binario, `.desktop`, icono y esquema `freekraken://`); deb/rpm, Flatpak y AUR más adelante.
- **Registro del esquema de URL** `freekraken://` (abrir repo, clonar, abrir PR o commit) y asociación «Abrir con FreeKraken» para carpetas.
- **Licencia propuesta:** MIT OR Apache-2.0 (compatible con gpui-kit; obliga a excluir crates GPL). *Pendiente de confirmar.*

---

## 11. Internacionalización y accesibilidad

- `rust-i18n` con claves en YAML. Español e inglés desde la Fase 1. Todas las cadenas de UI externalizadas desde el primer día.
- Formatos de fecha y número según el locale (`jiff`), con opción de fechas absolutas en lugar de relativas.
- AccessKit (vía gpui-kit): roles, nombres accesibles y anuncios en vivo del progreso y resultado de operaciones.
- Navegación completa por teclado, foco visible y tema de alto contraste.
- Opción de mostrar marcas de verificación en el diff (no depender solo del color) y de subrayar enlaces.
- Zoom de 80 % a 300 %.

---

## 12. Hoja de ruta

Cada fase termina con una release interna usable y sus criterios de aceptación. Los IDs de funciones remiten a [FEATURES.md](FEATURES.md).

### Fase 0 — Fundaciones ✅ (2026-12-04)
- Toolchain, workspace de cargo, lints, `deny.toml` y CI en las tres plataformas.
- `app` abre una ventana GPUI con gpui-kit, tema oscuro/claro, barra de título y barra de estado.
- `settings` (TOML + recarga), `db` (Diesel + migraciones + backup), logs, Activity Log vacío, i18n es/en.
- `test_support`: constructor de repos de prueba.
- Consentimiento de telemetría y crash reporting (desactivados).
- **Aceptación:** `cargo nextest run` en verde en las tres plataformas; la ventana abre en < 300 ms; los ajustes persisten.

### Fase 1 — Visor (solo lectura) (base hecha el 2026-12-05; en curso hasta la 1.0)

**Hecho (2026-12-04):** crates `git` (tipos, `RepoReader`, errores), `git_gix` (refs, upstream y ahead/behind, stashes, worktrees, submódulos, recorrido topológico, detalle de commit con renombres, hunks con imara-diff, status), `graph` (layout incremental de carriles con rama fijada, tests de propiedades), `repo_state` (snapshot inmutable, carga cancelable en segundo plano, WIP y stashes en el grafo, watcher y refresco al recuperar el foco), `graph_view` (lista virtualizada, carriles con curvas, nodos con iniciales, WIP punteado, etiquetas de refs, «mostrar todo», navegación con teclado) y en `workspace` las pestañas (abrir, cerrar, ciclar, restaurar sesión, `freekraken [ruta…]`), el panel izquierdo (carpetas por prefijo, filtro, secciones plegables) y el detalle del commit.

**Hecho (2026-12-05):** vista de diff (`diff_view`) al hacer clic en un archivo del commit: unificada o dividida, contexto plegable con «archivo completo», ajuste de líneas, cambios dentro de la línea y resaltado de sintaxis (componente de diff de gpui-kit con syntect), navegación entre archivos (Alt+↑/↓), Esc para volver al grafo, previsualización de imágenes antes/después, aviso para binarios y archivos de más de 8 MiB. Las preferencias se guardan en la sección `[diff]` de `settings.toml`.

**Hecho (2026-12-05, cierre):** historial de archivo que sigue renombres (igual que `git log --follow`) y blame por línea con antigüedad en color; búsqueda en el grafo (Ctrl+F) con salto entre coincidencias, filtro por autor y atenuado del resto; ocultar ramas o ver solo una («solo») desde el panel izquierdo; etiquetas fantasma de la rama dueña y resaltado de sus commits al pasar el cursor; columnas configurables (`[graph]`); comparar dos commits con Ctrl+clic; avatares opcionales (GitHub o Gravatar con el hash del correo, caché en disco, desactivados por defecto); página de inicio con gestor de repos (favoritos, grupos, alias, búsqueda difusa); pestañas reordenables con menú contextual; paleta de comandos (Ctrl+Shift+P) y selector rápido de pestañas, repos y ramas (Ctrl+P) con `nucleo-matcher`.

**Hecho (2026-12-07):** comparar un commit con el árbol de trabajo (menú del commit, o Ctrl+clic en el WIP con un commit seleccionado; se actualiza con cada cambio en disco); en el diff, ocultar cambios de espacios (desactiva el staging por líneas mientras está activo), buscar dentro del diff (Ctrl+F, Enter/Mayús+Enter, Esc), cambio anterior/siguiente (F7/Mayús+F7), imágenes en modo deslizar y piel de cebolla además de lado a lado (por defecto en `[diff] image_mode`), abrir binarios con el programa del sistema (el lado del disco tal cual; un blob o un objeto LFS, desde una copia temporal) y punteros de Git LFS legibles (OID, tamaño y si el objeto está descargado; si lo está, se previsualiza como imagen). Benchmark reproducible del grafo: `scripts/bench-graph.sh` (ejemplo `graph_bench` de `repo_state`).

**Hecho (2026-12-07, cierre de la fase):** orden topológico propio sobre gix (`git_gix/src/topo.rs`), el mismo algoritmo incremental que `git rev-list --topo-order` (grados de entrada por números de generación del commit-graph, pila LIFO, tips por fecha), comprobado contra `git` con y sin commit-graph y con commits posteriores al grafo. La primera página no espera al orden exacto: si no hay commit-graph o el historial pasa de 200 000 commits, se pintan los 2 000 commits más recientes por fecha, ordenados topológicamente entre ellos, y el orden exacto llega en segundo plano y reemplaza la instantánea. Si falta el commit-graph, el grafo ofrece generarlo (`git commit-graph write --reachable`, como operación cancelable con progreso). Búsqueda en el grafo con operadores `author:`, `message:`, `file:`, `after:`, `before:`, `is:merge` (y `-is:merge`) y `@me`, combinables con texto libre y entre sí; `message:` y `file:` se resuelven en segundo plano leyendo los commits; los operadores que no se entienden se avisan. Minimapa del grafo (coincidencias, HEAD, selección y zona visible; clic para saltar) y minimapa del diff (añadidas, quitadas y coincidencias de búsqueda). Tamaño de tabulación del diff (1–16) en la barra y en Preferencias. Modo «diferencia» de imágenes (píxeles cambiados sobre la imagen nueva atenuada, con el porcentaje) con `image`, SVG rasterizado con `resvg` y AVIF con dav1d detrás de la feature opcional `avif` (necesita libdav1d del sistema; sin ella, los AVIF se tratan como binarios). Del catálogo con F = 1: ir a la pestaña 1–9 con Ctrl+1…9 (TAB-01); fijar una rama a la izquierda desde su menú, que sigue a la rama cuando avanza, y saltar a ella desde la barra del grafo (GRAPH-12); doble clic en una etiqueta, también fantasma, cambia a esa rama (GRAPH-09); el número inicial de commits de Preferencias se aplica, con mínimo 500 (GRAPH-14); ofrecer `safe.directory` al abrir un repo de otro usuario (REPO-02); límite suave de 20 000 líneas con «mostrar de todos modos» en el diff (DIFF-10); ocultar o dejar «solo» las secciones Local y Remotos completas (LEFT-05); buscador de archivos con Ctrl+Mayús+H que abre el historial (HIST-03); «Tutorial» en la vista sin repos (ONB-02).

La aceptación con linux.git **se cumple** para la primera página. Medición del 2026-12-07 con `scripts/bench-graph.sh` (clon bare solo con commits, 1 509 912 commits y 955 refs; release; mediana de 5 ejecuciones; carga de la máquina entre 7 y 20):

| Paso | Sin commit-graph | Con commit-graph |
|---|---|---|
| Abrir el repo y leer las refs | 15 ms | 9 ms |
| Primera página (2000 commits por fecha, orden topológico entre ellos) | 26 ms | 24 ms |
| Layout de esas 2001 filas (45 carriles) | 1,5 ms | 1,1 ms |
| **Snapshot completo de la primera página (lo que pinta la app)** | **34 ms** | **34 ms** |
| Orden exacto de los primeros 2000 (llega en segundo plano) | 9,4 s | 1,1 s |
| Historial completo (orden topológico, «mostrar todo») | 19,3 s | 13,6 s |
| Layout del historial completo (214 carriles) | 2,5 s | 2,5 s |

Antes del cierre la primera página tardaba 23,1 s sin commit-graph y 2,8 s con él. Como referencia, en el mismo repo y con commit-graph `git rev-list --topo-order --all --max-count=50` tarda 2,0 s (muchos tags antiguos obligan a bajar mucho antes de emitir la primera fila) y `git log --topo-order --all` con autor, fechas y asunto, 11,4 s.

Desplazamiento: sin pantalla no se mide la tasa real de refresco, así que hay un banco del coste en CPU de cada fotograma (`crates/graph_view/src/frame_bench.rs`): ventana de test de GPUI, 3 000 commits sintéticos en 12 ramas con merges, la lista desplazada tres filas por fotograma y `window.draw` cronometrado (render, layout, prepaint y paint; sin GPU). Se ejecuta con `FREEKRAKEN_FRAME_BENCH=600 cargo test --release -p freekraken-graph-view frame_cost -- --nocapture`. Resultado del 2026-12-07 (release, 600 fotogramas, carga ≈ 13): media 2,4 ms, mediana 2,4 ms, p95 2,7 ms y máximo 3,8 ms por fotograma, unas 6 veces por debajo del presupuesto. A 60 fps hay 16,7 ms por fotograma para todo, GPU incluida.

**Pendiente (pasa a fases siguientes):** medir los 60 fps en una pantalla real (el banco mide CPU, no presentación ni GPU). Del catálogo con F = 1 ya no queda nada sin hacer. Hechos en la quinta tanda, con matices: la zona visible del minimapa del diff sale de unas «sondas» vacías en el margen de cada línea (el componente de diff de gpui-kit no expone su desplazamiento), así que con el minimapa abierto el margen tiene siempre la columna de marcas y la rueda repinta la vista entera en vez de desplazar la capa compuesta; con una tabulación distinta de 4 el diff sigue pintando espacios, pero copiar devuelve las tabulaciones (se busca lo copiado en el lado viejo o el nuevo tal como se pinta y se traduce al original; en una selección de líneas de los dos lados, línea a línea); `safe.directory` tiene test de punta a punta con `GIT_TEST_ASSUME_DIFFERENT_OWNER`, pero solo del lado del binario `git` (detección por su error y escritura en la configuración global): gix no lee esa variable, y su detección por confianza sigue probándose aparte; las notes se marcan en el commit anotado y su texto se ve en el detalle, no en el grafo; las de prefetch se ocultan por defecto (repiten las remotas). Ninguna de estas funciones se probó a mano en una ventana real: hay tests de su lógica (grupos, columnas, autores, plegado del mensaje, PR fusionado, submódulos, papelera y reparación de worktrees, zona visible y copia del diff con la ventana de test) y no de la interacción de arrastrar los grupos.

- Abrir, añadir y quitar repos; gestor de repos (recientes, favoritos, grupos); pestañas con alias.
- Panel izquierdo de solo lectura: ramas locales y remotas (en carpetas), tags, stashes, submódulos, worktrees; filtro.
- **Grafo** completo: carriles de color, avatares o iniciales, etiquetas de refs, columnas configurables, nodo WIP, ghost labels, hide/solo, fijar rama a la izquierda, carga perezosa, búsqueda.
- Panel de detalle del commit, diff hunk/inline/split con resaltado y diff intra-línea, imágenes y binarios.
- Historial y blame de archivo; comparar dos commits o un commit con el árbol de trabajo.
- Paleta de comandos (base) y atajos de navegación.
- Watcher + refresco al recuperar el foco.
- **Aceptación:** abrir linux.git y pintar las primeras filas en < 1 s; desplazamiento a 60 fps; el grafo coincide con `git log --graph` en la suite de snapshots.

### Fase 2 — Flujo diario (escritura) (base hecha el 2026-12-05; en curso hasta la 1.0)

**Hecho:** crate `git_cli` con todas las mutaciones por el binario `git` (sin terminal ni editor, rutas literales, progreso de red leído de stderr y cancelable); estado del WIP por archivo con gix; cola de operaciones por repo en segundo plano con progreso en la barra de estado; deshacer y rehacer con el diario de refs (instantánea de ramas, tags y HEAD antes y después; deshacer un commit equivale a un reset suave). Panel WIP con listas stageadas y sin stagear, filtro, stage/unstage/descartar por archivo o todo, menú por archivo (stash de un archivo, ignorar archivo, extensión o carpeta, copiar ruta, mostrar en el gestor). Diff del WIP con botón por bloque en el gutter y acciones sobre las líneas seleccionadas (stagear, quitar, descartar con confirmación). Descartar mueve los archivos a la papelera. Caja de commit con resumen y descripción, enmendar (recupera el mensaje), saltar hooks, signoff, commit vacío, plantilla `commit.template` y Ctrl+Enter. Ramas: crear (desde HEAD, un commit, una remota o un tag), cambiar con diálogo para los cambios locales (llevarlos, stash, descartar), seguir una remota, renombrar, borrar (local y remoto), quitar upstream. Tags ligeros y anotados, push y borrado remoto. Stash completo (todo o un archivo, aplicar, pop, borrar, renombrar). Fetch, pull según `[git] pull` (ff o merge, solo ff, rebase), push al upstream o publicando la rama, oferta de `--force-with-lease` si el remoto rechaza, fetch automático cada `auto_fetch_minutes`. Credenciales: el propio ejecutable hace de `GIT_ASKPASS`/`SSH_ASKPASS` y la pregunta (usuario, contraseña, passphrase, host desconocido) aparece en la ventana, por un socket de loopback con token; los credential helpers y ssh-agent del usuario siguen funcionando. Salida de los hooks en el Activity Log, errores en notificaciones y cada operación en la auditoría. Menús contextuales de ramas, remotos, tags, stashes y commits del grafo; barra de herramientas, paleta y atajos (Ctrl+Z, Ctrl+Shift+Z, Ctrl+B, Ctrl+Shift+L, Ctrl+Shift+K).

**Hecho (2026-12-07, pendientes de la fase):** co-autores como campo propio en la caja de commit: selector con búsqueda que propone los autores y co-autores de los últimos commits con el nombre y correo del `.mailmap` (leídos con gix), entrada manual de «Nombre <correo>» para quien no está en el historial, etiquetas que se quitan con un clic, trailers `Co-authored-by` al commitear (sumados a un `Signed-off-by` si lo hay) y, al enmendar o deshacer un commit, los co-autores vuelven al campo. Credenciales en el llavero del sistema (`keyring`) cuando git no tiene credential helper para esa URL (y siempre para las passphrases de ssh): la pregunta ofrece guardarlas, se guardan solo si la operación sale bien, una credencial guardada que deja de servir se borra y se vuelve a preguntar, y Preferencias › Git › Conexiones seguras las cuenta y las olvida todas. Certificados: CA propia global o del repo (`http.sslCAInfo`) desde las preferencias; un fallo por certificado no verificado abre un aviso que explica el riesgo y ofrece aceptarlo en la sesión (`-c http.<servidor>.sslVerify=false` en cada `git`) o para siempre (configuración global), y repetir la operación; los servidores aceptados se pueden volver a verificar. Tests de integración contra remotos de verdad que corren en la máquina (`test_support`): HTTP con autenticación básica delante de `git http-backend`, HTTPS con un certificado autofirmado y un `sshd` efímero con clave con passphrase y host desconocido; recorren clonar → rama → editar → commit parcial → push → fetch desde otro clon con las credenciales pedidas por el askpass real.

**Hecho (2026-12-07, cierre de la fase):** avatares en el selector y en las etiquetas de co-autores (y en el detalle del commit), con la caché de avatares y, si el proveedor conectado conoce a la persona (por el login de su correo noreply, el correo o el nombre), su avatar. Certificados: lo que se acepta es el certificado concreto que presenta el servidor: el aviso lo lee con rustls, muestra su huella SHA-256 y sus nombres, y al aceptarlo se fija su clave pública (`http.<servidor>.pinnedPubkey` junto a `sslVerify=false`), en la sesión o en la configuración global; si el servidor cambia de certificado, git falla y el aviso lo dice. El aviso sale también al clonar, y el clonado se repite al aceptar. Job de CI opcional (`.github/workflows/e2e.yml`, manual y semanal) que ejecuta `real_provider_from_environment` contra GitHub y GitLab solo si existen sus secretos; el test borra la rama remota aunque falle y comprueba el deshacer del commit. Revisión de las filas con F = 2 de FEATURES.md contra el código, y lo que faltaba y cabía en la fase: menú de pull junto al botón (fetch de todos los remotos, ff o merge, solo ff, rebase; marcada la de las preferencias); push rechazado con «hacer pull y reintentar» o forzar; force push con confirmación y «no volver a preguntar»; «último fetch hace X» en la barra de estado; fast-forward de otra rama sin checkout y, tras cada fetch, de las ramas que siguen a su upstream (preferencia); establecer o cambiar el upstream; borrar la rama local y la remota a la vez; añadir, renombrar, cambiar la URL y quitar remotos desde la barra lateral; anotar un tag ligero y borrar un tag en los dos lados; checkout de un commit con confirmación; política de cambios locales al cambiar de rama en las preferencias (preguntar, llevarlos, stash), con el stash asociado a la rama que se recupera al volver (antes «stash» hacía pop enseguida, y el checkout de una rama remota lo ignoraba); stash solo de lo stageado, con el resumen escrito en la caja como nombre; aplicar un archivo suelto de un stash; contador del resumen con aviso configurable; borradores del mensaje por repo y rama en la base local; clonar por `dueño/repo`, recordando la carpeta, y rechazando transportes `ext::`/`fd::`; aviso de archivos de más de 100 MiB al stagearlos (salvo los de LFS); aviso de archivo de bloqueo (`index.lock`) huérfano con «borrar y reintentar»; las operaciones de fondo nunca abren la pregunta de credenciales.

**Hecho (2026-12-07, tercera tanda):** gestor de repos con la rama, la distancia al upstream y los cambios de cada repo, leídos en segundo plano al abrirlo (REPO-04); ajustes del repo desde la paleta con identidad local, `core.hooksPath`, URL de los remotos y acceso al `.gitignore` (REPO-13, HOOK-03); commits sin publicar marcados con una flecha en el grafo y tags que apuntan a ellos marcados en el panel izquierdo (GRAPH-18, TAG-02), y `--follow-tags` como preferencia. Lista de cambios: selección múltiple con Ctrl y Mayús, Ctrl+A y teclas S, U y Supr sobre la selección (STAGE-03), vista en árbol de carpetas recordada (STAGE-02), aviso de archivos con cambios solo de finales de línea o de espacios con el valor de `core.autocrlf` (STAGE-09) y vista sin cambios con abrir en el editor o la carpeta, publicar la rama, crear la PR y ver los stashes (STAGE-10). Panel izquierdo: varias ramas locales con Ctrl o Mayús y borrado en masa (LEFT-07); ocultar stashes por repo y mostrarlos de nuevo (STASH-01). Caja de commit: push tras el commit recordado por repo con el botón «… y push» (COMMIT-04/06), corrector ortográfico con `spellbook` (Hunspell, MPL-2.0) que salta código, rutas y trailers y sugiere, ignora o añade al diccionario personal; editar el mensaje de HEAD desde el detalle (COMMIT-07). Stash de las líneas elegidas en el diff (STASH-02). Checkout con progreso (BR-12) y barra de progreso ponderada por etapas en la barra de estado (SYNC-05). Diálogos de error con arreglo (BR-03, HOOK-02, ERR-01): cambios locales que se sobrescribirían (stash o descartar y cambiar, o repetir el pull o el merge con stash automático), hook que rechaza el commit o el push (su salida y «Commit sin hooks»; el commit con hooks se puede abortar desde la barra de estado) y repo de otro usuario (añadirlo a `safe.directory`); los mensajes de git se reconocen aunque estén traducidos. Red: proxy del sistema (variables de entorno, GNOME, KDE, Windows y macOS), el de git, ninguno o uno manual, y Git Credential Manager si está instalado (AUTH-06/07); entorno del shell de login para git y los hooks, leído una vez por sesión (HOOK-01). Posición de las notificaciones (NOTIF-02). Más editores (IDE de JetBrains, Neovim) y terminales (Consola de GNOME, Git Bash, WSL) y `%TARGET_PATH%` en los personalizados (EXT-01/02).

**Hecho (2026-12-07, cuarta tanda):** credential helper propio (AUTH-01): la app registra su ejecutable como último `credential.helper` de cada `git`; en `get` reenvía a la app una consulta silenciosa (lo recordado, el llavero o el token de la cuenta, nunca un diálogo) y en `erase` le hace olvidar lo que el servidor rechazó; `store` no hace nada, porque guardar lo decide el diálogo. Proxy automático (AUTH-06): si el sistema usa un PAC o WPAD, la librería `proxyres` (MIT y MPL-2.0, con el motor JavaScript del sistema cargado en tiempo de ejecución) resuelve el proxy de cada servidor HTTP(S) de los remotos abiertos y se pasa a git como `http.<servidor>.proxy`. Salida de los hooks en vivo (HOOK-02): el commit y el push entregan cada línea de mensajes en cuanto llega; la barra de estado muestra la última y un botón abre la salida completa, que se repinta mientras corre. «Commit y merge» (COMMIT-06): con un merge a medias sin conflictos, el botón de la caja de commit lo termina con su mensaje (y, si toca, hace push). «Ver todos los archivos» (STAGE-02): bajo la lista de cambios, todos los archivos de `HEAD` en árbol y con el filtro, con su letra si cambiaron; un clic abre su historial y el menú, el blame o el editor. Multiselección en ramas remotas, tags y stashes (LEFT-07): cada sección con su barra (borrar en el remoto, publicar o borrar tags, descartar stashes del índice más alto al más bajo). En «Ajustes del repo», la cuenta del proveedor (o la automática) y el uso del fork (REPO-13). Tags que faltan en el remoto aunque su commit esté publicado (TAG-02): `git ls-remote --tags` en segundo plano, sin preguntar credenciales, al abrir el repo y tras cada fetch, pull o push. Diálogos de error (ERR-01): git no encontrado (al arrancar y si una operación no lo encuentra: descargar o volver a comprobar), editor o terminal no encontrados o que no arrancan (reintentar o abrir Preferencias) y fallo de la papelera al borrar un archivo o la carpeta de un repo (reintentar o borrar definitivamente).

**Pendiente (pasa a fases siguientes):** validar la aceptación contra GitHub y GitLab reales **no se puede hacer desde aquí**: necesita un repo de prueba en cada proveedor, un token con escritura (`repo` en GitHub, `write_repository` en GitLab) y una clave SSH registrada, a nombre del usuario. Está preparado: cargar los secretos `E2E_GITHUB_HTTPS_URL`, `E2E_GITHUB_USER`, `E2E_GITHUB_TOKEN`, `E2E_GITHUB_SSH_URL`, `E2E_GITHUB_SSH_KEY` (y los mismos con `GITLAB`) y lanzar el workflow «E2E proveedores», o a mano con `FREEKRAKEN_E2E_*` y `cargo nextest run -p freekraken-askpass --run-ignored all real_provider`. La tercera y la cuarta tanda no se probaron en una ventana real (solo tests sin ventana). El corrector se probó con los diccionarios Hunspell reales de inglés y español (los de LibreOffice aquí; los paquetes `hunspell-en-us` y `hunspell-es` en la CI de Linux, `crates/spell/tests/real_dictionaries.rs`), pero la app no incluye ninguno: en Windows, sin diccionarios del sistema, hay que copiarlos a la carpeta `dictionaries` del perfil (falta ofrecer descargarlos desde la app). El PAC no se probó contra un proxy real: en Linux necesita JavaScriptCoreGTK instalado (si no, `proxyres` no evalúa el script y git va sin proxy), y solo cubre los remotos de los repos abiertos (no la URL de un clonado nuevo). El helper propio no responde a remotos ssh ni a certificados de cliente (git no se los pide). Los tags sin publicar se miran solo en el remoto por defecto (`origin` o el primero). Queda: progreso en la barra de tareas o el dock (SYNC-05; GPUI no lo expone). SYNC-10 (re-autenticación por scopes o SSO) es de la Fase 4.

- Staging por archivo, hunk y línea; descartar (a la papelera); ignorar; filtro de cambios.
- Commit, amend, co-autores, plantilla, saltar hooks, signoff, commit vacío, autocompletado `@` `#` `:`.
- Ramas: crear, checkout (con estrategias para cambios locales), renombrar, borrar (local y remoto), upstream.
- Stash completo (crear, aplicar, pop, borrar, renombrar, parcial, archivos sueltos).
- Tags (ligeros y anotados, push, borrar).
- Fetch, pull (ff, ff-only, rebase), push, force-with-lease, publicar rama, auto-fetch, progreso.
- Autenticación: askpass, llavero, SSH (passphrase, host desconocido), certificados.
- Deshacer/rehacer con el diario de operaciones. Auditoría activa.
- Hooks con salida en el Activity Log y diálogo de fallo.
- **Aceptación:** el flujo completo clonar → rama → editar → commit parcial → push → deshacer funciona contra GitHub, GitLab y un remoto SSH propio; suite de integración en verde.

### Fase 3 — Operaciones avanzadas (base hecha el 2026-12-05; en curso hasta la 1.0)

**Hecho:** en `git_cli`, merge (normal, sin avance rápido, solo avance rápido y squash), rebase (de la rama actual o de otra), rebase interactivo sin editor (lista de tareas propia; los mensajes reescritos se aplican con `exec git commit --amend`), cherry-pick, revert (también de merges), reset suave, mixto y duro, y continuar, abortar o saltar en merge, rebase, cherry-pick, revert y `am`. Detección de la operación a medias por los archivos de `.git` (paso actual, rama que se rebasa, asunto del merge) y aviso sobre el grafo con continuar (bloqueado mientras haya conflictos), saltar, abortar (con confirmación) y resolver. Una operación que se detiene por conflictos no se muestra como error. Predicción de conflictos con `git merge-tree` antes de fusionar, con la lista de archivos. Herramienta de conflictos: el archivo se muestra con las partes actual, base común y entrante (regenerado en estilo diff3 desde las etapas del índice), resolución por bloque (actual, entrante o ambas), tomar un lado entero (también si ese lado borró el archivo), guardar y marcar resuelto, marcar resuelto tal cual, navegación entre archivos en conflicto y herramienta de merge externa. Menús del grafo y del panel izquierdo: fusionar, squash y rebase sobre una rama, tag o commit; cherry-pick, revertir, reset, rebase interactivo desde un commit, guardar como parche; actualizar la rama actual desde la rama por defecto del remoto. Arrastrar una rama sobre otra en el panel izquierdo ofrece fusionar o hacer rebase. Rebase interactivo visual: reordenar, usar, reescribir (con el mensaje completo), unir, unir sin mensaje y quitar. Clonar (superficial, sin blobs, con submódulos) con progreso y cancelación, y crear repos desde el inicio. Worktrees (crear para una rama, abrir en pestaña, quitar) y submódulos (abrir, actualizar). Aplicar parches con `git am`. Restaurar un archivo a la versión de un commit. Insignia de firma (válida, sin confianza, caducada, no verificable, no válida). Herramientas externas de diff y merge configurables en `[git] diff_tool` / `merge_tool`. Descarga de archivos LFS.

**Hecho (2026-12-07, pendientes de la fase):** la acción `edit` del rebase interactivo se detiene en el commit (detectada por `rebase-merge/amend`), el aviso lo indica y «Continuar» stagea los cambios del árbol y sigue. La herramienta de conflictos muestra cada bloque con el lado actual a la izquierda y el entrante a la derecha, una casilla por línea y botones por bloque (actual, entrante, ambos, ninguno), la base común debajo y un editor de la salida que se puede retocar a mano; guardar escribe la salida y marca resuelto, y se bloquea mientras queden marcas. Los conflictos binarios, de submódulo y de borrado se distinguen por las etapas del índice (`ls-files -u`): se ven los tamaños o los commits de cada lado, cada versión se abre con el programa del sistema y se conserva un lado (en submódulos, con `update-index --cacheinfo`). Arrastrar una rama sobre otra o sobre un commit del grafo ofrece fusionar o hacer rebase, igual que en el panel izquierdo. La barra de herramientas predice conflictos con una rama objetivo (por defecto la rama por defecto del remoto, elegible en el desplegable) con `git merge-tree`, lista los archivos y ofrece fusionar o hacer rebase. Las pestañas de worktrees del mismo repo se agrupan junto a la principal, con borde del color del grupo; se mueven y se cierran juntas y se puede desactivar en Preferencias → Apariencia. Sparse checkout en modo cono (activar o editar las carpetas, desactivar) desde el menú de la pestaña. Gitflow con comandos `git` normales, sin la extensión: inicializar (ramas y prefijos en `gitflow.*` de la configuración), iniciar y terminar feature, release y hotfix (merge `--no-ff` en la rama principal y en develop, tag con mensaje para release y hotfix, borrado de la rama, y en features la opción de rebase sobre develop), desde la sección Gitflow del panel izquierdo.

**Hecho (2026-12-07, cierre de la fase):** arrastrar un commit del grafo sobre una rama local lo aplica con cherry-pick en esa rama (si no es la actual, se cambia a ella antes; los merges se aplican contra su primer padre con `-m 1`). Al soltar una rama sobre otra, además de fusionar y hacer rebase se ofrecen rebase interactivo sobre la destino, avance rápido (solo cuando es posible: con `merge --ff-only` en la rama actual y con `update-ref` comprobado en las demás) y reset suave, mixto o duro de la rama actual (o mover la rama con `branch -f` si no es la actual). Soltar una rama local sobre una remota ofrece push, fijar el upstream y push más crear PR contra esa rama con el código de hosting existente. La rama objetivo de la predicción de conflictos se guarda por repositorio en la base de datos (tabla `repo_settings`). Terminar un flujo de gitflow que se detiene por conflictos queda anotado en `.git/freekraken-gitflow-finish`: el aviso lo indica, «Continuar» termina el resto de pasos solo cuando el merge sigue y «Abortar» lo olvida; las features pueden terminarse conservando la rama. El sparse checkout tiene «Reaplicar» en el menú de la pestaña (`sparse-checkout reapply`) y el formulario de clonar ofrece carpetas de sparse checkout, junto con rama, profundidad, fecha mínima de la historia (`--shallow-since`) y argumentos adicionales; en un clon superficial el menú de la pestaña ofrece «Completar la historia» (`fetch --unshallow`). La herramienta de conflictos busca (Ctrl+F) en los tres lados de cada bloque y en la salida, resalta las líneas y salta entre coincidencias. Revisión del catálogo: Ctrl+Shift+M y Ctrl+Shift+E abren un selector de rama para fusionar o hacer rebase con el estado de conflictos de cada rama calculado en segundo plano; el mensaje de un merge detenido por conflictos se ofrece en la caja de commit y se puede cambiar antes de continuar; el commit avisa si quedan marcas de conflicto (`git diff --check`); «actualizar desde» prefiere el remoto `upstream` si existe; fetch y pull bajan los submódulos cambiados (`--recurse-submodules=on-demand`) salvo que `fetch.recurseSubmodules` diga otra cosa; el diff de un commit permite revertir bloques o líneas en el árbol de trabajo; Ctrl+D abre el archivo en la herramienta de diff externa; un parche se puede aplicar sin crear commits (`git apply --3way`).

**Hecho (2026-12-07, tercera tanda):** selección múltiple en el grafo: Ctrl+clic suma o quita commits (dos se comparan entre sí; más, con el diff combinado desde el padre del más antiguo) y Mayús+clic selecciona un tramo con su diff combinado (GRAPH-17); el clic derecho dentro de la selección ofrece cherry-pick de los que faltan en la rama actual, cherry-pick a una rama nueva, revert de todos (del más nuevo al más antiguo, `-m 1` si hay merges), squash con mensaje editable (rebase interactivo sin editor: el más antiguo se reescribe con el mensaje y los demás se le unen con `fixup`, reordenados tras él si no eran contiguos; solo en la historia de primeros padres de HEAD sin merges), un parche con todos (`format-patch --no-walk=unsorted`, aplicable con `git am`) y copiar los SHA. Cherry-pick a una rama nueva también desde un solo commit (nombre y punto de partida, por defecto la rama por defecto del remoto; `switch -c` y cherry-pick, con la pregunta de cambios locales). Tras cada operación que va al diario sale un aviso de éxito con «Deshacer» (se oculta solo; si entretanto hubo otra operación, no hace nada). Bajo el aviso de la operación a medias, una lista plegable de los archivos en conflicto (fuera del panel de cambios) con su estado pendiente o resuelto (los que estuvieron en conflicto durante la operación), abrir la herramienta y tomar el lado actual o el entrante. Fusionar desde un menú, el selector o al soltar una rama muestra antes los commits que entrarían (`rev-list --count` y los 10 más nuevos) junto con la predicción de conflictos; el rebase lista los commits que se volverán a aplicar. Icono de clon superficial en la pestaña, con explicación al pasar el cursor. Estado de cada submódulo en el panel izquierdo (`git submodule status`: sin inicializar, desincronizado, en conflicto) con inicializar, registrar el commit actual (stagear la ruta) o volver al registrado (`submodule update --init -- <ruta>`). Git LFS: diálogo desde el menú de la pestaña con los patrones seguidos (`.gitattributes`), seguir y dejar de seguir (`git lfs track/untrack`), y los bloqueos del servidor (`git lfs locks --json`, a petición porque usa la red) con bloquear, desbloquear y forzar; el menú de un archivo de la lista de cambios ofrece seguir su extensión y bloquearlo.

**Hecho (2026-12-07, cuarta tanda):** arrastrar una fila que es parte de una selección múltiple arrastra la selección entera: sobre una rama local se aplica con cherry-pick del más antiguo al más nuevo (en la rama actual, sin los que ya tiene). Soltar uno o varios commits sobre otro commit los deja justo encima de él con un rebase interactivo sin editor (`ReorderCommits`; solo en la historia de primeros padres de HEAD sin merges, avisando si se reescriben commits publicados). Mayús+↑/↓ amplía o encoge el tramo seleccionado desde el commit de partida, y el grafo sigue al extremo que se mueve. Parche de un archivo suelto: desde el menú de un archivo en el detalle de un commit (`format-patch` limitado a esa ruta, aplicable con `git am`) y desde el de la lista de cambios (sus cambios frente a HEAD, incluidos los archivos nuevos, aplicable con `git apply`). Worktrees: renombrar (otra carpeta con el mismo padre), mover a otra carpeta (`git worktree move`; no si está abierto en una pestaña), bloquear con motivo opcional y desbloquear (`git worktree lock/unlock`); el panel izquierdo marca los bloqueados con su motivo. Selector de worktrees en la barra, junto al nombre del repo, cuando hay más de uno: rama, cambios y ahead/behind de cada uno (un `git status` por worktree en segundo plano, como mucho cada 30 s si no cambian) y abrir o saltar a su pestaña. Submódulos: añadir (URL, carpeta y rama opcional, con progreso) desde el menú de la pestaña o de otro submódulo, editar la URL y la rama (`.gitmodules`, `submodule sync` y `.gitmodules` preparado), borrar con confirmación (`submodule deinit -f` y `git rm`; su repo queda en `.git/modules`) y «mantener siempre actualizados» (`submodule.recurse` en la configuración local). Git LFS: «Limpiar» (`git lfs prune`) en el diálogo de LFS; etiqueta «LFS» en los archivos de la lista de cambios que van por LFS (`git check-attr --stdin`); los filtros `filter.lfs.*` se comparan con los de Git LFS y, si el repo usa LFS y faltan, son de una versión antigua o ajenos, un aviso sobre el grafo (y en el diálogo) ofrece inicializarlos (`git lfs install`), actualizarlos (`--skip-repo`) o sustituirlos con confirmación (`--force`).

**Pendiente (pasa a fases siguientes):** al quitar un worktree se ofrece borrar su rama local (solo si ya está fusionada, `git branch -d`), no la remota. Nada de la cuarta y la quinta tanda se probó a mano en una ventana real: hay tests de la lógica (orden del rebase, plan de reordenado, selección con Mayús+flechas, worktrees, submódulos y su repo padre, filtros y archivos LFS, parches) y no de la interacción de arrastrar y soltar.

- Merge (incluido squash), rebase, cherry-pick (uno o varios), revert, reset soft/mixed/hard.
- Arrastrar y soltar en el grafo y el panel izquierdo, con menú de acción.
- Predicción de conflictos (merge-tree) en el diálogo de merge y en la barra.
- **Herramienta de conflictos de 3 paneles** con selección por hunk o línea, editor de salida, tomar actual/entrante, banner de continuar/abortar/saltar.
- **Rebase interactivo visual** (pick, reword, squash, fixup, drop, edit, reordenar), reordenar y squash de commits desde el grafo.
- Comparar ramas (ahead/behind) y «actualizar desde la rama por defecto».
- Firma GPG/SSH/X.509 con insignia de verificación.
- Submódulos, worktrees (pestañas agrupadas), LFS, sparse checkout, clones shallow/blobless, gitflow, parches (crear y aplicar), restaurar archivos desde un commit.
- Herramientas externas de diff y merge.
- **Aceptación:** todos los escenarios de conflicto de la suite (modify/modify, delete/modify, binario, submódulo) se resuelven sin salir de la app.

### Fase 4 — Integraciones de hosting (base hecha el 2026-12-05; en curso hasta la 1.0)

**Hecho:** crate `hosting` sin GPUI con un trait `Host` y clientes REST (ureq) para GitHub (y Enterprise), GitLab (y self-managed), Bitbucket, Azure DevOps y Forgejo/Gitea: usuario, repos, PRs (lista, detalle con comentarios y checks, crear, fusionar con merge/squash/rebase, relanzar checks donde la API lo permite), issues (lista, crear, editar, cerrar y reabrir, con sus comentarios), comentarios, crear repos y forks. Paginación por `Link`, por `next` en el cuerpo y por `value`. Parseo de URLs remotas (https, ssh, scp y los formatos de Azure) que reconoce también hosts propios con cuenta. Tokens en el llavero del sistema (`keyring`), nunca en la base ni en los ajustes; cuentas y asignación por repo en SQLite. Inicio de sesión con token o con el flujo de dispositivo OAuth (GitHub y GitLab, si se configura `[hosting] github_client_id` / `gitlab_client_id`). En la UI: diálogo de cuentas; secciones de pull requests e issues en el panel izquierdo (con filtro y una fila para conectar cuenta); detalle de PR e issue en el panel derecho con checks, comentarios, caja de comentario, fusionar con confirmación, relanzar checks y abrir en el navegador; checkout de un PR (rama del mismo repo, ref del PR o rama del fork) en la copia actual o en un worktree nuevo; crear rama desde una issue; crear PR desde el menú de una rama (plantilla del repo, revisores, etiquetas, borrador; publica la rama antes si hace falta); lista de repos de las cuentas en el diálogo de clonado; publicar un repo sin remotos y hacer fork (añadiendo el remoto). Launchpad con los PRs e issues abiertos de los repos abiertos con cuenta, filtros, fijar y posponer un día (persistidos). Refresco según `[hosting] refresh_minutes` al cambiar de pestaña o de estado del repo, y a mano.

**Hecho (cierre, 2026-12-07):** autocompletado reutilizable (crate `complete` sin GPUI y componente sobre los campos de texto) de `@` con colaboradores y autores, `#` con PRs e issues cargados y `:` con emoji de la librería `emojis`; se usa en los comentarios de PRs e issues y en el resumen y la descripción del commit. Los proveedores devuelven avatares, colaboradores (GitHub, GitLab, Gitea/Forgejo) y los PRs e issues de la cuenta (creados por mí, con revisión pedida o asignados). Avisos del sistema (`notify-rust`) de checks que fallan, revisiones nuevas y comentarios nuevos en mis PRs abiertos, cada uno opcional en Preferencias y apagados por defecto; la primera observación sirve de base y no avisa; el clic en el aviso abre un diálogo con «Ver el pull request» y «Relanzar los checks». Caché persistente en SQLite (Diesel, tabla `hosting_cache`) de las listas de PRs, issues y colaboradores por repo, de los elementos de la cuenta, del detalle y las revisiones de cada PR y de los comentarios de cada issue: al abrir se muestra lo guardado mientras llega lo nuevo y, sin conexión, se sigue mostrando con su antigüedad y el error (clic para reintentar); al quitar una cuenta se borra lo suyo. Launchpad con los PRs e issues de la cuenta en repos que no están abiertos (se abren en el navegador) y una pestaña WIPs con las pestañas que tienen cambios sin confirmar. Avatares del proveedor en las listas de PRs e issues, a través de la caché de avatares (por URL, solo https). Filtros `autor:` y `revisor:` (con `@yo`) en la búsqueda de PRs. «Ver los cambios del PR»: trae la punta del PR a `refs/freekraken/pr/N` y compara la base común con la rama destino contra ella en el panel de comparación, que abre cada archivo en la vista de diff. Pruebas de punta a punta por proveedor contra el servidor HTTP simulado (listar, detalle, revisiones, comentar, aprobar, fusionar, relanzar checks, issues, colaboradores y elementos de la cuenta) para los cinco.

**Hecho (pendientes de la fase, 2026-12-07):** el clic en el aviso del sistema llega a la app también en Windows y macOS (acción por defecto de `notify-rust` en las tres plataformas; en macOS, con el identificador del paquete). Los avisos vigilan todos los PRs propios (la búsqueda de la cuenta sigue todas las páginas en GitHub y GitLab) y solo vuelven a pedir el detalle de los que cambiaron, de los nuevos y de los que llevan más de una hora sin revisar, hasta 30 por vuelta. Modo en segundo plano opcional (`[hosting] keep_running`): con avisos y cuentas, cerrar la ventana la oculta (macOS) o la minimiza en lugar de salir, y se avisa una vez de cómo salir. Launchpad con pestaña de pospuestos, filtro de texto (con `autor:` y `revisor:`), vistas filtradas guardadas (tabla `launchpad_views`), columna de CI y revisiones, rama y avatar; el botón Launchpad de la barra de título funciona. Estado de CI y de revisión en las filas de PRs del panel izquierdo y distintivo del PR de la rama actual en la barra de herramientas. Bitbucket da colaboradores, revisiones pedidas e issues asignadas; Azure DevOps da work items como issues (lista, alta, comentarios, edición y asignado) y colaboradores; cuando un repo no tiene issues (Bitbucket sin gestor, Azure sin Boards) la sección lo explica y no ofrece crear. Editar título y descripción de un PR, cerrarlo sin fusionar y reabrirlo; asignados al crear PRs e issues y al editar issues. «Ver en <proveedor>» en los menús de rama local con upstream, rama remota y commit. Versión y rasgos del servidor de cada cuenta en el diálogo de cuentas. Clonado con los repos de las cuentas agrupados por propietario, forks y archivados marcados, y `upstream` añadido al clonar un fork de la lista. Publicar con descripción y eligiendo organización, grupo o workspace. Cuentas: asignación por repo desde el panel de PRs, cerrar sesión conservando la cuenta y sus asignaciones, y aviso para volver a conectar cuando falta el token o el proveedor lo rechaza. Forks: al hacer fork desde `origin` el fork pasa a ser `origin` y el original `upstream`, y los PRs e issues se leen de `upstream` si hay cuenta para él; si el push falla por falta de permiso se ofrece el fork. Push bloqueado por la protección de secretos (GitHub y GitLab): diálogo con cada secreto, su commit y archivo, el enlace para permitirlo y la guía del proveedor. Poda opcional (`[git] prune_gone_branches`) de las ramas fusionadas cuya remota desapareció, tras cada fetch. Pruebas de aceptación contra cuentas reales preparadas (`crates/hosting/tests/real_providers.rs`, ignoradas y activadas por variables), con un flujo de CI manual o semanal que usa secretos (`.github/workflows/hosting-e2e.yml`) y la guía de cuentas y tokens por proveedor en `docs/HOSTING-E2E.md`.

**Hecho (tercera tanda, 2026-12-07):** avisos sobre la caja de commit (COMMIT-09) cuando la rama está protegida en el proveedor, cuando el resumen no cumple el patrón de mensajes del repo o el email del autor no cumple el patrón de emails, y cuando el email no es ninguno de los verificados de la cuenta (GitHub con sus direcciones `noreply`, GitLab, Gitea y Bitbucket; las reglas, de GitHub, GitLab y Gitea). Re-autenticación (SYNC-10): el cliente HTTP distingue el SSO/SAML que exige la organización (enlace para autorizar el token) y los scopes que faltan (por las cabeceras de scopes aceptados y concedidos o por `insufficient_scope`), la sección de PRs lo explica y, si un push se rechaza por falta de scope (`workflow`), se ofrece volver a conectar la cuenta. Claves SSH (AUTH-04): diálogo que lista las claves de `~/.ssh`, genera una ed25519 con `ssh-keygen` y sube la pública a la cuenta (GitHub, GitLab, Gitea y Bitbucket). Refresco de tokens de vida corta (HOST-03): el flujo de dispositivo guarda el token de refresco y su caducidad en el llavero y un envoltorio del `Host` lo renueva antes de que caduque o al primer 401. Distintivo del proveedor en los remotos del panel izquierdo (iniciales: Lucide no trae logotipos de marcas) y avatares en los comentarios de PRs e issues (HOST-05); «Ver en el proveedor» para un archivo de un commit y para la comparación; «Nueva issue en el proveedor». Fork (FORK-02): por repo, contribuir al original (PRs e issues de `upstream`, la rama se publica en el fork y el PR se abre desde él) o uso propio (todo contra `origin`). PRs: grupos «Todos», «Míos» y «Para revisar» y filtros guardados (compartidos con las vistas del Launchpad) en la sección de PRs (PR-01); al crear, aviso de los archivos que darían conflicto con el destino (`git merge-tree`) y sugerencia de apilar el PR sobre otro abierto del que sale la rama (PR-02, PR-07); revisores en Bitbucket y revisores y etiquetas en Azure DevOps; PRs desde un fork en GitHub, Gitea, GitLab y Bitbucket; sugerencias de código de los comentarios de revisión (bloques `suggestion` de GitHub y Gitea, los de GitLab con `-A+B`) con «Aplicar» cuando la rama del PR es la activa (PR-03); poda de las ramas locales `pr/N` de PRs de forks que ya no están abiertos (PR-05: los PRs de forks se traen por URL o por la ref del PR, sin remotos temporales); pasos de cada comprobación desplegables (jobs de GitHub Actions, jobs del pipeline de GitLab) y «Relanzar todas» (PR-06). Issues: Jira (Cloud y Server, por JQL) y Trello (por tablero) como gestor externo por repo, con su token en el llavero, sección propia en el panel izquierdo y crear rama desde una tarjeta; vista previa del PR o la issue al pasar el ratón (ISS-01); icono de vínculo en la rama creada desde una issue, que abre la issue (ISS-03).

**Hecho (cuarta tanda, 2026-12-07):** Bitbucket Data Center (y Server) como proveedor propio (`ProviderKind::BitbucketServer`) con un cliente para su API REST 1.0: cuenta (el usuario sale de `X-AUSERNAME` si no se da), repos con paginación por `start`, PRs (lista, detalle con comentarios de la actividad, crear con revisores y borrador, fusionar con la versión del PR y la estrategia, editar conservando los revisores, rechazar y reabrir), revisiones por el estado de cada revisor (aprobar y «necesita trabajo»), comentarios en líneas (sugerencias), comprobaciones de `build-status`, colaboradores por permiso del repo, PRs de la cuenta (panel del servidor), restricciones de rama, emails, claves SSH, crear repos (en un proyecto o en el personal) y forks; URLs de remoto `scm/CLAVE/repo` y ssh, direcciones web, ref `refs/pull-requests/N/from` para el checkout de PRs de forks y mensajes de merge para «PR que trajo el commit». Reglas de rama para los avisos antes del commit en Bitbucket Cloud (restricciones de push por patrón o por el modelo de ramas) y Azure DevOps (directivas obligatorias de la rama; la de validación de emails da el patrón de emails). Pasos de las comprobaciones en Bitbucket Pipelines, en los builds de Azure DevOps (sus jobs o, con uno solo, sus tareas) y en Gitea Actions (los pasos del job; `Unsupported` sin API de Actions). Pila de PRs en la vista del PR (de la base a la cima, clic para ir a cada uno) con «Rebasear la pila»: trae la base, `git rebase --update-refs --autostash` de la cima y, sin conflictos, push con `--force-with-lease` de todas sus ramas (operación `RebaseStack`; deshacer devuelve las ramas locales, no lo publicado). Sugerencias de la revisión marcables para aplicar varias en un solo commit con confirmación (operación `CommitPaths`, `git commit --only` con solo esos archivos; si alguna no encaja o se pisan, no se toca nada). Crear issues en Jira (en el proyecto de la JQL o de las claves cargadas, con el tipo «Tarea») y tarjetas en Trello (primera lista del tablero) desde la sección del gestor externo.

**Pendiente (pasa a fases siguientes):** ejecutar la aceptación contra cuentas de prueba reales: las pruebas y el flujo de CI están listos (también para Bitbucket Data Center), pero faltan las cuentas, los repos de prueba y los secretos a nombre del proyecto (ver `docs/HOSTING-E2E.md`); hasta entonces, la paginación real, los permisos de los tokens, la búsqueda de elementos de la cuenta, el refresco de tokens, las reglas de rama, los pasos de los jobs, Jira, Trello, Azure DevOps Server y todo Bitbucket Data Center solo se validan contra el servidor simulado. En particular no se ha comprobado contra servidores vivos que Bitbucket Cloud acepte el número de ejecución en `pipelines/N`, que la API de Gitea numere igual las ejecuciones que su web, ni la versión de Bitbucket Data Center que acepta `draft` y `strategyId`. El clic en los avisos de Windows y macOS se compila en CI pero no se ha probado a mano en esos sistemas. Sin icono en la bandeja: `ksni` (Linux) tiene una licencia fuera de la lista permitida y `tray-icon` necesita GTK en Linux y no se puede probar aquí en Windows y macOS, así que el modo en segundo plano oculta o minimiza la ventana; los avisos solo funcionan mientras el proceso sigue vivo. Del catálogo: etiquetas de PR en Bitbucket Cloud y Data Center (sus API no las tienen); en Bitbucket Data Center, los avatares (la API los da relativos y con sesión), la rama principal en la lista de repos (va en otra llamada), las restricciones por el modelo de ramas, la ruta de contexto del servidor en las direcciones web (se supone la raíz del host) y los pasos de las comprobaciones (`build-status` no los tiene); logotipos de los proveedores (hoy iniciales); la pila de PRs sigue un solo PR por encima cuando hay varios y necesita todas sus ramas en local; las sugerencias marcadas se aplican sobre la rama activa sin publicarla; refrescar tokens de las cuentas añadidas con token personal (no caducan) o de OAuth en Bitbucket y Azure (sin flujo de dispositivo). La interfaz de esta tanda (pila, sugerencias en lote, alta en Jira y Trello) solo se ha probado sin ventana.

- Cuentas múltiples por proveedor y asignación de cuenta por repo: GitHub (+ Enterprise Server), GitLab (+ self-managed), Bitbucket (Cloud + Data Center), Azure DevOps (+ Server), Forgejo/Gitea. OAuth device flow y PAT.
- Clonar desde la lista de repos remotos, crear y publicar repos, forks (crear, comportamiento, remoto upstream).
- PRs: lista con filtros y estado, crear (plantillas, revisores, etiquetas, borrador), vista con comentarios y checks, relanzar checks, checkout de PR (incluido desde forks y en un worktree nuevo), merge del PR, previsualizar PR.
- Issues: lista, filtros, detalle, crear, crear rama desde issue.
- **Launchpad**: PRs, issues y WIPs de todos los repos, con pin y snooze.
- Notificaciones de SO: checks fallidos, reviews, comentarios.
- Avatares del proveedor y enlaces «ver en el proveedor».
- **Aceptación:** flujo de PR de punta a punta en los cinco proveedores contra cuentas de prueba; todo funciona sin conexión con datos en caché.

### Fase 5 — Productividad y pulido (base hecha el 2026-12-05; catálogo completo el 2026-12-07)

**Hecho:** crate `launcher` sin GPUI con la detección de editores y terminales externos por sistema operativo (más una línea de comando propia con `{path}` en `[tools]`), «Abrir con…» en los menús de archivo, mostrar en el gestor de archivos, enlaces `freekraken://open`, `clone` y `focus`, argumentos de línea de comando (rutas o enlaces) e instancia única por directorio de datos sobre un socket local (las ejecuciones siguientes pasan sus peticiones a la ventana abierta; `--new-instance` lo evita). Perfiles con `--profile NOMBRE` (configuración, cuentas, recientes y sesión propios). Terminal integrada (`alacritty_terminal`, Apache-2.0) bajo el área central con Ctrl+`, colores ANSI y 256 colores, scrollback configurable, pegado con corchetes y tamaño según el panel. Editor integrado (crate `editor_view`) con resaltado por extensión, detección de codificación (`chardetng` + `encoding_rs`, conserva BOM y codificación al guardar), rechazo de binarios y archivos de más de 4 MB, vista previa de Markdown, guardar y «guardar y preparar». Mantenimiento del repo (`git maintenance run`) como operación. Temas: claro, oscuro, según el sistema, alto contraste claro y oscuro, y temas propios en JSON desde la carpeta `themes` con recarga en caliente; selector de temas. Bienvenida en el primer arranque con identidad global de git y primeros pasos, y repositorio de práctica con commits, una rama y un cambio pendiente. Asistente de IA opcional con clave propia (crate `ai` sin GPUI: API de mensajes de Anthropic, por defecto `claude-opus-5-5` con esfuerzo bajo y respaldo del servidor ante rechazos, o cualquier servidor compatible con la API de chat de OpenAI, incluidos modelos locales): mensaje de commit a partir de lo preparado, explicación de un commit y título y descripción de PR. Está apagado hasta aceptar un aviso que dice qué se envía y a quién; la clave vive en el llavero; nunca recorta en silencio (avisa si el diff supera el máximo). Registro del esquema `freekraken://` en Windows desde el instalador, archivo `.desktop` con `x-scheme-handler/freekraken` e icono.

**Hecho (cierre, 2026-12-05):** pantalla de preferencias (Ctrl+,) con todas las secciones de `settings.toml`, que se aplican y guardan al momento. Varias terminales por repo con pestañas (Ctrl+Mayús+` abre otra), panel redimensionable cuyo alto se recuerda, selección con el ratón (palabra con doble clic, línea con triple) y copia con Ctrl+Mayús+C. Espacios de trabajo locales sobre los grupos del gestor de repos, con «Abrir todos», fetch y pull en lote (en segundo plano, con resumen y fallos en el Activity Log). Accesibilidad: todos los botones tienen nombre accesible (un test lo comprueba en todo el código), región viva que anuncia operaciones y acciones en lote, rol de terminal; ver `docs/UI.md` §18. Actualizador propio (crate `updater`): busca la última release estable, verifica la firma minisign del paquete (y que el comentario firmado nombre ese archivo y versión) y reemplaza el ejecutable; la actualización de 1.0.0 a 1.0.1 está cubierta por un test con un servidor local y firmas reales. Instalador de Windows con Inno Setup 7.1.1 (por usuario, registra `freekraken://`), `install.sh` (Linux y macOS) e `install.ps1` (Windows) que instalan o actualizan a la última versión estable y verifican la firma. Paquete `.app` de macOS con `Info.plist` e icono. Flujo de release que compila, empaqueta, firma, prueba los instaladores (incluido el rechazo de un paquete alterado) y publica; a mano hace un ensayo con una clave de usar y tirar. Variante `msstore` sin actualizador propio. La firma de Apple está preparada y comentada; los ejecutables de Windows no llevan firma de Microsoft (la pondrá la tienda). Prueba opcional contra la API real de IA, ignorada por defecto.

**Builds publicadas:** 0.1.0, 0.1.1 (sin el marco oscuro alrededor de la ventana y con un tema claro más suave), 0.2.0 (correcciones de la auditoría de la interfaz, PR e issues completos, telemetría opt-in hacia Atalaya y pregunta de actualización automática en los instaladores) y 0.3.0 (diálogo «Acerca de» con la información de la versión, la búsqueda manual de actualizaciones, la licencia y las librerías de terceros). Se publicaron primero como 1.0.0, 1.0.1, 1.1.0 y 1.2.0, pero la app no está completa: la 1.0 llegará cuando las cinco fases estén terminadas del todo.

**Hecho (pendientes de la fase, 2026-12-07):** el editor reabre el archivo con la codificación que se elija y lo guarda en otra (UTF-8 con o sin BOM, UTF-16 con BOM y las heredadas habituales); si un carácter no cabe en la elegida, no guarda en vez de sustituirlo. Un repo puede estar en varios espacios de trabajo a la vez (tabla `repository_groups`). Cambiar de perfil sin reiniciar desde la paleta o el diálogo de perfiles: se guarda la sesión del perfil actual y la ventana pasa a los servicios, preferencias y pestañas del otro; también se crean perfiles desde ahí. Tutorial guiado sobre el repo de práctica: una tarjeta indica el paso (stagear, commit, merge de `practica`, rama nueva), resalta la zona de la interfaz donde se hace y avanza en cuanto el repo refleja la acción, se haga desde la app o la terminal; el lector de pantalla anuncia cada paso. IA: explicar el rango de una comparación, mensaje de stash (y crea el stash), componer commits (propone repartir lo stageado en varios commits con mensajes editables; se valida que cada archivo esté en uno solo y se aplican sobre un índice temporal sin tocar lo no stageado) y ayuda con un conflicto (pide permiso para enviar el archivo, rechaza propuestas con marcadores y muestra la resolución en un editor para revisarla antes de guardarla). Accesibilidad: cada fila del grafo se lee como una oración (tipo, SHA, mensaje, autor, fecha y referencias) con su posición, y la fila seleccionada es el descendiente activo; la terminal expone cada línea visible como texto con el cursor. Firma y notarización de Apple en el flujo de release (`scripts/macos-sign.sh`), activadas por secretos y documentadas en `docs/RELEASE.md`.

**Hecho (cierre de la fase, 2026-12-07):** el actualizador reemplaza en macOS el `.app` entero (se desempaqueta junto al paquete y se cambia con `rename`, con vuelta atrás; sigue el enlace de `install.sh`; rechaza rutas que escapan), así no se rompe el sello de la firma; probado con paquetes `.tar.gz` simulados. Tutorial con push y PR: el repo de práctica tiene un remoto bare local y tres pasos nuevos (subir `main`, publicar una rama propia e integrarla como un PR). IA con conflictos dentro de la herramienta de conflictos: una propuesta por bloque con explicación y confianza, que se acepta o rechaza bloque a bloque o todas a la vez. Componer commits por bloques (hunks) de un mismo archivo, aplicados con `git apply --cached` sobre el índice temporal; el plan deja moverlos entre commits. Perfiles con avatar, renombrado, indicador en la barra de título e identidad git propia (un gitconfig global por perfil que incluye el del usuario; la configuración local de cada repo sigue mandando). Terminal accesible: con lector de pantalla expone 300 líneas de historial y anuncia sola la salida nueva con mesura (pausa, espaciado, resumen; se desactiva en Preferencias). Revisión de las filas de la fase en el catálogo: la bienvenida ya no pierde el nombre y el correo al salir por un atajo; la IA explica la comparación con el árbol de trabajo (fallaba), los cambios sin commitear y los de una rama; el mensaje de commit sigue el patrón del repo, avisa antes de sustituir uno escrito y se puede detener; sugerencia del siguiente tag con semver; paleta con F1, «Checkout <rama>» y «Cambiar a perfil <nombre>»; `git gc`; subcomandos `freekraken open` y `freekraken clone [-b rama] <url|owner/nombre>` y `branch=` en `freekraken://clone`.

**Hecho (resto del catálogo, 2026-12-07):** grupos del gestor de repos con clonar varios repos de una lista de URLs dentro del grupo, localizar en una carpeta los repos que se movieron (por el nombre de su carpeta, también un nivel por debajo), quitar del gestor todos sus repos, y renombrar o eliminar el grupo (REPO-14). Mantenimiento programado con `git maintenance start`/`unregister` desde el menú de la pestaña; se registra en el `~/.gitconfig` real, que es el que lee el planificador del sistema, aunque el perfil tenga su propio gitconfig (REPO-15). WSL: en Windows, un repo en `\\wsl.localhost\<distro>\…` (o `\\wsl$\…`) usa el `git` de la distribución a través de `wsl.exe`, con las rutas de los argumentos traducidas y las variables pasadas por `WSLENV` (REPO-17). Terminal con familia de fuente y forma del cursor (bloque, barra o subrayado) configurables, «matar todas» y autocompletado de órdenes `git` con Ctrl+Espacio (subórdenes, ramas, etiquetas y remotos del repo, sin depender del shell) (TERM-01). Editor: crear archivos (botón del editor y «Nuevo archivo» en la paleta) y borrarlos (a la papelera si está activada); los cambios sin guardar ya no se pierden: al abrir otro archivo o cerrar el editor aparece una barra Guardar/Descartar/Cancelar, y cerrar la pestaña o la ventana, cambiar de perfil, reiniciar tras actualizar o salir lo piden antes (EDIT-01). Instalación en el PATH de Windows desde el instalador (tarea marcada por defecto; se quita al desinstalar) y alias de ejecución en el paquete MSIX (CLI-01). Enlaces `freekraken://open?repo=…&branch=…&pr=…&file=…`: seleccionan la rama, abren el PR o el archivo, también si el repo aún no estaba abierto (CLI-02). Llavero propio por perfil con un identificador estable que sobrevive al renombrado, y el socket de instancia única sigue al perfil activo (PROF-01, TAB-09). «Blame <archivo>» y «Nuevo archivo» en la paleta (CMD-01). IA: OpenAI, Gemini y Azure OpenAI además de Anthropic y los compatibles; modelo por función; instrucciones propias (AI-01). Vista previa opcional de lo que se envía, redacción de secretos (claves privadas, tokens de los proveedores conocidos, JWT, contraseñas en URLs y asignaciones del tipo `password = …`) con marcas numeradas que solo se restauran en la resolución de conflictos, y registro local de uso (tabla `ai_usage`: fecha, función, proveedor, modelo, bytes y secretos ocultados, nunca el contenido) con totales de 30 días (AI-07). Conectar cuentas desde la bienvenida (ONB-01). Aviso con «Reiniciar ahora» al instalarse una actualización en segundo plano o desde «Acerca de», y paquete MSIX (`scripts/msix.ps1`, variables `MSIX_IDENTITY`, `MSIX_PUBLISHER` y `MSIX_PUBLISHER_NAME`) como artefacto del flujo de release, sin publicarse en la release (UPD-01).

**Hecho (WSL, cuarta tanda, 2026-12-07):** las rutas de Linux que devuelve el `git` de la distribución vuelven a su forma de Windows (`\\wsl.localhost\<distro>\…`, o la unidad si están en `/mnt/<letra>`): `rev-parse --absolute-git-dir` y `--show-toplevel`, `--git-path` de los hooks, `worktree list` y el índice temporal de «componer commits» (`GitCli::output_path`, sobre `freekraken_git::wsl::host_path`). Las lecturas con gix normalizan también las carpetas del repo, de los worktrees enlazados (sus archivos `gitdir` guardan rutas de Linux, que gix une a la carpeta UNC mezclando barras) y del worktree principal; las rutas de los submódulos son relativas y no cambian. La terminal integrada abre en esas carpetas el shell de la distribución (`wsl.exe -d <distro> --cd <ruta>`) en lugar del shell de Windows configurado. Las funciones de rutas viven en `freekraken-git` (sin GPUI) y tienen tests de ida y vuelta.

**Pendiente (pasa a fases siguientes):** macOS está en pausa hasta la 1.0, así que queda probar la firma y la notarización con un certificado real y comprobar en un Mac que la actualización conserva la firma (`docs/RELEASE.md`). El árbol de accesibilidad de una ventana no se puede probar con GPUI 0.3.15 (la plataforma de test deja vacío `a11y_init`; `docs/UI.md` §18). WSL no se ha probado a mano en un Windows real; en particular, que `wsl.exe -e` reciba intactos los argumentos con comillas del agente y que el `PATH` del shell de inicio de sesión de la distribución encuentre los agentes instalados con un gestor de versiones. Prueba a mano en un Windows 11 limpio (2026-12-08, instalador del ensayo de release): el instalador silencioso deja el ejecutable, el protocolo `freekraken://` y la carpeta en el PATH del usuario; el diálogo de `safe.directory` con un repo de SYSTEM, el aviso de git ausente, la sesión restaurada, el grafo, el diff, el stash, el pop y el commit funcionan. Esa prueba encontró y corrigió: el ejecutable dependía de `VCRUNTIME140.dll` (ahora con el CRT estático y una comprobación en el release), cada `git` abría una ventana de consola que además dejaba la app inactiva, las pestañas y los botones de la barra de título no recibían el clic (Windows los trataba como zona de arrastre), «Volver a comprobar» no veía un git instalado con la app abierta, `--help`, `--version` y `freekraken plugin …` no imprimían nada en la terminal, la cadena de primeros padres saltaba de columna en el grafo y abrir el gestor de plugins era un panic (leía el `Workspace` mientras este lo creaba; en Windows cerraba la app). Los panics quedan ahora también en `panics.log` de la carpeta de logs. Queda: instalar un plugin del registro a mano en Windows (el cierre lo impidió), el diff muestra mal los archivos en ANSI (Windows-1252), y no se probaron a mano el MSIX (sin firmar no se instala sin el modo de desarrollador), WSL (no instalado en la máquina de prueba) ni el clic en las notificaciones.

**Hecho (WSL, quinta tanda, 2026-12-08):** un agente lanzado en una terminal integrada sobre WSL corre dentro de la distribución (`wsl.exe -d <distro> --cd <carpeta> -e sh -c …`, que pasa por un shell de inicio de sesión —`bash -lic` si existe— para tener el `PATH` del usuario y luego ejecuta el programa sin otro shell; `{path}` es la ruta de Linux y los argumentos que son rutas se traducen). La detección de agentes lista los procesos de la distribución con `wsl.exe -d <distro>` (un `ls -l` de `/proc/*/cwd` y un `ps`: dos programas, por muchos procesos que haya) y los asocia al worktree por su carpeta. La terminal externa «WSL» abre la distribución del repo (`-d <distro> --cd <ruta de Linux>`). `GIT_INDEX_FILE` pasa a la distribución traducida (`WSLENV` con `/p`).

- Terminal integrada con pestañas por repo o worktree.
- Editor integrado (gpui-kit Editor) con guardar y stagear, encoding y preview de Markdown.
- Perfiles, workspaces locales con acciones masivas, mantenimiento del repo (`git maintenance`).
- Detección de editores y shells externos por SO (más la opción personalizada); «Abrir con…».
- CLI `freekraken`, esquema `freekraken://`, instancia única.
- Onboarding: bienvenida, identidad git, repo tutorial guiado.
- IA opcional (BYOK): mensaje de commit, explicar commit/rango/cambios, descripción de PR, mensaje de stash, componer commits, ayuda con conflictos.
- Temas (claro, oscuro, alto contraste, personalizados), accesibilidad completa, auto-update verificado con minisign, instaladores.
- **Aceptación:** release 1.0 publicada con instaladores en las tres plataformas y auto-update verificado de 1.0 a 1.0.1.

### Fase 6 — Completar la 1.0

La 1.0 sale cuando las Fases 1 a 6 estén terminadas y sus criterios de aceptación se cumplan. Hasta entonces se publican builds 0.x.

- **Sesiones de agentes de código en worktrees:** cada worktree muestra una tarjeta de estado (rama, cambios, último commit, si hay un proceso del agente activo en su terminal) y permite crear un worktree para una tarea, abrirlo en una pestaña o en una terminal con el agente configurado, revisar su diff contra la rama base y fusionarlo o descartarlo. El agente es una línea de comando configurable en `[tools]`; la app no depende de ningún proveedor.
- ~~**Minimapa del grafo y operadores de búsqueda** (GRAPH-21): `author:`, `message:`, `file:`, `after:`, `before:`, `is:merge` y `@me`, combinables con texto libre.~~ Hecho en el cierre de la Fase 1 (2026-12-07).
- **Jujutsu (jj) como backend alternativo:** detectar repos colocados (`.jj` junto a `.git`) y operar con el binario `jj` para las mutaciones (igual que con `git`), mostrando changes, el working copy commit, bookmarks y el operation log. Lectura del grafo por `jj log` con plantilla propia. Detrás de un trait para no tocar el backend Git.
- **Plugins** con el mismo modelo de distribución que Pairee (ver la propuesta abajo).
- **Aceptación:** cada punto con tests; un plugin de ejemplo publicado en el registro y verificado al instalarlo; un repo jj colocado se abre, se commitea y se deshace desde la app.

**Hecho (agentes de código, 2026-12-07):** vista «Worktrees y agentes» en el área central (botón «Agentes», Ctrl+Alt+A y paleta) con una tarjeta por worktree del repo activo: tarea o carpeta, rama → base, cambios sin commitear, último commit, commits por delante y por detrás de la base (gix, `ahead_behind`) e insignia de agente en marcha o terminado. Se relee con la foto nueva del repo y con un vigilante por cada worktree que no tiene pestaña. Nueva tarea (Ctrl+Alt+N): tarea, rama (`task/<tarea>`), base (la rama actual) y carpeta (`<repo>-<tarea>` junto al repo); la base y la tarea se guardan en la configuración de la rama (`branch.<rama>.freekrakenBase` y `.freekrakenTask`). Al crearla se abre en una pestaña y, si se elige, lanza el agente en una terminal integrada propia. Los agentes son líneas de comando en `[[tools.agents]]` (nombre y comando con `{task}` y `{path}`), editables en Preferencias → Herramientas; no hay ninguno por defecto. La línea se parte en palabras antes de sustituir, así que la tarea llega como un solo argumento y nunca pasa por un shell. Revisar abre el worktree y compara la base común con su árbol de trabajo en la vista de comparación. Fusionar ofrece merge (`--no-ff`), squash (un commit con el nombre de la tarea) o rebase (sobre la base y avance rápido; si choca, se aborta). Descartar pide confirmación, cierra su pestaña, guarda los cambios sin commitear (también los archivos nuevos) en `refs/freekraken/parked/<rama>` y quita el worktree y la rama. Las tres operaciones van al diario: deshacer una tarea creada la quita; deshacer una descartada recrea el worktree con sus cambios y su configuración.

**Hecho (agentes, segunda tanda, 2026-12-07):** sección «Agentes» en el panel izquierdo con una fila por worktree (tarea o carpeta, rama, insignia de estado y botones de revisar y fusionar al pasar el ratón; un clic abre el worktree); se lee solo mientras la sección o la vista están a la vista. Detección de agentes lanzados a mano: cada 3 s se recorren los procesos descendientes de los shells de las terminales integradas (`sysinfo`) y, si alguno es el programa de un agente de `[[tools.agents]]`, la tarjeta y la fila muestran «Detectado». La terminal de un agente vuelve a un shell en la misma carpeta al terminar (conserva lo que el agente escribió y avisa en la propia terminal); la tarjeta pasa a «Terminado».

**Hecho (agentes, quinta tanda, 2026-12-08):** se detectan los agentes lanzados en una terminal externa: procesos de los agentes configurados cuya carpeta de trabajo está dentro de un worktree del repo (el más interior si hay worktrees anidados; `sysinfo` da la carpeta en Linux, Windows y macOS). Fusionar ya no exige que la base esté en algún worktree: `git merge-tree --write-tree` calcula el resultado sin tocar archivos y, si no hay conflictos, `commit-tree` (merge con los dos padres o squash con uno) y `update-ref` con el valor anterior mueven la base; con conflictos no se cambia nada y el aviso nombra los archivos; el rebase sigue en el worktree de la tarea y la base avanza igual. Al descartar, el diálogo ofrece «Descartar y guardar los ignorados»: los archivos ignorados se guardan con un índice temporal en un commit bajo `refs/freekraken/parked-ignored/<rama>`, y deshacer los escribe de nuevo en la carpeta sin pasar por el índice (rehacer los vuelve a guardar).

**Pendiente (agentes):** fusionar sin worktree no corre los hooks de commit ni de merge (no hay árbol de trabajo donde correrlos); deshacer un merge deja los archivos de la base como cambios, igual que el resto del diario. No se probó todavía en una ventana real con un agente de verdad: los tests de UI corren sin PTY (la detección de procesos sí se prueba con procesos reales, también la de una terminal externa por su carpeta).

**Hecho (Jujutsu, 2026-12-07):** crates `jj_cli` y `jj_view` (diseño en §4.7). Al abrir un repo colocado se ofrece la vista jj, que reemplaza el centro de la pestaña y se alterna con la vista Git desde la barra o la paleta. Muestra el grafo de changes (change id, descripción, autor, bookmarks locales y remotos, tags, conflictos, changes vacíos, divergentes e inmutables, y el working copy commit), el operation log y el diff de un change. Mutaciones: nuevo change (sobre uno o varios padres), describir, editar, squash en el padre o en un destino (combinando descripciones), split por archivos, rebase de un change o de sus descendientes, abandonar, crear, mover, borrar y seguir bookmarks, fetch y push (de todo o de un bookmark), deshacer y rehacer integrados con los de la app, y restaurar o revertir una operación. Tests de parseo sin `jj`, de la vista con un backend falso, de la detección y la alternancia en el workspace, y con repos jj reales creados en el test (se saltan si no hay `jj` 0.36 o posterior).

**Hecho (Jujutsu, segunda tanda, 2026-12-07):** la CI instala `jj` 0.48 (acción `.github/actions/jj`, Linux y Windows) y pone `FREEKRAKEN_JJ_REQUIRED=1`: ahí los tests con `jj` real fallan en vez de saltarse. Split por líneas: en un change de un solo padre, cada archivo modificado o nuevo se despliega en bloques y líneas que se eligen una a una; lo elegido pasa a un change nuevo debajo (se escribe en un workspace jj temporal con sparse vacío, que se olvida al terminar). Conflictos: el detalle de un change en conflicto lista los archivos (`jj resolve --list`), muestra cada uno con sus marcadores (`jj file show`) y lo resuelve quedándose con un lado (`jj resolve --tool=:ours|:theirs`), con deshacer. Merges: el detalle elige entre el diff combinado de jj (`jj diff --git`, que se ve como texto) y el diff contra cada padre. «Inicializar Jujutsu en este repo» en la paleta (`jj git init --colocate`). Un repo jj no colocado se detecta al abrirlo y se ofrece colocarlo (`jj git colocation enable`). Los cambios de ajustes del diff llegan a la vista jj abierta, y los de su diff a las demás vistas.

Los tests con `jj` 0.48 real pasan también en local; destaparon una plantilla de la lista de archivos que no era válida (`source()` en vez de `source.path()`) y que el split parcial dejaba conflictos al mover el change (ahora recupera su árbol con `jj restore`, como `jj split`).

**Hecho (Jujutsu, tercera tanda, 2026-12-07):** el split por bloques y líneas cubre también renombrados (las líneas elegidas se llevan el renombrado consigo, o se separa solo el renombrado; si gix no empareja el renombrado que marca jj, el lado viejo se lee del origen en el padre), borrados (quitar algunas líneas, o todas, que es borrar el archivo en la primera parte) y copias; los binarios y los archivos demasiado grandes se despliegan con un botón explícito «Separar el archivo entero». El split por archivos enteros de un renombrado incluye su origen. Conflictos a tres vías: un archivo en conflicto se abre en la herramienta de conflictos de la app (la misma de Git, sin los botones propios del índice) con la base y cada lado de cada bloque, elección por bloque o por línea y el resultado editable; jj lo da con `ui.conflict-marker-style=git` (estilo diff3; con más de dos lados, su estilo propio, que se edita a mano). Guardar escribe la resolución en ese change aunque no sea el working copy: un workspace temporal con sparse vacío sobre el change, `jj restore --from <temporal> --into <change>` (jj rebasa los descendientes) y se olvida el workspace; queda en el operation log. Quedarse con un lado entero sigue usando `jj resolve`. Tests con jj real (resolver la fusión con un hijo encima y el working copy) y de la vista con un backend falso. Los tests con jj 0.48 real pasan en local; destaparon que el change temporal, rebasado sobre el change ya resuelto, queda con un conflicto en vez de vacío (ahora se abandona siempre).

**Hecho (Jujutsu, quinta tanda, 2026-12-08):** la herramienta de conflictos entiende las marcas propias de jj (`%%%%%%%` con su diff desde la base, `+++++++` y `-------` con lados y bases enteros, también con marcas más largas de siete caracteres): con más de dos lados muestra cada lado en su columna, con un botón por lado, «Todos» y «Ninguno», y un bloque sin decidir se vuelve a escribir tal cual lo dio jj. Cada archivo en conflicto tiene además «Elegir archivo…», que resuelve con un archivo del disco (pensado para binarios) por el mismo camino que el guardado a tres vías.

**Pendiente (Jujutsu):** el binario de jj 0.48 que usaban los tests ya no estaba en el equipo durante esta tanda, así que el análisis de las marcas de más de dos lados se prueba con textos fijos escritos según el formato documentado de jj, no con la salida de un jj real (los tests con jj real se saltan sin `FREEKRAKEN_JJ`).

#### Plugins (propuesta aprobada el 2026-12-07)

**Distribución (igual que Pairee):**
- Rama huérfana `plugin-registry` como almacén: `registry/index.toml` y `registry/blocklist.toml`, cada uno con su `.minisig`, y una carpeta por plugin en `registry/plugins/<inicial>/<autor>/<nombre>/` con `manifest.toml` (y su `.minisig`), código, `sha256.sum`, `LICENSE`, icono, capturas, ayuda y traducciones en español e inglés.
- La firma la hace un flujo de CI en esa rama con la clave de release (la misma de minisign que ya usa el actualizador). El comentario de confianza lleva un número de serie y una fecha: la app rechaza índices con un serial anterior al visto (repetición) o más viejos que `registry_max_age_days` (congelados).
- Solo entra lo revisado por PR. La lista de bloqueo permite retirar un plugin o una versión; la app la consulta al arrancar y desactiva lo bloqueado.
- Rama `plugin-template` con el esqueleto de un plugin, y comandos de desarrollo (`freekraken plugin new | check | pack`) que validan el manifiesto, los permisos y las traducciones antes del PR.

**Ejecución:** Lua 5.4 con `mlua` (MIT), como en Pairee, para reutilizar la experiencia y las herramientas. Alternativa considerada: WebAssembly con `wasmtime` (aislamiento más fuerte y cualquier lenguaje, pero más pesado y con una API de UI más costosa); queda como opción si Lua se queda corto.
- **Sandbox por defecto:** sin `io`, `os` ni red; la API solo da lo que el manifiesto declara en `permissions` (`repo:read`, `repo:write` vía las operaciones de la app con su deshacer, `net:<host>`, `fs:<ruta del repo>`). La instalación muestra los permisos y pide confirmación. Modo de confianza opcional por plugin y un modo seguro global que lo prohíbe.
- **Puntos de extensión:** comandos en la paleta y en los menús contextuales (commit, rama, archivo); hooks de ciclo de vida (repo abierto, antes y después de commit, fetch, push, cambio de rama); proveedores del mensaje de commit; columnas del grafo; acciones sobre el diff; paneles declarativos sencillos (listas, formularios, texto) que la app dibuja con sus propios componentes, sin acceso directo a GPUI.
- **Hilos:** cada plugin corre en su propio hilo con una cola de mensajes hacia la UI y límites de tiempo y memoria; un plugin que falla o se pasa del límite se desactiva con un aviso, sin tirar la app.
- **Ajustes, ayuda e i18n** declarados en el manifiesto, como en Pairee: formulario en el gestor de plugins, ayuda integrada y textos con la misma resolución de idioma que la app.

**Hecho (2026-12-07, plugins):** crate `plugins` sin GPUI: manifiesto validado, permisos (`repo:read`, `repo:write`, `net:<host>`, `fs:<ruta>`), modo de confianza por plugin (para `freekraken.process.run` con los programas declarados) y modo seguro global; runtime Lua 5.4 (`mlua`, vendorizado) sin `io`, `os`, `debug`, `load` ni `string.dump`, con `require` limitado a la carpeta del plugin, límite de memoria y de tiempo por llamada que `pcall` no evita (la espera de red y de programas no cuenta); un hilo por plugin con cola acotada, y un plugin que falla queda desactivado con aviso. Registro: cliente que verifica con la clave de las releases (reutiliza la verificación del actualizador) `index.toml` y `blocklist.toml` con serial y fecha, rechaza índices repetidos, viejos o alterados, firma y `[files]` de cada manifiesto al instalar y al arrancar, lista de bloqueo aplicada al arrancar (también la guardada, sin conexión). Gestor en la app (paleta → «Plugins…»): instalados y disponibles con búsqueda, detalle, permisos, instalar y actualizar confirmando los permisos nuevos, activar, desactivar, aceptar permisos, modo de confianza, ajustes declarados, ayuda, desinstalar, modo seguro, modo desarrollador e instalar desde carpeta. Puntos de extensión: comandos en la paleta y en los menús de commit, rama y archivo; hooks `repo_opened`, `before_commit` (con veto), `after_commit`, `fetch` (también tras pull), `push` y `branch_changed`; proveedor del mensaje de commit; columnas del grafo; acciones de diff; paneles declarativos (texto, listas, formularios y botones) en un diálogo. Operaciones pedidas por plugins pasan por `Repository::run` y se deshacen como las demás. `freekraken plugin new | check | pack`; plantilla en `crates/plugins/template` y en la rama `plugin-template`; rama `plugin-registry` con su estructura, `scripts/sign_registry.py`, workflows de comprobación y firma (semanal para que el índice no caduque) y el plugin de ejemplo `conventional-commits` (también en `examples/plugins`, con tests). Guía: `docs/PLUGINS.md`.

**Hecho (plugins, segunda tanda, 2026-12-07):** el gestor muestra el icono en la lista y el icono y las capturas en el detalle (de la carpeta del plugin si está instalado; si no, se descargan del registro y cada imagen se comprueba con el SHA-256 de su manifiesto firmado). Las acciones de diff aparecen también en la barra de la vista de diff. Los proveedores del mensaje de commit tienen botón en la caja de commit. Los paneles se pueden acoplar en la columna derecha desde su diálogo. Las columnas se calculan para todos los commits cargados, por lotes de 300 en segundo plano y con caché por commit que se invalida al cambiar los plugins. Preferencias → Plugins: activar, modo seguro, modo desarrollador, otro registro, antigüedad máxima del índice y límites de tiempo y memoria (cambiar un límite recarga los plugins). Al arrancar, los plugins se cargan y verifican en un hilo de fondo.

**Hecho (plugins, cuarta tanda, 2026-12-07):** recargar los plugins tras cambiar sus ajustes globales (activar, modo seguro, límites, idioma) ya no bloquea la interfaz: `PluginManager::rescan` prepara la recarga, `Rescan::run` lee los manifiestos y comprueba firmas y hashes en un hilo de fondo, y `apply_rescan` arranca los hilos con el estado de ese momento (permisos, activado, fallos y lista de bloqueo que cambiaran mientras tanto). Si entretanto se instaló o desinstaló un plugin, la lectura se descarta y se repite; si los ajustes cambiaron otra vez, se recarga de nuevo al terminar.

Las ramas `plugin-template` y `plugin-registry` se publicaron el 2026-12-07 y la CI firmó el registro con la clave real; el índice, la lista de bloqueo y el manifiesto de `conventional-commits` se verifican con la clave de la app. **Pendiente (plugins):** instalar el plugin de ejemplo desde el registro publicado en una app real (la aceptación «verificado al instalarlo» solo se ha probado de punta a punta con una clave de usar y tirar).

**Hecho (plugins, quinta tanda, 2026-12-08):** tests de la integración con GPUI. Los hilos de los plugins no pueden despertar tareas de GPUI en un test; con `RuntimeConfig::synchronous` (que activa `Services::synchronous_plugins`, encendido en `Services::for_tests`) quien llama espera a que el hilo termine la carga o la llamada, de modo que la respuesta ya está cuando se espera, y los avisos del plugin se reenvían desde el hilo que llama. La máquina Lua sigue en su hilo (no se puede mover entre hilos). Los tests (`crates/workspace/src/plugins_tests.rs`) cargan `conventional-commits` en una ventana: entradas de la paleta, el proveedor del mensaje de commit, el veto de `before_commit` y un plugin que falla y queda desactivado.

---

## 13. Riesgos y mitigaciones

| Riesgo | Impacto | Mitigación |
|---|---|---|
| GPUI cambia de API o de forma de distribución | Alto | Aislar GPUI en `ui`/`*_view`/`workspace`; fijar la versión de gpui-kit; migrar al GPUI standalone cuando gpui-kit lo adopte |
| gix incompleto en escritura y red | Medio | Escritura siempre vía git CLI; gix solo en lecturas, con fallback a CLI |
| Contaminación de licencias GPL (crates de Zed) | Alto | `cargo-deny` con lista de licencias permitidas; no depender de `zed` directamente |
| Rendimiento del grafo en repos gigantes | Medio | Layout incremental por páginas, `uniform_list` y benchmarks nocturnos con umbral |
| Drivers Vulkan en Linux (wgpu) | Medio | Documentar requisitos, detectar el fallo y mostrar un mensaje claro |
| APIs de hosting distintas y sin crate (Bitbucket) | Medio | Trait `HostingProvider` mínimo y cliente propio pequeño; tests con `wiremock` |
| OAuth requiere registrar apps por proveedor | Bajo | Device flow con client IDs propios del proyecto, PAT como alternativa siempre disponible |
| Crates de IA pre-1.0 | Bajo | Feature-gated tras un trait; desactivado por defecto |
| Alcance enorme | Alto | Fases con criterios de aceptación; cada fase es usable por sí sola |

---

## 14. Decisiones

1. ~~**Licencia del proyecto**~~: resuelto, MIT OR Apache-2.0 (`LICENSE-MIT`, `LICENSE-APACHE`).
2. ~~**Endpoint de telemetría y crashes**~~: resuelto, Atalaya (`atalaya.fitty.ar`), propio del proyecto.
3. **Registro de OAuth apps** (GitHub, GitLab, Bitbucket, Azure): ¿a nombre de quién? Pendiente. Mientras tanto, el flujo de dispositivo funciona si se configura `[hosting] github_client_id` / `gitlab_client_id`, y el token personal sirve siempre.
4. ~~**Repositorio remoto**~~: resuelto, público en GitHub (`FittyAr/FreeKraken`).
5. ~~**Alcance de la Fase 1**~~: resuelto. El código se mantiene para las tres plataformas, pero hasta la 1.0 solo se compilan, prueban en CI y publican builds para Linux y Windows; macOS vuelve con la 1.0 (ver `docs/RELEASE.md`).
6. ~~**Sistema de ejecución de plugins**~~: resuelto, Lua 5.4 con `mlua`, como Pairee (ver Fase 6).
