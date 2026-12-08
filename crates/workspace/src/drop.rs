//! Arrastrar y soltar en el panel izquierdo y en el grafo (OP-11, OP-17):
//! una rama sobre otra rama, una remota o un commit (fusionar, rebase,
//! rebase interactivo, avance rápido, reset, publicar, fijar upstream y
//! crear un PR) y un commit sobre una rama (cherry-pick).

use freekraken_git::Oid;
use freekraken_graph_view::{DraggedCommit, DraggedRef, DropTarget};
use freekraken_i18n::{t, t_with};
use freekraken_repo_state::{MergeMode, Operation, RepoSnapshot, ResetMode};
use gpui::component::button::{Button, ButtonVariants};
use gpui::component::{WindowExt as _, h_flex, v_flex};
use gpui::prelude::FluentBuilder as _;
use gpui::{AppContext as _, Context, ParentElement as _, Styled as _, Window, div, px};

use crate::Workspace;

/// Lo que se arrastró.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Dragged {
    Branch(DraggedRef),
    Commit(DraggedCommit),
}

/// Lo que hace falta saber del repo para decidir qué ofrecer.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct DropContext {
    /// Rama actual.
    pub current: Option<String>,
    /// Remoto y nombre de la rama remota de destino (`origin`, `tema`).
    pub remote_target: Option<(String, String)>,
    /// Remoto del proveedor con cuenta (se pueden crear PRs).
    pub pull_remote: Option<String>,
    /// Ramas de ese remoto (sin el prefijo), bases posibles de un PR.
    pub pull_bases: Vec<String>,
    /// La rama que se movería puede avanzar sin fusionar.
    pub fast_forward: bool,
}

/// Lo que se ofrece al soltar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum DropChoice {
    /// Fusionar `source` en la rama actual (`into`).
    Merge { source: String, into: String },
    /// Rebase de `branch` (o de la actual, `shown`) sobre `onto`.
    Rebase {
        onto: String,
        branch: Option<String>,
        shown: String,
        onto_shown: String,
    },
    /// Rebase interactivo de la rama actual (`shown`) sobre `onto`.
    RebaseInteractive {
        onto: String,
        shown: String,
        onto_shown: String,
    },
    /// Avance rápido de `branch` hasta `to`.
    FastForward {
        branch: String,
        to: String,
        to_shown: String,
    },
    /// Reset de la rama actual (`mode`) o, sin modo, mover otra rama.
    Reset {
        branch: String,
        to: String,
        to_shown: String,
        mode: Option<ResetMode>,
    },
    /// Crear un PR de `source` en `base` (publicándola si hace falta).
    CreatePull {
        source: String,
        base: String,
        push: bool,
    },
    /// Publicar `branch` en `remote/remote_branch`.
    Push {
        branch: String,
        remote: String,
        remote_branch: String,
    },
    /// Fijar `upstream` (`origin/tema`) como rama remota de `branch`.
    SetUpstream { branch: String, upstream: String },
    /// Aplicar el commit en `branch` (cambiando a ella si no es la actual).
    CherryPick {
        commit: Oid,
        shown: String,
        branch: String,
        current: bool,
    },
}

impl DropChoice {
    pub(crate) fn label(&self) -> String {
        match self {
            DropChoice::Merge { source, into } => {
                t_with("menu.merge_into", &[("name", source), ("current", into)])
            }
            DropChoice::Rebase {
                shown, onto_shown, ..
            } => t_with(
                "menu.rebase_onto",
                &[("name", onto_shown), ("current", shown)],
            ),
            DropChoice::RebaseInteractive {
                shown, onto_shown, ..
            } => t_with(
                "drop.rebase_interactive",
                &[("name", onto_shown), ("current", shown)],
            ),
            DropChoice::FastForward {
                branch, to_shown, ..
            } => t_with("drop.fast_forward", &[("branch", branch), ("to", to_shown)]),
            DropChoice::Reset {
                branch,
                to_shown,
                mode,
                ..
            } => {
                let key = match mode {
                    Some(ResetMode::Soft) => "drop.reset_soft",
                    Some(ResetMode::Mixed) => "drop.reset_mixed",
                    Some(ResetMode::Hard) => "drop.reset_hard",
                    None => "drop.move_branch",
                };
                t_with(key, &[("branch", branch), ("to", to_shown)])
            }
            DropChoice::CreatePull { source, base, push } => t_with(
                if *push {
                    "drop.push_and_pull"
                } else {
                    "drop.create_pull"
                },
                &[("source", source), ("base", base)],
            ),
            DropChoice::Push {
                branch,
                remote,
                remote_branch,
            } => t_with(
                "drop.push",
                &[
                    ("branch", branch),
                    ("target", &format!("{remote}/{remote_branch}")),
                ],
            ),
            DropChoice::SetUpstream { branch, upstream } => t_with(
                "drop.set_upstream",
                &[("branch", branch), ("upstream", upstream)],
            ),
            DropChoice::CherryPick {
                shown,
                branch,
                current,
                ..
            } => t_with(
                if *current {
                    "drop.cherry_pick"
                } else {
                    "drop.cherry_pick_other"
                },
                &[("commit", shown), ("branch", branch)],
            ),
        }
    }

