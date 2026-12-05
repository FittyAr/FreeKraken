//! Panel derecho: detalle del commit seleccionado o resumen del WIP
//! (docs/UI.md §6, DIFF-01).

#![allow(
    clippy::too_many_lines,
    clippy::unused_self,
    reason = "funciones de render declarativas; se mantienen como métodos para acceder al estado"
)]

use freekraken_diff_view::status_color;
use freekraken_git::{CommitDetail, Oid, Signature};
use freekraken_graph_view::format::full_date;
use freekraken_i18n::{t, t_with};
use freekraken_repo_state::{DetailState, GraphItem, NodeId};
use freekraken_ui::IconName;
use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::{ActiveTheme as _, Icon, Sizable as _, h_flex, v_flex};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, ClipboardItem, Context, InteractiveElement as _, IntoElement,
    ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _, div, px,
};

use crate::Workspace;

impl Workspace {
    pub(crate) fn render_right_panel(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let panel = v_flex()
            .id("right-panel")
            .size_full()
            .bg(cx.theme().sidebar)
            .overflow_y_scroll();

        let Some(tab) = self.active_tab() else {
            return panel.child(placeholder(t("right.empty"), cx));
        };
        let repo = tab.repo.read(cx);
        let selected = repo.selected();
        let snapshot = repo.snapshot().cloned();
        let detail = repo.detail().clone();

        match (selected, detail) {
            (Some(NodeId::Wip), _) => {
                let status = snapshot.as_ref().and_then(|s| {
                    s.items.iter().find_map(|i| match i {
                        GraphItem::Wip(status) => Some(status.clone()),
                        _ => None,
                    })
                });
                panel.child(render_wip(&status.unwrap_or_default(), cx))
            }
            (Some(NodeId::Commit(_)), DetailState::Ready(detail)) => {
                panel.child(self.render_commit(&detail, cx))
            }
            (Some(NodeId::Commit(_)), DetailState::Loading(_)) => {
                panel.child(placeholder(t("right.loading"), cx))
            }
            (Some(NodeId::Commit(_)), DetailState::Failed(err)) => {
                panel.child(placeholder(err.to_string(), cx))
            }
            _ => panel.child(placeholder(t("right.empty"), cx)),
        }
    }

