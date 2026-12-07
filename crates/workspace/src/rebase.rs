//! Rebase interactivo visual: reordenar, reescribir, unir y quitar commits
//! de la rama actual desde un commit base.

use std::sync::Arc;

use freekraken_git::{Oid, RepoReader};
use freekraken_i18n::{t, t_count};
use freekraken_repo_state::{GraphItem, Operation, RebaseAction, RebaseStep, RepoSnapshot};
use freekraken_ui::ButtonHint as _;
use freekraken_ui::IconName;
use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::input::{Textarea, TextareaState};
use gpui::component::{
    ActiveTheme as _, Disableable as _, Icon, Selectable as _, Sizable as _, WindowExt as _,
    h_flex, v_flex,
};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AppContext as _, Context, Entity, InteractiveElement as _, IntoElement, ParentElement as _,
    Render, StatefulInteractiveElement as _, Styled as _, Window, div, px,
};

use crate::Workspace;

/// Un commit de la lista con lo que se hará con él.
struct RebaseRow {
    oid: Oid,
    summary: String,
    action: RebaseAction,
    /// Mensaje nuevo, al reescribir.
    message: Option<Entity<TextareaState>>,
}

/// Editor de la lista de tareas del rebase interactivo.
pub(crate) struct RebaseEditor {
    /// Del commit más antiguo al más nuevo (el orden de `git rebase -i`).
    rows: Vec<RebaseRow>,
    reader: Arc<dyn RepoReader>,
}

const ACTIONS: [(RebaseAction, &str); 6] = [
    (RebaseAction::Pick, "rebase.pick"),
    (RebaseAction::Reword, "rebase.reword"),
    (RebaseAction::Edit, "rebase.edit"),
    (RebaseAction::Squash, "rebase.squash"),
    (RebaseAction::Fixup, "rebase.fixup"),
    (RebaseAction::Drop, "rebase.drop"),
];

/// Cuántos de los `count` commits del tramo (los más antiguos) ya están en
/// el upstream de la rama actual: reescribirlos obliga a forzar el push.
pub(crate) fn published_commits(snapshot: &RepoSnapshot, count: usize) -> usize {
    let Some(branch) = snapshot.refs.branches.iter().find(|b| b.is_head) else {
        return 0;
    };
    match (&branch.upstream, branch.ahead_behind) {
        (Some(_), Some((ahead, _))) => count.saturating_sub(ahead as usize),
        _ => 0,
    }
}

/// Hay cambios en archivos seguidos (los que `--autostash` guarda).
fn has_tracked_changes(snapshot: &RepoSnapshot) -> bool {
    !snapshot.working.staged.is_empty()
        || snapshot
            .working
            .unstaged
            .iter()
            .any(|f| f.status != freekraken_git::FileStatus::Untracked)
}

/// Commits de `base` (excluido) a HEAD por primeros padres, del más
/// antiguo al más nuevo.
pub(crate) fn commits_since(
    snapshot: &RepoSnapshot,
    base: Oid,
) -> Result<Vec<(Oid, String)>, String> {
    let find = |oid: Oid| {
        snapshot.items.iter().find_map(|item| match item {
            GraphItem::Commit(c) if c.oid == oid => Some(c),
            _ => None,
        })
    };
    let mut current = snapshot
        .refs
        .head
        .oid()
        .ok_or_else(|| t("rebase.no_head"))?;
    let mut list = Vec::new();
    while current != base {
        let commit = find(current).ok_or_else(|| t("rebase.not_ancestor"))?;
        if commit.is_merge() {
            return Err(t("rebase.merges"));
        }
        list.push((commit.oid, commit.summary.clone()));
        current = *commit
            .parents
            .first()
            .ok_or_else(|| t("rebase.not_ancestor"))?;
    }
    list.reverse();
    Ok(list)
}

impl RebaseEditor {
    fn new(commits: Vec<(Oid, String)>, reader: Arc<dyn RepoReader>) -> Self {
        Self {
            rows: commits
                .into_iter()
                .map(|(oid, summary)| RebaseRow {
                    oid,
                    summary,
                    action: RebaseAction::Pick,
                    message: None,
                })
                .collect(),
            reader,
        }
    }

