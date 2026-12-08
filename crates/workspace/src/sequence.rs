//! Merge, rebase, cherry-pick, revert y reset desde los menús; el aviso de
//! operación a medias con continuar, saltar y abortar; y la herramienta de
//! conflictos.

use std::ops::Not as _;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use freekraken_diff_view::{ConflictChoice, ConflictEvent, ConflictView};
use freekraken_git::{ConflictKind, FileStatus, Oid};
use freekraken_i18n::{t, t_count, t_with};
use freekraken_repo_state::{
    ConflictSide, InProgress, InProgressKind, MergeMode, Operation, Repository, ResetMode,
    sequence_of,
};
use freekraken_ui::IconName;
use gpui::component::button::{Button, ButtonVariant, ButtonVariants};
use gpui::component::{ActiveTheme as _, Disableable as _, Icon, Sizable as _, WindowExt as _};
use gpui::component::{h_flex, v_flex};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, Styled as _, Window, div,
};

use crate::Workspace;
use crate::ref_menu::{MenuAction, RefMenu};

/// Etiquetas de los lados de un conflicto en el texto que se muestra.
pub(crate) fn conflict_labels() -> [String; 3] {
    [t("conflict.ours"), t("conflict.base"), t("conflict.theirs")]
}

impl Workspace {
    /// Rama actual del repo activo.
    pub(crate) fn current_branch(&self, cx: &App) -> Option<String> {
        let tab = self.active_tab()?;
        let snapshot = tab.repo.read(cx).snapshot()?.clone();
        snapshot.refs.head.branch_name().map(str::to_owned)
    }

