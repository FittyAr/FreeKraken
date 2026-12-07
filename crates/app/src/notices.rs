//! Avisos del sistema operativo con `notify-rust`.
//!
//! El aviso lleva una acción por defecto («Abrir») y un hilo espera la
//! respuesta: al hacer clic en el aviso o en su botón, su clave vuelve a la
//! ventana, que ofrece ir al PR o relanzar los checks. Funciona igual en las
//! tres plataformas: en Linux y BSD por D-Bus, en Windows con los avisos
//! «toast» (evento `Activated`) y en macOS con `NSUserNotificationCenter`,
//! que entrega el clic en el bucle principal que mantiene GPUI.

use freekraken_workspace::{NoticeClicks, Notifier, SystemNotice};
use futures::channel::mpsc::{UnboundedSender, unbounded};
use notify_rust::NotificationResponse;

/// Acción por defecto del aviso.
const OPEN_ACTION: &str = "default";

pub struct SystemNotifier {
    clicks: UnboundedSender<String>,
}

impl SystemNotifier {
    pub fn new() -> (Self, NoticeClicks) {
        // En macOS el aviso se atribuye al paquete de la app (si no, al
        // Finder). Sin paquete (ejecución desde cargo) falla y se ignora.
        #[cfg(target_os = "macos")]
        if let Err(err) = notify_rust::set_application("dev.freekraken.FreeKraken") {
            tracing::debug!(?err, "los avisos no llevan el nombre de la app");
        }
        let (tx, rx) = unbounded();
        (Self { clicks: tx }, NoticeClicks::new(rx))
    }
}

/// Si la respuesta al aviso es un clic que debe abrirlo: en el cuerpo del
/// aviso o en el botón «Abrir». Cerrarlo o dejar que caduque no cuenta.
pub(crate) fn is_open_click(response: &NotificationResponse) -> bool {
    match response {
        NotificationResponse::Default => true,
        NotificationResponse::Action(action) => action == OPEN_ACTION,
        NotificationResponse::Reply(_) | NotificationResponse::Closed(_) => false,
    }
}

impl Notifier for SystemNotifier {
    fn notify(&self, notice: SystemNotice) {
        let mut notification = notify_rust::Notification::new();
        notification
            .appname("FreeKraken")
            .summary(&notice.title)
            .body(&notice.body)
            .action(OPEN_ACTION, &freekraken_i18n::t("notices.open"));
        let handle = match notification.show() {
            Ok(handle) => handle,
            Err(err) => {
                tracing::warn!(%err, "no se pudo mostrar el aviso");
                return;
            }
        };
        let clicks = self.clicks.clone();
        // Esperar la respuesta bloquea: un hilo por aviso, que acaba cuando
        // el aviso se cierra. En macOS es este hilo el que lo envía.
        let spawned = std::thread::Builder::new()
            .name("aviso".into())
            .spawn(move || {
                let waited = handle.wait_for_response(|response: &NotificationResponse| {
                    if is_open_click(response) {
                        let _ = clicks.unbounded_send(notice.key);
                    }
                });
                if let Err(err) = waited {
                    tracing::warn!(%err, "no se pudo esperar la respuesta del aviso");
                }
            });
        if let Err(err) = spawned {
            tracing::warn!(%err, "no se pudo esperar el clic del aviso");
        }
    }
}

#[cfg(test)]
mod tests {
    use notify_rust::CloseReason;

    use super::*;

    #[test]
    fn only_activations_open_the_notice() {
        assert!(is_open_click(&NotificationResponse::Default));
        assert!(is_open_click(&NotificationResponse::Action(
            "default".into()
        )));
        assert!(!is_open_click(&NotificationResponse::Action("otra".into())));
        assert!(!is_open_click(&NotificationResponse::Reply("hola".into())));
        assert!(!is_open_click(&NotificationResponse::Closed(
            CloseReason::Dismissed
        )));
        assert!(!is_open_click(&NotificationResponse::Closed(
            CloseReason::Expired
        )));
    }
}
