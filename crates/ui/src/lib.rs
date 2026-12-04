//! Capa de diseño de FreeKraken.
//!
//! Es el único crate que conoce los detalles de gpui-kit: el resto de la UI
//! usa lo que se reexporta aquí, de modo que cambiar de versión de GPUI quede
//! acotado.

mod assets;
mod palette;
mod theme;

pub use assets::{AppIcons, FreeKrakenAssets};
pub use gpui_kit;
pub use gpui_kit::assets::IconName;
pub use palette::{LANE_COUNT, lane_color};
pub use theme::{apply_theme, row_height, toggle_theme};

/// Inicializa gpui-kit. Llamar una vez, antes de abrir ventanas.
pub fn init(cx: &mut gpui_kit::App) {
    gpui_kit::init(cx);
}