    /// Pide confirmación (si la ventana puede mostrar diálogos) y sigue.
    #[allow(
        clippy::too_many_arguments,
        reason = "texto del diálogo y continuación"
    )]
    pub(crate) fn confirm(
        &mut self,
        title: String,
        body: String,
        ok: String,
        danger: bool,
        then: MenuAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if window.root::<gpui::base::Root>().flatten().is_none() {
            then(self, window, cx);
            return;
        }
        let this = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let this = this.clone();
            let then = then.clone();
            alert
                .title(title.clone())
                .description(body.clone())
                .show_cancel(true)
                .ok_text(ok.clone())
                .ok_variant(if danger {
                    ButtonVariant::Danger
                } else {
                    ButtonVariant::Primary
                })
                .cancel_text(t("wip.cancel"))
                .on_ok(move |_, window, cx| {
                    let then = then.clone();
                    let _ = this.update(cx, |this, cx| then(this, window, cx));
                    true
                })
        });
    }

    #[allow(clippy::needless_pass_by_value, reason = "se guarda en la operación")]
    /// Fusiona `target` en la rama actual. Antes calcula, sin tocar nada,
    /// los commits que entrarían y si habrá conflictos, y lo muestra para
    /// confirmar (con la lista de archivos en conflicto, si los hay).
    pub fn merge_into_current(
        &mut self,
        target: String,
        mode: MergeMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.active_tab() else { return };
        let git = tab.repo.read(cx).git().clone();
        let can_ask = window.root::<gpui::base::Root>().flatten().is_some();
        let op = Operation::Merge {
            target: target.clone(),
            mode,
        };
        if !can_ask {
            self.run_operation(op, cx);
            return;
        }
        let current = self.current_branch(cx).unwrap_or_else(|| "HEAD".into());
        let theirs = target.clone();
        let task = cx.background_spawn(async move {
            let conflicts = git.predict_conflicts("HEAD", &theirs).unwrap_or_default();
            let preview = git
                .commits_between("HEAD", &theirs, PREVIEW_COMMITS)
                .unwrap_or_default();
            (conflicts, preview)
        });
        cx.spawn_in(window, async move |this, cx| {
            let (conflicts, preview) = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                // Nada que traer: git lo dirá sin tocar nada.
                if preview.total == 0 && conflicts.is_empty() {
                    this.run_operation(op, cx);
                    return;
                }
                let shown = target
                    .parse::<Oid>()
                    .map_or_else(|_| target.clone(), |o| o.short(7));
                let mut body = t_count(
                    "sequence.merge_preview_body",
                    preview.total,
                    &[("name", &shown), ("current", &current)],
                );
                body.push_str("\n\n");
                body.push_str(&commit_list(&preview));
                if !conflicts.is_empty() {
                    let list: Vec<String> = conflicts
                        .iter()
                        .take(8)
                        .map(|p| format!("• {}", p.display()))
                        .collect();
                    body.push_str("\n\n");
                    body.push_str(&t_count(
                        "sequence.conflicts_ahead_body",
                        conflicts.len(),
                        &[],
                    ));
                    body.push_str("\n\n");
                    body.push_str(&list.join("\n"));
                    if conflicts.len() > list.len() {
                        body.push_str("\n…");
                    }
                }
                let (title, ok) = if conflicts.is_empty() {
                    let key = if mode == MergeMode::Squash {
                        "sequence.squash_ok"
                    } else {
                        "sequence.merge_ok"
                    };
                    (
                        t_with(
                            "sequence.merge_preview_title",
                            &[("name", &shown), ("current", &current)],
                        ),
                        t(key),
                    )
                } else {
                    (t("sequence.conflicts_ahead"), t("sequence.merge_anyway"))
                };
                this.confirm(
                    title,
                    body,
                    ok,
                    false,
                    Rc::new(move |this, _, cx| this.run_operation(op.clone(), cx)),
                    window,
                    cx,
                );
            });
        })
        .detach();
    }

    #[allow(clippy::needless_pass_by_value, reason = "se guarda en la operación")]
    /// Rebase de la rama actual sobre `onto`, tras confirmar (reescribe
    /// la historia de la rama).
    pub fn rebase_current_onto(
        &mut self,
        onto: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let current = self.current_branch(cx).unwrap_or_else(|| "HEAD".into());
        let op = Operation::Rebase {
            onto: onto.clone(),
            branch: None,
        };
        let Some(git) = self.active_tab().map(|tab| tab.repo.read(cx).git().clone()) else {
            return;
        };
        let base = onto.clone();
        // Los commits de la rama que se volverán a aplicar (OP-04).
        let task = cx.background_spawn(async move {
            git.commits_between(&base, "HEAD", PREVIEW_COMMITS)
                .unwrap_or_default()
        });
        cx.spawn_in(window, async move |this, cx| {
            let preview = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                let mut body = t_with(
                    "sequence.rebase_body",
                    &[("current", &current), ("onto", &onto)],
                );
                if preview.total > 0 {
                    body.push_str("\n\n");
                    body.push_str(&t_count(
                        "sequence.rebase_preview_body",
                        preview.total,
                        &[("current", &current)],
                    ));
                    body.push_str("\n\n");
                    body.push_str(&commit_list(&preview));
                }
                this.confirm(
                    t("sequence.rebase_title"),
                    body,
                    t("sequence.rebase_ok"),
                    false,
                    Rc::new(move |this, _, cx| this.run_operation(op.clone(), cx)),
                    window,
                    cx,
                );
            });
        })
        .detach();
    }

    /// Resetea la rama actual a `oid`; el modo duro pide confirmación.
    pub fn reset_to(
        &mut self,
        oid: Oid,
        mode: ResetMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let op = Operation::Reset { target: oid, mode };
        if mode == ResetMode::Hard {
            let body = t("sequence.reset_hard_body");
            self.confirm(
                op.label(),
                body,
                t("wip.confirm"),
                true,
                Rc::new(move |this, _, cx| this.run_operation(op.clone(), cx)),
                window,
                cx,
            );
        } else {
            self.run_operation(op, cx);
        }
    }

    /// Entradas de merge, rebase y compañía para el menú de `menu`.
    #[allow(
        clippy::too_many_lines,
        reason = "una lista de entradas por tipo de ref"
    )]
    pub(crate) fn sequence_entries(
        &self,
        menu: &RefMenu,
        cx: &App,
    ) -> Vec<Option<(String, MenuAction)>> {
        let Some(snapshot) = self
            .active_tab()
            .and_then(|tab| tab.repo.read(cx).snapshot().cloned())
        else {
            return Vec::new();
        };
        let current = snapshot
            .refs
            .head
            .branch_name()
            .map_or_else(|| "HEAD".to_owned(), str::to_owned);
        let busy = snapshot.in_progress.is_some();
        let head = snapshot.refs.head.oid();
        let merge = |target: String, mode: MergeMode| -> MenuAction {
            Rc::new(move |this, window, cx| {
                this.merge_into_current(target.clone(), mode, window, cx);
            })
        };
        let rebase = |onto: String| -> MenuAction {
            Rc::new(move |this, window, cx| this.rebase_current_onto(onto.clone(), window, cx))
        };
        let refs = &snapshot.refs;
        let target = match menu {
            RefMenu::Local {
                name,
                current: false,
                ..
            } => Some((
                name.clone(),
                refs.branches
                    .iter()
                    .find(|b| b.name == *name)
                    .map(|b| b.target),
            )),
            RefMenu::Tag(name) => Some((
                name.clone(),
                refs.tags.iter().find(|t| t.name == *name).map(|t| t.target),
            )),
            RefMenu::Remote { remote, name } => Some((
                format!("{remote}/{name}"),
                refs.remote_branches
                    .iter()
                    .find(|b| b.remote == *remote && b.name == *name)
                    .map(|b| b.target),
            )),
            _ => None,
        };
        // Lo que ya está en la rama actual no se fusiona, ni se aplica, ni
        // sirve de base para un rebase: no haría nada.
        let in_current =
            |oid: Option<Oid>| oid.and_then(|oid| snapshot.head_contains(oid)) == Some(true);
        let mut entries = Vec::new();
        if busy {
            return entries;
        }
        // Rama actual: ponerse al día con la rama por defecto del remoto.
        if let RefMenu::Local {
            name,
            current: true,
            ..
        } = menu
            && let Some(default) = update_source(&snapshot)
            && default.ends_with(&format!("/{name}")).not()
        {
            let names = [("name", default.as_str()), ("current", current.as_str())];
            entries.push(None);
            entries.push(Some((
                t_with("menu.update_merge", &names),
                merge(default.clone(), MergeMode::Default),
            )));
            entries.push(Some((
                t_with("menu.update_rebase", &names),
                rebase(default),
            )));
        }
        if let Some((target, tip)) = target
            && !in_current(tip)
        {
            let names = [("name", target.as_str()), ("current", current.as_str())];
            entries.push(None);
            entries.push(Some((
                t_with("menu.merge_into", &names),
                merge(target.clone(), MergeMode::Default),
            )));
            entries.push(Some((
                t_with("menu.squash_into", &names),
                merge(target.clone(), MergeMode::Squash),
            )));
            entries.push(Some((t_with("menu.rebase_onto", &names), rebase(target))));
        }
        if let RefMenu::Commit(oid) = menu {
            let oid = *oid;
            let is_head = head == Some(oid);
            let contained = snapshot.head_contains(oid);
            let names = [("current", current.as_str())];
            entries.push(None);
            if contained != Some(true) {
                entries.push(Some((
                    t_with(
                        "menu.merge_into",
                        &[("name", &oid.short(7)), ("current", &current)],
                    ),
                    merge(oid.to_string(), MergeMode::Default),
                )));
                entries.push(Some((
                    t_with(
                        "menu.rebase_onto",
                        &[("name", &oid.short(7)), ("current", &current)],
                    ),
                    rebase(oid.to_string()),
                )));
                entries.push(Some((
                    t("menu.cherry_pick"),
                    Rc::new(
                        move |this: &mut Workspace, _: &mut Window, cx: &mut Context<Workspace>| {
                            this.run_operation(Operation::CherryPick(vec![oid]), cx);
                        },
                    ),
                )));
            }
            entries.push(Some((
                t_count("multi.cherry_pick_new_branch", 1, &[]),
                Rc::new(
                    move |this: &mut Workspace,
                          window: &mut Window,
                          cx: &mut Context<Workspace>| {
                        this.cherry_pick_to_new_branch(vec![oid], window, cx);
                    },
                ),
            )));
            let merge_commit = snapshot.items.iter().any(|item| {
                matches!(item, freekraken_repo_state::GraphItem::Commit(c) if c.oid == oid && c.is_merge())
            });
            entries.push(Some((
                t("menu.revert"),
                Rc::new(
                    move |this: &mut Workspace, _: &mut Window, cx: &mut Context<Workspace>| {
                        this.run_operation(
                            Operation::Revert {
                                commit: oid,
                                mainline: merge_commit.then_some(1),
                            },
                            cx,
                        );
                    },
                ),
            )));
            // El rebase interactivo reescribe desde un antecesor de HEAD.
            if !is_head && contained != Some(false) {
                entries.push(Some((
                    t_with("menu.interactive_rebase", &names),
                    Rc::new(
                        move |this: &mut Workspace,
                              window: &mut Window,
                              cx: &mut Context<Workspace>| {
                            this.open_interactive_rebase(oid, window, cx);
                        },
                    ),
                )));
            }
            if !is_head {
                for (key, mode) in [
                    ("menu.reset_soft", ResetMode::Soft),
                    ("menu.reset_mixed", ResetMode::Mixed),
                    ("menu.reset_hard", ResetMode::Hard),
                ] {
                    entries.push(Some((
                        t_with(key, &names),
                        Rc::new(
                            move |this: &mut Workspace,
                                  window: &mut Window,
                                  cx: &mut Context<Workspace>| {
                                this.reset_to(oid, mode, window, cx);
                            },
                        ),
                    )));
                }
            }
            entries.push(None);
            entries.push(Some((
                t("menu.save_patch"),
                Rc::new(
                    move |this: &mut Workspace,
                          window: &mut Window,
                          cx: &mut Context<Workspace>| {
                        this.save_patch(oid, window, cx);
                    },
                ),
            )));
        }
        entries
    }

    // ── Operación a medias ────────────────────────────────────────────────

    /// Hay un merge a medias sin conflictos: el commit lo termina
    /// («Commit y merge», COMMIT-06).
    pub(crate) fn merge_ready(&self, cx: &App) -> bool {
        self.in_progress(cx)
            .is_some_and(|(state, conflicts)| state.kind == InProgressKind::Merge && conflicts == 0)
    }

    fn in_progress(&self, cx: &App) -> Option<(InProgress, usize)> {
        let tab = self.active_tab()?;
        let snapshot = tab.repo.read(cx).snapshot()?.clone();
        let state = snapshot.in_progress.clone()?;
        Some((state, snapshot.status.conflicted as usize))
    }

    /// Archivos en conflicto del repo activo.
    pub(crate) fn conflicted_files(&self, cx: &App) -> Vec<PathBuf> {
        self.active_tab()
            .and_then(|tab| tab.repo.read(cx).snapshot().cloned())
            .map_or_else(Vec::new, |s| {
                s.working
                    .unstaged
                    .iter()
                    .chain(&s.working.staged)
                    .filter(|f| f.status == FileStatus::Conflicted)
                    .map(|f| f.path.clone())
                    .fold(Vec::new(), |mut files, path| {
                        if !files.contains(&path) {
                            files.push(path);
                        }
                        files
                    })
            })
    }

    /// Continúa, salta o aborta la operación a medias.
    pub fn sequence_step(
        &mut self,
        step: SequenceStep,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((state, _)) = self.in_progress(cx) else {
            return;
        };
        let Some(sequence) = sequence_of(state.kind) else {
            return;
        };
        match step {
            // Detenido en un `edit`: lo cambiado se junta con ese commit.
            SequenceStep::Continue if state.editing => {
                self.run_operation(Operation::ContinueEdit, cx);
            }
            // Un merge se termina con el mensaje de la caja de commit (que
            // se rellenó con el que propone git y se puede editar).
            SequenceStep::Continue if sequence == freekraken_repo_state::Sequence::Merge => {
                let message = self
                    .active_tab()
                    .filter(|tab| !tab.commit.is_untouched(cx))
                    .map(|tab| tab.commit.full_message(cx));
                self.run_operation(
                    match message {
                        Some(message) => Operation::ContinueMerge { message },
                        None => Operation::Continue(sequence),
                    },
                    cx,
                );
            }
            SequenceStep::Continue => self.run_operation(Operation::Continue(sequence), cx),
            SequenceStep::Skip => self.run_operation(Operation::Skip(sequence), cx),
            SequenceStep::Abort => self.confirm(
                t("sequence.abort_title"),
                t("sequence.abort_body"),
                t("sequence.abort"),
                true,
                Rc::new(move |this, _, cx| {
                    this.run_operation(Operation::Abort(sequence), cx);
                }),
                window,
                cx,
            ),
        }
    }

    /// Aviso sobre el grafo cuando hay un merge, rebase… a medias.
    #[allow(clippy::too_many_lines, reason = "render declarativo del aviso")]
    pub(crate) fn render_in_progress(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (state, conflicts) = self.in_progress(cx)?;
        let theme = cx.theme().clone();
        let editing = state.editing && conflicts == 0;
        let title = match (state.kind, state.step) {
            (InProgressKind::Rebase, _) if editing => t("sequence.editing"),
            (InProgressKind::Rebase, Some((step, total))) => t_with(
                "sequence.rebase_step",
                &[("step", &step.to_string()), ("total", &total.to_string())],
            ),
            (InProgressKind::Merge, _) => t("sequence.merging"),
            (InProgressKind::Rebase, None) => t("sequence.rebasing"),
            (InProgressKind::CherryPick, _) => t("sequence.cherry_picking"),
            (InProgressKind::Revert, _) => t("sequence.reverting"),
            (InProgressKind::ApplyMailbox, _) => t("sequence.applying"),
            (InProgressKind::Bisect, _) => t("sequence.bisecting"),
        };
        // Un cherry-pick o revert cuyos cambios ya estaban en la rama deja
        // el paso vacío: «Continuar» fallaría, lo que toca es saltarlo.
        let empty = conflicts == 0
            && matches!(
                state.kind,
                InProgressKind::CherryPick | InProgressKind::Revert
            )
            && self
                .active_tab()
                .and_then(|tab| tab.repo.read(cx).snapshot().cloned())
                .is_some_and(|s| s.working.staged.is_empty());
        let detail = if conflicts > 0 {
            freekraken_i18n::t_count("sequence.conflicts", conflicts, &[])
        } else if editing {
            t("sequence.editing_body")
        } else if empty {
            t("sequence.empty_step")
        } else {
            t("sequence.no_conflicts")
        };
        // Un final de gitflow detenido aquí sigue solo al continuar.
        let detail = match self.gitflow_pending_branch() {
            Some(branch) => format!(
                "{detail} · {}",
                t_with("gitflow.pending", &[("branch", &branch)])
            ),
            None => detail,
        };
        let has_sequence = sequence_of(state.kind).is_some();
        let step_button =
            |id: &'static str, key: &str, step: SequenceStep, cx: &mut Context<Self>| {
                Button::new(id).small().label(t(key)).on_click(cx.listener(
                    move |this, _, window, cx| {
                        this.sequence_step(step, window, cx);
                    },
                ))
            };
        Some(
            h_flex()
                .id("in-progress")
                .flex_shrink_0()
                .px_3()
                .py_2()
                .gap_3()
                .border_b_1()
                .border_color(theme.border)
                .bg(if conflicts > 0 {
                    theme.danger.opacity(0.12)
                } else {
                    theme.warning.opacity(0.12)
                })
                .text_sm()
                .child(Icon::new(IconName::GitMerge).text_color(if conflicts > 0 {
                    theme.danger
                } else {
                    theme.warning
                }))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(
                            div()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .truncate()
                                .child(match &state.subject {
                                    Some(subject) => format!("{title} · {subject}"),
                                    None => title,
                                }),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(detail),
                        ),
                )
                .when(conflicts > 0, |this| {
                    this.child(
                        Button::new("sequence-resolve")
                            .small()
                            .primary()
                            .label(t("sequence.resolve"))
                            .on_click(cx.listener(|this, _, window, cx| {
                                if let Some(path) = this.conflicted_files(cx).into_iter().next() {
                                    this.open_conflict(path, window, cx);
                                }
                            })),
                    )
                })
                .when(conflicts > 0 && self.settings.ai.enabled, |this| {
                    this.child(
                        Button::new("sequence-ai-resolve")
                            .small()
                            .icon(Icon::new(IconName::Sparkles))
                            .label(t("ai.resolve"))
                            .tooltip(t("ai.resolve_tip"))
                            .disabled(self.is_ai_busy())
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.ai_resolve_conflict(window, cx);
                            })),
                    )
                })
                .when(has_sequence, |this| {
                    this.when(state.can_skip(), |this| {
                        this.child(
                            step_button("sequence-skip", "sequence.skip", SequenceStep::Skip, cx)
                                .when(empty, ButtonVariants::primary),
                        )
                    })
                    .child(step_button(
                        "sequence-abort",
                        "sequence.abort",
                        SequenceStep::Abort,
                        cx,
                    ))
                    .child(
                        step_button(
                            "sequence-continue",
                            "sequence.continue",
                            SequenceStep::Continue,
                            cx,
                        )
                        .when(conflicts == 0 && !empty, ButtonVariants::primary)
                        .disabled(conflicts > 0 || empty),
                    )
                })
                .into_any_element(),
        )
    }

    // ── Herramienta de conflictos ─────────────────────────────────────────

    /// Abre la herramienta de conflictos con `path`.
    pub fn open_conflict(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.active_tab() else { return };
        let git = tab.repo.read(cx).git().clone();
        let view = tab.conflict.clone();
        let files: Arc<[PathBuf]> = self.conflicted_files(cx).into();
        let target = path.clone();
        // Los conflictos que no son de texto muestran sus versiones; los de
        // texto, el archivo con las tres partes.
        let task = cx.background_spawn(async move {
            match git.conflict_info(&target) {
                Ok(info) if info.kind != ConflictKind::Text => Ok(Err(info)),
                _ => {
                    let [ours, base, theirs] = conflict_labels();
                    git.conflict_text(&target, [&ours, &base, &theirs]).map(Ok)
                }
            }
        });
        cx.spawn_in(window, async move |_, cx| {
            let result = task.await;
            let _ = view.update_in(cx, |view, window, cx| match result {
                Ok(Ok(text)) => view.open(path, &text, files, window, cx),
                Ok(Err(info)) => view.open_versions(path, info, files, window, cx),
                Err(err) => view.fail(path, err.to_string(), cx),
            });
        })
        .detach();
    }

    /// Para tests: procesa un evento de la herramienta de conflictos.
    #[doc(hidden)]
    pub fn on_conflict_event_for_tests(
        &mut self,
        event: &ConflictEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.on_conflict_event(event, window, cx);
    }

    pub(crate) fn on_conflict_event(
        &mut self,
        event: &ConflictEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            ConflictEvent::Closed => {
                if let Some(tab) = self.active_tab() {
                    let focus = tab.center(cx).1;
                    window.focus(&focus, cx);
                }
                cx.notify();
            }
            ConflictEvent::Open(path) => self.open_conflict(path.clone(), window, cx),
            ConflictEvent::TakeSide { path, side } => {
                let side = match side {
                    ConflictChoice::Ours => ConflictSide::Ours,
                    ConflictChoice::Theirs => ConflictSide::Theirs,
                };
                self.run_operation(
                    Operation::Resolve {
                        paths: vec![path.clone()],
                        side: Some(side),
                    },
                    cx,
                );
            }
            ConflictEvent::Save { path, content } => self.run_operation(
                Operation::WriteResolution {
                    path: path.clone(),
                    content: content.clone(),
                },
                cx,
            ),
            ConflictEvent::MarkResolved(path) => self.run_operation(
                Operation::Resolve {
                    paths: vec![path.clone()],
                    side: None,
                },
                cx,
            ),
            ConflictEvent::OpenVersion { path, side } => {
                self.open_conflict_version(path, *side, window, cx);
            }
            ConflictEvent::External(path) => {
                let Some(tab) = self.active_tab() else { return };
                let git = tab.repo.read(cx).git().clone();
                let tool = self.settings.git.merge_tool.clone();
                if let Err(err) = git.launch_mergetool(path, tool.as_deref()) {
                    crate::view::notify_error(window, err.to_string(), cx);
                }
            }
        }
    }

    /// Saca una versión de un archivo en conflicto a una carpeta temporal y la
    /// abre con el programa del sistema.
    fn open_conflict_version(
        &mut self,
        path: &std::path::Path,
        side: ConflictChoice,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.active_tab() else { return };
        let git = tab.repo.read(cx).git().clone();
        let path = path.to_path_buf();
        let task = cx.background_spawn(async move {
            let info = git.conflict_info(&path).map_err(|e| e.to_string())?;
            let (stage, label) = match side {
                ConflictChoice::Ours => (info.ours, "ours"),
                ConflictChoice::Theirs => (info.theirs, "theirs"),
            };
            let stage = stage.ok_or_else(|| t("conflict.deleted_side"))?;
            let name = path
                .file_name()
                .map_or_else(|| "file".into(), |n| n.to_string_lossy().into_owned());
            let dir = std::env::temp_dir()
                .join("freekraken-conflicts")
                .join(stage.oid.to_string());
            std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
            let dest = dir.join(format!("{label}-{name}"));
            git.write_blob(stage.oid, &dest)
                .map_err(|e| e.to_string())?;
            freekraken_launcher::open_default(&dest).map_err(|e| e.to_string())
        });
        cx.spawn_in(window, async move |_, cx| {
            if let Err(error) = task.await {
                let _ = cx.update(|window, cx| {
                    crate::view::notify_error(
                        window,
                        t_with("conflict.open_failed", &[("error", &error)]),
                        cx,
                    );
                });
            }
        })
        .detach();
    }

    /// Tras un cambio del repo: si el archivo de la herramienta ya no está en
    /// conflicto, pasa al siguiente o la cierra.
    pub(crate) fn sync_conflict_view(
        &mut self,
        repo: &Entity<Repository>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.tabs.iter().find(|t| t.repo == *repo) else {
            return;
        };
        let Some(open) = tab.conflict.read(cx).path().cloned() else {
            return;
        };
        let is_active = self.active_tab().is_some_and(|t| t.repo == *repo);
        let view = tab.conflict.clone();
        if !is_active {
            return;
        }
        let files = self.conflicted_files(cx);
        if files.contains(&open) {
            return;
        }
        match files.into_iter().next() {
            Some(next) => self.open_conflict(next, window, cx),
            None => view.update(cx, ConflictView::close),
        }
    }
}

