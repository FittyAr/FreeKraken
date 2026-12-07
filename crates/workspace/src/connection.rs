//! Conexiones seguras (AUTH-02 y AUTH-05): CA propia global o por repo,
//! servidores cuyo certificado se acepta sin verificar (durante la sesión o
//! para siempre) y credenciales guardadas en el llavero.
//!
//! Todo se guarda en la configuración de git (`http.sslCAInfo` y
//! `http.<servidor>.sslVerify`), así que vale también para `git` en la
//! terminal; la confianza de la sesión se pasa a cada comando con `-c`.

use std::path::{Path, PathBuf};
use std::rc::Rc;

use freekraken_git_cli::{ConfigScope, GitCli, verify_key};
use freekraken_i18n::{t, t_with};
use freekraken_repo_state::{Operation, Repository};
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
        self.credentials.connection = ConnectionInfo {
            global_ca: base.ssl_ca_info(ConfigScope::Global),
            repo_open: repo_ca.is_some(),
            repo_ca: repo_ca.flatten(),
            unverified: base.unverified_servers(),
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

    /// Acepta el certificado de `server` sin verificarlo: durante la sesión
    /// (cada `git` lleva `-c http.<server>.sslVerify=false`) o para siempre
    /// (en la configuración global de git).
    pub fn trust_server(
        &mut self,
        server: &str,
        persistent: bool,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        if persistent {
            self.base_git_cli()
                .set_server_verification(server, false)
                .map_err(|err| err.to_string())?;
        } else if !self.credentials.trusted_servers.iter().any(|s| s == server) {
            self.credentials.trusted_servers.push(server.to_owned());
            for tab in &self.tabs {
                tab.repo.update(cx, |repo, _| {
                    repo.configure_git(|git| git.with_config(verify_key(server), "false"));
                });
            }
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
        if let Some(ix) = self
            .credentials
            .trusted_servers
            .iter()
            .position(|s| s == server)
        {
            self.credentials.trusted_servers.remove(ix);
            for tab in &self.tabs {
                tab.repo.update(cx, |repo, _| {
                    repo.configure_git(|git| git.with_config(verify_key(server), "true"));
                });
            }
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
        self.credentials.trusted_servers.clone()
    }

    /// Aplica la confianza de la sesión a un repo recién abierto.
    pub(crate) fn apply_session_trust(&self, repo: &mut Repository) {
        for server in &self.credentials.trusted_servers {
            repo.configure_git(|git| git.with_config(verify_key(server), "false"));
        }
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

    /// Tras un fallo por un certificado no verificado: explica el riesgo y
    /// ofrece aceptarlo durante la sesión o para siempre, y repetir `op`.
    #[allow(
        clippy::unused_self,
        reason = "método de la vista por coherencia con el resto"
    )]
    pub(crate) fn offer_certificate_trust(
        &mut self,
        repo: Entity<Repository>,
        server: String,
        op: Operation,
        error: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if window.root::<gpui::base::Root>().flatten().is_none() {
            return;
        }
        let this = cx.entity().downgrade();
        let trust = Rc::new(move |persistent: bool, window: &mut Window, cx: &mut App| {
            let (server, op, repo) = (server.clone(), op.clone(), repo.clone());
            let _ = this.update(cx, |this, cx| {
                match this.trust_server(&server, persistent, cx) {
                    Ok(()) => repo.update(cx, |repo, cx| repo.run(op, cx)),
                    Err(err) => crate::view::notify_error(window, err, cx),
                }
            });
            window.close_dialog(cx);
        });
        let host = error_host(&error);
        window.open_dialog(cx, move |dialog, _, cx| {
            let muted = cx.theme().muted_foreground;
            let (session, always) = (trust.clone(), trust.clone());
            dialog
                .title(t_with("connection.untrusted_title", &[("server", &host)]))
                .w(gpui::px(520.))
                .child(
                    v_flex()
                        .gap_2()
                        .text_sm()
                        .child(t("connection.untrusted_body"))
                        .child(
                            div()
                                .text_color(cx.theme().warning)
                                .child(t("connection.untrusted_warning")),
                        )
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
                        .child(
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
                        ),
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
        let mut servers: Vec<(String, bool)> = workspace
            .credentials
            .connection
            .unverified
            .iter()
            .map(|s| (s.clone(), true))
            .collect();
        for server in &workspace.credentials.trusted_servers {
            if !servers.iter().any(|(s, _)| s == server) {
                servers.push((server.clone(), false));
            }
        }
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
                        let label = if persistent {
                            server.clone()
                        } else {
                            t_with("connection.session_only", &[("server", &server)])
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
