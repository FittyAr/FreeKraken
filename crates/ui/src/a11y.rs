//! Ayudas de accesibilidad.

use gpui_kit::SharedString;
use gpui_kit::component::button::Button;

/// Botones que solo muestran un icono.
pub trait ButtonHint {
    /// Texto del tooltip y, a la vez, nombre del botón para los lectores de
    /// pantalla (un botón con solo un icono no tiene otro nombre: el tooltip
    /// solo lo describe).
    #[must_use]
    fn hint(self, text: impl Into<SharedString>) -> Self;
}

impl ButtonHint for Button {
    fn hint(self, text: impl Into<SharedString>) -> Self {
        let text = text.into();
        self.accessibility_label(text.clone()).tooltip(text)
    }
}
