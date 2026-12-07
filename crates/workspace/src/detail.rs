//! Panel derecho: detalle del commit seleccionado o resumen del WIP
//! (docs/UI.md §6, DIFF-01).

#![allow(
    clippy::too_many_lines,
    clippy::unused_self,
    reason = "funciones de render declarativas; se mantienen como métodos para acceder al estado"
)]

use freekraken_diff_view::status_color;
use freekraken_git::{CommitDetail, FileChange, Oid, Signature};
use freekraken_graph_view::format::full_date;
use freekraken_i18n::{t, t_with};
use freekraken_repo_state::{
    CompareState, Comparison, DetailState, GraphItem, NodeId, RepoSnapshot, SignatureStatus,
};
use freekraken_ui::ButtonHint as _;
use freekraken_ui::IconName;
use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::menu::ContextMenuExt as _;
use gpui::component::{ActiveTheme as _, Disableable as _, Icon, Sizable as _, h_flex, v_flex};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, ClipboardItem, Context, InteractiveElement as _, IntoElement,
    ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _, div, px,
};

use crate::Workspace;

impl Workspace {
    /// Compara `base` con el árbol de trabajo en la pestaña activa (GRAPH-17).
    pub fn compare_with_workdir(&mut self, base: Oid, cx: &mut Context<Self>) {
        if let Some(tab) = self.active_tab() {
            tab.repo
                .update(cx, |repo, cx| repo.compare_with_workdir(base, cx));
        }
    }

