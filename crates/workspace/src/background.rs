//! Seguir revisando las cuentas con la ventana cerrada.
//!
//! Con `[hosting] keep_running`, un aviso del sistema activado y alguna
//! cuenta, cerrar la ventana no sale de la app: en macOS la oculta y en
//! Linux y Windows la minimiza. Las actualizaciones de las cuentas siguen
//! su curso y los avisos siguen llegando; un clic en uno, o volver a lanzar
//! FreeKraken (instancia única), devuelve la ventana. Para salir, «Salir».
//!
//! No hay icono en la bandeja del sistema: en Linux la única librería
//! madura sin GTK (`ksni`) tiene una licencia fuera de la lista permitida, y
//! la de Windows y macOS no se puede compilar ni probar en este entorno.

use freekraken_i18n::t;
use freekraken_settings::HostingSettings;
use gpui::{Context, Window};

use crate::Workspace;
use crate::services::SystemNotice;

/// Clave del aviso que explica que la app sigue abierta.
pub(crate) const BACKGROUND_NOTICE: &str = "background";

/// Si cerrar la ventana debe dejar la app revisando en segundo plano.
pub(crate) fn keeps_running(settings: &HostingSettings, accounts: usize) -> bool {
    settings.keep_running && settings.notifies() && accounts > 0
}

impl Workspace {
    /// Si cerrar la ventana la oculta en lugar de salir.
    pub(crate) fn keeps_running(&self) -> bool {
        keeps_running(&self.settings.hosting, self.hosting.accounts.len())
    }

    /// Hace que cerrar la ventana desde el sistema (botón nativo, Alt+F4)
    /// termine en [`Workspace::close_window`].
    pub(crate) fn intercept_window_close(window: &mut Window, cx: &mut Context<Self>) {
        let this = cx.weak_entity();
        window.on_window_should_close(cx, move |window, cx| {
            this.update(cx, |this, cx| {
                // Cambios sin guardar en el editor: no se cierra todavía.
                !this.warn_unsaved_edits(window, cx) && !this.hide_instead_of_closing(window, cx)
            })
            .unwrap_or(true)
        });
    }

    /// Cierra la ventana (botón de la barra de título propia).
    pub(crate) fn close_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.warn_unsaved_edits(window, cx) {
            return;
        }
        if !self.hide_instead_of_closing(window, cx) {
            window.remove_window();
        }
    }

    /// Si la app sigue en segundo plano, oculta la ventana y devuelve
    /// `true`; si no, no hace nada.
    fn hide_instead_of_closing(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.keeps_running() {
            return false;
        }
        self.save_session_now();
        if cfg!(target_os = "macos") {
            cx.hide();
        } else {
            window.minimize_window();
        }
        // Se explica una vez por sesión, con un aviso que devuelve la
        // ventana al hacer clic.
        if !self.hosting.background_announced {
            self.hosting.background_announced = true;
            self.services.notifier.notify(SystemNotice {
                title: t("notices.background_title"),
                body: t("notices.background_body"),
                key: BACKGROUND_NOTICE.to_owned(),
            });
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_with_notices_and_accounts() {
        let mut settings = HostingSettings::default();
        assert!(!keeps_running(&settings, 1));
        settings.keep_running = true;
        // Sin avisos activados no hay nada que revisar.
        assert!(!keeps_running(&settings, 1));
        settings.notify_reviews = true;
        assert!(keeps_running(&settings, 1));
        assert!(!keeps_running(&settings, 0));
    }
}
