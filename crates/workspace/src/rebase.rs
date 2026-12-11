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
    AppContext as _, Context, Entity, FocusHandle, InteractiveElement as _, IntoElement,
    KeyBinding, MouseButton, ParentElement as _, Render, StatefulInteractiveElement as _,
    Styled as _, Window, actions, div, px,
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

/// Contexto de teclado de la lista (sin el foco en un mensaje).
const CONTEXT: &str = "RebaseEditor";

actions!(
    rebase,
    [
        Pick, Reword, Squash, Fixup, Drop, Edit, MoveUp, MoveDown, RowUp, RowDown
    ]
);

/// Registra las teclas de la lista.
pub(crate) fn init(cx: &mut gpui::App) {
    let ctx = Some(CONTEXT);
    cx.bind_keys([
        KeyBinding::new("p", Pick, ctx),
        KeyBinding::new("r", Reword, ctx),
        KeyBinding::new("s", Squash, ctx),
        KeyBinding::new("f", Fixup, ctx),
        KeyBinding::new("d", Drop, ctx),
        KeyBinding::new("e", Edit, ctx),
        KeyBinding::new("alt-up", MoveUp, ctx),
        KeyBinding::new("alt-down", MoveDown, ctx),
        KeyBinding::new("up", RowUp, ctx),
        KeyBinding::new("down", RowDown, ctx),
        KeyBinding::new("k", RowUp, ctx),
        KeyBinding::new("j", RowDown, ctx),
    ]);
}

/// Fila que se arrastra para reordenarla.
#[derive(Debug, Clone)]
struct DraggedRow {
    ix: usize,
    summary: String,
}

impl Render for DraggedRow {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_2()
            .py_1()
            .text_sm()
            .rounded(cx.theme().radius)
            .bg(cx.theme().popover)
            .border_1()
            .border_color(cx.theme().border)
            .child(self.summary.clone())
    }
}

/// Editor de la lista de tareas del rebase interactivo.
pub(crate) struct RebaseEditor {
    /// Del commit más antiguo al más nuevo (el orden de `git rebase -i`).
    rows: Vec<RebaseRow>,
    /// La lista tal como se abrió, para restablecerla.
    initial: Vec<(Oid, String)>,
    /// Fila a la que se aplican las teclas.
    current: usize,
    focus: FocusHandle,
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
    fn new(
        commits: Vec<(Oid, String)>,
        reader: Arc<dyn RepoReader>,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            rows: Self::fresh_rows(&commits),
            current: commits.len().saturating_sub(1),
            initial: commits,
            focus: cx.focus_handle(),
            reader,
        }
    }

    fn fresh_rows(commits: &[(Oid, String)]) -> Vec<RebaseRow> {
        commits
            .iter()
            .map(|(oid, summary)| RebaseRow {
                oid: *oid,
                summary: summary.clone(),
                action: RebaseAction::Pick,
                message: None,
            })
            .collect()
    }

    /// Vuelve al orden y a las acciones del principio.
    fn reset(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.rows = Self::fresh_rows(&self.initial);
        self.current = self.rows.len().saturating_sub(1);
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn is_changed(&self) -> bool {
        self.rows.len() != self.initial.len()
            || self
                .rows
                .iter()
                .zip(&self.initial)
                .any(|(row, (oid, _))| row.oid != *oid || row.action != RebaseAction::Pick)
    }

    /// Acción de la fila actual, por teclado. La más antigua no puede
    /// unirse a la anterior: no la hay.
    fn act(&mut self, action: RebaseAction, window: &mut Window, cx: &mut Context<Self>) {
        let melds = matches!(action, RebaseAction::Squash | RebaseAction::Fixup);
        if !(melds && self.current == 0) {
            self.set_action(self.current, action, window, cx);
        }
    }

    fn go(&mut self, delta: isize, cx: &mut Context<Self>) {
        if let Some(to) = self.current.checked_add_signed(delta)
            && to < self.rows.len()
        {
            self.current = to;
            cx.notify();
        }
    }

    /// Lleva la fila `from` al sitio de `to`.
    fn move_row(&mut self, from: usize, to: usize, cx: &mut Context<Self>) {
        if from == to || from >= self.rows.len() || to >= self.rows.len() {
            return;
        }
        let row = self.rows.remove(from);
        self.rows.insert(to, row);
        self.current = to;
        self.fix_oldest();
        cx.notify();
    }

    /// La primera de la lista no tiene con qué unirse.
    fn fix_oldest(&mut self) {
        if let Some(row) = self.rows.first_mut()
            && matches!(row.action, RebaseAction::Squash | RebaseAction::Fixup)
        {
            row.action = RebaseAction::Pick;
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
            self.current = to;
            self.fix_oldest();
            cx.notify();
        }
    }
}

