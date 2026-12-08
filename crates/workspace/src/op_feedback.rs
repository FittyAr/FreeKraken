//! Lo que se ve al terminar una operación: el aviso de éxito con
//! «Deshacer» (OP-12) y la lista de archivos en conflicto de la operación a
//! medias, con su estado resuelto o pendiente (CONF-01).

use std::path::PathBuf;

use freekraken_git::FileStatus;
use freekraken_i18n::{t, t_with};
use freekraken_repo_state::{ConflictSide, OpOutcome, Operation, RepoSnapshot, Repository};
use freekraken_ui::IconName;
use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::notification::Notification;
use gpui::component::{ActiveTheme as _, Icon, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, Context, Entity, InteractiveElement as _, IntoElement, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, Window, div, px,
};

use crate::Workspace;
use crate::flow::RepoExtras;

/// Identifica el aviso de deshacer: uno nuevo sustituye al anterior.
struct UndoNotice;

/// Apunta los archivos en conflicto mientras dure la operación a medias;
/// al terminar se olvidan.
pub(crate) fn track_conflicts(extras: &mut RepoExtras, snapshot: &RepoSnapshot) {
    if snapshot.in_progress.is_none() {
        extras.conflicts_seen.clear();
        extras.conflicts_folded = false;
        return;
    }
    for file in snapshot
        .working
        .unstaged
        .iter()
        .chain(&snapshot.working.staged)
        .filter(|f| f.status == FileStatus::Conflicted)
    {
        if !extras.conflicts_seen.contains(&file.path) {
            extras.conflicts_seen.push(file.path.clone());
        }
    }
}

/// Tras una operación que se puede deshacer, un aviso de éxito con el
/// botón «Deshacer». Si entretanto se hizo otra, el botón no hace nada.
pub(crate) fn offer_undo(
    repo: &Entity<Repository>,
    outcome: &OpOutcome,
    window: &mut Window,
    cx: &mut gpui::App,
) {
    if !outcome.op.as_ref().is_some_and(Operation::journaled)
        || repo.read(cx).undo_label() != Some(outcome.label.as_str())
        || window.root::<gpui::base::Root>().flatten().is_none()
    {
        return;
    }
    let repo = repo.clone();
    let label = outcome.label.clone();
    let note = Notification::success(t_with("ops.done", &[("name", &outcome.label)]))
        .id::<UndoNotice>()
        .action(move |_, _, cx| {
            let repo = repo.clone();
            let label = label.clone();
            Button::new("undo-operation")
                .small()
                .icon(Icon::new(IconName::Undo2))
                .label(t("ops.undo_button"))
                .on_click(cx.listener(move |note, _, window, cx| {
                    repo.update(cx, |repo, cx| {
                        if repo.undo_label() == Some(label.as_str()) {
                            repo.undo(cx);
                        }
                    });
                    note.dismiss(window, cx);
                }))
        })
        // Con botón el aviso no se ocultaría solo.
        .autohide(true);
    window.push_notification(note, cx);
}

impl Workspace {
    /// Lista de los archivos en conflicto de la operación a medias, bajo
    /// su aviso: pendientes y ya resueltos, con resolver o tomar un lado.
    #[allow(clippy::too_many_lines, reason = "render declarativo de la lista")]
    pub(crate) fn render_conflict_list(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let tab = self.active_tab()?;
        let id = tab.repo.entity_id();
        let snapshot = tab.repo.read(cx).snapshot()?.clone();
        snapshot.in_progress.as_ref()?;
        let extras = self.extras.get(&id)?;
        if extras.conflicts_seen.is_empty() {
            return None;
        }
        let pending = self.conflicted_files(cx);
        let seen: Vec<(PathBuf, bool)> = extras
            .conflicts_seen
            .iter()
            .map(|p| (p.clone(), pending.contains(p)))
            .collect();
        let folded = extras.conflicts_folded;
        let theme = cx.theme().clone();
        let resolved = seen.iter().filter(|(_, p)| !p).count();
        let header = h_flex()
            .id("conflict-list-header")
            .gap_2()
            .cursor_pointer()
            .child(
                Icon::new(if folded {
                    IconName::ChevronRight
                } else {
                    IconName::ChevronDown
                })
                .xsmall(),
            )
            .child(
                div()
                    .text_sm()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(t("conflict.list_title")),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(t_with(
                        "conflict.progress",
                        &[
                            ("resolved", &resolved.to_string()),
                            ("total", &seen.len().to_string()),
                        ],
                    )),
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                if let Some(extras) = this.extras.get_mut(&id) {
                    extras.conflicts_folded = !extras.conflicts_folded;
                    cx.notify();
                }
            }));
        let rows =
            seen.into_iter().enumerate().map(|(ix, (path, pending))| {
                let shown = path.display().to_string();
                let resolve = |side: ConflictSide, key: &str, id: &'static str| {
                    let path = path.clone();
                    Button::new((id, ix))
                        .ghost()
                        .xsmall()
                        .label(t(key))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.run_operation(
                                Operation::Resolve {
                                    paths: vec![path.clone()],
                                    side: Some(side),
                                },
                                cx,
                            );
                        }))
                };
                let open = path.clone();
                h_flex()
                    .id(("conflict-list-row", ix))
                    .gap_2()
                    .px_2()
                    .h(px(26.))
                    .rounded(px(4.))
                    .text_sm()
                    .when(pending, |this| {
                        this.cursor_pointer()
                            .hover(|s| s.bg(theme.list_hover))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.open_conflict(open.clone(), window, cx);
                            }))
                    })
                    .child(
                        Icon::new(if pending {
                            IconName::CircleAlert
                        } else {
                            IconName::CircleCheck
                        })
                        .xsmall()
                        .text_color(if pending {
                            theme.danger
                        } else {
                            theme.success
                        }),
                    )
                    .child(div().flex_1().min_w_0().truncate().child(shown))
                    .child(div().text_xs().text_color(theme.muted_foreground).child(t(
                        if pending {
                            "conflict.pending"
                        } else {
                            "conflict.resolved"
                        },
                    )))
                    .when(pending, |this| {
                        this.child(resolve(
                            ConflictSide::Ours,
                            "conflict.pick_ours",
                            "conflict-list-ours",
                        ))
                        .child(resolve(
                            ConflictSide::Theirs,
                            "conflict.pick_theirs",
                            "conflict-list-theirs",
                        ))
                    })
            });
        Some(
            v_flex()
                .id("conflict-list")
                .flex_shrink_0()
                .px_3()
                .py_1()
                .gap_1()
                .border_b_1()
                .border_color(theme.border)
                .child(header)
                .when(!folded, |this| {
                    this.child(
                        v_flex()
                            .id("conflict-list-rows")
                            .max_h(px(160.))
                            .overflow_y_scroll()
                            .children(rows),
                    )
                })
                .into_any_element(),
        )
    }
}