    /// Pasos para `git rebase -i`.
    pub(crate) fn steps(&self, cx: &gpui::App) -> Vec<RebaseStep> {
        self.rows
            .iter()
            .map(|row| RebaseStep {
                action: row.action,
                commit: row.oid,
                message: row
                    .message
                    .as_ref()
                    .map(|m| m.read(cx).value().to_string())
                    .filter(|m| !m.trim().is_empty()),
            })
            .collect()
    }

    fn set_action(
        &mut self,
        ix: usize,
        action: RebaseAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(row) = self.rows.get_mut(ix) else {
            return;
        };
        row.action = action;
        if action == RebaseAction::Reword && row.message.is_none() {
            let input = cx.new(|cx| TextareaState::new(window, cx).auto_grow(2, 8));
            input.update(cx, |input, cx| {
                input.set_value(row.summary.clone(), window, cx);
            });
            row.message = Some(input.clone());
            // El mensaje completo (con cuerpo) llega en segundo plano.
            let reader = self.reader.clone();
            let oid = row.oid;
            let task = cx.background_spawn(async move { reader.commit_detail(oid) });
            cx.spawn_in(window, async move |_, cx| {
                if let Ok(detail) = task.await
                    && !detail.body.is_empty()
                {
                    let full = format!("{}\n\n{}", detail.info.summary, detail.body);
                    let _ = input.update_in(cx, |input, window, cx| {
                        input.set_value(full, window, cx);
                    });
                }
            })
            .detach();
        }
        cx.notify();
    }

    /// Mueve la fila `ix` hacia commits más nuevos (`delta` > 0) o más
    /// antiguos.
    fn shift(&mut self, ix: usize, delta: isize, cx: &mut Context<Self>) {
        if let Some(to) = ix.checked_add_signed(delta)
            && to < self.rows.len()
        {
            self.rows.swap(ix, to);
            cx.notify();
        }
    }
}

impl Render for RebaseEditor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let total = self.rows.len();
        // Se muestra del más nuevo (arriba) al más antiguo, como el grafo.
        let rows = (0..total).rev().map(|ix| {
            let row = &self.rows[ix];
            let dropped = row.action == RebaseAction::Drop;
            let melded = matches!(row.action, RebaseAction::Squash | RebaseAction::Fixup);
            v_flex()
                .id(("rebase-row", ix))
                .gap_1()
                .py_1()
                .border_b_1()
                .border_color(theme.border)
                .child(
                    h_flex()
                        .gap_2()
                        .child(
                            Button::new(("rebase-up", ix))
                                .ghost()
                                .xsmall()
                                .icon(Icon::new(IconName::ArrowUp))
                                .hint(t("rebase.move_up"))
                                .disabled(ix + 1 >= total)
                                .on_click(cx.listener(move |this, _, _, cx| this.shift(ix, 1, cx))),
                        )
                        .child(
                            Button::new(("rebase-down", ix))
                                .ghost()
                                .xsmall()
                                .icon(Icon::new(IconName::ArrowDown))
                                .hint(t("rebase.move_down"))
                                .disabled(ix == 0)
                                .on_click(
                                    cx.listener(move |this, _, _, cx| this.shift(ix, -1, cx)),
                                ),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .font_family(theme.mono_font_family.clone())
                                .text_xs()
                                .text_color(theme.link)
                                .child(row.oid.short(7)),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_sm()
                                .when(dropped, |d| {
                                    d.line_through().text_color(theme.muted_foreground)
                                })
                                .when(melded, |d| d.text_color(theme.muted_foreground))
                                .child(row.summary.clone()),
                        )
                        .children(ACTIONS.iter().map(|(action, key)| {
                            let action = *action;
                            let needs_previous =
                                matches!(action, RebaseAction::Squash | RebaseAction::Fixup);
                            Button::new(gpui::ElementId::NamedInteger(
                                format!("rebase-{key}-{ix}").into(),
                                0,
                            ))
                            .xsmall()
                            .ghost()
                            .label(t(key))
                            .selected(row.action == action)
                            .disabled(needs_previous && ix == 0)
                            .on_click(cx.listener(
                                move |this, _, window, cx| {
                                    this.set_action(ix, action, window, cx);
                                },
                            ))
                        })),
                )
                .when_some(
                    row.message
                        .as_ref()
                        .filter(|_| row.action == RebaseAction::Reword),
                    |this, input| this.child(div().pl(px(56.)).child(Textarea::new(input))),
                )
        });
        v_flex()
            .gap_2()
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(t("rebase.hint")),
            )
            .child(
                v_flex()
                    .id("rebase-rows")
                    .max_h(px(420.))
                    .overflow_y_scroll()
                    .children(rows),
            )
    }
}

