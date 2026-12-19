//! Tamaño, posición y estado (maximizada) de la ventana principal entre
//! sesiones. Se guarda en la base local al moverla o redimensionarla, con una
//! pausa para no escribir en cada paso del arrastre.

use std::time::Duration;

use freekraken_db::Database;
use gpui::{
    App, AppContext as _, Bounds, Context, Pixels, Size, Task, Window, WindowBounds, point, px,
    size,
};
use serde::{Deserialize, Serialize};

use crate::Workspace;

const KEY: &str = "window.bounds";
/// Espera tras el último cambio antes de guardar.
const SAVE_DELAY: Duration = Duration::from_millis(500);

/// Lo que se guarda: el tamaño «restaurado» y si estaba maximizada.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
struct SavedWindow {
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    maximized: bool,
}

impl SavedWindow {
    fn of(bounds: WindowBounds) -> Self {
        let (rect, maximized) = match bounds {
            WindowBounds::Windowed(rect) => (rect, false),
            WindowBounds::Maximized(rect) | WindowBounds::Fullscreen(rect) => (rect, true),
        };
        Self {
            x: f32::from(rect.origin.x),
            y: f32::from(rect.origin.y),
            width: f32::from(rect.size.width),
            height: f32::from(rect.size.height),
            maximized,
        }
    }

    fn rect(self) -> Bounds<Pixels> {
        Bounds::new(
            point(px(self.x), px(self.y)),
            size(px(self.width), px(self.height)),
        )
    }
}

/// Límites con los que abrir la ventana: los de la última sesión si siguen
/// cabiendo en alguna pantalla; si no, `default` centrado en la principal.
/// Un tamaño guardado más pequeño que `min` se descarta.
pub fn initial_window_bounds(
    db: &Database,
    default: Size<Pixels>,
    min: Size<Pixels>,
    cx: &App,
) -> WindowBounds {
    let saved = freekraken_db::app_state::get::<SavedWindow>(db, KEY)
        .ok()
        .flatten()
        .filter(|s| s.width >= f32::from(min.width) && s.height >= f32::from(min.height));
    let displays: Vec<Bounds<Pixels>> = cx.displays().iter().map(|d| d.bounds()).collect();
    resolve(saved, &displays, default, cx)
}

fn resolve(
    saved: Option<SavedWindow>,
    displays: &[Bounds<Pixels>],
    default: Size<Pixels>,
    cx: &App,
) -> WindowBounds {
    let Some(saved) = saved else {
        return WindowBounds::Windowed(Bounds::centered(None, default, cx));
    };
    let rect = saved.rect();
    let rect = if visible_on(rect, displays) {
        rect
    } else {
        Bounds::centered(None, rect.size, cx)
    };
    if saved.maximized {
        WindowBounds::Maximized(rect)
    } else {
        WindowBounds::Windowed(rect)
    }
}

/// Si una parte suficiente de la barra de título cae en alguna pantalla
/// para poder arrastrarla. Sin pantallas conocidas, se da por buena.
fn visible_on(rect: Bounds<Pixels>, displays: &[Bounds<Pixels>]) -> bool {
    if displays.is_empty() {
        return true;
    }
    let title = Bounds::new(rect.origin, size(rect.size.width, px(40.)));
    displays.iter().any(|display| {
        let overlap = title.intersect(display);
        overlap.size.width >= px(120.) && overlap.size.height > px(0.)
    })
}

impl Workspace {
    /// Guarda los límites de la ventana cada vez que cambian (con pausa).
    pub(crate) fn remember_window_bounds(
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Subscription {
        cx.observe_window_bounds(window, |this, window, cx| {
            let saved = SavedWindow::of(window.window_bounds());
            let db = this.services.db.clone();
            this.window_save = Some(cx.spawn(async move |_, cx| {
                cx.background_executor().timer(SAVE_DELAY).await;
                cx.background_spawn(async move {
                    if let Err(err) = freekraken_db::app_state::put(&db, KEY, &saved) {
                        tracing::warn!(%err, "no se pudo guardar el tamaño de la ventana");
                    }
                })
                .await;
            }));
        })
    }
}

/// Guardado pendiente (se cancela si llega otro cambio antes).
pub(crate) type PendingSave = Option<Task<()>>;

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: f32, y: f32, w: f32, h: f32) -> Bounds<Pixels> {
        Bounds::new(point(px(x), px(y)), size(px(w), px(h)))
    }

    #[test]
    fn saved_bounds_round_trip() {
        let windowed = SavedWindow::of(WindowBounds::Windowed(rect(10., 20., 900., 600.)));
        assert!(!windowed.maximized);
        assert_eq!(windowed.rect(), rect(10., 20., 900., 600.));
        let maximized = SavedWindow::of(WindowBounds::Maximized(rect(0., 0., 1000., 700.)));
        assert!(maximized.maximized);
    }

    #[test]
    fn off_screen_windows_are_not_restored_there() {
        let screen = [rect(0., 0., 1920., 1080.)];
        assert!(visible_on(rect(100., 100., 800., 600.), &screen));
        // Pantalla desconectada: la ventana quedaría fuera de la vista.
        assert!(!visible_on(rect(2500., 100., 800., 600.), &screen));
        // Con solo un borde a la vista no se podría arrastrar.
        assert!(!visible_on(rect(1850., 100., 800., 600.), &screen));
        assert!(visible_on(rect(5000., 0., 800., 600.), &[]));
    }
}