/// Commits que se listan en la vista previa de un merge o un rebase.
const PREVIEW_COMMITS: usize = 10;

/// Lista de commits de la vista previa: `• sha asunto` y, si hay más de los
/// que se muestran, cuántos faltan.
pub(crate) fn commit_list(preview: &freekraken_repo_state::CommitPreview) -> String {
    let mut lines: Vec<String> = preview
        .commits
        .iter()
        .map(|(oid, subject)| format!("• {} {subject}", oid.short(7)))
        .collect();
    let rest = preview.total.saturating_sub(preview.commits.len());
    if rest > 0 {
        lines.push(t_count("sequence.preview_more", rest, &[]));
    }
    lines.join("\n")
}

/// Rama por defecto del remoto principal (`origin/main`, `origin/master`…).
pub(crate) fn default_branch(snapshot: &freekraken_repo_state::RepoSnapshot) -> Option<String> {
    default_branch_from(&snapshot.refs, &["origin"])
}

/// Rama desde la que se actualiza la actual (OP-03): en un fork, la rama
/// por defecto del remoto `upstream`; si no, la de `origin`.
pub(crate) fn update_source(snapshot: &freekraken_repo_state::RepoSnapshot) -> Option<String> {
    default_branch_from(&snapshot.refs, &["upstream", "origin"])
}

