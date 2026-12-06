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