    pub(crate) fn render_right_panel(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let panel = v_flex()
            .id("right-panel")
            .size_full()
            .bg(cx.theme().sidebar)
            .overflow_y_scroll();

        let Some(tab) = self.active_tab() else {
            return panel.child(placeholder(t("right.empty"), cx));
        };
        if let Some(item) = self.render_item_panel(cx) {
            return panel.child(item);
        }
        let repo = tab.repo.read(cx);
        let selected = repo.selected();
        let snapshot = repo.snapshot().cloned();
        let detail = repo.detail().clone();
        let signature = match &detail {
            DetailState::Ready(d) => repo.signature(d.info.oid).cloned(),
            _ => None,
        };
        match repo.comparison().clone() {
            CompareState::None => {}
            CompareState::Ready(comparison) => {
                return panel.child(self.render_comparison(&comparison, snapshot.as_deref(), cx));
            }
            CompareState::Loading { .. } => {
                return panel.child(placeholder(t("right.loading"), cx));
            }
            CompareState::Failed(err) => return panel.child(placeholder(err.to_string(), cx)),
        }

        match (selected, detail) {
            (Some(NodeId::Wip), _) => panel.child(self.render_wip_panel(cx)),
            (Some(NodeId::Commit(_)), DetailState::Ready(detail)) => {
                panel.child(self.render_commit(&detail, signature.as_ref(), cx))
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

    fn render_commit(
        &self,
        detail: &CommitDetail,
        signature: Option<&SignatureStatus>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let info = &detail.info;
        let theme = cx.theme().clone();
        let parents = self.render_parents(&info.parents, cx).into_any_element();
        let sha = info.oid.to_string();
        let same_committer =
            info.author.name == info.committer.name && info.author.email == info.committer.email;
        // Avatares de los co-autores, como en la caja de commit.
        let co_author_rows: Vec<AnyElement> = match self.active_tab() {
            Some(tab) => {
                let source = tab.commit.co_authors.avatars.clone();
                let provider = self
                    .hosting
                    .repos
                    .get(&tab.repo.entity_id())
                    .map_or_else(Vec::new, |h| h.people.clone());
                detail
                    .co_authors
                    .iter()
                    .map(|(name, email)| {
                        let person = freekraken_git::Person::new(name.clone(), email.clone());
                        h_flex()
                            .gap_1p5()
                            .text_xs()
                            .child(source.render_with(&person, &provider, gpui::px(16.), cx))
                            .child(format!("{name} <{email}>"))
                            .into_any_element()
                    })
                    .collect()
            }
            None => Vec::new(),
        };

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
                            .hint(t("right.copy_sha"))
                            .on_click(move |_, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(sha.clone()));
                            }),
                    )
                    .child(div().flex_1())
                    .when(self.settings.ai.enabled, |this| {
                        this.child(
                            Button::new("ai-explain")
                                .ghost()
                                .xsmall()
                                .icon(Icon::new(if self.is_ai_busy() {
                                    IconName::LoaderCircle
                                } else {
                                    IconName::Sparkles
                                }))
                                .label(t("ai.explain"))
                                .disabled(self.is_ai_busy())
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.explain_selected_commit(window, cx);
                                })),
                        )
                    }),
            )
            .child(parents)
            .when_some(signature.filter(|s| s.is_signed()), |this, signature| {
                this.child(signature_badge(signature, cx))
            })
            .child(signature_row(&t("right.author"), &info.author, cx))
            .when(!same_committer, |this| {
                this.child(signature_row(&t("right.committer"), &info.committer, cx))
            })
            .when(!detail.co_authors.is_empty(), |this| {
                this.child(
                    v_flex()
                        .gap_1()
                        .child(label(&t("right.co_authors"), cx))
                        .children(co_author_rows),
                )
            })
            .child(div().text_xs().text_color(theme.muted_foreground).child(t(
                if cfg!(target_os = "macos") {
                    "right.compare_hint_mac"
                } else {
                    "right.compare_hint"
                },
            )))
            .child(self.render_files(&detail.files, info.oid, None, cx))
            .into_any_element()
    }

    /// Panel de la comparación de dos commits.
    /// Comparación en la web del proveedor (HOST-06), si no es contra el
    /// árbol de trabajo.
    fn compare_on_provider(
        &self,
        comparison: &Comparison,
        cx: &App,
    ) -> Option<(String, &'static str)> {
        if comparison.to_workdir() {
            return None;
        }
        let (base, head) = (comparison.base.to_string(), comparison.target.to_string());
        self.provider_url(
            None,
            freekraken_hosting::WebTarget::Compare {
                base: &base,
                head: &head,
            },
            cx,
        )
    }

    fn render_comparison(
        &self,
        comparison: &Comparison,
        snapshot: Option<&RepoSnapshot>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let summary = |oid: Oid| -> String {
            snapshot
                .and_then(|s| {
                    s.items.iter().find_map(|item| match item {
                        GraphItem::Commit(c) if c.oid == oid => Some(c.summary.clone()),
                        _ => None,
                    })
                })
                .unwrap_or_default()
        };
        let side = |key: &str, oid: Oid, cx: &App| {
            if oid.is_zero() {
                return v_flex()
                    .gap_0p5()
                    .child(label(&t(key), cx))
                    .child(div().child(t("right.compare_workdir")));
            }
            v_flex().gap_0p5().child(label(&t(key), cx)).child(
                h_flex()
                    .gap_2()
                    .child(
                        div()
                            .flex_shrink_0()
                            .font_family(cx.theme().mono_font_family.clone())
                            .text_xs()
                            .text_color(cx.theme().link)
                            .child(oid.short(7)),
                    )
                    .child(div().min_w_0().truncate().child(summary(oid))),
            )
        };
        v_flex()
            .p_3()
            .gap_3()
            .text_sm()
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .text_base()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(t(if comparison.to_workdir() {
                                "right.compare_workdir_title"
                            } else {
                                "right.compare_title"
                            })),
                    )
                    .when(self.settings.ai.enabled, |this| {
                        this.child(
                            Button::new("ai-explain-range")
                                .ghost()
                                .xsmall()
                                .icon(Icon::new(if self.is_ai_busy() {
                                    IconName::LoaderCircle
                                } else {
                                    IconName::Sparkles
                                }))
                                .label(t("ai.explain"))
                                .tooltip(t("ai.explain_range_tip"))
                                .disabled(self.is_ai_busy())
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.explain_compared_range(window, cx);
                                })),
                        )
                    })
                    .when_some(
                        self.compare_on_provider(comparison, cx),
                        |this, (url, provider)| {
                            this.child(
                                Button::new("compare-provider")
                                    .ghost()
                                    .xsmall()
                                    .icon(Icon::new(IconName::ExternalLink))
                                    .hint(t_with("menu.open_provider", &[("provider", provider)]))
                                    .on_click(move |_, _, cx| cx.open_url(&url)),
                            )
                        },
                    )
                    .child(
                        Button::new("close-compare")
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(IconName::X))
                            .hint(t("right.compare_close"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(tab) = this.active_tab() {
                                    tab.repo.update(
                                        cx,
                                        freekraken_repo_state::Repository::clear_compare,
                                    );
                                }
                            })),
                    ),
            )
            .child(side("right.compare_base", comparison.base, cx))
            .child(side("right.compare_target", comparison.target, cx))
            .child(self.render_files(
                &comparison.files,
                comparison.target,
                Some(comparison.base),
                cx,
            ))
            .into_any_element()
    }

    /// Lista de archivos cambiados con sus totales. Al hacer clic se abre el diff.
    fn render_files(
        &self,
        files: &[FileChange],
        commit: Oid,
        base: Option<Oid>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme().clone();
        let view = cx.entity();
        let additions: u32 = files.iter().map(|f| f.additions).sum();
        let deletions: u32 = files.iter().map(|f| f.deletions).sum();
        // Archivo cuyo diff está abierto, para resaltarlo en la lista.
        let open_path = self.active_tab().and_then(|tab| {
            let target = tab.diff.read(cx).target()?;
            (target.commit == commit && target.base == base).then(|| target.path.clone())
        });
        v_flex()
            .gap_1()
            .child(
                h_flex()
                    .pt_2()
                    .gap_2()
                    .border_t_1()
                    .border_color(theme.border)
                    .child(label(
                        &freekraken_i18n::t_count("right.files", files.len(), &[]),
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
                v_flex().children(files.iter().enumerate().map(|(ix, file)| {
                    let color = status_color(file.status, cx);
                    let path = file.path.display().to_string();
                    let is_open = open_path.as_ref() == Some(&file.path);
                    let file_path = file.path.clone();
                    let menu_path = file.path.clone();
                    let menu_view = view.clone();
                    let tooltip: SharedString = match &file.old_path {
                        Some(old) => format!("{} → {path}", old.display()).into(),
                        None => path.clone().into(),
                    };
                    h_flex()
                        .id(("file", ix))
                        .h(px(22.))
                        .gap_2()
                        .px_1()
                        .rounded(theme.radius)
                        .text_xs()
                        .cursor_pointer()
                        .when(is_open, |this| this.bg(theme.list_active))
                        .hover(|s| s.bg(theme.list_hover))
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
                                    .text_color(theme.muted_foreground)
                                    .child(t("right.binary")),
                            )
                        })
                        .when(!file.binary, |this| {
                            this.child(
                                div()
                                    .flex_shrink_0()
                                    .text_color(theme.success)
                                    .child(format!("+{}", file.additions)),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .text_color(theme.danger)
                                    .child(format!("−{}", file.deletions)),
                            )
                        })
                        .context_menu(move |popup, _, cx| {
                            let mut entries = menu_view
                                .read(cx)
                                .commit_file_entries(commit, base, &menu_path, cx);
                            let origin = crate::plugins::FileOrigin::Commit { commit, base };
                            entries
                                .extend(menu_view.read(cx).plugin_file_entries(&menu_path, origin));
                            crate::ref_menu::fill_menu(&menu_view, entries, popup)
                        })
                })),
            )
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

/// Estado de la firma GPG/SSH del commit.
fn signature_badge(signature: &SignatureStatus, cx: &App) -> impl IntoElement {
    let theme = cx.theme();
    let (icon, color, key) = match signature.code {
        'G' => (IconName::ShieldCheck, theme.success, "right.signature_good"),
        'U' => (
            IconName::ShieldCheck,
            theme.warning,
            "right.signature_untrusted",
        ),
        'X' | 'Y' => (
            IconName::ShieldAlert,
            theme.warning,
            "right.signature_expired",
        ),
        'E' => (
            IconName::ShieldAlert,
            theme.muted_foreground,
            "right.signature_unknown",
        ),
        _ => (IconName::ShieldAlert, theme.danger, "right.signature_bad"),
    };
    h_flex()
        .gap_1()
        .text_xs()
        .text_color(color)
        .child(Icon::new(icon).xsmall())
        .child(if signature.signer.is_empty() {
            t(key)
        } else {
            format!("{} · {}", t(key), signature.signer)
        })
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

fn placeholder(text: impl Into<SharedString>, cx: &App) -> AnyElement {
    div()
        .p_3()
        .text_sm()
        .text_color(cx.theme().muted_foreground)
        .child(text.into())
        .into_any_element()
}
