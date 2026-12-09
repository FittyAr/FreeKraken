//! Comparar la rama actual con otra (Ctrl+Mayús+B): los commits que le
//! faltan y los que tiene de más, si habrá conflictos al fusionarla y los
//! pasos siguientes (HIST-04).

use freekraken_git::Oid;
use freekraken_i18n::{t, t_count, t_with};
use freekraken_repo_state::{CommitPreview, MergeMode, NodeId};
use freekraken_ui::IconName;
use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::{ActiveTheme as _, Disableable as _, Icon, Sizable as _, h_flex, v_flex};
use gpui::component::{WindowExt as _, spinner::Spinner};
use gpui::{
    AppContext as _, Context, InteractiveElement as _, IntoElement, ParentElement as _, Render,
    StatefulInteractiveElement as _, Styled as _, WeakEntity, Window, div, px,
};

use crate::Workspace;
use crate::branch_picker::BranchStatus;

/// Commits que se listan por lado.
const SHOWN: usize = 200;

#[derive(Debug, Clone)]
struct Compared {
    /// Los que tiene la otra rama y faltan en la actual.
    behind: CommitPreview,
    /// Los que solo tiene la actual.
    ahead: CommitPreview,
    status: BranchStatus,
}

/// Contenido del diálogo.
struct BranchComparison {
    workspace: WeakEntity<Workspace>,
    current: String,
    other: String,
    /// Puntas de la otra rama y de la actual.
    tips: (Oid, Oid),
    /// `None` mientras se calcula; el texto del error si falla.
    result: Option<Result<Compared, String>>,
}

impl BranchComparison {
    fn column(
        id: &'static str,
        title: String,
        commits: &CommitPreview,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme().clone();
        let rows: Vec<_> = commits
            .commits
            .iter()
            .enumerate()
            .map(|(ix, (oid, subject))| {
                let oid = *oid;
                h_flex()
                    .id((id, ix))
                    .px_1()
                    .gap_2()
                    .text_xs()
                    .rounded(theme.radius)
                    .cursor_pointer()
                    .hover(|s| s.bg(theme.list_hover))
                    .child(
                        div()
                            .flex_shrink_0()
                            .font_family(theme.mono_font_family.clone())
                            .text_color(theme.muted_foreground)
                            .child(oid.short(7)),
                    )
                    .child(div().flex_1().min_w_0().truncate().child(subject.clone()))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        window.close_dialog(cx);
                        let _ = this.workspace.update(cx, |this, cx| {
                            if let Some(tab) = this.active_tab() {
                                tab.repo
                                    .update(cx, |repo, cx| repo.select(NodeId::Commit(oid), cx));
                            }
                        });
                    }))
            })
            .collect();
        let rest = commits.total.saturating_sub(commits.commits.len());
        v_flex()
            .flex_1()
            .min_w_0()
            .gap_1()
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(title),
            )
            .child(
                v_flex()
                    .id(id)
                    .h(px(300.))
                    .overflow_y_scroll()
                    .border_1()
                    .border_color(theme.border)
                    .rounded(theme.radius)
                    .p_1()
                    .children(rows)
                    .children((commits.total == 0).then(|| {
                        div()
                            .p_1()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(t("branch_compare.none"))
                    }))
                    .children((rest > 0).then(|| {
                        div()
                            .p_1()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(t_count("sequence.preview_more", rest, &[]))
                    })),
            )
    }
}