/// La rama por defecto del primero de `preferred` que exista (o del primer
/// remoto) y la tenga.
fn default_branch_from(refs: &freekraken_git::RefsSnapshot, preferred: &[&str]) -> Option<String> {
    let remote = preferred
        .iter()
        .find_map(|name| refs.remotes.iter().find(|r| r.name == *name))
        .or_else(|| refs.remotes.first())?;
    ["main", "master", "trunk", "develop"]
        .iter()
        .find_map(|name| {
            refs.remote_branches
                .iter()
                .find(|b| b.remote == remote.name && b.name == *name)
                .map(freekraken_git::RemoteBranch::short_name)
        })
}

/// Paso sobre una operación a medias.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SequenceStep {
    Continue,
    Skip,
    Abort,
}

#[cfg(test)]
mod default_branch_tests {
    use freekraken_git::{Head, RefsSnapshot, Remote, RemoteBranch};

    fn refs(remotes: &[&str], branches: &[(&str, &str)]) -> RefsSnapshot {
        RefsSnapshot {
            head: Head::Detached(freekraken_git::Oid::ZERO),
            branches: Vec::new(),
            remote_branches: branches
                .iter()
                .map(|(remote, name)| RemoteBranch {
                    remote: (*remote).into(),
                    name: (*name).into(),
                    target: freekraken_git::Oid::ZERO,
                })
                .collect(),
            tags: Vec::new(),
            stashes: Vec::new(),
            remotes: remotes
                .iter()
                .map(|name| Remote {
                    name: (*name).into(),
                    url: None,
                })
                .collect(),
            worktrees: Vec::new(),
            submodules: Vec::new(),
            extra: freekraken_git::ExtraRefs::default(),
        }
    }

