//! Conexiones seguras (AUTH-02 y AUTH-05): CA propia global o por repo,
//! servidores cuyo certificado concreto se acepta (durante la sesión o para
//! siempre) y credenciales guardadas en el llavero.
//!
//! Aceptar un certificado no desactiva sin más la verificación: la app lee
//! el certificado del servidor, muestra su huella y, si el usuario lo
//! acepta, fija su clave pública. Git deja de verificar la cadena de ese
//! servidor pero corta la conexión si el certificado cambia.
//!
//! Todo se guarda en la configuración de git (`http.sslCAInfo`,
//! `http.<servidor>.sslVerify` y `http.<servidor>.pinnedPubkey`), así que
//! vale también para `git` en la terminal; la confianza de la sesión se
//! pasa a cada comando con `-c`.

use std::path::{Path, PathBuf};
use std::rc::Rc;

use freekraken_askpass::ServerCertificate;
use freekraken_git_cli::{ConfigScope, GitCli, pin_key, pinned_session_config, verify_key};
use freekraken_i18n::{t, t_with};
use freekraken_repo_state::Repository;
use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::setting::{SettingField, SettingGroup, SettingItem};
use gpui::component::{
    ActiveTheme as _, Disableable as _, Sizable as _, WindowExt as _, h_flex, v_flex,
};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    App, Context, Entity, InteractiveElement as _, ParentElement as _, SharedString, Styled as _,
    Window, div,
};

use crate::Workspace;

/// Estado de la configuración de red que muestran las preferencias. Se lee
/// al abrirlas y tras cada cambio (leer la configuración de git en cada
/// fotograma sería caro).
#[derive(Debug, Clone, Default)]
pub(crate) struct ConnectionInfo {
    pub global_ca: Option<String>,
    /// Hay un repo activo (su CA se puede configurar).
    pub repo_open: bool,
    /// CA del repo activo.
    pub repo_ca: Option<String>,
    /// Servidores sin verificación permanente.
    pub unverified: Vec<String>,
    /// De ellos, los que tienen el certificado fijado.
    pub pinned: Vec<String>,
    pub saved_credentials: usize,
}

impl Workspace {
    /// `git` para leer la configuración: el del repo activo o, sin repo,
    /// uno en la carpeta personal (solo ve la configuración global).
    pub(crate) fn git_for_config(&self, cx: &App) -> GitCli {
        match self.active_tab() {
            Some(tab) => tab.repo.read(cx).git().clone(),
            None => self.base_git_cli(),
        }
    }

    /// Vuelve a leer la configuración que muestran las preferencias.
    pub(crate) fn refresh_connection_info(&mut self, cx: &App) {
        let base = self.base_git_cli();
        let repo_ca = self
            .active_tab()
            .map(|tab| tab.repo.read(cx).git().ssl_ca_info(ConfigScope::Repo));
        let unverified = base.unverified_servers();
        let pinned = unverified
            .iter()
            .filter(|s| base.pinned_certificate(s).is_some())
            .cloned()
            .collect();
        self.credentials.connection = ConnectionInfo {
            global_ca: base.ssl_ca_info(ConfigScope::Global),
            repo_open: repo_ca.is_some(),
            repo_ca: repo_ca.flatten(),
            unverified,
            pinned,
            saved_credentials: self.services.git_credentials.count(),
        };
    }

    /// Fija o quita la CA propia de un ámbito. Devuelve el error listo para
    /// mostrar.
    pub fn set_custom_ca(
        &mut self,
        scope: ConfigScope,
        path: Option<&Path>,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let git = match scope {
            ConfigScope::Global => self.base_git_cli(),
            ConfigScope::Repo => self
                .active_tab()
                .map(|tab| tab.repo.read(cx).git().clone())
                .ok_or_else(|| t("connection.no_repo"))?,
        };
        let result = git
            .set_ssl_ca_info(scope, path)
            .map_err(|err| err.to_string());
        self.refresh_connection_info(cx);
        cx.notify();
        result
    }

