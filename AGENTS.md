# FreeKraken — guía para agentes

Cliente Git de escritorio en Rust + GPUI (vía `gpui-kit`). Este archivo es la **única fuente** de instrucciones para agentes: `CLAUDE.md` solo lo importa. Las reglas nuevas se escriben aquí.

## Reglas del proyecto

- **No nombrar en ningún documento, comentario, commit ni texto de UI a las aplicaciones comerciales en las que se inspira el proyecto.** Describir cada función por sí misma.
- Idioma: respuestas al usuario, commits, documentación, comentarios y textos de UI en español. Los identificadores de código, en inglés.
- No reinventar la rueda: para lo transversal (ORM, logs, telemetría, tests, i18n, fuzzy, empaquetado) usar una librería madura.
- Toda cadena visible va por `freekraken_i18n::t` / `t_with`, con la clave en `locales/es.yml` **y** `locales/en.yml` (un test verifica que coincidan).
- Telemetría y reportes de errores son opt-in. Nunca enviar rutas, URLs, ramas ni contenido.
- Las mutaciones Git pasan por el binario `git` (`git_cli`); las lecturas, por `gix` (`git_gix`).
- Solo `app`, `workspace`, `ui`, `*_view` y `repo_state` dependen de GPUI. El resto se testea sin UI.
- Prohibidas las dependencias GPL/AGPL/LGPL (lo verifica `cargo deny`). No depender de crates de Zed salvo GPUI.

## Qué leer según la tarea

| Tarea | Documento |
|---|---|
| Arquitectura, crates, persistencia, seguridad | `docs/PLAN.md` (obligatorio antes de cambiar la arquitectura) |
| Funciones y sus IDs | `docs/FEATURES.md` |
| Interfaz, atajos, medidas y temas | `docs/UI.md` |
| Plugins y su registro | `docs/PLUGINS.md` |
| Publicar una versión | `docs/RELEASE.md` |
| Pruebas con cuentas reales | `docs/HOSTING-E2E.md` |
| Qué datos se envían | `docs/TELEMETRIA.md` |

Si un cambio deja desactualizado alguno de ellos, se corrige en el mismo commit.

## Comandos

- Compilar y ejecutar: `cargo run` (portable: `cargo run -- --data-dir ./.freekraken-dev`).
- Tests de un crate mientras se trabaja: `cargo nextest run -p freekraken-<crate>`.
- Snapshots de `insta`: revisar el `.snap.new` antes de aceptarlo.
- Tras cambiar dependencias, regenerar la lista de librerías de «Acerca de»: `UPDATE_THIRD_PARTY=1 cargo nextest run -p freekraken-workspace third_party` (un test falla si está desactualizada).

## Al terminar una tarea

Se hace **siempre y sin preguntar**, para que no se llene el disco de desarrollo.

1. **Verificar.** Si cambió código, dependencias o configuración: `cargo fmt --all`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo nextest run --workspace`, `cargo deny check`, `cargo machete` y `typos`. Si solo cambió documentación, basta con revisar enlaces y rutas. Si algo falla, se arregla antes de seguir.
2. **Integrar todo en `main`:** commit, fusión de la rama de la tarea si la hay y `git push origin main`. Sin `--force`; si el remoto avanzó, `git pull --rebase` y repetir la verificación.
3. **Borrar las ramas de la tarea** ya fusionadas, locales y remotas: `git branch -d <rama>` y `git push origin --delete <rama>`.
4. **Quitar los worktrees sin uso:** `git worktree remove <ruta>` y `git worktree prune`.
5. **Borrar las compilaciones:** `cargo clean` en la carpeta principal, y también las carpetas `target` que se hayan creado fuera de ella.
6. **Comprobar** con `git status -sb`, `git branch -a` y `git worktree list` que solo queda lo permanente.

### Lo que nunca se borra en esa limpieza

- Ramas permanentes: `main`, `gh-pages` (la web), `plugin-registry` (la app instalada lee de ella el registro de plugins) y `plugin-template`. Las tres últimas son huérfanas: no se fusionan en `main`.
- El worktree `../FreeKraken-site`, que es el checkout de `gh-pages`.
- Releases y etiquetas publicadas, y la carpeta `.freekraken-dev` (datos locales de desarrollo).
- Trabajo ajeno a la tarea: ramas sin fusionar, worktrees con cambios sin commit o que esté usando otra sesión. Si `git branch -d` o `git worktree remove` se niegan, no se fuerzan: se avisa al usuario.

## Notas de GPUI / gpui-kit 0.12

- En crates que usan macros de GPUI: `extern crate gpui_kit as gpui;` en la raíz.
- `KeyBinding::new` no acepta `secondary-`: usar la macro `primary!` de `workspace::actions`.
- Ventana: `window_decorations: Some(WindowDecorations::Client)` y, en Linux, `window_background: Transparent` (la franja de sombra se vería negra). `gpui::open_window` ya envuelve la vista en `Root`, que pone `window_border()`: no añadir otro.
- Iconos: añadir el nombre Lucide a `icon_assets!` en `crates/ui/src/assets.rs`.
- Tests con `#[gpui::test]`: ningún hilo externo puede despertar tareas GPUI (el planificador de test aborta). Por eso `Services::for_tests` pone `watch_files: false`.
- Fuentes: no usar `"monospace"`; usar `cx.theme().mono_font_family`.
- Notificaciones (`window.push_notification`) requieren la raíz de gpui-kit; usar `view::notify_error`, que la comprueba.