impl Workspace {
    /// Abre el editor del rebase interactivo de la rama actual desde `base`.
    pub fn open_interactive_rebase(
        &mut self,
        base: Oid,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_interactive_rebase_from(base, base.to_string(), base.short(7), window, cx);
    }

    /// Rebase interactivo de la rama actual sobre `onto` (otra rama o un
    /// commit): la lista son los commits desde la base común.
    pub fn open_interactive_rebase_onto(
        &mut self,
        onto: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.active_tab() else { return };
        let git = tab.repo.read(cx).git().clone();
        let rev = onto.clone();
        let task = cx.background_spawn(async move { git.merge_base("HEAD", &rev) });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok(base) => {
                    let shown = onto
                        .parse::<Oid>()
                        .map_or_else(|_| onto.clone(), |o| o.short(7));
                    this.open_interactive_rebase_from(base, onto.clone(), shown, window, cx);
                }
                Err(err) => crate::view::notify_error(window, err.to_string(), cx),
            });
        })
        .detach();
    }

    /// Editor con los commits de `base` (excluido) a HEAD, que se
    /// reaplicarán sobre `onto` (`shown` en el título).
    fn open_interactive_rebase_from(
        &mut self,
        base: Oid,
        onto: String,
        shown: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.active_tab() else { return };
        let repo = tab.repo.read(cx);
        let Some(snapshot) = repo.snapshot().cloned() else {
            return;
        };
        let reader = repo.reader().clone();
        let commits = match commits_since(&snapshot, base) {
            Ok(commits) if !commits.is_empty() => commits,
            Ok(_) => return,
            Err(err) => {
                crate::view::notify_error(window, err, cx);
                return;
            }
        };
        let editor = cx.new(|_| RebaseEditor::new(commits, reader));
        if window.root::<gpui::base::Root>().flatten().is_none() {
            return;
        }
        let this = cx.entity().downgrade();
        let count = snapshot_count(&editor, cx);
        let mut notes = Vec::new();
        let published = published_commits(&snapshot, count);
        if published > 0 {
            notes.push(t_count("rebase.published", published, &[]));
        }
        if has_tracked_changes(&snapshot) {
            notes.push(t("rebase.autostash"));
        }
        window.open_dialog(cx, move |dialog, _, cx| {
            let start = {
                let this = this.clone();
                let editor = editor.clone();
                let onto = onto.clone();
                Button::new("rebase-start")
                    .primary()
                    .label(t("rebase.start"))
                    .on_click(move |_, window, cx| {
                        let steps = editor.read(cx).steps(cx);
                        let _ = this.update(cx, |this, cx| {
                            this.run_operation(
                                Operation::RebaseInteractive {
                                    base: onto.clone(),
                                    steps,
                                },
                                cx,
                            );
                        });
                        window.close_dialog(cx);
                    })
            };
            dialog
                .title(t_count("rebase.title", count, &[("base", &shown)]))
                .w(px(760.))
                .children(notes.iter().map(|note| {
                    div()
                        .text_sm()
                        .text_color(cx.theme().warning)
                        .child(note.clone())
                }))
                .child(editor.clone())
                .footer(
                    h_flex()
                        .w_full()
                        .justify_end()
                        .gap_2()
                        .child(
                            Button::new("rebase-cancel")
                                .label(t("wip.cancel"))
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(start),
                )
        });
    }
}

fn snapshot_count(editor: &Entity<RebaseEditor>, cx: &gpui::App) -> usize {
    editor.read(cx).rows.len()
}