impl Render for BranchComparison {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let compared = match self.result.clone() {
            None => {
                return h_flex()
                    .h(px(120.))
                    .justify_center()
                    .child(Spinner::new())
                    .into_any_element();
            }
            Some(Err(error)) => {
                return div()
                    .text_sm()
                    .text_color(theme.danger)
                    .child(error)
                    .into_any_element();
            }
            Some(Ok(compared)) => compared,
        };
        let color = match compared.status {
            BranchStatus::Clean => theme.success,
            BranchStatus::Conflicts(_) => theme.warning,
            _ => theme.muted_foreground,
        };
        let names = [
            ("current", self.current.as_str()),
            ("other", self.other.as_str()),
        ];
        let behind = t_count("branch_compare.behind", compared.behind.total, &names);
        let ahead = t_count("branch_compare.ahead", compared.ahead.total, &names);
        let behind = Self::column("compare-behind", behind, &compared.behind, cx);
        let ahead = Self::column("compare-ahead", ahead, &compared.ahead, cx);
        v_flex()
            .gap_3()
            .child(
                h_flex()
                    .gap_2()
                    .text_sm()
                    .text_color(color)
                    .child(Icon::new(compared.status.icon()).small())
                    .child(match compared.status {
                        BranchStatus::UpToDate => t_with("branch_compare.nothing", &names),
                        BranchStatus::Clean => t("branch_compare.clean"),
                        _ => compared.status.label(),
                    }),
            )
            .child(h_flex().items_start().gap_3().child(behind).child(ahead))
            .child(
                h_flex()
                    .gap_2()
                    .justify_end()
                    .child(
                        Button::new("compare-diff")
                            .small()
                            .ghost()
                            .icon(Icon::new(IconName::FileDiff))
                            .label(t("branch_compare.diff"))
                            .on_click(cx.listener(|this, _, window, cx| {
                                window.close_dialog(cx);
                                let (base, target) = this.tips;
                                let _ = this.workspace.update(cx, |this, cx| {
                                    if let Some(tab) = this.active_tab() {
                                        tab.repo.update(cx, |repo, cx| {
                                            repo.compare_range(base, target, cx);
                                        });
                                    }
                                });
                            })),
                    )
                    .child(
                        Button::new("compare-merge")
                            .small()
                            .primary()
                            .label(t_with("branch_compare.merge", &names))
                            .disabled(compared.behind.total == 0)
                            .on_click(cx.listener(|this, _, window, cx| {
                                window.close_dialog(cx);
                                let other = this.other.clone();
                                let _ = this.workspace.update(cx, |this, cx| {
                                    this.merge_into_current(other, MergeMode::Default, window, cx);
                                });
                            })),
                    ),
            )
            .into_any_element()
    }
}

impl Workspace {
    /// Compara la rama actual con `other`, cuya punta es `tip`.
    pub fn compare_with_branch(
        &mut self,
        other: String,
        tip: Oid,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if window.root::<gpui::base::Root>().flatten().is_none() {
            return;
        }
        let Some(tab) = self.active_tab() else { return };
        let git = tab.repo.read(cx).git().clone();
        let Some(head) = self.active_snapshot(cx).and_then(|s| s.refs.head.oid()) else {
            return;
        };
        let current = self.current_branch(cx).unwrap_or_else(|| "HEAD".to_owned());
        let title = t_with(
            "branch_compare.title",
            &[("current", &current), ("other", &other)],
        );
        let workspace = cx.entity().downgrade();
        let view = cx.new(|cx: &mut Context<BranchComparison>| {
            let task = cx.background_spawn(async move {
                let (ours, theirs) = (head.to_string(), tip.to_string());
                let behind = git.commits_between(&ours, &theirs, SHOWN)?;
                let ahead = git.commits_between(&theirs, &ours, SHOWN)?;
                let status = if behind.total == 0 {
                    BranchStatus::UpToDate
                } else {
                    match git.predict_conflicts(&ours, &theirs) {
                        Ok(files) if files.is_empty() => BranchStatus::Clean,
                        Ok(files) => BranchStatus::Conflicts(files.len()),
                        Err(_) => BranchStatus::Unknown,
                    }
                };
                Ok::<_, freekraken_git::GitError>(Compared {
                    behind,
                    ahead,
                    status,
                })
            });
            cx.spawn(async move |this, cx| {
                let result = task.await.map_err(|err| err.to_string());
                let _ = this.update(cx, |this, cx| {
                    this.result = Some(result);
                    cx.notify();
                });
            })
            .detach();
            BranchComparison {
                workspace,
                current,
                other,
                tips: (tip, head),
                result: None,
            }
        });
        window.open_dialog(cx, move |dialog, _, _| {
            dialog.title(title.clone()).w(px(760.)).child(view.clone())
        });
    }
}
