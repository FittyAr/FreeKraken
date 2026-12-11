# FreeKraken — Plan maestro

> Arquitectura y decisiones del proyecto, tal como están en el código (versión 0.5, 2026-12-11).
> Documentos relacionados: [FEATURES.md](FEATURES.md) (catálogo de funciones) · [UI.md](UI.md) (interfaz) · [RELEASE.md](RELEASE.md) (publicar versiones) · [PLUGINS.md](PLUGINS.md) · [TELEMETRIA.md](TELEMETRIA.md) · [HOSTING-E2E.md](HOSTING-E2E.md) (pruebas con cuentas reales)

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

## 2. Requisitos para compilar

- `rustup`: la toolchain la fija `rust-toolchain.toml`.
- Linux: `clang`, `pkg-config` y las cabeceras de fontconfig, Wayland, libxkbcommon, X11/XCB, OpenSSL y zstd, más un driver de Vulkan para ejecutar. Los paquetes de Ubuntu están en `.github/actions/linux-deps/action.yml`; en Arch: `base-devel clang fontconfig wayland libxkbcommon libx11 vulkan-icd-loader openssl zstd`.
- Windows: las Build Tools de Visual Studio con el SDK de Windows.
- Para AVIF en el diff de imágenes (feature opcional `avif`): `libdav1d` y `pkg-config`.
- En ejecución: `git` ≥ 2.45; `git-lfs` y `jj` ≥ 0.36, opcionales.
- Herramientas: `cargo-nextest`, `cargo-deny`, `cargo-machete`, `cargo-llvm-cov` y `typos`. `diesel_cli` solo para crear migraciones.

---

## 3. Stack tecnológico

Las versiones están en `[workspace.dependencies]` de `Cargo.toml`.

| Área | Elección | Notas |
|---|---|---|
| UI | GPUI vía `gpui-kit` | Fija una versión de GPUI compatible con sus componentes (listas virtuales, diff, editor, menús, paleta, AccessKit). Apache-2.0 |
| Git, lecturas | `gix` (gitoxide) | Refs, historial, estado, diffs, blobs, blame. Rust puro y cancelable |
| Git, escrituras y red | binario `git` | Respeta hooks, firmas, credential helpers, `includeIf` y LFS |
| Jujutsu | binario `jj` | §4.7 |
| Diff | `imara-diff` | Hunks y diferencias dentro de la línea |
| Resaltado | tree-sitter vía `gpui-kit` | |
| ORM y base de datos | Diesel con SQLite incluido | Síncrono, consultas comprobadas al compilar, migraciones dentro del binario |
| Configuración | `serde`, `figment2`, `toml_edit`, `schemars`, `directories` | `toml_edit` conserva los comentarios del usuario |
| Logs | `tracing`, `tracing-subscriber`, `tracing-appender` | Archivo diario; el nivel se cambia sin reiniciar |
| Telemetría y fallos | `opentelemetry` (OTLP) y `sentry` | Ambos opt-in; ver [TELEMETRIA.md](TELEMETRIA.md) |
| Errores | `thiserror` en las librerías, `anyhow` en la app | |
| HTTP | `ureq` con rustls | Síncrono, en hilos de fondo: no hace falta un runtime asíncrono aparte. El proxy lo pone el crate `net` |
| Proveedores y OAuth | clientes propios pequeños sobre `ureq` | Un solo trait para todos (crate `hosting`) |
| Credenciales | `keyring` | Secret Service, Keychain y Credential Manager |
| Proxy del sistema | `proxyres` | Incluye PAC y WPAD |
| Archivos | `notify-debouncer-full`, `trash` | Vigilancia y papelera |
| Búsqueda difusa | `nucleo-matcher` | |
| Idiomas | `rust-i18n`, `sys-locale` | Español e inglés |
| Fechas | `jiff` | |
| Corrector | `spellbook` | Diccionarios Hunspell |
| Terminal integrada | `alacritty_terminal` | El dibujo es propio |
| Imágenes | `image`, `resvg` | |
| Plugins | `mlua` con Lua 5.4 incluida | |
| IA | cliente propio sobre `ureq` | API de mensajes de Anthropic o cualquier servidor compatible con la API de chat de OpenAI, también local |
| Avisos del sistema | `notify-rust`, `tauri-winrt-notification` | |
| Instancia única | `interprocess` | Socket local |
| Actualización | `minisign-verify`, `self-replace`, `semver` | Crate `updater`; instaladores en [RELEASE.md](RELEASE.md) |