impl Render for RebaseEditor {
    #[allow(clippy::too_many_lines, reason = "render declarativo de la lista")]
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        // Con el foco en un mensaje, las letras son texto.
        let listening = self.focus.is_focused(window);
        let total = self.rows.len();
        let drop_target = theme.drop_target;
        // Se muestra del más nuevo (arriba) al más antiguo, como el grafo.
        let rows = (0..total).rev().map(|ix| {
            let row = &self.rows[ix];
            let dropped = row.action == RebaseAction::Drop;
            let melded = matches!(row.action, RebaseAction::Squash | RebaseAction::Fixup);
            v_flex()
                .id(("rebase-row", ix))
                .debug_selector(move || format!("rebase-row-{ix}"))
                .when(ix == self.current, |d| d.bg(theme.list_active))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        this.current = ix;
                        cx.notify();
                    }),
                )
                .on_drag(
                    DraggedRow {
                        ix,
                        summary: row.summary.clone(),
                    },
                    |dragged, _, _, cx| cx.new(|_| dragged.clone()),
                )
                .drag_over::<DraggedRow>(move |style, _, _, _| style.bg(drop_target))
                .on_drop(cx.listener(move |this, dragged: &DraggedRow, _, cx| {
                    this.move_row(dragged.ix, ix, cx);
                }))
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
                h_flex()
                    .gap_2()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(div().flex_1().min_w_0().child(t("rebase.hint")))
                    .child(
                        Button::new("rebase-reset")
                            .xsmall()
                            .ghost()
                            .label(t("rebase.reset"))
                            .disabled(!self.is_changed())
                            .on_click(cx.listener(|this, _, window, cx| this.reset(window, cx))),
                    ),
            )
            .child(
                v_flex()
                    .id("rebase-rows")
                    .track_focus(&self.focus)
                    .when(listening, |d| d.key_context(CONTEXT))
                    .on_action(cx.listener(|this, _: &Pick, window, cx| {
                        this.act(RebaseAction::Pick, window, cx);
                    }))
                    .on_action(cx.listener(|this, _: &Reword, window, cx| {
                        this.act(RebaseAction::Reword, window, cx);
                    }))
                    .on_action(cx.listener(|this, _: &Squash, window, cx| {
                        this.act(RebaseAction::Squash, window, cx);
                    }))
                    .on_action(cx.listener(|this, _: &Fixup, window, cx| {
                        this.act(RebaseAction::Fixup, window, cx);
                    }))
                    .on_action(cx.listener(|this, _: &Drop, window, cx| {
                        this.act(RebaseAction::Drop, window, cx);
                    }))
                    .on_action(cx.listener(|this, _: &Edit, window, cx| {
                        this.act(RebaseAction::Edit, window, cx);
                    }))
                    // Arriba está lo más nuevo, que en la lista va al final.
                    .on_action(cx.listener(|this, _: &RowUp, _, cx| this.go(1, cx)))
                    .on_action(cx.listener(|this, _: &RowDown, _, cx| this.go(-1, cx)))
                    .on_action(cx.listener(|this, _: &MoveUp, _, cx| {
                        this.shift(this.current, 1, cx);
                    }))
                    .on_action(cx.listener(|this, _: &MoveDown, _, cx| {
                        this.shift(this.current, -1, cx);
                    }))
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
        let editor = cx.new(|cx| RebaseEditor::new(commits, reader, cx));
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
        let focus = editor.read(cx).focus.clone();
        // Cuando el diálogo ya está abierto: él se queda con el foco.
        cx.defer_in(window, move |_, window, cx| window.focus(&focus, cx));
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
                        .child(div().debug_selector(|| "rebase-start".into()).child(start)),
                )
        });
    }
}

