//! Elegir la rama que se fusiona en la actual (Ctrl+Mayús+M), sobre la que
//! se hace rebase (Ctrl+Mayús+E) o con la que se compara (Ctrl+Mayús+B), con un indicador por rama de si habrá
//! conflictos, calculado en segundo plano con `git merge-tree` (OP-01, OP-04).

use std::collections::HashMap;

use freekraken_git::Oid;
use freekraken_i18n::{t, t_count, t_with};
use freekraken_repo_state::{MergeMode, RepoSnapshot};
use freekraken_ui::IconName;
use gpui::component::input::{Input, InputEvent, InputState};
use gpui::component::{ActiveTheme as _, Icon, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AppContext as _, Context, Entity, InteractiveElement as _, IntoElement, ParentElement as _,
    Render, StatefulInteractiveElement as _, Styled as _, Subscription, WeakEntity, Window, div,
    px,
};

use crate::Workspace;

/// Para qué se elige la rama.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BranchPurpose {
    /// Fusionarla en la actual.
    Merge,
    /// Hacer rebase de la actual sobre ella.
    Rebase,
    /// Llevar sobre ella los últimos commits de la actual, desde el que
    /// sigue a este (OP-05).
    RebaseFrom(Oid),
    /// Comparar la actual con ella.
    Compare,
}

/// Lo que se sabe de una rama del selector.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum BranchStatus {
    Computing,
    /// La actual ya la contiene.
    UpToDate,
    Clean,
    Conflicts(usize),
    /// No se pudo calcular.
    Unknown,
}

impl BranchStatus {
    pub(crate) fn label(&self) -> String {
        match self {
            BranchStatus::Computing => t("picker.computing"),
            BranchStatus::UpToDate => t("picker.up_to_date"),
            BranchStatus::Clean => t("picker.clean"),
            BranchStatus::Conflicts(n) => t_count("picker.conflicts", *n, &[]),
            BranchStatus::Unknown => String::new(),
        }
    }

    pub(crate) fn icon(&self) -> IconName {
        match self {
            BranchStatus::Computing => IconName::LoaderCircle,
            BranchStatus::UpToDate => IconName::Check,
            BranchStatus::Clean => IconName::CircleCheck,
            BranchStatus::Conflicts(_) => IconName::CircleAlert,
            BranchStatus::Unknown => IconName::GitBranch,
        }
    }
}

/// Ramas que se ofrecen: las locales (sin la actual) y las remotas (sin
/// `HEAD`), con su punta.
pub(crate) fn picker_candidates(
    branches: &[freekraken_git::Branch],
    remote_branches: &[freekraken_git::RemoteBranch],
) -> Vec<(String, Oid)> {
    let mut list: Vec<(String, Oid)> = branches
        .iter()
        .filter(|b| !b.is_head)
        .map(|b| (b.name.clone(), b.target))
        .collect();
    list.extend(
        remote_branches
            .iter()
            .filter(|b| b.name != "HEAD")
            .map(|b| (b.short_name(), b.target)),
    );
    list
}

/// Las ramas cuyo nombre contiene `query` (sin distinguir mayúsculas).
pub(crate) fn filter_candidates<'a>(
    list: &'a [(String, Oid)],
    query: &str,
) -> Vec<&'a (String, Oid)> {
    let query = query.trim().to_lowercase();
    list.iter()
        .filter(|(name, _)| query.is_empty() || name.to_lowercase().contains(&query))
        .collect()
}

/// Selector de rama de un diálogo.
pub(crate) struct BranchPicker {
    workspace: WeakEntity<Workspace>,
    purpose: BranchPurpose,
    current: String,
    filter: Entity<InputState>,
    candidates: Vec<(String, Oid)>,
    status: HashMap<String, BranchStatus>,
    _subscription: Subscription,
}

/// Cuántas ramas se comprueban (las primeras de la lista).
const CHECKED: usize = 40;

