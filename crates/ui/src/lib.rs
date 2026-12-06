//! Capa de diseño de FreeKraken.
//!
//! Es el único crate que conoce los detalles de gpui-kit: el resto de la UI
//! usa lo que se reexporta aquí, de modo que cambiar de versión de GPUI quede
//! acotado.

mod a11y;
mod assets;
mod palette;
mod theme;

pub use a11y::ButtonHint;
pub use assets::{AppIcons, FreeKrakenAssets};
pub use gpui_kit;
pub use gpui_kit::assets::IconName;
pub use palette::{LANE_COUNT, lane_color};
pub use theme::{
    HIGH_CONTRAST_DARK, HIGH_CONTRAST_LIGHT, LIGHT_THEME, apply_appearance, apply_named_theme,
    apply_theme, named_themes, row_height, toggle_theme, watch_user_themes,
};

/// Inicializa gpui-kit. Llamar una vez, antes de abrir ventanas.
pub fn init(cx: &mut gpui_kit::App) {
    gpui_kit::init(cx);
    theme::register_builtin_themes(cx);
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
