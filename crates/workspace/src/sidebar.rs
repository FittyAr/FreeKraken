//! Panel izquierdo: ramas, remotos, worktrees, tags, stashes y submódulos
//! del repo activo (docs/UI.md §4).

#![allow(
    clippy::too_many_lines,
    clippy::unused_self,
    reason = "funciones de render declarativas; se mantienen como métodos para acceder al estado"
)]

use freekraken_git::Oid;
use freekraken_i18n::{t, t_with};
use freekraken_repo_state::{NodeId, RefKey, RepoSnapshot};
use freekraken_ui::ButtonHint as _;
use freekraken_ui::IconName;
use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::input::Input;
use gpui::component::menu::ContextMenuExt as _;
use gpui::component::{ActiveTheme as _, Icon, Sizable as _, h_flex, v_flex};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, AppContext as _, Context, InteractiveElement as _, IntoElement, ParentElement as _,
    SharedString, StatefulInteractiveElement as _, Styled as _, div, px,
};

use crate::Workspace;
use crate::left_sections::PanelRows;
use crate::ref_menu::{GitflowItem, RefMenu, ref_menu};
use crate::ref_selection::RefSection;
use crate::tree::{TreeRow, flatten};
use freekraken_graph_view::{DraggedCommit, DraggedRef, DropTarget};
use freekraken_repo_state::FlowKind;

const ROW_HEIGHT: f32 = 24.0;
const INDENT: f32 = 12.0;

/// Sangría en píxeles para una profundidad del árbol.
fn indent(depth: usize) -> f32 {
    INDENT * f32::from(u16::try_from(depth).unwrap_or(u16::MAX))
}

/// Una fila hoja ya resuelta para pintar.
struct Leaf {
    icon: IconName,
    name: String,
    detail: Option<String>,
    target: Option<Oid>,
    current: bool,
    /// Clave para ocultar o dejar sola la ref (GRAPH-11).
    filter_key: Option<RefKey>,
    /// Nombre de su etiqueta en el grafo, para resaltarla al pasar el cursor.
    label: Option<String>,
    /// Menú contextual y acción del doble clic.
    menu: Option<RefMenu>,
    /// Atenuada (un stash oculto que se muestra igual).
    dimmed: bool,
    /// Elegida con Ctrl o Mayús (ramas locales, LEFT-07).
    selected: bool,
    /// Issue de la que salió la rama (ISS-03).
    link: Option<crate::issue_links::IssueLink>,
    /// Lo que se lee al pasar el ratón por la fila (LEFT-09).
    tip: Option<String>,
}

impl Leaf {
    fn plain(icon: IconName, name: String, detail: Option<String>, target: Option<Oid>) -> Self {
        Self {
            icon,
            name,
            detail,
            target,
            current: false,
            filter_key: None,
            label: None,
            menu: None,
            dimmed: false,
            selected: false,
            link: None,
            tip: None,
        }
    }
}

impl Workspace {
    pub(crate) fn toggle_collapsed(&mut self, key: String, cx: &mut Context<Self>) {
        let agents = key == "section:agents";
        if !self.collapsed.remove(&key) {
            self.collapsed.insert(key);
        }
        if agents {
            self.refresh_agents_if_shown(cx);
        }
        cx.notify();
    }

    fn toggle_ref_hidden(&mut self, key: RefKey, cx: &mut Context<Self>) {
        if let Some(tab) = self.active_tab() {
            tab.repo.update(cx, |repo, cx| {
                repo.update_filter(|f| f.toggle_hidden(key), cx);
            });
        }
    }

    fn toggle_ref_solo(&mut self, key: RefKey, cx: &mut Context<Self>) {
        if let Some(tab) = self.active_tab() {
            tab.repo.update(cx, |repo, cx| {
                repo.update_filter(|f| f.toggle_solo(key), cx);
            });
        }
    }

    fn highlight_ref(&mut self, label: Option<String>, cx: &mut Context<Self>) {
        if !self.settings.graph.highlight_on_hover {
            return;
        }
        if let Some(tab) = self.active_tab() {
            tab.repo
                .update(cx, |repo, cx| repo.set_highlight(label, cx));
        }
    }