    /// Acepta el certificado concreto de `server`, con la clave pública
    /// `pin`: durante la sesión (cada `git` lleva `-c` con la clave fijada y
    /// sin verificar la cadena) o para siempre (en la configuración global
    /// de git). Si ya estaba aceptado con otra clave, la reemplaza.
    pub fn trust_server(
        &mut self,
        server: &str,
        pin: &str,
        persistent: bool,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        if persistent {
            self.base_git_cli()
                .pin_server_certificate(server, pin)
                .map_err(|err| err.to_string())?;
        } else {
            self.credentials
                .trusted_servers
                .retain(|(s, _)| s != server);
            self.credentials
                .trusted_servers
                .push((server.to_owned(), pin.to_owned()));
        }
        // La sesión también se actualiza al aceptar para siempre: si había
        // otra clave fijada en la sesión, dejaría de servir.
        if persistent {
            self.credentials
                .trusted_servers
                .retain(|(s, _)| s != server);
        }
        for tab in &self.tabs {
            tab.repo.update(cx, |repo, _| {
                repo.configure_git(|git| {
                    let git = git
                        .without_config(&verify_key(server))
                        .without_config(&pin_key(server));
                    if persistent {
                        git
                    } else {
                        apply_pin(git, server, pin)
                    }
                });
            });
        }
        tracing::warn!(
            target: freekraken_telemetry::ACTIVITY_TARGET,
            "{}",
            t_with("connection.trusted_log", &[("server", server)])
        );
        self.refresh_connection_info(cx);
        cx.notify();
        Ok(())
    }

    /// Vuelve a verificar el certificado de `server` (deja de confiar en
    /// él en la sesión y en la configuración global).
    pub fn verify_server_again(
        &mut self,
        server: &str,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        self.credentials
            .trusted_servers
            .retain(|(s, _)| s != server);
        for tab in &self.tabs {
            tab.repo.update(cx, |repo, _| {
                repo.configure_git(|git| {
                    git.without_config(&verify_key(server))
                        .without_config(&pin_key(server))
                });
            });
        }
        // Solo se toca la configuración global si el servidor está en ella.
        let base = self.base_git_cli();
        let result = if base.unverified_servers().iter().any(|s| s == server) {
            base.set_server_verification(server, true)
                .map_err(|err| err.to_string())
        } else {
            Ok(())
        };
        self.refresh_connection_info(cx);
        cx.notify();
        result
    }

    /// Servidores aceptados solo durante esta sesión.
    pub fn session_trusted_servers(&self) -> Vec<String> {
        self.credentials
            .trusted_servers
            .iter()
            .map(|(server, _)| server.clone())
            .collect()
    }

    /// Aplica la confianza de la sesión a un repo recién abierto.
    pub(crate) fn apply_session_trust(&self, repo: &mut Repository) {
        repo.configure_git(|git| self.with_session_trust(git));
    }

    /// `git` con los certificados aceptados en la sesión.
    pub(crate) fn with_session_trust(&self, git: GitCli) -> GitCli {
        self.credentials
            .trusted_servers
            .iter()
            .fold(git, |git, (server, pin)| apply_pin(git, server, pin))
    }

    /// Olvida todas las credenciales que la app guardó en el llavero.
    pub fn forget_saved_credentials(&mut self, cx: &mut Context<Self>) -> Result<usize, String> {
        let result = self
            .services
            .git_credentials
            .forget_all()
            .map_err(|err| err.to_string());
        self.refresh_connection_info(cx);
        cx.notify();
        result
    }