fn snapshot_count(editor: &Entity<RebaseEditor>, cx: &gpui::App) -> usize {
    editor.read(cx).rows.len()
}

#[cfg(test)]
mod editor_tests {
    use super::*;
    use freekraken_test_support::TestRepo;
    use gpui::{TestAppContext, VisualTestContext};

    fn open(cx: &mut TestAppContext) -> (Entity<RebaseEditor>, Vec<Oid>, &mut VisualTestContext) {
        cx.update(|cx| {
            freekraken_ui::init(cx);
            crate::init(cx);
        });
        let repo = TestRepo::new();
        let commits: Vec<(Oid, String)> = ["uno", "dos", "tres"]
            .iter()
            .map(|s| (repo.commit("a.txt", s, s).parse().unwrap(), (*s).to_owned()))
            .collect();
        let oids = commits.iter().map(|(oid, _)| *oid).collect();
        let reader = Arc::new(freekraken_git_gix::GixRepo::discover(repo.path()).unwrap());
        let (editor, cx) = cx.add_window_view(|_, cx| RebaseEditor::new(commits, reader, cx));
        editor.update_in(cx, |editor, window, cx| window.focus(&editor.focus, cx));
        cx.run_until_parked();
        (editor, oids, cx)
    }

    fn plan(editor: &Entity<RebaseEditor>, cx: &mut VisualTestContext) -> Vec<(Oid, RebaseAction)> {
        editor.read_with(cx, |editor, cx| {
            editor
                .steps(cx)
                .into_iter()
                .map(|step| (step.commit, step.action))
                .collect()
        })
    }

    #[gpui::test]
    fn the_list_is_driven_by_the_keyboard(cx: &mut TestAppContext) {
        let (editor, oids, cx) = open(cx);
        let [first, second, third] = oids[..] else {
            panic!("tres commits");
        };
        // Empieza en el más nuevo: se une al de debajo, que pasa a quitarse.
        cx.simulate_keystrokes("s down d");
        assert_eq!(
            plan(&editor, cx),
            [
                (first, RebaseAction::Pick),
                (second, RebaseAction::Drop),
                (third, RebaseAction::Squash),
            ]
        );
        // El más antiguo no puede unirse a nada.
        cx.simulate_keystrokes("down f");
        assert_eq!(plan(&editor, cx)[0], (first, RebaseAction::Pick));
        // Subir dos puestos el más antiguo lo deja el último.
        cx.simulate_keystrokes("alt-up alt-up");
        assert_eq!(
            plan(&editor, cx)
                .iter()
                .map(|(oid, _)| *oid)
                .collect::<Vec<_>>(),
            [second, third, first]
        );
        editor.update_in(cx, |editor, window, cx| {
            assert!(editor.is_changed());
            editor.reset(window, cx);
            assert!(!editor.is_changed());
        });
        assert_eq!(plan(&editor, cx)[2], (third, RebaseAction::Pick));
    }

    #[gpui::test]
    fn dropping_a_row_moves_it_and_keeps_the_oldest_valid(cx: &mut TestAppContext) {
        let (editor, oids, cx) = open(cx);
        cx.simulate_keystrokes("s");
        editor.update(cx, |editor, cx| editor.move_row(2, 0, cx));
        assert_eq!(
            plan(&editor, cx),
            [
                (oids[2], RebaseAction::Pick),
                (oids[0], RebaseAction::Pick),
                (oids[1], RebaseAction::Pick),
            ]
        );
    }
}
