//! Capa de diseño de FreeKraken.
//!
//! Es el único crate que conoce los detalles de gpui-kit: el resto de la UI
//! usa lo que se reexporta aquí, de modo que cambiar de versión de GPUI quede
//! acotado.

mod a11y;
mod assets;
mod file_picker;
mod minimap;
mod palette;
mod theme;

pub use a11y::ButtonHint;
pub use assets::{AppIcons, FreeKrakenAssets, logo_path};
pub use file_picker::picked;
pub use gpui_kit;
pub use gpui_kit::assets::IconName;
pub use minimap::{
    MINIMAP_WIDTH, MinimapColors, MinimapMark, mark_spans, minimap, minimap_live, row_at,
    viewport_span,
};
pub use palette::{LANE_COUNT, lane_color};
pub use theme::{
    HIGH_CONTRAST_DARK, HIGH_CONTRAST_LIGHT, LIGHT_THEME, apply_appearance, apply_named_theme,
    apply_theme, named_themes, row_height, set_notification_position, toggle_theme,
    watch_user_themes,
};

/// Inicializa gpui-kit. Llamar una vez, antes de abrir ventanas.
pub fn init(cx: &mut gpui_kit::App) {
    gpui_kit::init(cx);
    translate_kit();
    theme::register_builtin_themes(cx);
}

/// gpui-kit trae sus textos internos (diff, conflictos, buscadores, menús de
/// edición) solo en algunos idiomas, sin español. Comparte el idioma activo
/// con la app, así que basta con darle las traducciones de
/// `locales/gpui-kit.yml`: las busca ahí antes que en las suyas.
fn translate_kit() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        gpui_kit::component::_rust_i18n_extend(
            freekraken_i18n::backend(),
            freekraken_i18n::KIT_NAMESPACE,
        );
    });
}

/// Vuelve a poner los placeholders si el idioma cambió desde la última vez
/// (`seen`). Los campos guardan el texto al crearse: así siguen el idioma
/// cuando se cambia en caliente.
pub fn sync_placeholders(
    seen: &mut String,
    inputs: &[(
        &gpui_kit::Entity<gpui_kit::component::input::InputState>,
        &str,
    )],
    window: &mut gpui_kit::Window,
    cx: &mut gpui_kit::App,
) {
    let locale = freekraken_i18n::locale();
    if *seen == locale {
        return;
    }
    for (input, key) in inputs {
        let text = freekraken_i18n::t(key);
        input.update(cx, |input, cx| input.set_placeholder(text, window, cx));
    }
    *seen = locale;
}

#[cfg(test)]
mod tests {
    use freekraken_i18n::{KIT_NAMESPACE, backend};
    use gpui_kit::component::{_rust_i18n_backend as kit_backend, _rust_i18n_try_translate};

    /// Cada texto de gpui-kit tiene traducción al español, y no sobran claves
    /// que gpui-kit ya no usa. Si una versión nueva añade textos, este test lo
    /// avisa.
    #[test]
    fn every_kit_text_has_a_spanish_translation() {
        let kit: Vec<String> = kit_backend()
            .messages_for_locale("en")
            .unwrap_or_default()
            .into_iter()
            .map(|(key, _)| key.into_owned())
            .collect();
        assert!(kit.len() > 100, "gpui-kit trae {} textos", kit.len());
        let missing: Vec<&String> = kit
            .iter()
            .filter(|key| {
                backend()
                    .translate("es", &format!("{KIT_NAMESPACE}.{key}"))
                    .is_none()
            })
            .collect();
        assert!(missing.is_empty(), "faltan en gpui-kit.yml: {missing:?}");

        let prefix = format!("{KIT_NAMESPACE}.");
        let extra: Vec<String> = backend()
            .messages_for_locale("es")
            .unwrap_or_default()
            .into_iter()
            .filter_map(|(key, _)| key.strip_prefix(&prefix).map(str::to_owned))
            .filter(|key| !kit.contains(key))
            .collect();
        assert!(extra.is_empty(), "sobran en gpui-kit.yml: {extra:?}");
    }

    #[test]
    fn kit_texts_follow_the_app_language() {
        super::translate_kit();
        let text = |locale| _rust_i18n_try_translate(locale, "Diff.UnchangedLines").unwrap();
        assert_eq!(text("es"), "Líneas sin cambios: %{count}");
        assert_eq!(text("en"), "%{count} unchanged lines");
    }
}