    /// Tras un fallo por un certificado no verificado (o que cambió
    /// respecto al fijado): lee el certificado del servidor en segundo
    /// plano, muestra su huella y el riesgo, ofrece aceptar ese certificado
    /// durante la sesión o para siempre y, después, `retry`.
    #[allow(clippy::unused_self, reason = "se llama como acción del Workspace")]
    pub(crate) fn offer_certificate_trust(
        &mut self,
        server: String,
        error: String,
        retry: Retry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if window.root::<gpui::base::Root>().flatten().is_none() {
            return;
        }
        let probe = server.clone();
        let task = cx
            .background_executor()
            .spawn(async move { freekraken_askpass::fetch_certificate(&probe) });
        cx.spawn_in(window, async move |this, cx| {
            let certificate = task.await.map_err(|err| err.to_string());
            let _ = this.update_in(cx, |this, window, cx| {
                this.show_certificate_dialog(server, error, certificate, retry, window, cx);
            });
        })
        .detach();
    }

    /// Diálogo del certificado leído (o del error al leerlo).
    #[allow(
        clippy::unused_self,
        clippy::too_many_lines,
        reason = "diálogo declarativo; se llama como acción del Workspace"
    )]
    fn show_certificate_dialog(
        &mut self,
        server: String,
        error: String,
        certificate: Result<ServerCertificate, String>,
        retry: Retry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let this = cx.entity().downgrade();
        let changed = freekraken_git_cli::pinned_key_mismatch(&error);
        let pin = certificate.as_ref().ok().map(|c| c.pin.clone());
        let trust = Rc::new(move |persistent: bool, window: &mut Window, cx: &mut App| {
            let Some(pin) = pin.clone() else { return };
            let (server, retry) = (server.clone(), retry.clone());
            let _ = this.update(cx, |this, cx| {
                match this.trust_server(&server, &pin, persistent, cx) {
                    Ok(()) => retry(this, window, cx),
                    Err(err) => crate::view::notify_error(window, err, cx),
                }
            });
            window.close_dialog(cx);
        });
        let host = error_host(&error);
        window.open_dialog(cx, move |dialog, _, cx| {
            let muted = cx.theme().muted_foreground;
            let mono = cx.theme().mono_font_family.clone();
            let (session, always) = (trust.clone(), trust.clone());
            let title = if changed {
                "connection.changed_title"
            } else {
                "connection.untrusted_title"
            };
            let details = match &certificate {
                Ok(cert) => v_flex()
                    .gap_1()
                    .child(
                        div()
                            .text_xs()
                            .text_color(muted)
                            .child(t("connection.fingerprint")),
                    )
                    .child(
                        div()
                            .debug_selector(|| "cert-fingerprint".into())
                            .text_xs()
                            .font_family(mono.clone())
                            .child(cert.fingerprint.clone()),
                    )
                    .when(!cert.names.is_empty(), |this| {
                        this.child(div().text_xs().text_color(muted).child(t_with(
                            "connection.names",
                            &[("names", &cert.names.join(", "))],
                        )))
                    }),
                Err(err) => v_flex().child(
                    div()
                        .text_color(cx.theme().danger)
                        .child(t_with("connection.read_failed", &[("error", err)])),
                ),
            };
            let can_trust = certificate.is_ok();
            dialog
                .title(t_with(title, &[("server", &host)]))
                .w(gpui::px(560.))
                .child(
                    v_flex()
                        .gap_2()
                        .text_sm()
                        .child(t(if changed {
                            "connection.changed_body"
                        } else {
                            "connection.untrusted_body"
                        }))
                        .child(
                            div()
                                .text_color(cx.theme().warning)
                                .child(t("connection.untrusted_warning")),
                        )
                        .child(details)
                        .child(t("connection.untrusted_ca_hint"))
                        .child(div().text_xs().text_color(muted).child(error.clone())),
                )
                .footer(
                    h_flex()
                        .w_full()
                        .justify_end()
                        .gap_2()
                        .child(
                            Button::new("cert-cancel")
                                .label(t("wip.cancel"))
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .when(can_trust, |this| {
                            this.child(
                                div().debug_selector(|| "cert-trust-session".into()).child(
                                    Button::new("cert-trust-session")
                                        .label(t("connection.trust_session"))
                                        .on_click(move |_, window, cx| session(false, window, cx)),
                                ),
                            )
                            .child(
                                div().debug_selector(|| "cert-trust-always".into()).child(
                                    Button::new("cert-trust-always")
                                        .danger()
                                        .label(t("connection.trust_always"))
                                        .on_click(move |_, window, cx| always(true, window, cx)),
                                ),
                            )
                        }),
                )
        });
    }

    /// Diálogo para elegir la ruta de la CA de un ámbito.
    fn prompt_custom_ca(
        &mut self,
        scope: ConfigScope,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let current = match scope {
            ConfigScope::Global => self.credentials.connection.global_ca.clone(),
            ConfigScope::Repo => self.credentials.connection.repo_ca.clone(),
        };
        self.prompt_text(
            t("connection.ca_title"),
            t("connection.ca_placeholder"),
            current.unwrap_or_default(),
            Rc::new(move |this, value, window, cx| {
                let value = value.trim();
                let path = (!value.is_empty()).then(|| PathBuf::from(value));
                if let Err(err) = this.set_custom_ca(scope, path.as_deref(), cx) {
                    crate::view::notify_error(window, err, cx);
                }
            }),
            window,
            cx,
        );
    }

    /// Grupo «Conexiones seguras» de las preferencias de Git.
    #[allow(
        clippy::unused_self,
        reason = "método de la vista por coherencia con el resto"
    )]
    pub(crate) fn connection_settings(&self, cx: &mut Context<Self>) -> SettingGroup {
        let ws = cx.entity();
        SettingGroup::new()
            .title(t("connection.title"))
            .item(
                SettingItem::new(
                    t("connection.global_ca"),
                    ca_field(&ws, ConfigScope::Global),
                )
                .description(t("connection.global_ca_hint")),
            )
            .item(
                SettingItem::new(t("connection.repo_ca"), ca_field(&ws, ConfigScope::Repo))
                    .description(t("connection.repo_ca_hint")),
            )
            .item(
                SettingItem::new(t("connection.unverified"), unverified_field(&ws))
                    .description(t("connection.unverified_hint")),
            )
            .item(
                SettingItem::new(t("connection.saved"), saved_field(&ws))
                    .description(t("connection.saved_hint")),
            )
    }
}