    /// Reset duro: el botón se pinta como peligroso.
    fn is_dangerous(&self) -> bool {
        matches!(
            self,
            DropChoice::Reset {
                mode: Some(ResetMode::Hard),
                ..
            }
        )
    }
}

/// La rama que avanzaría y hasta dónde, al soltar `source` sobre `target`:
/// sobre una rama, esa rama hasta la arrastrada; sobre un commit o una
/// remota, la arrastrada (si es local) hasta ellos.
pub(crate) fn fast_forward_pair(
    source: &DraggedRef,
    target: &DropTarget,
) -> Option<(String, String)> {
    match target {
        DropTarget::Branch { name, .. } if *name != source.name => {
            Some((name.clone(), source.name.clone()))
        }
        DropTarget::RemoteBranch { name, .. } if source.local && *name != source.name => {
            Some((source.name.clone(), name.clone()))
        }
        DropTarget::Commit(oid) if source.local => Some((source.name.clone(), oid.to_string())),
        _ => None,
    }
}

/// Qué se puede hacer al soltar `dragged` sobre `target`.
pub(crate) fn drop_choices(
    dragged: &Dragged,
    target: &DropTarget,
    ctx: &DropContext,
) -> Vec<DropChoice> {
    match dragged {
        Dragged::Commit(commit) => match target {
            DropTarget::Branch { name, current } => vec![DropChoice::CherryPick {
                commit: commit.oid,
                shown: commit.oid.short(7),
                branch: name.clone(),
                current: *current,
            }],
            _ => Vec::new(),
        },
        Dragged::Branch(source) => branch_choices(source, target, ctx),
    }
}

