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
            (Some(NodeId::Worktree(index)), _) => match snapshot.as_deref() {
                Some(snapshot) => panel.child(Self::render_worktree(snapshot, index, cx)),
                None => panel,
            },
            (Some(NodeId::Commit(_)), DetailState::Failed(err)) => {
                panel.child(placeholder(err.to_string(), cx))
            }
            _ => panel.child(placeholder(t("right.empty"), cx)),
        }
    }

    /// Fila de otro worktree con cambios: dónde está y cómo abrirlo.
    fn render_worktree(
        snapshot: &RepoSnapshot,
        index: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let wip = snapshot.items.iter().find_map(|item| match item {
            freekraken_repo_state::GraphItem::Worktree(w) if w.index == index => Some(w.clone()),
            _ => None,
        });
        let Some(wip) = wip else {
            return placeholder(t("right.empty"), cx).into_any_element();
        };
        let path = wip.path.clone();
        v_flex()
            .p_3()
            .gap_2()
            .child(
                div()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(wip.name()),
            )
            .children(
                wip.branch
                    .clone()
                    .map(|branch| div().text_sm().child(branch)),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(wip.path.display().to_string()),
            )
            .child(div().text_sm().child(freekraken_i18n::t_count(
                "right.worktree_changes",
                wip.changed,
                &[],
            )))
            .child(
                h_flex().child(
                    Button::new("open-worktree")
                        .small()
                        .primary()
                        .label(t("right.worktree_open"))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open_paths(vec![path.clone()], window, cx);
                        })),
                ),
            )
            .into_any_element()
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
        let hosting = self
            .active_tab()
            .and_then(|tab| self.hosting.repos.get(&tab.repo.entity_id()));
        let merged = hosting.and_then(|h| merged_pull(h, &info.summary, &detail.body));
        // Avatares del autor y del committer.
        let (author_avatar, committer_avatar) = match self.active_tab() {
            Some(tab) => {
                let source = tab.commit.co_authors.avatars.clone();
                let provider = hosting.map_or_else(Vec::new, |h| h.people.clone());
                let avatar = |sig: &Signature, cx: &mut Context<Self>| {
                    let person = freekraken_git::Person::new(sig.name.clone(), sig.email.clone());
                    source.render_with(&person, &provider, px(28.), cx)
                };
                (
                    Some(avatar(&info.author, cx)),
                    (!same_committer).then(|| avatar(&info.committer, cx)),
                )
            }
            None => (None, None),
        };
        // Un mensaje largo se pliega a sus primeras líneas.
        let (body, folded) = fold_body(&detail.body, self.expanded_body == Some(info.oid));
        let oid = info.oid;
        // Avatares de los co-autores, como en la caja de commit.
        let co_author_rows: Vec<AnyElement> = match self.active_tab() {
            Some(tab) => {
                let source = tab.commit.co_authors.avatars.clone();
                let provider = hosting.map_or_else(Vec::new, |h| h.people.clone());
                info.co_authors
                    .iter()
                    .map(|person| {
                        h_flex()
                            .gap_1p5()
                            .text_xs()
                            .child(source.render_with(person, &provider, gpui::px(16.), cx))
                            .child(div().min_w_0().truncate().child(person.to_string()))
                            .when(person.is_bot(), |this| this.child(bot_badge(cx)))
                            .into_any_element()
                    })
                    .collect()
            }
            None => Vec::new(),
        };

        let is_head = self.active_tab().is_some_and(|tab| {
            tab.repo
                .read(cx)
                .snapshot()
                .is_some_and(|s| s.refs.head.oid() == Some(info.oid) && s.in_progress.is_none())
        });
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
                        .child(body),
                )
                .when(folded != Folded::No, |this| {
                    let more = folded == Folded::Yes;
                    this.child(
                        Button::new("commit-body-more")
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(if more {
                                IconName::ChevronDown
                            } else {
                                IconName::ChevronUp
                            }))
                            .label(t(if more {
                                "right.show_more"
                            } else {
                                "right.show_less"
                            }))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.expanded_body = more.then_some(oid);
                                cx.notify();
                            })),
                    )
                })
            })
            .when_some(merged, |this, (number, title, url)| {
                this.child(self.render_merged_pull(number, title, url, cx))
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
                    // Editar el mensaje del último commit (COMMIT-07).
                    .when(is_head, |this| {
                        this.child(
                            Button::new("reword-head")
                                .ghost()
                                .xsmall()
                                .icon(Icon::new(IconName::Pencil))
                                .label(t("detail.reword"))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.prompt_reword_head(window, cx);
                                })),
                        )
                    })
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
            .child(signature_row(
                &t("right.author"),
                &info.author,
                author_avatar,
                cx,
            ))
            .when(!same_committer, |this| {
                this.child(signature_row(
                    &t("right.committer"),
                    &info.committer,
                    committer_avatar,
                    cx,
                ))
            })
            .when(!info.co_authors.is_empty(), |this| {
                this.child(
                    v_flex()
                        .gap_1()
                        .child(label(&t("right.co_authors"), cx))
                        .children(co_author_rows),
                )
            })
            // Notas del commit (`git notes`, GRAPH-22).
            .children(detail.notes.iter().map(|note| {
                v_flex()
                    .gap_1()
                    .child(label(
                        &t_with("right.notes", &[("name", &note.notes_ref)]),
                        cx,
                    ))
                    .child(div().text_sm().whitespace_normal().child(note.text.clone()))
            }))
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

    /// «Fusionado en el PR #N»: abre el PR en el panel (si hay cuenta) o en
    /// el navegador.
    fn render_merged_pull(
        &self,
        number: u64,
        title: Option<String>,
        url: String,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let has_account = self
            .active_tab()
            .and_then(|tab| self.hosting.repos.get(&tab.repo.entity_id()))
            .is_some_and(|h| h.account.is_some());
        let text = match title {
            Some(title) => format!("#{number} · {title}"),
            None => format!("#{number}"),
        };
        v_flex()
            .gap_0p5()
            .child(label(&t("right.merged_pull"), cx))
            .child(
                h_flex()
                    .id("commit-merged-pull")
                    .gap_1()
                    .text_xs()
                    .text_color(cx.theme().link)
                    .cursor_pointer()
                    .child(Icon::new(IconName::GitPullRequest).xsmall())
                    .child(div().truncate().child(text))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if has_account {
                            this.open_pull(number, window, cx);
                        } else {
                            cx.open_url(&url);
                        }
                    })),
            )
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
        let picks = self
            .active_tab()
            .and_then(|tab| tab.file_picks.of(commit, base))
            .cloned()
            .unwrap_or_default();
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
                        .when(picks.contains(&file.path), |this| this.bg(theme.selection))
                        .hover(|s| s.bg(theme.list_hover))
                        .on_click(
                            cx.listener(move |this, event: &gpui::ClickEvent, window, cx| {
                                // Ctrl+clic (⌘+clic) elige varios.
                                if event.modifiers().secondary(cx) {
                                    if let Some(tab) =
                                        this.active.and_then(|ix| this.tabs.get_mut(ix))
                                    {
                                        tab.file_picks.toggle(commit, base, file_path.clone());
                                        cx.notify();
                                    }
                                    return;
                                }
                                this.open_file_diff(file_path.clone(), window, cx);
                            }),
                        )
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