**Tests y calidad:** `cargo-nextest`, `insta` (snapshots), `proptest` (invariantes del grafo y de los parches), `rstest`, `tempfile`, `#[gpui::test]`, `cargo-llvm-cov`, `cargo-deny` (bloquea GPL y AGPL), `cargo-machete`, `typos` y `clippy` pedantic.

---

## 4. Arquitectura

### 4.1 Workspace de cargo

| Crate | Qué contiene |
|---|---|
| `app` | Ejecutable: línea de órdenes, instancia única, logs, telemetría, actualización |
| `workspace` | Vista raíz: pestañas, paneles, paleta, atajos, diálogos, preferencias y PRs |
| `ui` | Capa de diseño sobre `gpui-kit`: temas, iconos, componentes compartidos |
| `graph_view`, `diff_view`, `history_view`, `editor_view`, `terminal_view`, `jj_view` | Vistas |
| `repo_state` | Entidad `Repository`: foto del repo, vigilancia, operaciones y deshacer |
| `graph` | Reparto de carriles del grafo |
| `git` | Tipos de dominio, trait `RepoReader`, errores, hunks y parches parciales |
| `git_gix` | `RepoReader` con gitoxide |
| `git_cli` | Ejecutor de `git`: operaciones, progreso, entorno, firma, credenciales |
| `jj_cli` | Jujutsu por el binario `jj` |
| `askpass` | Preguntas de credenciales, llavero y credential helper |
| `hosting` | Trait `HostingProvider`, proveedores, gestores de tareas y OAuth |
| `net` | Cliente HTTP común con el proxy de las preferencias |
| `ai` | Peticiones a la IA y redacción de secretos |
| `plugins` | Registro, permisos y ejecución de plugins Lua |
| `launcher` | Editores, terminales y herramientas externas; enlaces `freekraken://` |
| `db`, `settings`, `telemetry`, `i18n` | Base de datos, preferencias, observabilidad e idiomas |
| `avatars`, `complete`, `fuzzy`, `spell`, `updater` | Avatares, autocompletado, búsqueda difusa, corrector y actualizador |
| `test_support` | Repos y remotos de prueba |

Solo `app`, `workspace`, `ui`, `*_view` y `repo_state` dependen de GPUI; el resto se prueba sin interfaz. Así, un cambio de versión o de distribución de GPUI queda acotado a esos crates.

### 4.2 Git: lecturas y mutaciones

Las lecturas van por el trait `RepoReader` (`git`, implementado con gix en `git_gix`) y todo lo demás por `GitCli` (`git_cli`), que ejecuta el binario `git`.

| Operación | Cómo |
|---|---|
| Refs, historial, estado, diffs, blobs, blame, submódulos | gix |
| Stage parcial (hunk o línea) | parche propio y `git apply --cached` |
| Commit, amend, merge, rebase, cherry-pick, revert, reset, checkout, stash, worktrees, LFS, sparse checkout | `git` |
| Rebase interactivo, reordenar, squash | `git rebase -i` con la lista ya escrita en lugar del editor |
| Predicción de conflictos | `git merge-tree --write-tree` |
| Fetch, pull, push y clonado | `git` con `--progress`; el porcentaje pondera cada etapa |

**Entorno de cada invocación:** `GIT_TERMINAL_PROMPT=0` y `GIT_ASKPASS`/`SSH_ASKPASS` apuntando al propio ejecutable, que pregunta a la app por TCP de loopback con un token aleatorio por ejecución de la app. La app responde con el llavero, con la cuenta del proveedor o con un diálogo; las operaciones en segundo plano no abren diálogos. La configuración adicional (credential helper, proxy) se pasa por variables `GIT_CONFIG_*`, para que la hereden los filtros y LFS.

En cada repo corre una sola operación a la vez; las lecturas van en paralelo y se cancelan al cambiar de selección.

### 4.3 Modelo de refresco

