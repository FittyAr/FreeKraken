//! Avisos del sistema operativo.
//!
//! El aviso lleva una acción por defecto («Abrir»): al hacer clic en él o en
//! su botón, su clave vuelve a la ventana, que ofrece ir al PR o relanzar los
//! checks. En Linux y BSD va por D-Bus y en macOS con
//! `NSUserNotificationCenter`, con `notify-rust` (`desktop.rs`); en Windows
//! con los avisos «toast» del sistema (`windows.rs`).

use std::path::Path;

use freekraken_workspace::{NoticeClicks, Notifier, SystemNotice};
use futures::channel::mpsc::{UnboundedSender, unbounded};

#[cfg_attr(windows, path = "notices/windows.rs")]
#[cfg_attr(not(windows), path = "notices/desktop.rs")]
mod platform;

pub struct SystemNotifier {
    clicks: UnboundedSender<String>,
    backend: platform::Backend,
}

impl SystemNotifier {
    /// `data_dir` es la carpeta de datos de la app (en Windows guarda ahí el
    /// icono de los avisos).
    pub fn new(data_dir: &Path) -> (Self, NoticeClicks) {
        let (clicks, rx) = unbounded();
        let backend = platform::Backend::new(data_dir);
        (Self { clicks, backend }, NoticeClicks::new(rx))
    }
}

impl Notifier for SystemNotifier {
    fn notify(&self, notice: SystemNotice) {
        self.backend.show(notice, self.clicks.clone());
    }
}