/// Qué hacer cuando el usuario acepta el certificado: repetir la
/// operación o el clonado que falló.
pub(crate) type Retry = Rc<dyn Fn(&mut Workspace, &mut Window, &mut Context<Workspace>)>;

/// `git` con el certificado de `server` aceptado por su clave `pin`.
fn apply_pin(git: GitCli, server: &str, pin: &str) -> GitCli {
    pinned_session_config(server, pin)
        .into_iter()
        .fold(git, |git, (key, value)| git.with_config(key, value))
}

/// Servidor del mensaje de error, para el título (`git.casa.test:8443`).
fn error_host(error: &str) -> String {
    freekraken_git_cli::certificate_failure(error).map_or_default(|server| {
        server
            .split_once("://")
            .map_or(server.as_str(), |(_, rest)| rest)
            .trim_end_matches('/')
            .to_owned()
    })
}

/// Campo con la CA de un ámbito y los botones para cambiarla o quitarla.
fn ca_field(ws: &Entity<Workspace>, scope: ConfigScope) -> SettingField<SharedString> {
    let ws = ws.clone();
    SettingField::render(move |_, _, cx| {
        let info = &ws.read(cx).credentials.connection;
        let (current, available) = match scope {
            ConfigScope::Global => (info.global_ca.clone(), true),
            ConfigScope::Repo => (info.repo_ca.clone(), info.repo_open),
        };
        let id = match scope {
            ConfigScope::Global => "global",
            ConfigScope::Repo => "repo",
        };
        let (change, clear) = (ws.clone(), ws.clone());
        h_flex()
            .gap_2()
            .child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(current.clone().unwrap_or_else(|| {
                        if available {
                            t("connection.ca_none")
                        } else {
                            t("connection.no_repo")
                        }
                    })),
            )
            .child(
                Button::new(SharedString::from(format!("ca-{id}-change")))
                    .outline()
                    .small()
                    .label(t("connection.ca_change"))
                    .disabled(!available)
                    .on_click(move |_, window, cx| {
                        change.update(cx, |ws, cx| ws.prompt_custom_ca(scope, window, cx));
                    }),
            )
            .when(current.is_some(), |this| {
                this.child(
                    Button::new(SharedString::from(format!("ca-{id}-clear")))
                        .ghost()
                        .small()
                        .label(t("connection.ca_clear"))
                        .on_click(move |_, window, cx| {
                            clear.update(cx, |ws, cx| {
                                if let Err(err) = ws.set_custom_ca(scope, None, cx) {
                                    crate::view::notify_error(window, err, cx);
                                }
                            });
                        }),
                )
            })
    })
}