    fn render_commit(&self, detail: &CommitDetail, cx: &mut Context<Self>) -> AnyElement {
        let info = &detail.info;
        let theme = cx.theme().clone();
        let parents = self.render_parents(&info.parents, cx).into_any_element();
        let sha = info.oid.to_string();
        let same_committer =
            info.author.name == info.committer.name && info.author.email == info.committer.email;
        let additions: u32 = detail.files.iter().map(|f| f.additions).sum();
        // Archivo cuyo diff está abierto, para resaltarlo en la lista.
        let open_path = self.active_tab().and_then(|tab| {
            let target = tab.diff.read(cx).target()?;
            (target.commit == info.oid).then(|| target.path.clone())
        });
        let deletions: u32 = detail.files.iter().map(|f| f.deletions).sum();

        v_flex()
            .p_3()
            .gap_3()
            .text_sm()
            .child(
                div()
                    .text_base()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(info.summary.clone()),
            )
            .when(!detail.body.is_empty(), |this| {
                this.child(
                    div()
                        .text_color(theme.muted_foreground)
                        .whitespace_normal()
                        .child(detail.body.clone()),
                )
            })
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        div()
                            .font_family(cx.theme().mono_font_family.clone())
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(info.oid.short(12)),
                    )
                    .child(
                        Button::new("copy-sha")
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(IconName::Copy))
                            .tooltip(t("right.copy_sha"))
                            .on_click(move |_, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(sha.clone()));
                            }),
                    ),
            )
            .child(parents)
            .child(signature_row(&t("right.author"), &info.author, cx))
            .when(!same_committer, |this| {
                this.child(signature_row(&t("right.committer"), &info.committer, cx))
            })
            .when(!detail.co_authors.is_empty(), |this| {
                this.child(
                    v_flex()
                        .gap_1()
                        .child(label(&t("right.co_authors"), cx))
                        .children(detail.co_authors.iter().map(|(name, email)| {
                            div().text_xs().child(format!("{name} <{email}>"))
                        })),
                )
            })
            .child(
                h_flex()
                    .pt_2()
                    .gap_2()
                    .border_t_1()
                    .border_color(theme.border)
                    .child(label(
                        &t_with("right.files", &[("count", &detail.files.len().to_string())]),
                        cx,
                    ))
                    .child(div().flex_1())
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.success)
                            .child(format!("+{additions}")),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.danger)
                            .child(format!("−{deletions}")),
                    ),
            )
            .child(
                v_flex().children(detail.files.iter().enumerate().map(|(ix, file)| {
                    let color = status_color(file.status, cx);
                    let path = file.path.display().to_string();
                    let is_open = open_path.as_ref() == Some(&file.path);
                    let file_path = file.path.clone();
                    let tooltip: SharedString = match &file.old_path {
                        Some(old) => format!("{} → {path}", old.display()).into(),
                        None => path.clone().into(),
                    };
                    h_flex()
                        .id(("file", ix))
                        .h(px(22.))
                        .gap_2()
                        .px_1()
                        .rounded(cx.theme().radius)
                        .text_xs()
                        .cursor_pointer()
                        .when(is_open, |this| this.bg(cx.theme().list_active))
                        .hover(|s| s.bg(cx.theme().list_hover))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open_file_diff(file_path.clone(), window, cx);
                        }))
                        .tooltip(move |window, cx| {
                            gpui::component::tooltip::Tooltip::new(tooltip.clone())
                                .build(window, cx)
                        })
                        .child(
                            div()
                                .w(px(12.))
                                .flex_shrink_0()
                                .font_weight(gpui::FontWeight::BOLD)
                                .text_color(color)
                                .child(file.status.letter().to_string()),
                        )
                        .child(div().flex_1().min_w_0().truncate().child(path))
                        .when(file.binary, |this| {
                            this.child(
                                div()
                                    .text_color(cx.theme().muted_foreground)
                                    .child(t("right.binary")),
                            )
                        })
                        .when(!file.binary, |this| {
                            this.child(
                                div()
                                    .flex_shrink_0()
                                    .text_color(cx.theme().success)
                                    .child(format!("+{}", file.additions)),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .text_color(cx.theme().danger)
                                    .child(format!("−{}", file.deletions)),
                            )
                        })
                })),
            )
            .into_any_element()
    }

    fn render_parents(&self, parents: &[Oid], cx: &mut Context<Self>) -> impl IntoElement {
        h_flex()
            .gap_2()
            .text_xs()
            .child(label(&t("right.parents"), cx))
            .children(parents.iter().enumerate().map(|(ix, oid)| {
                let oid = *oid;
                div()
                    .id(("parent", ix))
                    .font_family(cx.theme().mono_font_family.clone())
                    .text_color(cx.theme().link)
                    .cursor_pointer()
                    .hover(gpui::Styled::underline)
                    .child(oid.short(7))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(tab) = this.active_tab() {
                            tab.repo
                                .update(cx, |repo, cx| repo.select(NodeId::Commit(oid), cx));
                        }
                    }))
            }))
    }
}

fn label(text: &str, cx: &App) -> impl IntoElement {
    div()
        .text_xs()
        .text_color(cx.theme().muted_foreground)
        .child(text.to_uppercase())
}

fn signature_row(title: &str, sig: &Signature, cx: &App) -> impl IntoElement {
    v_flex()
        .gap_0p5()
        .child(label(title, cx))
        .child(div().child(format!("{} <{}>", sig.name, sig.email)))
        .child(
            div()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(full_date(sig.time)),
        )
}

fn render_wip(status: &freekraken_git::StatusSummary, cx: &App) -> AnyElement {
    let row = |key: &str, n: u32| {
        h_flex().justify_between().text_sm().child(t(key)).child(
            div()
                .text_color(cx.theme().muted_foreground)
                .child(n.to_string()),
        )
    };
    v_flex()
        .p_3()
        .gap_2()
        .child(
            div()
                .text_base()
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .child(t("right.wip_title")),
        )
        .child(row("right.staged", status.staged))
        .child(row("right.unstaged", status.unstaged))
        .child(row("right.untracked", status.untracked))
        .when(status.conflicted > 0, |this| {
            this.child(row("right.conflicted", status.conflicted))
        })
        .into_any_element()
}

fn placeholder(text: impl Into<SharedString>, cx: &App) -> AnyElement {
    div()
        .p_3()
        .text_sm()
        .text_color(cx.theme().muted_foreground)
        .child(text.into())
        .into_any_element()
}
