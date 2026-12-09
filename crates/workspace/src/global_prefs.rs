//! Preferencias que valen para toda la app y no para una vista: formato de
//! las fechas, fuente del código, animaciones y el `git` que se usa.

use std::sync::OnceLock;

use freekraken_graph_view::format::{self, DateOrder};
use freekraken_settings::{DateFormat, Settings};
use gpui::component::Theme;
use gpui::{App, SharedString, px};

/// Fuente y tamaño del código que trae el kit, para volver a ellos.
static DEFAULT_CODE_FONT: OnceLock<(SharedString, f32)> = OnceLock::new();

/// Aplica las preferencias globales. Llamarla al arrancar y tras cada
/// cambio: cambiar de tema repone la fuente por defecto.
pub(crate) fn apply(settings: &Settings, cx: &mut App) {
    let appearance = &settings.appearance;
    let order = match appearance.date_format {
        DateFormat::Iso => DateOrder::Iso,
        DateFormat::DayFirst => DateOrder::DayFirst,
        DateFormat::MonthFirst => DateOrder::MonthFirst,
    };
    format::set_dates(order, appearance.absolute_dates);
    freekraken_git_cli::set_git_program(settings.git.git_path.as_deref());
    cx.set_reduce_motion(appearance.reduce_motion);
    if !cx.has_global::<Theme>() {
        return;
    }
    let theme = Theme::global(cx);
    let current = (
        theme.mono_font_family.clone(),
        f32::from(theme.mono_font_size),
    );
    let (family, size) = DEFAULT_CODE_FONT.get_or_init(|| current.clone()).clone();
    let wanted = (
        appearance
            .code_font_family
            .clone()
            .map_or(family, SharedString::from),
        appearance
            .code_font_size
            .map_or(size, |size| size.clamp(8.0, 32.0)),
    );
    if wanted != current {
        Theme::update(cx, |theme| {
            theme.mono_font_family = wanted.0;
            theme.mono_font_size = px(wanted.1);
        });
        cx.refresh_windows();
    }
}