/// Archivos elegidos en la lista de un commit (o de una comparación).
#[derive(Debug, Default)]
pub(crate) struct FilePicks {
    of: Option<(Oid, Option<Oid>)>,
    paths: std::collections::BTreeSet<std::path::PathBuf>,
}

impl FilePicks {
    /// Añade o quita `path`. Al cambiar de commit se empieza de cero.
    fn toggle(&mut self, commit: Oid, base: Option<Oid>, path: std::path::PathBuf) {
        if self.of != Some((commit, base)) {
            self.of = Some((commit, base));
            self.paths.clear();
        }
        if !self.paths.remove(&path) {
            self.paths.insert(path);
        }
    }

    /// Los elegidos en `commit` frente a `base`.
    pub(crate) fn of(
        &self,
        commit: Oid,
        base: Option<Oid>,
    ) -> Option<&std::collections::BTreeSet<std::path::PathBuf>> {
        (self.of == Some((commit, base))).then_some(&self.paths)
    }
}

/// Estado de la firma GPG/SSH del commit.
fn signature_badge(signature: &SignatureStatus, cx: &App) -> impl IntoElement {
    let theme = cx.theme();
    let key = signature.text_key();
    let (icon, color) = match signature.code {
        'G' => (IconName::ShieldCheck, theme.success),
        'U' => (IconName::ShieldCheck, theme.warning),
        'X' | 'Y' => (IconName::ShieldAlert, theme.warning),
        'E' => (IconName::ShieldAlert, theme.muted_foreground),
        _ => (IconName::ShieldAlert, theme.danger),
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

/// Marca de una cuenta automática (GRAPH-20).
fn bot_badge(cx: &App) -> impl IntoElement {
    h_flex()
        .id("bot-badge")
        .flex_shrink_0()
        .gap_0p5()
        .px_1()
        .rounded(cx.theme().radius)
        .border_1()
        .border_color(cx.theme().border)
        .text_xs()
        .text_color(cx.theme().muted_foreground)
        .child(Icon::new(IconName::Bot).xsmall())
        .child(t("right.bot"))
        .tooltip(|window, cx| {
            gpui::component::tooltip::Tooltip::new(t("right.bot_tip")).build(window, cx)
        })
}

fn signature_row(
    title: &str,
    sig: &Signature,
    avatar: Option<AnyElement>,
    cx: &App,
) -> impl IntoElement {
    v_flex().gap_0p5().child(label(title, cx)).child(
        h_flex().gap_2().children(avatar).child(
            v_flex()
                .min_w_0()
                .child(
                    h_flex()
                        .gap_1p5()
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .child(format!("{} <{}>", sig.name, sig.email)),
                        )
                        .when(freekraken_git::is_bot(&sig.name, &sig.email), |this| {
                            this.child(bot_badge(cx))
                        }),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(full_date(sig.time)),
                ),
        ),
    )
}

/// Líneas que se muestran de un mensaje largo antes de «Mostrar más».
const BODY_LINES: usize = 8;
/// Caracteres a partir de los que un mensaje se considera largo.
const BODY_CHARS: usize = 600;

/// Si el cuerpo del mensaje está plegado.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Folded {
    /// Es corto: se ve entero, sin botón.
    No,
    /// Es largo y se ve recortado.
    Yes,
    /// Es largo y se ve entero.
    Expanded,
}

