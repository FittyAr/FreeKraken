//! Diálogos para errores de operaciones que tienen arreglo: cambios locales
//! que se sobrescribirían (BR-03), un hook que rechazó la operación
//! (HOOK-02) y un repo de otro usuario que git no quiere abrir (ERR-01).

use std::path::PathBuf;

use freekraken_git_cli::{HookFailure, LocalChanges};
use freekraken_i18n::{t, t_with};
use freekraken_repo_state::{Operation, Repository};
use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::{ActiveTheme as _, WindowExt as _, h_flex, v_flex};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AppContext as _, Context, Entity, InteractiveElement as _, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, Window, div, px,
};

use crate::Workspace;

/// Arreglo que se ofrece para un error, si hay alguno.
pub(crate) enum Remedy {
    /// Cambiar de rama guardando o descartando los cambios, o repetir la
    /// operación con autostash.
    Overwritten {
        files: Vec<PathBuf>,
        op: Operation,
    },
    Hook {
        failure: HookFailure,
        op: Operation,
    },
    Ownership(PathBuf),
}

/// Si el error de `op` tiene un arreglo que se pueda ofrecer.
pub(crate) fn remedy(
    repo: &Entity<Repository>,
    kind: &str,
    op: &Operation,
    err: &str,
    cx: &gpui::App,
) -> Option<Remedy> {
    if let Some(path) = freekraken_git_cli::dubious_ownership(err) {
        return Some(Remedy::Ownership(path));
    }
    if let Some(files) = freekraken_git_cli::local_changes_overwritten(err) {
        let retry = matches!(
            op,
            Operation::Checkout {
                changes: LocalChanges::Keep,
                ..
            } | Operation::CheckoutRemote {
                changes: LocalChanges::Keep,
                ..
            } | Operation::Pull(_)
                | Operation::Merge { .. }
        );
        if retry {
            return Some(Remedy::Overwritten {
                files,
                op: op.clone(),
            });
        }
    }
    let hookable = match op {
        Operation::Commit(options) => !options.no_verify,
        Operation::Push(_) => true,
        _ => false,
    };
    if hookable && let Some(failure) = repo.read(cx).git().hook_failure(kind, err) {
        return Some(Remedy::Hook {
            failure,
            op: op.clone(),
        });
    }
    None
}

/// Operación con otra forma de tratar los cambios locales.
fn with_changes(op: &Operation, changes: LocalChanges) -> Option<Operation> {
    match op.clone() {
        Operation::Checkout { target, detach, .. } => Some(Operation::Checkout {
            target,
            detach,
            changes,
        }),
        Operation::CheckoutRemote { remote_branch, .. } => Some(Operation::CheckoutRemote {
            remote_branch,
            changes,
        }),
        _ => None,
    }
}

/// La misma operación sin hooks (solo el commit: el push sin hooks no se
/// ofrece, porque el `pre-push` suele proteger el remoto).
fn without_hooks(op: &Operation) -> Option<Operation> {
    match op.clone() {
        Operation::Commit(mut options) => {
            options.no_verify = true;
            Some(Operation::Commit(options))
        }
        _ => None,
    }
}

impl Workspace {
    /// Muestra el diálogo del arreglo. Devuelve `false` si no hay ventana
    /// donde mostrarlo (y el error se notifica como siempre).
    pub(crate) fn offer_remedy(
        &mut self,
        remedy: Remedy,
        repo: &Entity<Repository>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if window.root::<gpui::base::Root>().flatten().is_none() {
            return false;
        }
        match remedy {
            Remedy::Overwritten { files, op } => {
                self.offer_overwritten(files, op, repo, window, cx);
            }
            Remedy::Hook { failure, op } => self.offer_hook_bypass(failure, op, repo, window, cx),
            Remedy::Ownership(path) => self.offer_trust(path, repo, window, cx),
        }
        true
    }