    /// Botones de ocultar y «solo» de una ref; visibles al pasar el cursor
    /// o si la ref ya está oculta o sola.
    fn filter_buttons(
        &self,
        group: &SharedString,
        key: &RefKey,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (hidden, solo) = self.active_tab().map_or_default(|tab| {
            let filter = tab.repo.read(cx).filter();
            (filter.is_hidden(key), filter.is_solo(key))
        });
        let theme = cx.theme();
        let button = |id: &str, icon: IconName, active: bool, tooltip: String| {
            div()
                .id(SharedString::from(format!("{group}-{id}")))
                .p_0p5()
                .rounded(theme.radius)
                .hover(|s| s.bg(theme.secondary_hover))
                .when(!active, |this| {
                    this.invisible()
                        .group_hover(group.clone(), gpui::Styled::visible)
                })
                .tooltip(move |window, cx| {
                    gpui::component::tooltip::Tooltip::new(tooltip.clone()).build(window, cx)
                })
                .child(Icon::new(icon).xsmall().text_color(if active {
                    theme.primary
                } else {
                    theme.muted_foreground
                }))
        };
        let hide_key = key.clone();
        let solo_key = key.clone();
        h_flex()
            .flex_shrink_0()
            .gap_0p5()
            .child(
                button(
                    "solo",
                    IconName::Crosshair,
                    solo,
                    t(if solo { "left.unsolo" } else { "left.solo" }),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.toggle_ref_solo(solo_key.clone(), cx);
                })),
            )
            .child(
                button(
                    "hide",
                    if hidden {
                        IconName::EyeOff
                    } else {
                        IconName::Eye
                    },
                    hidden,
                    t(if hidden { "left.show" } else { "left.hide" }),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.toggle_ref_hidden(hide_key.clone(), cx);
                })),
            )
            .into_any_element()
    }

    fn select_commit(&mut self, oid: Oid, cx: &mut Context<Self>) {
        if let Some(tab) = self.active_tab() {
            tab.repo
                .update(cx, |repo, cx| repo.select(NodeId::Commit(oid), cx));
        }
    }

    pub(crate) fn render_left_panel(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let snapshot = self
            .active_tab()
            .and_then(|tab| tab.repo.read(cx).snapshot().cloned());
        let filter = self.filter.read(cx).value().to_string();

        let panel = v_flex()
            .id("left-panel")
            .size_full()
            .bg(cx.theme().sidebar)
            .text_color(cx.theme().sidebar_foreground);

        let Some(snapshot) = snapshot else {
            return panel.child(
                div()
                    .px_3()
                    .pt_4()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(t("left.empty")),
            );
        };

        let mut rows = PanelRows::default();
        self.local_section(&snapshot, &filter, &mut rows, cx);
        self.remote_section(&snapshot, &filter, &mut rows, cx);
        self.hosting_sections(&filter, &mut rows, cx);
        self.tracker_section(&filter, &mut rows, cx);
        self.simple_section(
            "worktrees",
            "left.worktrees",
            snapshot
                .refs
                .worktrees
                .iter()
                .map(|w| Leaf {
                    current: snapshot.info.workdir.as_deref() == Some(w.path.as_path()),
                    menu: Some(RefMenu::Worktree {
                        path: w.path.clone(),
                        main: w.is_main,
                        current: snapshot.info.workdir.as_deref() == Some(w.path.as_path()),
                    }),
                    tip: Some(w.path.display().to_string()),
                    ..Leaf::plain(
                        if w.locked {
                            IconName::KeyRound
                        } else {
                            IconName::FolderGit2
                        },
                        crate::worktrees_ui::worktree_name(&w.path),
                        crate::worktrees_ui::worktree_detail(
                            w.branch.as_deref(),
                            w.locked,
                            self.worktree_lock_reason(&w.path),
                        ),
                        w.head,
                    )
                })
                .collect(),
            &filter,
            &mut rows,
            cx,
        );
        self.left_agents_section(&filter, &mut rows, cx);
        self.simple_section(
            "gitflow",
            "left.gitflow",
            self.gitflow_leaves(&snapshot),
            &filter,
            &mut rows,
            cx,
        );
        self.tree_section(
            "tags",
            "left.tags",
            IconName::Tag,
            &snapshot
                .refs
                .tags
                .iter()
                .map(|t| (t.name.as_str(), t.target))
                .collect::<Vec<_>>(),
            &filter,
            &mut rows,
            cx,
        );
        let repo_id = self.active_repo().map(|r| r.entity_id());
        let hidden =
            |oid: Oid| repo_id.is_some_and(|id| self.is_stash_hidden(id, &oid.to_string()));
        let show_hidden = self.daily.show_hidden_stashes;
        self.simple_section(
            "stashes",
            "left.stashes",
            snapshot
                .refs
                .stashes
                .iter()
                .filter(|s| show_hidden || !hidden(s.oid))
                .map(|s| Leaf {
                    filter_key: Some(RefKey::Stash(s.oid)),
                    menu: Some(RefMenu::Stash(s.index)),
                    dimmed: hidden(s.oid),
                    selected: self.is_ref_selected(RefSection::Stash, &s.oid.to_string()),
                    ..Leaf::plain(
                        IconName::Archive,
                        s.message.clone(),
                        Some(format!("stash@{{{}}}", s.index)),
                        Some(s.oid),
                    )
                })
                .collect(),
            &filter,
            &mut rows,
            cx,
        );
        let submodule_states = self.submodule_states(cx);
        self.simple_section(
            "submodules",
            "left.submodules",
            snapshot
                .refs
                .submodules
                .iter()
                .map(|s| {
                    // El estado (sin inicializar, desincronizado…) va delante
                    // de la ruta (SUB-01, SUB-02).
                    let state = submodule_states
                        .iter()
                        .find(|st| st.path == s.path)
                        .and_then(|st| crate::modules_ui::submodule_state_label(st.state));
                    let path = s.path.display().to_string();
                    Leaf {
                        menu: Some(RefMenu::Submodule(s.path.clone())),
                        ..Leaf::plain(
                            IconName::Package,
                            s.name.clone(),
                            Some(match state {
                                Some(state) => format!("{state} · {path}"),
                                None => path,
                            }),
                            None,
                        )
                    }
                })
                .collect(),
            &filter,
            &mut rows,
            cx,
        );

        panel
            .child(
                div().p_2().flex_shrink_0().child(
                    Input::new(&self.filter)
                        .small()
                        .prefix(Icon::new(IconName::Search).xsmall())
                        .cleanable(true),
                ),
            )
            .child(self.render_sections(rows, cx))
    }

    /// Filas de la sección «Gitflow»: inicializar o empezar ramas, y las
    /// ramas en curso (clic para terminarlas).
    fn gitflow_leaves(&self, snapshot: &RepoSnapshot) -> Vec<Leaf> {
        let Some(config) = self.gitflow() else {
            if snapshot.refs.head.oid().is_none() {
                return Vec::new();
            }
            return vec![Leaf {
                menu: Some(RefMenu::Gitflow(GitflowItem::Init)),
                ..Leaf::plain(IconName::Play, t("gitflow.init"), None, None)
            }];
        };
        let mut leaves: Vec<Leaf> = FlowKind::ALL
            .into_iter()
            .map(|kind| Leaf {
                menu: Some(RefMenu::Gitflow(GitflowItem::Start(kind))),
                ..Leaf::plain(IconName::Plus, t(crate::flow::start_key(kind)), None, None)
            })
            .collect();
        for (kind, name, branch) in crate::flow::gitflow_branches(snapshot, &config) {
            let info = snapshot.refs.branches.iter().find(|b| b.name == branch);
            let current = info.is_some_and(|b| b.is_head);
            leaves.push(Leaf {
                current,
                label: Some(branch.clone()),
                menu: Some(RefMenu::Gitflow(GitflowItem::Branch {
                    kind,
                    name: name.clone(),
                    branch: branch.clone(),
                    current,
                })),
                ..Leaf::plain(
                    IconName::GitBranch,
                    branch,
                    Some(t(match kind {
                        FlowKind::Feature => "gitflow.feature_kind",
                        FlowKind::Release => "gitflow.release_kind",
                        FlowKind::Hotfix => "gitflow.hotfix_kind",
                    })),
                    info.map(|b| b.target),
                )
            });
        }
        leaves
    }

    /// Lo que crea el «+» de una sección, con su texto.
    fn section_add(&self, id: &str) -> Option<(String, crate::ref_menu::MenuAction)> {
        let action =
            |key: &str, run: fn(&mut Workspace, &mut gpui::Window, &mut Context<Workspace>)| {
                Some((t(key), std::rc::Rc::new(run) as crate::ref_menu::MenuAction))
            };
        match id {
            "local" => action("left.add_branch", |this, window, cx| {
                let start = this.branch_start(cx);
                this.prompt_new_branch(start, "", window, cx);
            }),
            "worktrees" => action("left.add_worktree", |this, window, cx| {
                let start = this.branch_start(cx).parse().ok().or_else(|| {
                    this.active_snapshot(cx)
                        .and_then(|snapshot| snapshot.refs.head.oid())
                });
                if let Some(start) = start {
                    this.prompt_worktree_at(start, window, cx);
                }
            }),
            "pulls" if self.active_hosting().is_some() => {
                action("left.add_pull", |this, window, cx| {
                    if let Some(branch) = this.current_branch(cx) {
                        this.open_create_pull(&branch, window, cx);
                    }
                })
            }
            "tags" => action("left.add_tag", |this, window, cx| {
                let target = this.branch_start(cx);
                this.prompt_new_tag(target, window, cx);
            }),
            "stashes" => action("left.add_stash", |this, _, cx| this.stash_changes(cx)),
            "submodules" => action("left.add_submodule", |this, window, cx| {
                this.prompt_add_submodule(window, cx);
            }),
            _ => None,
        }
    }

    /// Al pasar el ratón por una rama: su upstream y su pull request, con
    /// los revisores y los checks (LEFT-09).
    fn branch_tip(&self, branch: &freekraken_git::Branch) -> String {
        let mut lines = vec![match &branch.upstream {
            Some(upstream) => format!("{} → {upstream}", branch.name),
            None => branch.name.clone(),
        }];
        let Some(hosting) = self.active_hosting() else {
            return lines.remove(0);
        };
        let pull = hosting
            .prs
            .ready()
            .and_then(|prs| crate::pull_status::pull_of_branch(prs, &branch.name));
        if let Some(pr) = pull {
            lines.push(format!("#{} {}", pr.number, pr.title));
            if !pr.reviewers.is_empty() {
                let names = pr.reviewers.join(", ");
                lines.push(t_with("left.reviewers", &[("names", &names)]));
            }
            if let Some(checks) = self
                .pull_status(&hosting.repo, pr.number)
                .and_then(|status| status.checks)
            {
                lines.push(t(crate::pull_status::checks_icon(checks).1));
            }
        }
        lines.join("\n")
    }

    pub(crate) fn section_header(
        &self,
        id: &'static str,
        label_key: &str,
        count: usize,
        cx: &mut Context<Self>,
    ) -> (bool, AnyElement) {
        let key = format!("section:{id}");
        let maximized = self.maximized_section.as_deref() == Some(id);
        let expanded = self.section_visible(id) && (maximized || !self.collapsed.contains(&key));
        let group = SharedString::from(key.clone());
        let filter_key = match id {
            "local" => Some(RefKey::AllLocals),
            "remote" => Some(RefKey::AllRemotes),
            "tags" => Some(RefKey::AllTags),
            "stashes" => Some(RefKey::Stashes),
            _ => None,
        };
        let buttons = filter_key.map(|k| self.filter_buttons(&group, &k, cx));
        let issues_supported = self.active_hosting().is_none_or(|h| !h.issues_unsupported);
        let add_issue = (id == "issues" && issues_supported).then(|| {
            Button::new("issues-new")
                .ghost()
                .xsmall()
                .icon(Icon::new(IconName::Plus))
                .hint(t("issues.new"))
                .on_click(cx.listener(|this, _, window, cx| {
                    cx.stop_propagation();
                    this.open_issue_form(None, None, window, cx);
                }))
        });
        let edit_tracker = (id == "tracker").then(|| {
            Button::new("tracker-edit")
                .ghost()
                .xsmall()
                .icon(Icon::new(IconName::Settings))
                .hint(t("trackers.title"))
                .on_click(cx.listener(|this, _, window, cx| {
                    cx.stop_propagation();
                    this.open_tracker_form(window, cx);
                }))
        });
        let add_tracker_issue = (id == "tracker").then(|| {
            Button::new("tracker-new")
                .ghost()
                .xsmall()
                .icon(Icon::new(IconName::Plus))
                .hint(t("trackers.new"))
                .on_click(cx.listener(|this, _, window, cx| {
                    cx.stop_propagation();
                    this.open_tracker_issue_form(window, cx);
                }))
        });
        // «+» de las demás secciones (LEFT-01).
        let add = self.section_add(id).map(|(hint, add)| {
            Button::new(SharedString::from(format!("{id}-add")))
                .ghost()
                .xsmall()
                .icon(Icon::new(IconName::Plus))
                .hint(hint)
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    add(this, window, cx);
                }))
        });
        let add_remote = (id == "remote").then(|| {
            Button::new("remote-add")
                .ghost()
                .xsmall()
                .icon(Icon::new(IconName::Plus))
                .hint(t("sync.remote_add"))
                .on_click(cx.listener(|this, _, window, cx| {
                    cx.stop_propagation();
                    this.prompt_add_remote(window, cx);
                }))
        });
        // Stashes ocultos: mostrar u ocultar (STASH-01).
        let hidden_stashes = self
            .active_repo()
            .map_or(0, |repo| self.hidden_stash_count(repo.entity_id()));
        let show_hidden = (id == "stashes" && hidden_stashes > 0).then(|| {
            let showing = self.daily.show_hidden_stashes;
            Button::new("stashes-show-hidden")
                .ghost()
                .xsmall()
                .icon(Icon::new(if showing {
                    IconName::Eye
                } else {
                    IconName::EyeOff
                }))
                .label(hidden_stashes.to_string())
                .hint(t(if showing {
                    "left.hide_hidden_stashes"
                } else {
                    "left.show_hidden_stashes"
                }))
                .on_click(cx.listener(|this, _, _, cx| {
                    cx.stop_propagation();
                    this.toggle_show_hidden_stashes(cx);
                }))
        });
        let header = h_flex()
            .group(group)
            .id(SharedString::from(key.clone()))
            .h(px(26.))
            .px_2()
            .gap_1()
            .mt_1()
            .text_xs()
            .text_color(cx.theme().muted_foreground)
            .cursor_pointer()
            .hover(|s| s.bg(cx.theme().list_hover))
            .child(
                Icon::new(if expanded {
                    IconName::ChevronDown
                } else {
                    IconName::ChevronRight
                })
                .xsmall(),
            )
            .child(div().flex_1().child(t(label_key).to_uppercase()))
            .children(buttons)
            .children(add_issue)
            .children(add_tracker_issue)
            .children(edit_tracker)
            .children(add_remote)
            .children(add)
            .children(self.restore_button(id, cx))
            .children(show_hidden)
            .child(count.to_string())
            .on_click(cx.listener(move |this, event: &gpui::ClickEvent, _, cx| {
                // Doble clic: maximizar o restaurar la sección.
                if event.click_count() >= 2 {
                    this.toggle_maximize_section(id, cx);
                } else {
                    this.toggle_collapsed(key.clone(), cx);
                }
            }))
            .context_menu({
                let view = cx.entity();
                move |menu, _, cx| Workspace::section_menu(menu, id, &view, cx)
            })
            .into_any_element();
        (expanded, header)
    }

    fn leaf_row(
        &self,
        id: SharedString,
        depth: usize,
        leaf: Leaf,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let target = leaf.target;
        let buttons = leaf
            .filter_key
            .as_ref()
            .map(|key| self.filter_buttons(&id, key, cx));
        let hidden = leaf.filter_key.as_ref().is_some_and(|key| {
            self.active_tab().is_some_and(|tab| {
                let filter = tab.repo.read(cx).filter();
                match key {
                    RefKey::Local(n) => !filter.local_visible(n),
                    RefKey::Remote(r, n) => !filter.remote_visible(r, n),
                    RefKey::Tag(n) => !filter.tag_visible(n),
                    RefKey::Stash(oid) => !filter.stash_visible(*oid),
                    _ => false,
                }
            })
        });
        let label = leaf.label.clone();
        let menu = leaf.menu.clone();
        let click_menu = leaf.menu.clone();
        // Arrastrar una rama sobre una local: fusionar o hacer rebase.
        let drag_source = match &leaf.menu {
            Some(RefMenu::Local { name, .. }) => Some(DraggedRef {
                name: name.clone(),
                local: true,
            }),
            Some(RefMenu::Remote { remote, name }) => Some(DraggedRef {
                name: format!("{remote}/{name}"),
                local: false,
            }),
            _ => None,
        };
        // Destino de lo que se suelta: una rama local (ramas y commits) o
        // una remota (ramas).
        let drop_target = match &leaf.menu {
            Some(RefMenu::Local { name, current, .. }) => Some(DropTarget::Branch {
                name: name.clone(),
                current: *current,
            }),
            Some(RefMenu::Remote { remote, name }) => target.map(|oid| DropTarget::RemoteBranch {
                name: format!("{remote}/{name}"),
                oid,
            }),
            _ => None,
        };
        let commit_target = drop_target
            .clone()
            .filter(|t| matches!(t, DropTarget::Branch { .. }));
        let view = cx.entity();
        let theme = cx.theme();
        let row = h_flex()
            .group(id.clone())
            .id(id)
            .h(px(ROW_HEIGHT))
            .pl(px(8.0 + indent(depth) + 14.0))
            .pr_2()
            .gap_1p5()
            .text_sm()
            .cursor_pointer()
            .hover(|s| s.bg(theme.list_hover))
            .when(hidden || leaf.dimmed, |this| this.opacity(0.5))
            .when(leaf.selected, |this| this.bg(theme.list_active))
            .when_some(leaf.tip, |this, tip| {
                let tip = SharedString::from(tip);
                this.tooltip(move |window, cx| {
                    gpui::component::tooltip::Tooltip::new(tip.clone()).build(window, cx)
                })
            })
            .when_some(label, |this, label| {
                this.on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                    this.highlight_ref(hovered.then(|| label.clone()), cx);
                }))
            })
            .child(
                Icon::new(if leaf.current {
                    IconName::Check
                } else {
                    leaf.icon
                })
                .xsmall()
                .text_color(if leaf.current {
                    theme.primary
                } else {
                    theme.muted_foreground
                }),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .when(leaf.current, |d| d.font_weight(gpui::FontWeight::SEMIBOLD))
                    .child(leaf.name),
            )
            .when_some(leaf.link, |this, link| {
                let tooltip: SharedString = format!("{} {}", link.reference, link.title).into();
                let url = link.url;
                this.child(
                    div()
                        .id("issue-link")
                        .flex_shrink_0()
                        .cursor_pointer()
                        .child(
                            Icon::new(IconName::Link)
                                .xsmall()
                                .text_color(theme.muted_foreground),
                        )
                        .tooltip(move |window, cx| {
                            gpui::component::tooltip::Tooltip::new(tooltip.clone())
                                .build(window, cx)
                        })
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            cx.open_url(&url);
                        }),
                )
            })
            .when_some(leaf.detail, |this, detail| {
                this.child(
                    div()
                        .flex_shrink_0()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(detail),
                )
            })
            .children(buttons)
            .when_some(drag_source, |row, source| {
                row.debug_selector(|| format!("left-ref-{}", source.name))
                    .on_drag(source, |dragged, _, _, cx| cx.new(|_| dragged.clone()))
            })
            .when_some(drop_target, |row, target| {
                row.drag_over::<DraggedRef>(|style, _, _, cx| style.bg(cx.theme().drop_target))
                    .on_drop(cx.listener(move |this, dragged: &DraggedRef, window, cx| {
                        this.on_ref_dropped(dragged, &target, window, cx);
                    }))
            })
            .when_some(commit_target, |row, target| {
                row.drag_over::<DraggedCommit>(|style, _, _, cx| style.bg(cx.theme().drop_target))
                    .on_drop(
                        cx.listener(move |this, dragged: &DraggedCommit, window, cx| {
                            this.on_commit_dropped(dragged, &target, None, window, cx);
                        }),
                    )
            })
            .on_click(
                cx.listener(move |this, event: &gpui::ClickEvent, window, cx| {
                    // Las acciones de gitflow (inicializar, empezar) van con un clic.
                    let action = matches!(
                        click_menu,
                        Some(RefMenu::Gitflow(GitflowItem::Init | GitflowItem::Start(_)))
                    );
                    // Ctrl o Mayús sobre una rama, un tag o un stash:
                    // selección múltiple (LEFT-07).
                    let modifiers = event.modifiers();
                    if modifiers.secondary(cx) || modifiers.shift {
                        let chosen = click_menu
                            .as_ref()
                            .and_then(|menu| RefSection::of(menu, target));
                        if let Some((section, key)) = chosen {
                            this.toggle_ref_selected(section, &key, modifiers.shift, cx);
                            return;
                        }
                        if matches!(click_menu, Some(RefMenu::Local { .. })) {
                            return;
                        }
                    }
                    if event.click_count() >= 2 || action {
                        if let Some(menu) = &click_menu {
                            this.ref_default_action(menu, window, cx);
                        }
                    } else if let Some(oid) = target {
                        this.select_commit(oid, cx);
                    }
                }),
            );
        match menu {
            Some(menu) => row.context_menu(ref_menu(view, menu)).into_any_element(),
            None => row.into_any_element(),
        }
    }

    #[allow(clippy::too_many_arguments, reason = "fila genérica del árbol")]
    fn folder_row(
        &self,
        depth: usize,
        key: String,
        name: String,
        expanded: bool,
        count: usize,
        filter_key: Option<RefKey>,
        badge: Option<AnyElement>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = SharedString::from(format!("folder-{key}"));
        let buttons = filter_key.map(|k| self.filter_buttons(&id, &k, cx));
        h_flex()
            .group(id.clone())
            .id(id)
            .h(px(ROW_HEIGHT))
            .pl(px(8.0 + indent(depth)))
            .pr_2()
            .gap_1()
            .text_sm()
            .cursor_pointer()
            .hover(|s| s.bg(cx.theme().list_hover))
            .child(
                Icon::new(if expanded {
                    IconName::ChevronDown
                } else {
                    IconName::ChevronRight
                })
                .xsmall(),
            )
            .child(
                Icon::new(IconName::Folder)
                    .xsmall()
                    .text_color(cx.theme().muted_foreground),
            )
            .child(div().flex_1().min_w_0().truncate().child(name))
            .children(badge)
            .children(buttons)
            .child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(count.to_string()),
            )
            .on_click(cx.listener(move |this, _, _, cx| this.toggle_collapsed(key.clone(), cx)))
            .into_any_element()
    }

    fn push_tree(
        &self,
        id_prefix: &str,
        tree: Vec<TreeRow>,
        base_depth: usize,
        mut leaf_for: impl FnMut(usize, String) -> Leaf,
        rows: &mut PanelRows,
        cx: &mut Context<Self>,
    ) {
        for row in tree {
            match row {
                TreeRow::Folder {
                    depth,
                    key,
                    name,
                    expanded,
                    count,
                } => rows.push(self.folder_row(
                    base_depth + depth,
                    key,
                    name,
                    expanded,
                    count,
                    None,
                    None,
                    cx,
                )),
                TreeRow::Leaf { depth, index, name } => {
                    let id = SharedString::from(format!("{id_prefix}-{index}"));
                    rows.push(self.leaf_row(id, base_depth + depth, leaf_for(index, name), cx));
                }
            }
        }
    }

    fn local_section(
        &self,
        snapshot: &RepoSnapshot,
        filter: &str,
        rows: &mut PanelRows,
        cx: &mut Context<Self>,
    ) {
        let branches = &snapshot.refs.branches;
        let names: Vec<&str> = branches.iter().map(|b| b.name.as_str()).collect();
        let tree = flatten(&names, &self.collapsed, "local", filter);
        if !filter.is_empty() && tree.is_empty() {
            return;
        }
        let (expanded, header) = self.section_header("local", "left.local", branches.len(), cx);
        let highlight = self.tutorial_highlights(crate::tutorial::TutorialTarget::Branches, cx);
        rows.header(
            "local",
            if highlight {
                crate::tutorial::highlight(div().child(header), true, cx).into_any_element()
            } else {
                header
            },
        );
        if let Some(bar) = self.render_ref_selection(RefSection::Local, cx) {
            rows.push(bar);
        }
        if !expanded {
            return;
        }
        self.push_tree(
            "local",
            tree,
            0,
            |index, name| {
                let b = &branches[index];
                let detail = b.ahead_behind.and_then(|(ahead, behind)| {
                    let mut parts = Vec::new();
                    if ahead > 0 {
                        parts.push(format!("↑{ahead}"));
                    }
                    if behind > 0 {
                        parts.push(format!("↓{behind}"));
                    }
                    (!parts.is_empty()).then(|| parts.join(" "))
                });
                Leaf {
                    current: b.is_head,
                    selected: self.is_ref_selected(RefSection::Local, &b.name),
                    link: self.branch_issue(&b.name).cloned(),
                    tip: Some(self.branch_tip(b)),
                    filter_key: Some(RefKey::Local(b.name.clone())),
                    label: Some(b.name.clone()),
                    menu: Some(RefMenu::Local {
                        name: b.name.clone(),
                        current: b.is_head,
                        upstream: b.upstream.clone(),
                    }),
                    ..Leaf::plain(IconName::GitBranch, name, detail, Some(b.target))
                }
            },
            rows,
            cx,
        );
    }

    fn remote_section(
        &self,
        snapshot: &RepoSnapshot,
        filter: &str,
        rows: &mut PanelRows,
        cx: &mut Context<Self>,
    ) {
        let remote_branches: Vec<_> = snapshot
            .refs
            .remote_branches
            .iter()
            .filter(|r| r.name != "HEAD")
            .collect();
        // Con filtro, `origin/` filtra por remoto (LEFT-02).
        let matches = |short: &str| {
            filter.is_empty() || short.to_lowercase().contains(&filter.trim().to_lowercase())
        };
        let visible = remote_branches
            .iter()
            .filter(|r| matches(&r.short_name()))
            .count();
        if !filter.is_empty() && visible == 0 {
            return;
        }
        let (expanded, header) =
            self.section_header("remote", "left.remote", remote_branches.len(), cx);
        rows.header("remote", header);
        if let Some(bar) = self.render_ref_selection(RefSection::Remote, cx) {
            rows.push(bar);
        }
        if !expanded {
            return;
        }
        for remote in &snapshot.refs.remotes {
            let own: Vec<_> = remote_branches
                .iter()
                .filter(|r| r.remote == remote.name && matches(&r.short_name()))
                .collect();
            if own.is_empty() && !filter.is_empty() {
                continue;
            }
            let key = format!("remote:{}", remote.name);
            let open = !filter.is_empty() || !self.collapsed.contains(&key);
            let badge = self.remote_provider(remote.url.as_deref()).map(|kind| {
                crate::hosting::provider_badge(
                    SharedString::from(format!("remote-provider-{}", remote.name)),
                    kind,
                    cx,
                )
            });
            let folder = self.folder_row(
                0,
                key,
                remote.name.clone(),
                open,
                own.len(),
                Some(RefKey::WholeRemote(remote.name.clone())),
                badge,
                cx,
            );
            let menu = RefMenu::RemoteRepo {
                name: remote.name.clone(),
                url: remote.url.clone(),
            };
            rows.push(
                div()
                    .id(SharedString::from(format!("remote-menu-{}", remote.name)))
                    .child(folder)
                    .context_menu(ref_menu(cx.entity(), menu))
                    .into_any_element(),
            );
            if !open {
                continue;
            }
            let names: Vec<&str> = own.iter().map(|r| r.name.as_str()).collect();
            let tree = flatten(
                &names,
                &self.collapsed,
                &format!("remote/{}", remote.name),
                "",
            );
            self.push_tree(
                &format!("remote-{}", remote.name),
                tree,
                1,
                |index, name| Leaf {
                    selected: self.is_ref_selected(
                        RefSection::Remote,
                        &format!("{}/{}", own[index].remote, own[index].name),
                    ),
                    filter_key: Some(RefKey::Remote(
                        own[index].remote.clone(),
                        own[index].name.clone(),
                    )),
                    label: Some(own[index].short_name()),
                    menu: Some(RefMenu::Remote {
                        remote: own[index].remote.clone(),
                        name: own[index].name.clone(),
                    }),
                    ..Leaf::plain(IconName::Cloud, name, None, Some(own[index].target))
                },
                rows,
                cx,
            );
        }
    }

    #[allow(clippy::too_many_arguments, reason = "sección genérica del panel")]
    fn tree_section(
        &self,
        id: &'static str,
        label_key: &str,
        icon: IconName,
        items: &[(&str, Oid)],
        filter: &str,
        rows: &mut PanelRows,
        cx: &mut Context<Self>,
    ) {
        if items.is_empty() {
            return;
        }
        let names: Vec<&str> = items.iter().map(|(n, _)| *n).collect();
        let tree = flatten(&names, &self.collapsed, id, filter);
        let unpublished = self.unpublished_commits();
        // Tags que faltan en el remoto aunque su commit esté publicado.
        let remote_tags = self.active_remote_tags();
        let missing = |name: &str| remote_tags.as_ref().is_some_and(|set| !set.contains(name));
        if !filter.is_empty() && tree.is_empty() {
            return;
        }
        let (expanded, header) = self.section_header(id, label_key, items.len(), cx);
        rows.header(id, header);
        if id == "tags"
            && let Some(bar) = self.render_ref_selection(RefSection::Tag, cx)
        {
            rows.push(bar);
        }
        if expanded {
            // Anotación de cada tag (TAG-04).
            let notes: std::collections::HashMap<String, String> =
                self.active_snapshot(cx).map_or_default(|snapshot| {
                    snapshot
                        .refs
                        .tags
                        .iter()
                        .filter_map(|tag| {
                            let note = tag.message.as_ref()?;
                            Some((tag.name.clone(), format!("{}\n{note}", tag.name)))
                        })
                        .collect()
                });
            self.push_tree(
                id,
                tree,
                0,
                |index, name| Leaf {
                    selected: id == "tags" && self.is_ref_selected(RefSection::Tag, items[index].0),
                    filter_key: (id == "tags").then(|| RefKey::Tag(items[index].0.to_owned())),
                    label: Some(items[index].0.to_owned()),
                    menu: (id == "tags").then(|| RefMenu::Tag(items[index].0.to_owned())),
                    tip: notes.get(items[index].0).cloned(),
                    ..Leaf::plain(
                        icon,
                        name,
                        (id == "tags"
                            && (unpublished.contains(&items[index].1) || missing(items[index].0)))
                        .then(|| "↑".to_owned()),
                        Some(items[index].1),
                    )
                },
                rows,
                cx,
            );
        }
    }

    fn simple_section(
        &self,
        id: &'static str,
        label_key: &str,
        items: Vec<Leaf>,
        filter: &str,
        rows: &mut PanelRows,
        cx: &mut Context<Self>,
    ) {
        if items.is_empty() {
            return;
        }
        let needle = filter.trim().to_lowercase();
        let total = items.len();
        let items: Vec<Leaf> = items
            .into_iter()
            .filter(|l| needle.is_empty() || l.name.to_lowercase().contains(&needle))
            .collect();
        if !needle.is_empty() && items.is_empty() {
            return;
        }
        let (expanded, header) = self.section_header(id, label_key, total, cx);
        rows.header(id, header);
        if id == "stashes"
            && let Some(bar) = self.render_ref_selection(RefSection::Stash, cx)
        {
            rows.push(bar);
        }
        if expanded {
            for (ix, leaf) in items.into_iter().enumerate() {
                let row_id = SharedString::from(format!("{id}-{ix}"));
                rows.push(self.leaf_row(row_id, 0, leaf, cx));
            }
        }
    }
}