impl BranchPicker {
    fn new(
        workspace: WeakEntity<Workspace>,
        purpose: BranchPurpose,
        snapshot: &RepoSnapshot,
        git: freekraken_git_cli::GitCli,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder(t("picker.filter")));
        let subscription = cx.subscribe(&filter, |_, _, _: &InputEvent, cx| cx.notify());
        let candidates = picker_candidates(&snapshot.refs.branches, &snapshot.refs.remote_branches);
        let head = snapshot.refs.head.oid();
        let mut status = HashMap::new();
        let mut pending = Vec::new();
        // Con solo una parte de los commits, la predicción no vale.
        let checked = if matches!(purpose, BranchPurpose::RebaseFrom(_)) {
            0
        } else {
            CHECKED
        };
        for (name, tip) in candidates.iter().take(checked) {
            if snapshot.head_contains(*tip) == Some(true) {
                status.insert(name.clone(), BranchStatus::UpToDate);
            } else {
                status.insert(name.clone(), BranchStatus::Computing);
                pending.push((name.clone(), *tip));
            }
        }
        // Una rama tras otra, en segundo plano.
        if let Some(head) = head {
            cx.spawn(async move |this, cx| {
                for (name, tip) in pending {
                    let git = git.clone();
                    let result = cx
                        .background_spawn(async move {
                            git.predict_conflicts(&head.to_string(), &tip.to_string())
                        })
                        .await;
                    let status = match result {
                        Ok(files) if files.is_empty() => BranchStatus::Clean,
                        Ok(files) => BranchStatus::Conflicts(files.len()),
                        Err(_) => BranchStatus::Unknown,
                    };
                    if this
                        .update(cx, |this, cx| {
                            this.status.insert(name, status);
                            cx.notify();
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            })
            .detach();
        }
        Self {
            workspace,
            purpose,
            current: snapshot
                .refs
                .head
                .branch_name()
                .map_or_else(|| "HEAD".to_owned(), str::to_owned),
            filter,
            candidates,
            status,
            _subscription: subscription,
        }
    }

    fn choose(&self, name: String, window: &mut Window, cx: &mut Context<Self>) {
        let purpose = self.purpose;
        let tip = self
            .candidates
            .iter()
            .find(|(candidate, _)| *candidate == name)
            .map(|(_, tip)| *tip);
        window.close_dialog(cx);
        let _ = self.workspace.update(cx, |this, cx| match purpose {
            BranchPurpose::Merge => this.merge_into_current(name, MergeMode::Default, window, cx),
            BranchPurpose::Rebase => this.rebase_current_onto(name, window, cx),
            BranchPurpose::RebaseFrom(base) => this.run_operation(
                freekraken_repo_state::Operation::RebaseFrom { onto: name, base },
                cx,
            ),
            BranchPurpose::Compare => {
                if let Some(tip) = tip {
                    this.compare_with_branch(name, tip, window, cx);
                }
            }
        });
    }
}

impl Render for BranchPicker {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let query = self.filter.read(cx).value().to_string();
        let rows: Vec<_> = filter_candidates(&self.candidates, &query)
            .into_iter()
            .enumerate()
            .map(|(ix, (name, _))| {
                let status = self
                    .status
                    .get(name)
                    .cloned()
                    .unwrap_or(BranchStatus::Unknown);
                let color = match status {
                    BranchStatus::Clean => theme.success,
                    BranchStatus::Conflicts(_) => theme.warning,
                    _ => theme.muted_foreground,
                };
                let chosen = name.clone();
                h_flex()
                    .id(("branch-pick", ix))
                    .px_2()
                    .py_1()
                    .gap_2()
                    .text_sm()
                    .cursor_pointer()
                    .rounded(theme.radius)
                    .hover(|s| s.bg(theme.list_hover))
                    .child(Icon::new(status.icon()).xsmall().text_color(color))
                    .child(div().flex_1().min_w_0().truncate().child(name.clone()))
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_xs()
                            .text_color(color)
                            .child(status.label()),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.choose(chosen.clone(), window, cx);
                    }))
            })
            .collect();
        let empty = rows.is_empty();
        let hint = match self.purpose {
            BranchPurpose::Merge => t_with("picker.merge_hint", &[("current", &self.current)]),
            BranchPurpose::Rebase => t_with("picker.rebase_hint", &[("current", &self.current)]),
            BranchPurpose::RebaseFrom(_) => {
                t_with("picker.rebase_from_hint", &[("current", &self.current)])
            }
            BranchPurpose::Compare => t_with("picker.compare_hint", &[("current", &self.current)]),
        };
        v_flex()
            .gap_2()
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(hint),
            )
            .child(Input::new(&self.filter).small())
            .child(
                v_flex()
                    .id("branch-picker-list")
                    .max_h(px(360.))
                    .overflow_y_scroll()
                    .children(rows)
                    .when(empty, |this| {
                        this.child(
                            div()
                                .p_2()
                                .text_sm()
                                .text_color(theme.muted_foreground)
                                .child(t("picker.none")),
                        )
                    }),
            )
    }
}