- Se vigilan la carpeta `.git` y el árbol de trabajo, con 150 ms de espera. Un cambio en los archivos recalcula el estado; uno en las refs, HEAD o el índice, todo. Donde no hay avisos fiables del sistema (WSL), se consulta cada 4 segundos.
- Refresco completo al volver a la ventana y tras cada operación propia.
- Fetch automático cada 5 minutos por defecto (0 a 240), con poda de las remotas borradas.
- PRs, issues y avisos, según `[hosting] refresh_minutes`.
- Opcional: tras un fetch, borrar las ramas locales fusionadas cuya remota desapareció. No toca las protegidas.

### 4.4 Estado y flujo de datos

- `Workspace` tiene una lista de pestañas; cada una, un `Entity<Repository>` con una foto inmutable (`Arc<RepoSnapshot>`: refs, estado, commits, carriles y operación a medias).
- Las vistas observan el `Repository`. El cálculo del grafo, los diffs y el resaltado van en hilos de fondo.
- Cada comando es una acción de GPUI, compartida por paleta, menús y atajos. El usuario cambia los atajos en `keymap.toml`.
- El grafo carga los commits por tandas y pinta solo las filas visibles.

### 4.5 Deshacer y rehacer

`repo_state` lleva un diario en memoria por repo abierto. Antes y después de cada operación que mueve refs se guarda una foto de HEAD y de las ramas y tags locales, y deshacer vuelve a la foto anterior. Lo que no mueve refs guarda lo necesario para recuperarlo (rama remota borrada, worktree quitado, cambios descartados). Mover la rama actual no toca el índice ni los archivos: deshacer un commit deja sus cambios preparados. El diario no sobrevive al cierre de la app; para eso están el reflog de git y el registro de auditoría.

### 4.6 Errores

`GitError` distingue los casos de lectura (no es un repo, `safe.directory`, cancelado, demasiado grande, git no encontrado) y, para los comandos, conserva el subcomando, el código y el stderr. Lo que pide una acción concreta se reconoce después a partir del stderr (push rechazado, certificado, clave de host, `index.lock`, secretos bloqueados por el proveedor), y `workspace` ofrece el paso siguiente en el propio aviso.

### 4.7 Backend Jujutsu

jj es un backend alternativo que no toca el camino Git: no hay un trait común con `RepoReader`, sino un `trait JjBackend` propio (en `jj_cli`) y una vista aparte (`jj_view`) que la pestaña alterna con la vista Git del mismo repo.

- **Solo repos colocados** (`.jj` junto a `.git`, con la raíz de jj igual al árbol de trabajo de Git). Se detectan al abrir el repo mirando el disco, sin ejecutar `jj`, y se ofrece la vista.
- **Todo por el binario `jj`**, lecturas incluidas: jj-lib es Apache-2.0, pero su formato interno cambia entre versiones y el binario ya resuelve snapshots del working copy, operaciones concurrentes y exportación a Git. Versión mínima 0.36; `$FREEKRAKEN_JJ` permite elegir otro binario.
- **Lectura con plantillas propias** (`jj log -T`, `jj operation log -T`, `jj bookmark list -T`) que emiten un objeto JSON por línea con `escape_json()`, así el parseo no depende del formato visible ni del idioma; los campos desconocidos se ignoran.
- **Cada invocación** lleva `--no-pager --color=never` y fija `ui.editor`, `ui.diff-editor` y `ui.merge-editor` a un comando inexistente, para que nada interactivo quede esperando; el push añade `git.confirm-before-push=never` (la app confirma antes). Se hereda el entorno de `git` de la app y `GIT_TERMINAL_PROMPT=0`.
- **Diffs** con el lector `gix` del repo: los commits de jj son commits de Git en el repo colocado, así que la vista de diff se reutiliza tal cual (contra el primer padre).
- **Deshacer:** con la vista jj a la vista, Deshacer y Rehacer de la app llaman a `jj undo` y `jj redo`, y el operation log permite restaurar o revertir cualquier operación. El diario de §4.5 no interviene. Tras cada operación de jj se recarga el `Repository`, porque jj exporta sus cambios a las refs de Git.
- **Una operación a la vez** por vista; mientras corre, los botones de mutación se desactivan.

---

## 5. Persistencia (SQLite + Diesel)

`freekraken.db`, en el directorio de datos del perfil. Las migraciones van dentro del binario y se aplican al arrancar, con una copia de seguridad antes.

