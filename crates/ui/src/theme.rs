//! Temas (claro, oscuro, alto contraste y propios) y métricas de densidad.

use std::path::PathBuf;

use freekraken_settings::{Density, NotificationPosition, ThemeChoice};
use gpui_kit::component::{Theme, ThemeMode, ThemeRegistry};
use gpui_kit::{App, Pixels, SharedString, Window, px};

/// Temas de alto contraste incluidos.
const HIGH_CONTRAST: &str = include_str!("../themes/high-contrast.json");

/// Tema claro por defecto: grises suaves en lugar del blanco puro, para que
/// no deslumbre.
const LIGHT: &str = include_str!("../themes/light.json");

/// Nombre del tema claro por defecto.
pub const LIGHT_THEME: &str = "FreeKraken Light";
/// Nombre del tema de alto contraste oscuro.
pub const HIGH_CONTRAST_DARK: &str = "FreeKraken High Contrast Dark";
/// Nombre del tema de alto contraste claro.
pub const HIGH_CONTRAST_LIGHT: &str = "FreeKraken High Contrast Light";

/// Registra los temas incluidos. Se llama desde [`crate::init`].
pub(crate) fn register_builtin_themes(cx: &mut App) {
    let registry = ThemeRegistry::global_mut(cx);
    for (json, label) in [(LIGHT, "claro"), (HIGH_CONTRAST, "de alto contraste")] {
        if let Err(err) = registry.load_themes_from_str(json) {
            tracing::error!(%err, "tema {label} inválido");
        }
    }
}

/// Vigila la carpeta de temas del usuario y llama a `on_load` al
/// (re)cargarla. No usar en tests: crea un vigilante de archivos.
pub fn watch_user_themes(dir: PathBuf, cx: &mut App, on_load: impl Fn(&mut App) + 'static) {
    if let Err(err) = std::fs::create_dir_all(&dir) {
        tracing::warn!(%err, "no se pudo crear la carpeta de temas");
    }
    // Recargar la carpeta vacía el registro: se vuelven a añadir los
    // temas incluidos antes de avisar.
    let reload = move |cx: &mut App| {
        register_builtin_themes(cx);
        on_load(cx);
    };
    if let Err(err) = ThemeRegistry::watch_dir(dir, cx, reload) {
        tracing::warn!(%err, "no se pudo vigilar la carpeta de temas");
    }
}

/// Nombres de los temas que se pueden elegir por nombre (los de alto
/// contraste y los del usuario), ordenados.
pub fn named_themes(cx: &App) -> Vec<(SharedString, bool)> {
    ThemeRegistry::global(cx)
        .sorted_themes()
        .into_iter()
        .filter(|theme| !theme.is_default)
        .map(|theme| (theme.name.clone(), theme.mode.is_dark()))
        .collect()
}

/// Aplica un tema por nombre. Devuelve `false` si no existe.
pub fn apply_named_theme(name: &str, window: Option<&mut Window>, cx: &mut App) -> bool {
    let Some(config) = ThemeRegistry::global(cx).themes().get(name).cloned() else {
        return false;
    };
    let mode = config.mode;
    Theme::update(cx, |theme| {
        if mode.is_dark() {
            theme.dark_theme = config;
        } else {
            theme.light_theme = config;
        }
    });
    Theme::change(mode, window, cx);
    true
}

/// Aplica la elección del usuario: un tema por nombre si lo hay y existe;
/// si no, el claro, el oscuro o el del sistema.
pub fn apply_appearance(
    choice: ThemeChoice,
    custom: Option<&str>,
    mut window: Option<&mut Window>,
    cx: &mut App,
) {
    if let Some(name) = custom
        && apply_named_theme(name, window.as_deref_mut(), cx)
    {
        return;
    }
    apply_theme(choice, window, cx);
}

/// Aplica la elección de tema del usuario.
pub fn apply_theme(choice: ThemeChoice, window: Option<&mut Window>, cx: &mut App) {
    // Vuelven los temas por defecto (por si había uno por nombre). El claro
    // es el propio; el de gpui-component queda de respaldo.
    let registry = ThemeRegistry::global(cx);
    let light = registry
        .themes()
        .get(LIGHT_THEME)
        .cloned()
        .unwrap_or_else(|| registry.default_light_theme().clone());
    let dark = registry.default_dark_theme().clone();
    if cx.has_global::<Theme>() {
        Theme::update(cx, |theme| {
            theme.light_theme = light;
            theme.dark_theme = dark;
        });
    }
    match choice {
        ThemeChoice::System => Theme::sync_system_appearance(window, cx),
        ThemeChoice::Light => Theme::change(ThemeMode::Light, window, cx),
        ThemeChoice::Dark => Theme::change(ThemeMode::Dark, window, cx),
    }
}

/// Esquina de la ventana de las notificaciones (NOTIF-02). Abajo se deja
/// sitio para la barra de estado.
pub fn set_notification_position(position: NotificationPosition, cx: &mut App) {
    use gpui_kit::Anchor;
    if !cx.has_global::<Theme>() {
        return;
    }
    let anchor = match position {
        NotificationPosition::TopRight => Anchor::TopRight,
        NotificationPosition::TopLeft => Anchor::TopLeft,
        NotificationPosition::TopCenter => Anchor::TopCenter,
        NotificationPosition::BottomRight => Anchor::BottomRight,
        NotificationPosition::BottomLeft => Anchor::BottomLeft,
        NotificationPosition::BottomCenter => Anchor::BottomCenter,
    };
    let settings = &mut Theme::global_mut(cx).notification;
    settings.placement = anchor;
    settings.margins.bottom = px(40.);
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
