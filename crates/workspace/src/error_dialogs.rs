//! Diálogos de error con acciones (ERR-01): git no encontrado, editor o
//! terminal no encontrados y fallo al mover a la papelera.

use freekraken_i18n::{t, t_with};
use freekraken_launcher::AppKind;
use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::{ActiveTheme as _, WindowExt as _, h_flex, v_flex};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AppContext as _, Context, InteractiveElement as _, ParentElement as _, Styled as _, Window,
    div, px,
};

use crate::Workspace;
use crate::ref_menu::MenuAction;

/// Página de descargas de git.
const GIT_DOWNLOAD_URL: &str = "https://git-scm.com/downloads";

/// Qué falló al abrir una app externa.
pub(crate) enum MissingApp {
    /// No hay ninguna detectada ni elegida.
    NotFound(AppKind),
    /// La elegida no se pudo lanzar.
    Failed {
        kind: AppKind,
        name: String,
        error: String,
    },
}

impl Workspace {
    /// Comprueba en segundo plano que git esté instalado y, si no, lo
    /// explica con un diálogo (ERR-01).
    pub(crate) fn check_git_installed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // En los tests (sin vigilancia de archivos) no se lanzan programas.
        if !self.services.watch_files {
            return;
        }
        let task = cx.background_spawn(async move {
            let dir = std::env::current_dir().unwrap_or_else(|_| std::env::temp_dir());
            freekraken_git_cli::GitCli::new(dir).version()
        });
        cx.spawn_in(window, async move |this, cx| {
            if task.await.is_some() {
                return;
            }
            let _ = this.update_in(cx, Self::offer_git_missing);
        })
        .detach();
    }

    /// Diálogo de git no encontrado: cómo instalarlo y volver a comprobar.
    pub(crate) fn offer_git_missing(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if window.root::<gpui::base::Root>().flatten().is_none() {
            tracing::error!("no se encontró el programa git");
            return;
        }
        if self.daily.git_missing_shown {
            return;
        }
        self.daily.git_missing_shown = true;
        let this = cx.entity().downgrade();
        let theme = cx.theme().clone();
        window.open_dialog(cx, move |dialog, _, _| {
            let this = this.clone();
            dialog
                .title(t("errors.git_missing_title"))
                .w(px(520.))
                .on_close({
                    let this = this.clone();
                    move |_, _, cx| {
                        let _ = this.update(cx, |this, _| this.daily.git_missing_shown = false);
                    }
                })
                .child(
                    v_flex()
                        .gap_2()
                        .text_sm()
                        .child(t("errors.git_missing_body"))
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(t("errors.git_missing_hint")),
                        ),
                )
                .footer(
                    h_flex()
                        .w_full()
                        .justify_end()
                        .gap_2()
                        .child(
                            Button::new("git-missing-close")
                                .label(t("wip.cancel"))
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(
                            Button::new("git-missing-retry")
                                .label(t("errors.git_missing_retry"))
                                .on_click(move |_, window, cx| {
                                    window.close_dialog(cx);
                                    let _ = this.update(cx, |this, cx| {
                                        this.daily.git_missing_shown = false;
                                        this.recheck_git(window, cx);
                                    });
                                }),
                        )
                        .child(
                            Button::new("git-missing-download")
                                .primary()
                                .label(t("errors.git_missing_download"))
                                .on_click(|_, _, cx| cx.open_url(GIT_DOWNLOAD_URL)),
                        ),
                )
        });
    }

    /// Vuelve a buscar git; si ya está, lo dice; si no, repite el diálogo.
    #[allow(clippy::unused_self, reason = "acción del Workspace")]
    fn recheck_git(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let task = cx.background_spawn(async move {
            // En Windows, git pudo instalarse con la app abierta.
            freekraken_git_cli::refresh_system_path();
            let dir = std::env::current_dir().unwrap_or_else(|_| std::env::temp_dir());
            freekraken_git_cli::GitCli::new(dir).version()
        });
        cx.spawn_in(window, async move |this, cx| {
            let version = task.await;
            let _ = this.update_in(cx, |this, window, cx| match version {
                Some(version) => crate::view::notify_info(
                    window,
                    t_with("errors.git_found", &[("version", &version)]),
                    cx,
                ),
                None => this.offer_git_missing(window, cx),
            });
        })
        .detach();
    }

    /// Diálogo de editor o terminal que no se encontró o no se pudo abrir,
    /// con acceso a Preferencias para elegir otro.
    #[allow(clippy::unused_self, reason = "acción del Workspace")]
    pub(crate) fn offer_missing_app(
        &mut self,
        missing: &MissingApp,
        retry: Option<MenuAction>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (title, body) = match missing {
            MissingApp::NotFound(AppKind::Editor) => {
                (t("errors.editor_missing_title"), t("tools.no_editor"))
            }
            MissingApp::NotFound(AppKind::Terminal) => {
                (t("errors.terminal_missing_title"), t("tools.no_terminal"))
            }
            MissingApp::Failed { name, error, .. } => (
                t_with("errors.app_failed_title", &[("app", name)]),
                t_with("tools.failed", &[("app", name), ("error", error)]),
            ),
        };
        if window.root::<gpui::base::Root>().flatten().is_none() {
            tracing::warn!("{title}: {body}");
            return;
        }
        let hint = match missing {
            MissingApp::NotFound(kind) | MissingApp::Failed { kind, .. } => match *kind {
                AppKind::Editor => t("errors.editor_missing_hint"),
                AppKind::Terminal => t("errors.terminal_missing_hint"),
            },
        };
        let this = cx.entity().downgrade();
        let theme = cx.theme().clone();
        window.open_dialog(cx, move |dialog, _, _| {
            let this = this.clone();
            let retry = retry.clone();
            dialog
                .title(title.clone())
                .w(px(480.))
                .child(
                    v_flex().gap_2().text_sm().child(body.clone()).child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(hint.clone()),
                    ),
                )
                .footer(
                    h_flex()
                        .w_full()
                        .justify_end()
                        .gap_2()
                        .child(
                            Button::new("missing-app-close")
                                .label(t("wip.cancel"))
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .when_some(retry, |footer, retry| {
                            let this = this.clone();
                            footer.child(
                                Button::new("missing-app-retry")
                                    .label(t("errors.retry"))
                                    .on_click(move |_, window, cx| {
                                        window.close_dialog(cx);
                                        let retry = retry.clone();
                                        let _ = this.update(cx, |this, cx| retry(this, window, cx));
                                    }),
                            )
                        })
                        .child(
                            Button::new("missing-app-prefs")
                                .primary()
                                .label(t("errors.open_preferences"))
                                .on_click(move |_, window, cx| {
                                    window.close_dialog(cx);
                                    let _ = this.update(cx, |this, cx| {
                                        if !this.is_preferences_open() {
                                            this.toggle_preferences(cx);
                                        }
                                    });
                                }),
                        ),
                )
        });
    }

    /// Diálogo de fallo de la papelera: reintentar o borrar sin papelera
    /// (no se puede deshacer).
    #[allow(clippy::unused_self, reason = "acción del Workspace")]
    pub(crate) fn offer_trash_failed(
        &mut self,
        name: String,
        error: String,
        retry: MenuAction,
        delete: MenuAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if window.root::<gpui::base::Root>().flatten().is_none() {
            tracing::warn!(%error, "no se pudo mover a la papelera");
            return;
        }
        let this = cx.entity().downgrade();
        let theme = cx.theme().clone();
        window.open_dialog(cx, move |dialog, _, _| {
            let run = |action: MenuAction| {
                let this = this.clone();
                move |_: &gpui::ClickEvent, window: &mut Window, cx: &mut gpui::App| {
                    window.close_dialog(cx);
                    let action = action.clone();
                    let _ = this.update(cx, |this, cx| action(this, window, cx));
                }
            };
            dialog
                .title(t("errors.trash_title"))
                .w(px(520.))
                .child(
                    v_flex()
                        .gap_2()
                        .text_sm()
                        .child(t_with("errors.trash_body", &[("name", &name)]))
                        .child(
                            div()
                                .id("trash-error")
                                .p_2()
                                .rounded(theme.radius)
                                .bg(theme.muted)
                                .text_xs()
                                .font_family(theme.mono_font_family.clone())
                                .child(error.clone()),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(t("errors.trash_hint")),
                        ),
                )
                .footer(
                    h_flex()
                        .w_full()
                        .justify_end()
                        .gap_2()
                        .child(
                            Button::new("trash-cancel")
                                .label(t("wip.cancel"))
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(
                            Button::new("trash-delete")
                                .danger()
                                .label(t("errors.trash_delete"))
                                .on_click(run(delete.clone())),
                        )
                        .child(
                            Button::new("trash-retry")
                                .primary()
                                .label(t("errors.retry"))
                                .on_click(run(retry.clone())),
                        ),
                )
        });
    }
}
