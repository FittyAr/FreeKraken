//! Avisos «toast» de Windows.
//!
//! Se usa la librería que `notify-rust` lleva debajo, y no `notify-rust`,
//! porque esta deja de atender el aviso en cuanto caduca: Windows lo pasa al
//! centro de notificaciones y un clic allí se perdería.
//!
//! Windows firma cada aviso con una identidad. En el paquete de la tienda es
//! la del paquete, y con cualquier otra el aviso no aparece. Fuera de él se
//! usa una propia, registrada para el usuario con el nombre y el icono.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use freekraken_workspace::SystemNotice;
use futures::channel::mpsc::UnboundedSender;
use tauri_winrt_notification::Toast;

/// Identidad de los avisos fuera del paquete de la tienda. El instalador
/// borra su registro al desinstalar (`packaging/windows/freekraken.iss`).
const APP_ID: &str = "dev.freekraken.FreeKraken";

const ICON: &[u8] = include_bytes!("../../../../packaging/icons/freekraken.png");

pub struct Backend {
    icon: PathBuf,
    app_id: OnceLock<String>,
}

impl Backend {
    pub fn new(data_dir: &Path) -> Self {
        Self {
            icon: data_dir.join("notice-icon.png"),
            app_id: OnceLock::new(),
        }
    }

    pub fn show(&self, notice: SystemNotice, clicks: UnboundedSender<String>) {
        // Con el primer aviso: quien no los usa no se queda con el registro.
        let app_id = self.app_id.get_or_init(|| {
            package_app_id().unwrap_or_else(|| {
                if let Err(err) = register(&self.icon) {
                    tracing::warn!(%err, "no se pudo registrar la identidad de los avisos");
                }
                APP_ID.to_owned()
            })
        });
        // Un clic en el aviso o en su botón. Cerrarlo no llega aquí.
        let shown = Toast::new(app_id)
            .title(&notice.title)
            .text1(&notice.body)
            .sound(None)
            .add_button(&freekraken_i18n::t("notices.open"), "open")
            .on_activated(move |_| {
                let _ = clicks.unbounded_send(notice.key.clone());
                Ok(())
            })
            .show();
        if let Err(err) = shown {
            tracing::warn!(%err, "no se pudo mostrar el aviso");
        }
    }
}

/// Registra el nombre y el icono de [`APP_ID`] para el usuario.
fn register(icon: &Path) -> std::io::Result<()> {
    std::fs::write(icon, ICON)?;
    let (key, _) = winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER)
        .create_subkey(format!(r"Software\Classes\AppUserModelId\{APP_ID}"))?;
    key.set_value("DisplayName", &"FreeKraken")?;
    key.set_value("IconUri", &icon.as_os_str())
}

/// Identidad de la app en su paquete (MSIX), o `None` si no está empaquetada.
#[allow(unsafe_code)]
fn package_app_id() -> Option<String> {
    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::Storage::Packaging::Appx::GetCurrentApplicationUserModelId;

    // `APPLICATION_USER_MODEL_ID_MAX_LENGTH` (130), de sobra.
    let mut buffer = [0u16; 256];
    let mut len = 256u32;
    // SAFETY: `buffer` tiene los `len` caracteres que se declaran y la
    // función no escribe más; sin paquete devuelve un error y no lo toca.
    let status = unsafe { GetCurrentApplicationUserModelId(&raw mut len, buffer.as_mut_ptr()) };
    if status != ERROR_SUCCESS {
        return None;
    }
    // `len` cuenta el terminador nulo.
    let text = buffer.get(..(len as usize).checked_sub(1)?)?;
    String::from_utf16(text).ok()
}