/// Lista de servidores aceptados sin verificar, con «volver a verificar».
fn unverified_field(ws: &Entity<Workspace>) -> SettingField<SharedString> {
    let ws = ws.clone();
    SettingField::render(move |_, _, cx| {
        let workspace = ws.read(cx);
        let connection = &workspace.credentials.connection;
        let mut servers: Vec<(String, bool)> = connection
            .unverified
            .iter()
            .map(|s| (s.clone(), true))
            .collect();
        for (server, _) in &workspace.credentials.trusted_servers {
            if !servers.iter().any(|(s, _)| s == server) {
                servers.push((server.clone(), false));
            }
        }
        let pinned = connection.pinned.clone();
        let muted = cx.theme().muted_foreground;
        v_flex()
            .gap_1()
            .when(servers.is_empty(), |this| {
                this.child(
                    div()
                        .text_xs()
                        .text_color(muted)
                        .child(t("connection.unverified_none")),
                )
            })
            .children(
                servers
                    .into_iter()
                    .enumerate()
                    .map(|(ix, (server, persistent))| {
                        let ws = ws.clone();
                        let label = if !persistent {
                            t_with("connection.session_only", &[("server", &server)])
                        } else if pinned.contains(&server) {
                            t_with("connection.pinned", &[("server", &server)])
                        } else {
                            t_with("connection.unpinned", &[("server", &server)])
                        };
                        h_flex().gap_2().child(div().text_xs().child(label)).child(
                            Button::new(("verify-again", ix))
                                .ghost()
                                .xsmall()
                                .label(t("connection.verify_again"))
                                .on_click(move |_, window, cx| {
                                    ws.update(cx, |ws, cx| {
                                        if let Err(err) = ws.verify_server_again(&server, cx) {
                                            crate::view::notify_error(window, err, cx);
                                        }
                                    });
                                }),
                        )
                    }),
            )
    })
}

/// Número de credenciales guardadas y «olvidar todas».
fn saved_field(ws: &Entity<Workspace>) -> SettingField<SharedString> {
    let ws = ws.clone();
    SettingField::render(move |_, _, cx| {
        let count = ws.read(cx).credentials.connection.saved_credentials;
        let forget = ws.clone();
        h_flex()
            .gap_2()
            .child(div().text_xs().child(freekraken_i18n::t_count(
                "connection.saved_count",
                count,
                &[],
            )))
            .child(
                Button::new("forget-credentials")
                    .outline()
                    .small()
                    .label(t("connection.forget_all"))
                    .disabled(count == 0)
                    .on_click(move |_, window, cx| {
                        forget.update(cx, |ws, cx| {
                            if let Err(err) = ws.forget_saved_credentials(cx) {
                                crate::view::notify_error(window, err, cx);
                            }
                        });
                    }),
            )
    })
}
