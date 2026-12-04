//! Tema claro/oscuro y métricas de densidad.

use freekraken_settings::{Density, ThemeChoice};
use gpui_kit::component::{Theme, ThemeMode};
use gpui_kit::{App, Pixels, Window, px};

/// Aplica la elección de tema del usuario.
pub fn apply_theme(choice: ThemeChoice, window: Option<&mut Window>, cx: &mut App) {
    match choice {
        ThemeChoice::System => Theme::sync_system_appearance(window, cx),
        ThemeChoice::Light => Theme::change(ThemeMode::Light, window, cx),
        ThemeChoice::Dark => Theme::change(ThemeMode::Dark, window, cx),
    }
}

/// Alterna entre claro y oscuro y devuelve la nueva elección.
pub fn toggle_theme(window: Option<&mut Window>, cx: &mut App) -> ThemeChoice {
    let next = if Theme::global(cx).is_dark() {
        ThemeChoice::Light
    } else {
        ThemeChoice::Dark
    };
    apply_theme(next, window, cx);
    next
}

/// Alto de fila del grafo y de las listas según la densidad.
pub fn row_height(density: Density) -> Pixels {
    match density {
        Density::Compact => px(22.),
        Density::Normal => px(28.),
        Density::Comfortable => px(32.),
    }
}
