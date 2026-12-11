//! Resultado de los selectores de archivos del sistema.
//!
//! En Linux los abre el portal del escritorio (`xdg-desktop-portal`): si no
//! está instalado, el selector no aparece y sin un aviso parecería que el
//! botón no hace nada.

use std::fmt::Display;
use std::future::Future;

use freekraken_i18n::t_with;
use gpui_kit::AsyncWindowContext;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::notification::Notification;

/// Lo elegido en un selector; `None` si se canceló o no se pudo abrir, y en
/// ese caso se avisa en `cx`.
pub async fn picked<T, C, E: Display>(
    chosen: impl Future<Output = Result<Result<Option<T>, E>, C>>,
    cx: &mut AsyncWindowContext,
) -> Option<T> {
    match chosen.await {
        Ok(Ok(picked)) => picked,
        // La ventana se cerró antes de elegir.
        Err(_) => None,
        Ok(Err(err)) => {
            let key = if cfg!(target_os = "linux") {
                "errors.file_picker_linux"
            } else {
                "errors.file_picker"
            };
            let message = t_with(key, &[("error", &err.to_string())]);
            tracing::warn!(error = %err, "no se pudo abrir el selector de archivos");
            let _ = cx.update(|window, cx| {
                if window.root::<gpui_kit::base::Root>().flatten().is_some() {
                    window.push_notification(Notification::error(message), cx);
                }
            });
            None
        }
    }
}