#[allow(clippy::too_many_lines, reason = "un caso por destino")]
fn branch_choices(source: &DraggedRef, target: &DropTarget, ctx: &DropContext) -> Vec<DropChoice> {
    let mut choices = Vec::new();
    let resets = |branch: &str, to: &str, to_shown: &str, current: bool| -> Vec<DropChoice> {
        let modes: &[Option<ResetMode>] = if current {
            &[
                Some(ResetMode::Soft),
                Some(ResetMode::Mixed),
                Some(ResetMode::Hard),
            ]
        } else {
            &[None]
        };
        modes
            .iter()
            .map(|mode| DropChoice::Reset {
                branch: branch.to_owned(),
                to: to.to_owned(),
                to_shown: to_shown.to_owned(),
                mode: *mode,
            })
            .collect()
    };
    match target {
        DropTarget::Branch { name, .. } if *name == source.name => {}
        DropTarget::Branch {
            name,
            current: is_current,
        } => {
            if *is_current {
                choices.push(DropChoice::Merge {
                    source: source.name.clone(),
                    into: name.clone(),
                });
            }
            choices.push(DropChoice::Rebase {
                onto: source.name.clone(),
                branch: (!is_current).then(|| name.clone()),
                shown: name.clone(),
                onto_shown: source.name.clone(),
            });
            if *is_current {
                choices.push(DropChoice::RebaseInteractive {
                    onto: source.name.clone(),
                    shown: name.clone(),
                    onto_shown: source.name.clone(),
                });
            }
            if ctx.fast_forward {
                choices.push(DropChoice::FastForward {
                    branch: name.clone(),
                    to: source.name.clone(),
                    to_shown: source.name.clone(),
                });
            }
            choices.extend(resets(name, &source.name, &source.name, *is_current));
            if source.local && ctx.pull_remote.is_some() && ctx.pull_bases.contains(name) {
                choices.push(DropChoice::CreatePull {
                    source: source.name.clone(),
                    base: name.clone(),
                    push: false,
                });
            }
        }
        DropTarget::RemoteBranch { name, .. } if *name == source.name => {}
        DropTarget::Commit(_) | DropTarget::RemoteBranch { .. } => {
            let (onto, onto_shown) = match target {
                DropTarget::Commit(oid) => (oid.to_string(), oid.short(7)),
                DropTarget::RemoteBranch { name, .. } => (name.clone(), name.clone()),
                DropTarget::Branch { .. } => unreachable!(),
            };
            let is_current = ctx.current.as_deref() == Some(source.name.as_str());
            if is_current {
                choices.push(DropChoice::Merge {
                    source: onto.clone(),
                    into: source.name.clone(),
                });
            }
            if source.local {
                choices.push(DropChoice::Rebase {
                    onto: onto.clone(),
                    branch: (!is_current).then(|| source.name.clone()),
                    shown: source.name.clone(),
                    onto_shown: onto_shown.clone(),
                });
                if is_current {
                    choices.push(DropChoice::RebaseInteractive {
                        onto: onto.clone(),
                        shown: source.name.clone(),
                        onto_shown: onto_shown.clone(),
                    });
                }
                if ctx.fast_forward {
                    choices.push(DropChoice::FastForward {
                        branch: source.name.clone(),
                        to: onto.clone(),
                        to_shown: onto_shown.clone(),
                    });
                }
                choices.extend(resets(&source.name, &onto, &onto_shown, is_current));
            }
            if let (true, Some((remote, remote_branch))) = (source.local, &ctx.remote_target) {
                choices.push(DropChoice::Push {
                    branch: source.name.clone(),
                    remote: remote.clone(),
                    remote_branch: remote_branch.clone(),
                });
                choices.push(DropChoice::SetUpstream {
                    branch: source.name.clone(),
                    upstream: format!("{remote}/{remote_branch}"),
                });
                if ctx.pull_remote.as_ref() == Some(remote) && *remote_branch != source.name {
                    choices.push(DropChoice::CreatePull {
                        source: source.name.clone(),
                        base: remote_branch.clone(),
                        push: true,
                    });
                }
            }
        }
    }
    choices
}

/// OID de `rev`: un OID, una rama local o una remota (`origin/tema`).
pub(crate) fn rev_oid(snapshot: &RepoSnapshot, rev: &str) -> Option<Oid> {
    if let Ok(oid) = rev.parse::<Oid>() {
        return Some(oid);
    }
    let refs = &snapshot.refs;
    refs.branches
        .iter()
        .find(|b| b.name == rev)
        .map(|b| b.target)
        .or_else(|| {
            refs.remote_branches
                .iter()
                .find(|b| b.short_name() == rev)
                .map(|b| b.target)
        })
}

impl Workspace {
    /// Contexto para decidir qué ofrecer al soltar en el repo activo.
    fn drop_context(&self, target: &DropTarget, cx: &gpui::App) -> Option<DropContext> {
        let tab = self.active_tab()?;
        let snapshot = tab.repo.read(cx).snapshot()?.clone();
        let remote_target = match target {
            DropTarget::RemoteBranch { name, .. } => snapshot
                .refs
                .remote_branches
                .iter()
                .find(|b| b.short_name() == *name)
                .map(|b| (b.remote.clone(), b.name.clone())),
            _ => None,
        };
        let pull_remote = self
            .active_hosting()
            .filter(|h| h.account.is_some())
            .map(|h| h.remote.clone());
        let pull_bases = pull_remote.as_ref().map_or_default(|remote| {
            snapshot
                .refs
                .remote_branches
                .iter()
                .filter(|b| b.remote == *remote)
                .map(|b| b.name.clone())
                .collect()
        });
        Some(DropContext {
            current: snapshot.refs.head.branch_name().map(str::to_owned),
            remote_target,
            pull_remote,
            pull_bases,
            fast_forward: false,
        })
    }

