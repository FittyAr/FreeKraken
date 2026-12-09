//! Avisos con `notify-rust` (Linux, BSD y macOS). Un hilo por aviso espera
//! la respuesta; en macOS, el clic llega en el bucle principal que mantiene
//! GPUI.

use std::path::Path;

use freekraken_workspace::SystemNotice;
use futures::channel::mpsc::UnboundedSender;
use notify_rust::NotificationResponse;

/// Acción por defecto del aviso.
const OPEN_ACTION: &str = "default";

pub struct Backend;

impl Backend {
    pub fn new(_data_dir: &Path) -> Self {
        // En macOS el aviso se atribuye al paquete de la app (si no, al
        // Finder). Sin paquete (ejecución desde cargo) falla y se ignora.
        #[cfg(target_os = "macos")]
        if let Err(err) = notify_rust::set_application("dev.freekraken.FreeKraken") {
            tracing::debug!(?err, "los avisos no llevan el nombre de la app");
        }
        Self
    }

    #[allow(clippy::unused_self, reason = "misma interfaz que en Windows")]
    pub fn show(&self, notice: SystemNotice, clicks: UnboundedSender<String>) {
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

/// Si la respuesta al aviso es un clic que debe abrirlo: en el cuerpo del
/// aviso o en el botón «Abrir». Cerrarlo o dejar que caduque no cuenta.
fn is_open_click(response: &NotificationResponse) -> bool {
    match response {
        NotificationResponse::Default => true,
        NotificationResponse::Action(action) => action == OPEN_ACTION,
        NotificationResponse::Reply(_) | NotificationResponse::Closed(_) => false,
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
