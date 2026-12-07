//! Aviso de reinicio tras una actualización (UPD-01): el actualizador deja
//! la versión nueva instalada para el próximo arranque y la ventana ofrece
//! reiniciar ya, con la sesión guardada.

use freekraken_i18n::{t, t_with};
use gpui::component::WindowExt as _;
use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::notification::Notification;
use gpui::{Context, Window};

use crate::Workspace;
use crate::services::UpdateEvents;

impl Workspace {
    /// Escucha las versiones instaladas en segundo plano.
    pub(crate) fn listen_updates(
        events: UpdateEvents,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(mut rx) = events.take() else { return };
        cx.spawn_in(window, async move |this, cx| {
            use futures::StreamExt as _;
            while let Some(version) = rx.next().await {
                let shown = this.update_in(cx, |this, window, cx| {
                    this.announce_update(&version, window, cx);
                });
                if shown.is_err() {
                    break;
                }
            }
            // La ventana pasó a otro perfil: el siguiente workspace la toma.
            events.put_back(rx);
        })
        .detach();
    }

    /// Avisa de que `version` está instalada y ofrece reiniciar.
    pub fn announce_update(&mut self, version: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.installed_update = Some(version.to_owned());
        cx.notify();
        if window.root::<gpui::base::Root>().flatten().is_none() {
            return;
        }
        let message = t_with("updates.restart_body", &[("version", version)]);
        let mut notification = Notification::info(message).title(t("updates.restart_title"));
        if self.services.restart.is_some() {
            let this = cx.entity().downgrade();
            notification = notification.action(move |_, _, _| {
                let this = this.clone();
                Button::new("update-restart")
                    .primary()
                    .label(t("updates.restart_now"))
                    .on_click(move |_, window, cx| {
                        let _ = this.update(cx, |this, cx| this.restart_now(window, cx));
                    })
            });
        }
        window.push_notification(notification, cx);
    }

    /// Versión instalada que espera un reinicio.
    pub fn installed_update(&self) -> Option<&str> {
        self.installed_update.as_deref()
    }

    /// Si se puede reiniciar desde la app.
    pub fn can_restart(&self) -> bool {
        self.services.restart.is_some()
    }

    /// Guarda la sesión, arranca la versión instalada y cierra esta.
    pub fn restart_now(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(restart) = self.services.restart.clone() else {
            return;
        };
        if self.warn_unsaved_edits(window, cx) {
            return;
        }
        self.save_session_now();
        let profile = self
            .services
            .profiles
            .as_ref()
            .and_then(|p| p.current.clone());
        match restart(profile.as_deref()) {
            Ok(()) => cx.quit(),
            Err(err) => crate::view::notify_error(
                window,
                t_with("updates.restart_failed", &[("error", &err.to_string())]),
                cx,
            ),
        }
    }
}