    /// Una rama soltada sobre otra (en el panel izquierdo o en el grafo), una
    /// remota o un commit. Antes de preguntar se mira (en segundo plano) si
    /// cabe un avance rápido.
    pub(crate) fn on_ref_dropped(
        &mut self,
        source: &DraggedRef,
        target: &DropTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ctx) = self.drop_context(target, cx) else {
            return;
        };
        let dragged = Dragged::Branch(source.clone());
        let pair = fast_forward_pair(source, target);
        let Some(((from, to), git)) =
            pair.zip(self.active_tab().map(|tab| tab.repo.read(cx).git().clone()))
        else {
            self.show_drop_choices(&dragged, target, &ctx, window, cx);
            return;
        };
        let task = cx.background_spawn(async move { git.can_fast_forward(&from, &to) });
        let target = target.clone();
        cx.spawn_in(window, async move |this, cx| {
            let fast_forward = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                let ctx = DropContext {
                    fast_forward,
                    ..ctx
                };
                this.show_drop_choices(&dragged, &target, &ctx, window, cx);
            });
        })
        .detach();
    }

    /// Un commit del grafo soltado sobre una rama: cherry-pick.
    pub(crate) fn on_commit_dropped(
        &mut self,
        commit: &DraggedCommit,
        target: &DropTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(ctx) = self.drop_context(target, cx) {
            let dragged = Dragged::Commit(commit.clone());
            self.show_drop_choices(&dragged, target, &ctx, window, cx);
        }
    }

    #[allow(
        clippy::unused_self,
        reason = "método de la vista, como el resto de diálogos"
    )]
    fn show_drop_choices(
        &mut self,
        dragged: &Dragged,
        target: &DropTarget,
        ctx: &DropContext,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let choices = drop_choices(dragged, target, ctx);
        if choices.is_empty() || window.root::<gpui::base::Root>().flatten().is_none() {
            return;
        }
        let this = cx.entity().downgrade();
        let body = match (dragged, target) {
            (Dragged::Commit(commit), _) => t_with(
                "drop.body_commit_on_branch",
                &[("summary", &commit.summary)],
            ),
            (_, DropTarget::Branch { current: true, .. }) => t("menu.drop_body"),
            (_, DropTarget::Branch { .. }) => t("menu.drop_body_other"),
            (_, DropTarget::RemoteBranch { .. }) => t("drop.body_remote"),
            (_, DropTarget::Commit(_)) => t("menu.drop_body_commit"),
        };
        window.open_dialog(cx, move |dialog, _, _| {
            let buttons = choices.iter().enumerate().map(|(ix, choice)| {
                let (this, choice) = (this.clone(), choice.clone());
                Button::new(("drop-choice", ix))
                    .w_full()
                    .when(ix == 0, ButtonVariants::primary)
                    .when(choice.is_dangerous(), ButtonVariants::danger)
                    .label(choice.label())
                    .on_click(move |_, window, cx| {
                        let choice = choice.clone();
                        window.close_dialog(cx);
                        let _ = this.update(cx, |this, cx| this.apply_drop(choice, window, cx));
                    })
            });
            dialog
                .title(t("menu.drop_title"))
                .w(px(520.))
                .child(
                    v_flex()
                        .gap_2()
                        .child(div().text_sm().child(body.clone()))
                        .child(v_flex().gap_1().children(buttons)),
                )
                .footer(
                    h_flex().w_full().justify_end().child(
                        Button::new("drop-cancel")
                            .label(t("wip.cancel"))
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    ),
                )
        });
    }

    /// Hace lo elegido al soltar.
    pub(crate) fn apply_drop(
        &mut self,
        choice: DropChoice,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match choice {
            DropChoice::Merge { source, .. } => {
                self.merge_into_current(source, MergeMode::Default, window, cx);
            }
            DropChoice::Rebase { onto, branch, .. } => {
                self.run_operation(Operation::Rebase { onto, branch }, cx);
            }
            DropChoice::RebaseInteractive { onto, .. } => {
                self.open_interactive_rebase_onto(onto, window, cx);
            }
            DropChoice::FastForward { branch, to, .. } => {
                self.run_operation(Operation::FastForward { branch, to }, cx);
            }
            DropChoice::Reset {
                to,
                mode: Some(mode),
                ..
            } => {
                let oid = self
                    .active_tab()
                    .and_then(|tab| tab.repo.read(cx).snapshot().cloned())
                    .and_then(|snapshot| rev_oid(&snapshot, &to));
                if let Some(oid) = oid {
                    self.reset_to(oid, mode, window, cx);
                }
            }
            DropChoice::Reset {
                branch,
                to,
                mode: None,
                ..
            } => self.run_operation(Operation::MoveBranch { branch, to }, cx),
            DropChoice::CreatePull { source, base, .. } => {
                self.open_create_pull_into(&source, Some(&base), window, cx);
            }
            DropChoice::Push {
                branch,
                remote,
                remote_branch,
            } => {
                let options = freekraken_git_cli::PushOptions {
                    remote,
                    branch,
                    remote_branch: Some(remote_branch),
                    set_upstream: false,
                    force_with_lease: false,
                    follow_tags: false,
                };
                self.run_operation(Operation::Push(options), cx);
            }
            DropChoice::SetUpstream { branch, upstream } => self.run_operation(
                Operation::SetUpstream {
                    branch,
                    upstream: Some(upstream),
                },
                cx,
            ),
            DropChoice::CherryPick {
                commit,
                current: true,
                ..
            } => self.run_operation(Operation::CherryPick(vec![commit]), cx),
            DropChoice::CherryPick {
                commit,
                branch,
                current: false,
                ..
            } => {
                self.ask_local_changes(window, cx, move |this, changes, cx| {
                    this.run_operation(
                        Operation::CherryPickOnto {
                            branch: branch.clone(),
                            commits: vec![commit],
                            changes,
                        },
                        cx,
                    );
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    fn branch(name: &str, local: bool) -> Dragged {
        Dragged::Branch(DraggedRef {
            name: name.into(),
            local,
        })
    }

    fn ctx(current: &str) -> DropContext {
        DropContext {
            current: Some(current.into()),
            ..DropContext::default()
        }
    }

    fn labels(choices: &[DropChoice]) -> Vec<&'static str> {
        choices
            .iter()
            .map(|c| match c {
                DropChoice::Merge { .. } => "merge",
                DropChoice::Rebase { .. } => "rebase",
                DropChoice::RebaseInteractive { .. } => "rebase -i",
                DropChoice::FastForward { .. } => "ff",
                DropChoice::Reset { mode: None, .. } => "move",
                DropChoice::Reset { .. } => "reset",
                DropChoice::CreatePull { push: false, .. } => "pr",
                DropChoice::CreatePull { push: true, .. } => "push+pr",
                DropChoice::Push { .. } => "push",
                DropChoice::SetUpstream { .. } => "upstream",
                DropChoice::CherryPick { .. } => "cherry-pick",
            })
            .collect()
    }

    #[test]
    fn dropping_on_the_current_branch_offers_every_integration() {
        let target = DropTarget::Branch {
            name: "main".into(),
            current: true,
        };
        let choices = drop_choices(&branch("origin/tema", false), &target, &ctx("main"));
        assert_eq!(
            labels(&choices),
            ["merge", "rebase", "rebase -i", "reset", "reset", "reset"]
        );
        assert_eq!(
            choices[0],
            DropChoice::Merge {
                source: "origin/tema".into(),
                into: "main".into()
            }
        );
        assert_eq!(
            choices[1],
            DropChoice::Rebase {
                onto: "origin/tema".into(),
                branch: None,
                shown: "main".into(),
                onto_shown: "origin/tema".into()
            }
        );
        // Si cabe el avance rápido y hay cuenta en el proveedor.
        let full = DropContext {
            fast_forward: true,
            pull_remote: Some("origin".into()),
            pull_bases: vec!["main".into()],
            ..ctx("main")
        };
        let choices = drop_choices(&branch("tema", true), &target, &full);
        assert_eq!(
            labels(&choices),
            [
                "merge",
                "rebase",
                "rebase -i",
                "ff",
                "reset",
                "reset",
                "reset",
                "pr"
            ]
        );
        assert!(choices.contains(&DropChoice::FastForward {
            branch: "main".into(),
            to: "tema".into(),
            to_shown: "tema".into()
        }));
        // Sobre sí misma, nada.
        let itself = DropTarget::Branch {
            name: "tema".into(),
            current: false,
        };
        assert!(drop_choices(&branch("tema", true), &itself, &ctx("main")).is_empty());
    }

    #[test]
    fn dropping_on_another_branch_rebases_or_moves_it() {
        let target = DropTarget::Branch {
            name: "tema".into(),
            current: false,
        };
        let choices = drop_choices(&branch("main", true), &target, &ctx("main"));
        assert_eq!(labels(&choices), ["rebase", "move"]);
        assert_eq!(
            choices[1],
            DropChoice::Reset {
                branch: "tema".into(),
                to: "main".into(),
                to_shown: "main".into(),
                mode: None
            }
        );
    }

    #[test]
    fn dropping_on_a_commit_moves_the_dragged_branch() {
        let oid: Oid = "2222222222222222222222222222222222222222".parse().unwrap();
        let target = DropTarget::Commit(oid);
        let current = drop_choices(&branch("main", true), &target, &ctx("main"));
        assert_eq!(
            labels(&current),
            ["merge", "rebase", "rebase -i", "reset", "reset", "reset"]
        );
        let other = DropContext {
            fast_forward: true,
            ..ctx("main")
        };
        let choices = drop_choices(&branch("tema", true), &target, &other);
        assert_eq!(labels(&choices), ["rebase", "ff", "move"]);
        // Una rama remota no se mueve: soltarla en un commit no ofrece nada.
        assert!(drop_choices(&branch("origin/tema", false), &target, &ctx("main")).is_empty());
    }

    #[test]
    fn dropping_a_local_branch_on_a_remote_one_publishes_it() {
        let oid: Oid = "3333333333333333333333333333333333333333".parse().unwrap();
        let target = DropTarget::RemoteBranch {
            name: "origin/develop".into(),
            oid,
        };
        let remote = DropContext {
            remote_target: Some(("origin".into(), "develop".into())),
            pull_remote: Some("origin".into()),
            ..ctx("main")
        };
        let choices = drop_choices(&branch("tema", true), &target, &remote);
        assert_eq!(
            labels(&choices),
            ["rebase", "move", "push", "upstream", "push+pr"]
        );
        assert!(choices.contains(&DropChoice::Push {
            branch: "tema".into(),
            remote: "origin".into(),
            remote_branch: "develop".into()
        }));
        assert!(choices.contains(&DropChoice::SetUpstream {
            branch: "tema".into(),
            upstream: "origin/develop".into()
        }));
        assert!(choices.contains(&DropChoice::CreatePull {
            source: "tema".into(),
            base: "develop".into(),
            push: true
        }));
        // Sin cuenta en el proveedor no hay PR.
        let no_account = DropContext {
            pull_remote: None,
            ..remote
        };
        let choices = drop_choices(&branch("tema", true), &target, &no_account);
        assert!(!labels(&choices).contains(&"push+pr"));
    }

    #[test]
    fn dropping_a_commit_on_a_branch_cherry_picks_it() {
        let oid: Oid = "4444444444444444444444444444444444444444".parse().unwrap();
        let commit = Dragged::Commit(DraggedCommit {
            oid,
            summary: "Arreglo".into(),
        });
        let target = DropTarget::Branch {
            name: "tema".into(),
            current: false,
        };
        assert_eq!(
            drop_choices(&commit, &target, &ctx("main")),
            [DropChoice::CherryPick {
                commit: oid,
                shown: oid.short(7),
                branch: "tema".into(),
                current: false
            }]
        );
        assert!(drop_choices(&commit, &DropTarget::Commit(oid), &ctx("main")).is_empty());
    }

    #[test]
    fn fast_forward_moves_the_target_branch_or_the_dragged_one() {
        let source = DraggedRef {
            name: "tema".into(),
            local: true,
        };
        let on_branch = DropTarget::Branch {
            name: "main".into(),
            current: true,
        };
        assert_eq!(
            fast_forward_pair(&source, &on_branch),
            Some(("main".into(), "tema".into()))
        );
        let oid: Oid = "5555555555555555555555555555555555555555".parse().unwrap();
        assert_eq!(
            fast_forward_pair(&source, &DropTarget::Commit(oid)),
            Some(("tema".into(), oid.to_string()))
        );
        let remote = DraggedRef {
            name: "origin/tema".into(),
            local: false,
        };
        assert_eq!(fast_forward_pair(&remote, &DropTarget::Commit(oid)), None);
    }
}