/// Recorta un cuerpo largo a sus primeras líneas, salvo que esté
/// desplegado.
fn fold_body(body: &str, expanded: bool) -> (String, Folded) {
    let lines = body.lines().count();
    if lines <= BODY_LINES && body.chars().count() <= BODY_CHARS {
        return (body.to_owned(), Folded::No);
    }
    if expanded {
        return (body.to_owned(), Folded::Expanded);
    }
    let mut short: String = body.lines().take(BODY_LINES).collect::<Vec<_>>().join("\n");
    if short.chars().count() > BODY_CHARS {
        short = short.chars().take(BODY_CHARS).collect();
    }
    short.push('…');
    (short, Folded::Yes)
}

/// PR en el que se fusionó el commit, según su mensaje: número, título (si
/// la lista de PRs está cargada) y dirección web.
fn merged_pull(
    hosting: &crate::hosting::RepoHosting,
    summary: &str,
    body: &str,
) -> Option<(u64, Option<String>, String)> {
    let number = freekraken_hosting::merged_pull_number(hosting.repo.kind, summary, body)?;
    let title = match &hosting.prs {
        crate::hosting::Remote::Ready(prs) => prs
            .iter()
            .find(|pr| pr.number == number)
            .map(|pr| pr.title.clone()),
        _ => None,
    };
    // Servidores bajo una ruta de contexto (Bitbucket Data Center).
    let root = freekraken_hosting::web_root(&hosting.repo, hosting.account.as_ref(), None);
    Some((
        number,
        title,
        freekraken_hosting::pull_web_url_in(root.as_deref(), &hosting.repo, number),
    ))
}

fn placeholder(text: impl Into<SharedString>, cx: &App) -> AnyElement {
    div()
        .p_3()
        .text_sm()
        .text_color(cx.theme().muted_foreground)
        .child(text.into())
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_bodies_fold_to_their_first_lines() {
        assert_eq!(fold_body("corto", false), ("corto".to_owned(), Folded::No));
        let long = (1..=20)
            .map(|i| format!("línea {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let (short, folded) = fold_body(&long, false);
        assert_eq!(folded, Folded::Yes);
        assert_eq!(short.lines().count(), BODY_LINES);
        assert!(short.ends_with('…'));
        assert_eq!(fold_body(&long, true), (long.clone(), Folded::Expanded));
    }
}