| Tabla | Contenido |
|---|---|
| `repositories`, `repository_groups` | Repos conocidos (ruta, alias, color, último uso) y sus grupos |
| `session_tabs` | Pestañas abiertas |
| `repo_settings` | Estado por repo: columnas del grafo, gestor de tareas enlazado, modo de fork, URL del remoto |
| `app_state` | Valores sueltos de la app |
| `accounts`, `repository_accounts` | Cuentas de los proveedores y su asignación a repos. Los tokens van en el llavero, nunca aquí |
| `hosting_cache` | PRs, issues y datos de los proveedores para usar sin conexión |
| `launchpad_items`, `launchpad_views` | Elementos fijados o pospuestos y vistas guardadas |
| `activity_log` | Operaciones con su salida y duración (30 días) |
| `audit_log` | Operaciones con comando, código de salida y refs antes y después (180 días). Solo admite altas: lo garantizan unos triggers |
| `telemetry_queue` | Datos de uso pendientes de enviar, visibles en Preferencias |
| `ai_usage` | Consumo local de IA por proveedor y modelo, sin contenido |

Cada perfil tiene su propio directorio, con su base de datos, sus preferencias y sus cuentas.

---

## 6. Configuración

- En el directorio de configuración del perfil: `settings.toml` (preferencias), `keymap.toml` (atajos) y `themes/*.json` (temas propios). Los tres se recargan al guardarlos.
- Precedencia: valores por defecto, `settings.toml` y variables `FREEKRAKEN_SECCION__CAMPO`.
- Lo que ya tiene sitio en git se guarda en git y no en la app: identidad, firma, rama inicial, gitflow, clave SSH, herramientas de diff y merge.
- `--data-dir` pone todo en una carpeta (modo portable) y `--profile` elige el perfil.

---

## 7. Observabilidad

| Señal | Dónde | Por defecto |
|---|---|---|
| Logs técnicos | Archivo diario en `logs/` (7 días) | Nivel `info` |
| Panel de actividad | Tabla `activity_log` | Activo |
| Auditoría | Tabla `audit_log`; se exporta a JSONL | Activa, solo local |
| Datos de uso | Cola local y envío por OTLP | **Desactivado** |
| Informes de fallos | `sentry`, reconstruidos con una lista blanca | **Desactivado** |
| Paquete de soporte | `.zip` con versiones, preferencias y logs sin datos personales; no se envía | A petición |

---

## 8. Seguridad

- Tokens, contraseñas, passphrases y claves de IA van solo en el llavero del sistema.
- Antes de aceptar una clave de host SSH o un certificado no verificado se muestra la huella, y se puede aceptar para la sesión o para siempre.
- La IA está apagada hasta aceptar un aviso que dice qué se envía y a quién. El contenido de `.env`, claves y certificados no se envía nunca, y los tokens que aparezcan en un diff se tapan.
- Antes del commit se avisa si se añade un token, una clave privada o un archivo `.env`. Se mira en el equipo y no bloquea.
- Las ramas protegidas en las preferencias piden confirmación antes de un force push o de borrarlas.
- Los plugins corren sin acceso a archivos, red ni programas salvo los permisos que declaran.
- Las releases van firmadas con minisign y el actualizador comprueba la firma. Los ejecutables de Windows no llevan Authenticode.

---

## 9. Estrategia de testing

| Nivel | Qué cubre |
|---|---|
| Unitario | Parsers, parches parciales, nombres de rama, URLs, lista del rebase, redacción de secretos |
| Grafo | Reparto de carriles con `proptest` y snapshots en ASCII |
| Integración con Git | Operaciones reales sobre repos temporales con fechas y autores fijos; remotos HTTP, HTTPS y SSH que corren en la máquina |
| Proveedores | Servidor HTTP simulado con las respuestas documentadas; las cuentas reales, aparte ([HOSTING-E2E.md](HOSTING-E2E.md)) |
| Base de datos | Migraciones y consultas en memoria |
| Interfaz | `#[gpui::test]`: acciones, atajos, plugins, accesibilidad y arrastrar y soltar con el gesto completo |
| Rendimiento | A mano: `scripts/bench-graph.sh` (carga) y `scripts/bench-frames.sh` (fotogramas por segundo en pantalla) |

---

## 10. CI y distribución

