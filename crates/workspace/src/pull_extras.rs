//! Extras de los PRs: pasos de cada comprobación y «relanzar todos»
//! (PR-06), sugerencias de código de la revisión (PR-03) y poda de las
//! ramas locales de PRs de forks ya cerrados (PR-05).

use std::rc::Rc;

use freekraken_hosting::{
    CheckStatus, CheckStep, ReviewComment, Suggestion, apply_suggestion, apply_suggestions,
};
use freekraken_i18n::{t, t_with};
use freekraken_repo_state::Operation;
use freekraken_telemetry::ACTIVITY_TARGET;
use freekraken_ui::IconName;
use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::checkbox::Checkbox;
use gpui::component::{ActiveTheme as _, Disableable as _, Icon, Sizable as _, h_flex, v_flex};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, AppContext as _, Context, InteractiveElement as _, IntoElement as _,
    ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _, Window, div,
};

use crate::Workspace;
use crate::hosting::Remote;
use crate::pulls::{check_badge, muted, section_title};

impl Workspace {
    // ── Pasos de las comprobaciones (PR-06) ────────────────────────────────

    /// Despliega u oculta los pasos de la comprobación `ix` del PR abierto,
    /// y los pide al proveedor la primera vez.
    pub(crate) fn toggle_check_steps(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(view) = &mut self.hosting.view else {
            return;
        };
        if view.steps.remove(&ix).is_some() {
            cx.notify();
            return;
        }
        let Remote::Ready(detail) = &view.detail else {
            return;
        };
        let Some(check) = detail.checks.get(ix).cloned() else {
            return;
        };
        let item = view.item;
        let Some(hosting) = self.hosting.repos.get(&view.repo) else {
            return;
        };
        let Some(account) = hosting.account.clone() else {
            return;
        };
        let repo = hosting.repo.clone();
        let host = self.host_for(&account);
        if let Some(view) = &mut self.hosting.view {
            view.steps.insert(ix, Remote::Loading);
        }
        let task = cx.background_spawn(async move { host?.check_steps(&repo, &check) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                if let Some(view) = &mut this.hosting.view
                    && view.item == item
                    && view.steps.contains_key(&ix)
                {
                    let steps = match result {
                        Ok(steps) => Remote::Ready(steps),
                        // Sin API de pasos: se dice en vez de quedar vacío.
                        Err(freekraken_hosting::HostError::Unsupported) => {
                            Remote::Failed(t("pulls.steps_unsupported"))
                        }
                        Err(err) => Remote::Failed(err.to_string()),
                    };
                    view.steps.insert(ix, steps);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Relanza todas las comprobaciones del PR, no solo las fallidas.
    pub(crate) fn rerun_all_checks(
        &mut self,
        number: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.hosting_call(
            t("pulls.rerun_all_started"),
            false,
            move |host, repo| host.rerun_all_checks(repo, number),
            window,
            cx,
        );
    }

    /// Pasos de la comprobación `ix`, si está desplegada.
    pub(crate) fn render_check_steps(&self, ix: usize, cx: &Context<Self>) -> Option<AnyElement> {
        let steps = self.hosting.view.as_ref()?.steps.get(&ix)?;
        let content = match steps {
            Remote::Idle | Remote::Loading => muted(t("right.loading"), cx).into_any_element(),
            Remote::Failed(err) => muted(err.clone(), cx).into_any_element(),
            Remote::Ready(steps) if steps.is_empty() => {
                muted(t("pulls.steps_none"), cx).into_any_element()
            }
            Remote::Ready(steps) => v_flex()
                .gap_1()
                .children(
                    steps
                        .iter()
                        .enumerate()
                        .map(|(step_ix, step)| step_row(ix, step_ix, step, cx)),
                )
                .into_any_element(),
        };
        Some(
            div()
                .pl_6()
                .border_l_1()
                .border_color(cx.theme().border)
                .child(content)
                .into_any_element(),
        )
    }

    // ── Sugerencias de código (PR-03) ──────────────────────────────────────

    /// Sugerencias de los comentarios de revisión del PR abierto, con
    /// «Aplicar» si la rama del PR es la activa, y casillas para aplicar
    /// varias en un commit.
    #[allow(
        clippy::too_many_lines,
        reason = "cabecera con el commit en lote y una fila por sugerencia"
    )]
    pub(crate) fn render_suggestions(
        &self,
        source_branch: &str,
        number: u64,
        comments: &[ReviewComment],
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let suggestions: Vec<Suggestion> = comments
            .iter()
            .flat_map(freekraken_hosting::suggestions)
            .collect();
        if suggestions.is_empty() {
            return None;
        }
        let head = self.active_tab().and_then(|tab| {
            tab.repo
                .read(cx)
                .snapshot()?
                .refs
                .branches
                .iter()
                .find(|b| b.is_head)
                .map(|b| b.name.clone())
        });
        let checked_out = head
            .as_deref()
            .is_some_and(|head| head == source_branch || head == crate::pulls::pull_branch(number));
        let theme = cx.theme().clone();
        let picked: std::collections::BTreeSet<usize> = self
            .hosting
            .view
            .as_ref()
            .map_or_default(|v| v.picked.clone());
        let picked_count = picked.len();
        let rows = suggestions.into_iter().enumerate().map(|(ix, suggestion)| {
            let lines = if suggestion.start == suggestion.end {
                suggestion.end.to_string()
            } else {
                format!("{}-{}", suggestion.start, suggestion.end)
            };
            let place = format!("{}:{lines} · {}", suggestion.path, suggestion.author);
            let replacement = if suggestion.replacement.is_empty() {
                t("pulls.suggestion_delete")
            } else {
                suggestion.replacement.trim_end().to_owned()
            };
            v_flex()
                .gap_1()
                .p_2()
                .rounded(theme.radius)
                .bg(theme.secondary)
                .child(
                    h_flex()
                        .gap_2()
                        .when(checked_out, |this| {
                            this.child(
                                Checkbox::new(("pull-suggestion-pick", ix))
                                    .checked(picked.contains(&ix))
                                    .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                                        if let Some(view) = &mut this.hosting.view {
                                            if *checked {
                                                view.picked.insert(ix);
                                            } else {
                                                view.picked.remove(&ix);
                                            }
                                            cx.notify();
                                        }
                                    })),
                            )
                        })
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(place),
                        )
                        .child(
                            Button::new(("pull-suggestion", ix))
                                .xsmall()
                                .label(t("pulls.suggestion_apply"))
                                .disabled(!checked_out)
                                .when(!checked_out, |this| {
                                    this.tooltip(t("pulls.suggestion_checkout"))
                                })
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.apply_review_suggestion(suggestion.clone(), window, cx);
                                })),
                        ),
                )
                .child(
                    div()
                        .text_xs()
                        .font_family(theme.mono_font_family.clone())
                        .whitespace_normal()
                        .child(replacement),
                )
        });
        let rows: Vec<_> = rows.collect();
        Some(
            v_flex()
                .gap_2()
                .child(
                    h_flex()
                        .gap_2()
                        .child(section_title(&t("pulls.suggestions"), cx))
                        .child(div().flex_1())
                        .when(checked_out && picked_count > 0, |this| {
                            this.child(
                                Button::new("pull-suggestions-commit")
                                    .xsmall()
                                    .primary()
                                    .label(t_with(
                                        "pulls.suggestions_commit",
                                        &[("count", &picked_count.to_string())],
                                    ))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.confirm_picked_suggestions(number, window, cx);
                                    })),
                            )
                        }),
                )
                .children(rows)
                .into_any_element(),
        )
    }

    /// Pide confirmar las sugerencias marcadas y las aplica en un solo
    /// commit con solo sus archivos.
    fn confirm_picked_suggestions(
        &mut self,
        number: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(view) = &self.hosting.view else {
            return;
        };
        let all: Vec<Suggestion> = view
            .review_comments
            .iter()
            .flat_map(freekraken_hosting::suggestions)
            .collect();
        let picked: Vec<Suggestion> = view
            .picked
            .iter()
            .filter_map(|ix| all.get(*ix).cloned())
            .collect();
        if picked.is_empty() {
            return;
        }
        let list = picked
            .iter()
            .map(|s| format!("• {}:{}-{} · {}", s.path, s.start, s.end, s.author))
            .collect::<Vec<_>>()
            .join("\n");
        let message = t_with(
            "pulls.suggestions_message",
            &[("number", &number.to_string())],
        );
        let body = t_with(
            "pulls.suggestions_commit_body",
            &[
                ("count", &picked.len().to_string()),
                ("list", &list),
                ("message", &message),
            ],
        );
        let picked = Rc::new(picked);
        self.confirm(
            t("pulls.suggestions_commit_title"),
            body,
            t("pulls.suggestions_commit_ok"),
            false,
            Rc::new(move |this, window, cx| {
                this.commit_suggestions(picked.as_ref().clone(), message.clone(), window, cx);
            }),
            window,
            cx,
        );
    }

    /// Escribe las sugerencias (las de un mismo archivo, juntas) y hace un
    /// commit con solo esos archivos. Si alguna ya no cabe o se pisa con
    /// otra, no se toca nada.
    fn commit_suggestions(
        &mut self,
        picked: Vec<Suggestion>,
        message: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.active_tab() else {
            return;
        };
        let repo = tab.repo.clone();
        let root = repo.read(cx).path().to_path_buf();
        let task = cx.background_spawn(async move {
            let mut by_path: std::collections::BTreeMap<String, Vec<&Suggestion>> =
                std::collections::BTreeMap::new();
            for suggestion in &picked {
                by_path
                    .entry(suggestion.path.clone())
                    .or_default()
                    .push(suggestion);
            }
            // Primero se calcula todo; solo si todo cabe se escribe.
            let mut pending = Vec::with_capacity(by_path.len());
            for (path, list) in &by_path {
                let file = root.join(path);
                let content = std::fs::read_to_string(&file).map_err(|err| err.to_string())?;
                let updated = apply_suggestions(&content, list)
                    .ok_or_else(|| t_with("pulls.suggestions_conflict", &[("path", path)]))?;
                pending.push((file, std::path::PathBuf::from(path), updated));
            }
            let mut paths = Vec::with_capacity(pending.len());
            for (file, path, updated) in pending {
                std::fs::write(&file, updated).map_err(|err| err.to_string())?;
                paths.push(path);
            }
            Ok::<_, String>(paths)
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok(paths) => {
                    if let Some(view) = &mut this.hosting.view {
                        view.picked.clear();
                    }
                    // Al acabar, se ofrece publicar la rama.
                    this.hosting.push_after_suggestions =
                        this.active_repo().map(|repo| repo.entity_id());
                    this.run_operation(
                        Operation::CommitPaths {
                            paths,
                            options: freekraken_git_cli::CommitOptions {
                                message,
                                ..freekraken_git_cli::CommitOptions::default()
                            },
                        },
                        cx,
                    );
                }
                Err(err) => crate::view::notify_error(window, err, cx),
            });
        })
        .detach();
    }

    /// Escribe la sugerencia en el archivo del árbol de trabajo. El cambio
    /// queda sin confirmar, para revisarlo antes del commit.
    fn apply_review_suggestion(
        &mut self,
        suggestion: Suggestion,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.active_tab() else {
            return;
        };
        let repo = tab.repo.clone();
        let path = repo.read(cx).path().join(&suggestion.path);
        let task = cx.background_spawn(async move {
            let content = std::fs::read_to_string(&path).map_err(|err| err.to_string())?;
            let Some(updated) = apply_suggestion(&content, &suggestion) else {
                return Err(t("pulls.suggestion_outdated"));
            };
            std::fs::write(&path, updated).map_err(|err| err.to_string())?;
            Ok(suggestion.path)
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |_, window, cx| match result {
                Ok(path) => {
                    tracing::info!(
                        target: ACTIVITY_TARGET,
                        "{}",
                        t_with("pulls.suggestion_applied", &[("path", &path)])
                    );
                    repo.update(cx, freekraken_repo_state::Repository::reload);
                }
                Err(err) => crate::view::notify_error(window, err, cx),
            });
        })
        .detach();
    }

    // ── Poda de ramas de PRs cerrados (PR-05) ──────────────────────────────

    /// Ramas locales `pr/N` (las que se crean al traer un PR de un fork)
    /// cuyo PR ya no está abierto. La rama activa no se cuenta.
    fn stale_pull_branches(&self, cx: &Context<Self>) -> Vec<String> {
        let Some(tab) = self.active_tab() else {
            return Vec::new();
        };
        let Some(prs) = self.active_hosting().and_then(|h| h.prs.ready()) else {
            return Vec::new();
        };
        let Some(snapshot) = tab.repo.read(cx).snapshot() else {
            return Vec::new();
        };
        snapshot
            .refs
            .branches
            .iter()
            .filter(|b| !b.is_head)
            .filter_map(|b| {
                let number = b.name.strip_prefix("pr/")?.parse::<u64>().ok()?;
                (!prs.iter().any(|pr| pr.number == number)).then(|| b.name.clone())
            })
            .collect()
    }

    /// Aviso en la sección de PRs con las ramas que se pueden podar.
    pub(crate) fn prune_pulls_row(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let stale = self.stale_pull_branches(cx);
        if stale.is_empty() {
            return None;
        }
        let text = t_with("pulls.prune_hint", &[("count", &stale.len().to_string())]);
        Some(
            crate::hosting::hint_row("pulls-prune", text, cx)
                .on_click(cx.listener(|this, _, window, cx| this.confirm_prune_pulls(window, cx)))
                .into_any_element(),
        )
    }

    fn confirm_prune_pulls(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let stale = self.stale_pull_branches(cx);
        if stale.is_empty() {
            return;
        }
        let body = t_with(
            "pulls.prune_body",
            &[
                ("count", &stale.len().to_string()),
                ("branches", &stale.join(", ")),
            ],
        );
        self.confirm(
            t("pulls.prune_title"),
            body,
            t("pulls.prune_ok"),
            true,
            Rc::new(move |this, _, cx| {
                for name in &stale {
                    this.run_operation(
                        Operation::DeleteBranch {
                            name: name.clone(),
                            force: true,
                        },
                        cx,
                    );
                }
            }),
            window,
            cx,
        );
    }
}

/// Paso de un job: estado, nombre y enlace a su registro si lo hay.
fn step_row(check: usize, ix: usize, step: &CheckStep, cx: &Context<Workspace>) -> AnyElement {
    let url = step.url.clone();
    h_flex()
        .id(SharedString::from(format!("pull-step-{check}-{ix}")))
        .gap_2()
        .text_xs()
        .child(check_badge(step.status, cx))
        .child(div().flex_1().min_w_0().truncate().child(step.name.clone()))
        .when_some(url, |this, url| {
            this.cursor_pointer()
                .child(Icon::new(IconName::ExternalLink).xsmall())
                .on_click(move |_, _, cx| cx.open_url(&url))
        })
        .into_any_element()
}

/// Hay comprobaciones terminadas que se pueden relanzar.
pub(crate) fn can_rerun_all(statuses: impl IntoIterator<Item = CheckStatus>) -> bool {
    statuses
        .into_iter()
        .any(|s| !matches!(s, CheckStatus::Pending))
}