impl Workspace {
    /// Diálogo para elegir la rama que se fusiona en la actual o sobre la
    /// que se hace rebase.
    pub fn open_branch_picker(
        &mut self,
        purpose: BranchPurpose,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if window.root::<gpui::base::Root>().flatten().is_none() {
            return;
        }
        let Some(tab) = self.active_tab() else { return };
        let repo = tab.repo.read(cx);
        let (Some(snapshot), git) = (repo.snapshot().cloned(), repo.git().clone()) else {
            return;
        };
        if snapshot.in_progress.is_some() && purpose != BranchPurpose::Compare {
            crate::view::notify_error(window, t("picker.busy"), cx);
            return;
        }
        let workspace = cx.entity().downgrade();
        let picker = cx.new(|cx| BranchPicker::new(workspace, purpose, &snapshot, git, window, cx));
        let focus = gpui::Focusable::focus_handle(picker.read(cx).filter.read(cx), cx);
        let title = t(match purpose {
            BranchPurpose::Merge => "picker.merge_title",
            BranchPurpose::Rebase => "picker.rebase_title",
            BranchPurpose::RebaseFrom(_) => "picker.rebase_from_title",
            BranchPurpose::Compare => "picker.compare_title",
        });
        window.open_dialog(cx, move |dialog, _, _| {
            dialog
                .title(title.clone())
                .w(px(520.))
                .child(picker.clone())
        });
        window.focus(&focus, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn candidates_skip_the_current_branch_and_remote_heads() {
        use freekraken_git::{Branch, RemoteBranch};
        let oid = |n: u8| -> Oid { format!("{n:040}").parse().unwrap() };
        let branches = vec![
            Branch {
                name: "main".into(),
                target: oid(1),
                upstream: None,
                ahead_behind: None,
                is_head: true,
            },
            Branch {
                name: "Tema".into(),
                target: oid(2),
                upstream: None,
                ahead_behind: None,
                is_head: false,
            },
        ];
        let remotes = vec![
            RemoteBranch {
                remote: "origin".into(),
                name: "HEAD".into(),
                target: oid(1),
            },
            RemoteBranch {
                remote: "origin".into(),
                name: "tema".into(),
                target: oid(3),
            },
        ];
        let list = picker_candidates(&branches, &remotes);
        assert_eq!(
            list,
            [
                ("Tema".to_owned(), oid(2)),
                ("origin/tema".to_owned(), oid(3))
            ]
        );
        let names = |q: &str| -> Vec<String> {
            filter_candidates(&list, q)
                .into_iter()
                .map(|(n, _)| n.clone())
                .collect()
        };
        assert_eq!(names("TEMA"), ["Tema", "origin/tema"]);
        assert_eq!(names("origin"), ["origin/tema"]);
        assert!(names("nada").is_empty());
    }

    #[test]
    fn statuses_have_labels() {
        assert!(!BranchStatus::Clean.label().is_empty());
        assert!(BranchStatus::Conflicts(2).label().contains('2'));
        assert!(BranchStatus::Unknown.label().is_empty());
    }
}