- **CI** (`ci.yml`): formato, `clippy`, tests en Linux y Windows, `cargo deny`, `cargo machete`, `typos`, cobertura y `shellcheck`. Los flujos `e2e.yml` y `hosting-e2e.yml` usan cuentas reales y se lanzan a mano o cada lunes.
- **Releases** (`release.yml`): las dispara un tag. Publica paquetes para Linux y Windows, un instalador de Windows, firmas y `SHA256SUMS`, después de probar los instaladores. Hay una variante para la tienda de Microsoft sin actualizador propio. Los detalles están en [RELEASE.md](RELEASE.md).
- **Licencia:** MIT OR Apache-2.0. Obliga a excluir crates GPL, entre ellos los de Zed salvo GPUI.

---

## 11. Idiomas y accesibilidad

- Español e inglés, con todas las cadenas en `locales/`. Un test comprueba que los dos archivos tengan las mismas claves.
- AccessKit: funciones, nombres y anuncios del resultado de las operaciones; cada fila del grafo se lee como una frase.
- Todo se alcanza con el teclado. Hay temas de alto contraste, zoom de 80 % a 300 % y opción de reducir las animaciones. El diff marca los cambios con signos, además del color.

---

## 12. Hoja de ruta

Las seis fases del plan original (visor, flujo diario, operaciones avanzadas, proveedores, productividad, y agentes, Jujutsu y plugins) están implementadas. El detalle de cada función está en [FEATURES.md](FEATURES.md) y el de cada cambio, en el historial de git. Hasta la 1.0 se publican versiones 0.x para Linux y Windows.

**Lo que falta para la 1.0:**

- **macOS.** El código se mantiene, pero ni la CI lo compila ni se publica. Falta probar la firma y la notarización con un certificado real y que una actualización conserve la firma.
- **Proveedores con cuentas reales.** Las pruebas están listas, pero faltan cuentas, repos y secretos a nombre del proyecto. Hasta entonces se validan contra un servidor simulado. Ver [HOSTING-E2E.md](HOSTING-E2E.md).
- **Aplicaciones OAuth.** Ver la decisión 3 de §14.
- **Rendimiento en pantalla.** Con linux.git (1,5 millones de commits) el grafo se desplaza a 60 fps en una pantalla virtual de 60 Hz, con GPU y compositor reales (`scripts/bench-frames.sh`). Falta repetirlo en un monitor, sobre todo a más de 60 Hz.

**Descartado:**

- Progreso en la barra de tareas o el dock e icono en la bandeja: GPUI no lo ofrece y las librerías disponibles no cumplen la licencia o piden GTK.
- Responder desde el credential helper a remotos SSH o a certificados de cliente: git no se lo pregunta.
- Etiquetas de PR y pasos de las comprobaciones en Bitbucket donde su API no los tiene.

---

## 13. Riesgos y mitigaciones

| Riesgo | Mitigación |
|---|---|
| GPUI cambia de API o de distribución | Aislado en los crates de §4.1 y con la versión fijada por `gpui-kit` |
| gix no cubre algo de un repo | Las escrituras van siempre por `git` |
| Licencias GPL | `cargo deny` con lista de licencias permitidas |
| Rendimiento con historiales enormes | Carga por tandas, commit-graph y listas virtuales |
| Drivers de Vulkan en Linux | Requisito documentado en §2 |
| APIs de los proveedores distintas entre sí | Trait con rasgos opcionales por servidor; lo que una API no tiene, la interfaz lo explica |

---

## 14. Decisiones

1. **Licencia:** MIT OR Apache-2.0.
2. **Telemetría y fallos:** Atalaya (`atalaya.fitty.ar`), propio del proyecto.
3. **Aplicaciones OAuth** (GitHub, GitLab, Bitbucket, Azure): **abierta**. No hay ninguna registrada a nombre del proyecto. El inicio de sesión en el navegador funciona con la del usuario, configurada en `[hosting]` (`github_client_id`, `gitlab_client_id`, `azure_client_id`, o `bitbucket_client_id` con `bitbucket_client_secret`); el token personal sirve siempre.
4. **Repositorio:** público en GitHub (`FittyAr/FreeKraken`).
5. **Plataformas:** Linux y Windows hasta la 1.0; macOS vuelve con ella.
6. **Plugins:** Lua 5.4 con `mlua`.