    #[test]
    fn forks_update_from_upstream() {
        let fork = refs(
            &["origin", "upstream"],
            &[("origin", "main"), ("upstream", "master")],
        );
        assert_eq!(
            super::default_branch_from(&fork, &["origin"]).as_deref(),
            Some("origin/main")
        );
        assert_eq!(
            super::default_branch_from(&fork, &["upstream", "origin"]).as_deref(),
            Some("upstream/master")
        );
        let plain = refs(&["otro"], &[("otro", "develop")]);
        assert_eq!(
            super::default_branch_from(&plain, &["upstream", "origin"]).as_deref(),
            Some("otro/develop")
        );
        assert_eq!(
            super::default_branch_from(&refs(&[], &[]), &["origin"]),
            None
        );
    }
}

#[cfg(test)]
mod preview_tests {
    use freekraken_git::Oid;
    use freekraken_repo_state::CommitPreview;

    #[test]
    fn lists_the_commits_and_how_many_are_left() {
        let oid = Oid::from_bytes(&[0xab; 20]).unwrap();
        let preview = CommitPreview {
            total: 3,
            commits: vec![(oid, "Arregla el login".to_owned())],
        };
        let text = super::commit_list(&preview);
        let mut lines = text.lines();
        assert_eq!(lines.next(), Some("• abababa Arregla el login"));
        assert!(lines.next().is_some_and(|l| l.contains('2')));
        assert_eq!(lines.next(), None);
    }
}