    #[allow(clippy::unused_self, reason = "se llama como acción del Workspace")]
    fn offer_overwritten(
        &mut self,
        files: Vec<PathBuf>,
        op: Operation,
        repo: &Entity<Repository>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let repo = repo.clone();
        let theme = cx.theme().clone();
        window.open_dialog(cx, move |dialog, _, _| {
            let (op, repo) = (op.clone(), repo.clone());
            let checkout = with_changes(&op, LocalChanges::Stash).is_some();
            let list = files
                .iter()
                .take(12)
                .map(|f| f.display().to_string())
                .collect::<Vec<_>>();
            let more = files.len().saturating_sub(list.len());
            let run = move |op: Operation, repo: Entity<Repository>| {
                move |_: &gpui::ClickEvent, window: &mut Window, cx: &mut gpui::App| {
                    window.close_dialog(cx);
                    let op = op.clone();
                    repo.update(cx, |repo, cx| repo.run(op, cx));
                }
            };
            let mut footer = h_flex().w_full().justify_end().gap_2().child(
                Button::new("overwritten-cancel")
                    .label(t("wip.cancel"))
                    .on_click(|_, window, cx| window.close_dialog(cx)),
            );
            if checkout {
                if let Some(discard) = with_changes(&op, LocalChanges::Discard) {
                    footer = footer.child(
                        Button::new("overwritten-discard")
                            .danger()
                            .label(t("errors.overwritten_discard"))
                            .on_click(run(discard, repo.clone())),
                    );
                }
                if let Some(stash) = with_changes(&op, LocalChanges::Stash) {
                    footer = footer.child(
                        div().debug_selector(|| "overwritten-stash".into()).child(
                            Button::new("overwritten-stash")
                                .primary()
                                .label(t("errors.overwritten_stash"))
                                .on_click(run(stash, repo.clone())),
                        ),
                    );
                }
            } else {
                footer = footer.child(
                    div()
                        .debug_selector(|| "overwritten-autostash".into())
                        .child(
                            Button::new("overwritten-autostash")
                                .primary()
                                .label(t("errors.overwritten_autostash"))
                                .on_click(run(
                                    Operation::Autostash(Box::new(op.clone())),
                                    repo.clone(),
                                )),
                        ),
                );
            }
            dialog
                .title(t("errors.overwritten_title"))
                .w(px(520.))
                .child(
                    v_flex()
                        .gap_2()
                        .text_sm()
                        .child(t(if checkout {
                            "errors.overwritten_checkout"
                        } else {
                            "errors.overwritten_merge"
                        }))
                        .child(
                            v_flex()
                                .p_2()
                                .rounded(theme.radius)
                                .bg(theme.muted)
                                .text_xs()
                                .font_family(theme.mono_font_family.clone())
                                .children(list.into_iter().map(|f| div().child(f)))
                                .when(more > 0, |this| {
                                    this.child(t_with(
                                        "errors.overwritten_more",
                                        &[("count", &more.to_string())],
                                    ))
                                }),
                        ),
                )
                .footer(footer)
        });
    }

    #[allow(clippy::unused_self, reason = "se llama como acción del Workspace")]
    fn offer_hook_bypass(
        &mut self,
        failure: HookFailure,
        op: Operation,
        repo: &Entity<Repository>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let repo = repo.clone();
        let theme = cx.theme().clone();
        window.open_dialog(cx, move |dialog, _, _| {
            let (op, repo) = (op.clone(), repo.clone());
            let bypass = without_hooks(&op);
            let output = failure.output.clone();
            dialog
                .title(t_with("errors.hook_title", &[("hook", &failure.hook)]))
                .w(px(640.))
                .child(
                    v_flex()
                        .gap_2()
                        .text_sm()
                        .child(t_with("errors.hook_body", &[("hook", &failure.hook)]))
                        .child(
                            div()
                                .id("hook-output")
                                .max_h(px(280.))
                                .overflow_y_scroll()
                                .p_2()
                                .rounded(theme.radius)
                                .bg(theme.muted)
                                .text_xs()
                                .font_family(theme.mono_font_family.clone())
                                .whitespace_normal()
                                .child(output.clone()),
                        ),
                )
                .footer(
                    h_flex()
                        .w_full()
                        .justify_end()
                        .gap_2()
                        .child(
                            Button::new("hook-copy")
                                .ghost()
                                .label(t("errors.copy_output"))
                                .on_click(move |_, _, cx| {
                                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                                        output.clone(),
                                    ));
                                }),
                        )
                        .child(
                            Button::new("hook-close")
                                .label(t("wip.cancel"))
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .when_some(bypass, |this, bypass| {
                            this.child(
                                div().debug_selector(|| "hook-bypass".into()).child(
                                    Button::new("hook-bypass")
                                        .warning()
                                        .label(t("errors.hook_commit_anyway"))
                                        .on_click(move |_, window, cx| {
                                            window.close_dialog(cx);
                                            let op = bypass.clone();
                                            repo.update(cx, |repo, cx| repo.run(op, cx));
                                        }),
                                ),
                            )
                        }),
                )
        });
    }

    #[allow(clippy::unused_self, reason = "se llama como acción del Workspace")]
    fn offer_trust(
        &mut self,
        path: PathBuf,
        repo: &Entity<Repository>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let repo = repo.clone();
        window.open_dialog(cx, move |dialog, _, _| {
            let (path, repo) = (path.clone(), repo.clone());
            let shown = path.display().to_string();
            dialog
                .title(t("errors.ownership_title"))
                .w(px(520.))
                .child(
                    v_flex()
                        .gap_2()
                        .text_sm()
                        .child(t_with("errors.ownership_body", &[("path", &shown)]))
                        .child(t("errors.ownership_hint")),
                )
                .footer(
                    h_flex()
                        .w_full()
                        .justify_end()
                        .gap_2()
                        .child(
                            Button::new("ownership-cancel")
                                .label(t("wip.cancel"))
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(
                            Button::new("ownership-trust")
                                .warning()
                                .label(t("errors.ownership_trust"))
                                .on_click(move |_, window, cx| {
                                    window.close_dialog(cx);
                                    let git = repo.read(cx).git().clone();
                                    let path = path.clone();
                                    let repo = repo.clone();
                                    let task =
                                        cx.background_spawn(
                                            async move { git.trust_directory(&path) },
                                        );
                                    window
                                        .spawn(cx, async move |cx| {
                                            let result = task.await;
                                            let _ = cx.update(|window, cx| match result {
                                                Ok(_) => {
                                                    repo.update(cx, Repository::reload);
                                                }
                                                Err(err) => crate::view::notify_error(
                                                    window,
                                                    err.to_string(),
                                                    cx,
                                                ),
                                            });
                                        })
                                        .detach();
                                }),
                        ),
                )
        });
    }
}
