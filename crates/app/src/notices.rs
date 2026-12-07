//! Avisos del sistema operativo con `notify-rust`.
//!
//! En Linux (y BSD) el aviso lleva una acción por defecto: al hacer clic,
//! su clave vuelve a la ventana, que ofrece ir al PR o relanzar los checks.
//! En Windows y macOS solo se muestra.

use freekraken_workspace::{NoticeClicks, Notifier, SystemNotice};
use futures::channel::mpsc::{UnboundedSender, unbounded};

pub struct SystemNotifier {
    #[cfg_attr(
        not(all(unix, not(target_os = "macos"))),
        allow(dead_code, reason = "solo Linux y BSD tienen clic")
    )]
    clicks: UnboundedSender<String>,
}

impl SystemNotifier {
    pub fn new() -> (Self, NoticeClicks) {
        let (tx, rx) = unbounded();
        (Self { clicks: tx }, NoticeClicks::new(rx))
    }
}

impl Notifier for SystemNotifier {
    fn notify(&self, notice: SystemNotice) {
        let mut notification = notify_rust::Notification::new();
        notification
            .appname("FreeKraken")
            .summary(&notice.title)
            .body(&notice.body);
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            notification.action("default", &freekraken_i18n::t("notices.open"));
            match notification.show() {
                Ok(handle) => {
                    let clicks = self.clicks.clone();
                    // Esperar el clic bloquea: un hilo por aviso, que acaba
                    // cuando el aviso se cierra.
                    std::thread::spawn(move || {
                        handle.wait_for_action(|action| {
                            if action == "default" {
                                let _ = clicks.unbounded_send(notice.key);
                            }
                        });
                    });
                }
                Err(err) => tracing::warn!(%err, "no se pudo mostrar el aviso"),
            }
        }
        #[cfg(not(all(unix, not(target_os = "macos"))))]
        if let Err(err) = notification.show() {
            tracing::warn!(%err, "no se pudo mostrar el aviso");
        }
    }
}
