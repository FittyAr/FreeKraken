# FreeKraken — guía para agentes

Cliente Git de escritorio en Rust + GPUI (vía `gpui-kit`). Leer `docs/PLAN.md` antes de cambios de arquitectura.

## Reglas del proyecto

- **No nombrar en ningún documento, comentario, commit ni texto de UI a las aplicaciones comerciales en las que se inspira el proyecto.** Describir cada función por sí misma.
- Idioma: documentación, comentarios y textos de UI en español. Los identificadores de código en inglés.
- No reinventar la rueda: para lo transversal (ORM, logs, telemetría, tests, i18n, fuzzy, empaquetado) usar una librería madura.
- Toda cadena visible va por `freekraken_i18n::t` / `t_with`, con la clave en `locales/es.yml` **y** `locales/en.yml` (un test verifica que coincidan).
- Telemetría y reportes de errores son opt-in. Nunca enviar rutas, URLs, ramas ni contenido.
- Las mutaciones Git pasan por el binario `git`; las lecturas rápidas, por `gix` (desde la Fase 1).
- Solo `app`, `workspace`, `ui`, `*_view` y `repo_state` dependen de GPUI. El resto se testea sin UI.
- Prohibidas las dependencias GPL/AGPL (lo verifica `cargo deny`). No depender de crates de Zed salvo GPUI.

## Comandos

- Compilar y ejecutar: `cargo run` (portable: `cargo run -- --data-dir ./.freekraken-dev`).
- Tests: `cargo nextest run --workspace`.
- Antes de terminar un cambio: `cargo fmt --all`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo nextest run --workspace`, `cargo deny check`, `cargo machete`, `typos`.
- Snapshots de `insta`: revisar el `.snap.new` antes de aceptarlo.
- Tras cambiar dependencias, regenerar la lista de librerías de «Acerca de»: `UPDATE_THIRD_PARTY=1 cargo nextest run -p freekraken-workspace third_party` (un test falla si está desactualizada).

## Notas de GPUI / gpui-kit 0.12

- En crates que usan macros de GPUI: `extern crate gpui_kit as gpui;` en la raíz.
- `KeyBinding::new` no acepta `secondary-`: usar la macro `primary!` de `workspace::actions`.
- Ventana: `window_decorations: Some(WindowDecorations::Client)` y, en Linux, `window_background: Transparent` (la franja de sombra se vería negra). `gpui::open_window` ya envuelve la vista en `Root`, que pone `window_border()`: no añadir otro.
- Iconos: añadir el nombre Lucide a `icon_assets!` en `crates/ui/src/assets.rs`.
- Tests con `#[gpui::test]`: ningún hilo externo puede despertar tareas GPUI (el planificador de test aborta). Por eso `Services::for_tests` pone `watch_files: false`.
- Fuentes: no usar `"monospace"`; usar `cx.theme().mono_font_family`.
- Notificaciones (`window.push_notification`) requieren la raíz de gpui-kit; usar `view::notify_error`, que la comprueba.
