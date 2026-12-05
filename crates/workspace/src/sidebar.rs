//! Panel izquierdo: ramas, remotos, worktrees, tags, stashes y submódulos
//! del repo activo (docs/UI.md §4).

#![allow(
    clippy::too_many_lines,
    clippy::unused_self,
    reason = "funciones de render declarativas; se mantienen como métodos para acceder al estado"
)]

use freekraken_git::Oid;
use freekraken_i18n::t;
use freekraken_repo_state::{NodeId, RepoSnapshot};
use freekraken_ui::IconName;
use gpui::component::input::Input;
use gpui::component::{ActiveTheme as _, Icon, Sizable as _, h_flex, v_flex};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, Context, InteractiveElement as _, IntoElement, ParentElement as _, SharedString,
    StatefulInteractiveElement as _, Styled as _, div, px,
};

use crate::Workspace;
use crate::tree::{TreeRow, flatten};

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
}

impl Workspace {
    pub(crate) fn toggle_collapsed(&mut self, key: String, cx: &mut Context<Self>) {
        if !self.collapsed.remove(&key) {
            self.collapsed.insert(key);
        }
        cx.notify();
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

        let mut rows: Vec<AnyElement> = Vec::new();
        self.local_section(&snapshot, &filter, &mut rows, cx);
        self.remote_section(&snapshot, &filter, &mut rows, cx);
        self.simple_section(
            "worktrees",
            "left.worktrees",
            snapshot
                .refs
                .worktrees
                .iter()
                .map(|w| Leaf {
                    icon: IconName::FolderGit2,
                    name: w.path.file_name().map_or_else(
                        || w.path.display().to_string(),
                        |n| n.to_string_lossy().into_owned(),
                    ),
                    detail: w.branch.clone(),
                    target: w.head,
                    current: snapshot.info.workdir.as_deref() == Some(w.path.as_path()),
                })
                .collect(),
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
        self.simple_section(
            "stashes",
            "left.stashes",
            snapshot
                .refs
                .stashes
                .iter()
                .map(|s| Leaf {
                    icon: IconName::Archive,
                    name: s.message.clone(),
                    detail: Some(format!("stash@{{{}}}", s.index)),
                    target: Some(s.oid),
                    current: false,
                })
                .collect(),
            &filter,
            &mut rows,
            cx,
        );
        self.simple_section(
            "submodules",
            "left.submodules",
            snapshot
                .refs
                .submodules
                .iter()
                .map(|s| Leaf {
                    icon: IconName::Package,
                    name: s.name.clone(),
                    detail: Some(s.path.display().to_string()),
                    target: None,
                    current: false,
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
            .child(
                v_flex()
                    .id("left-panel-rows")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .pb_2()
                    .children(rows),
            )
    }

    fn section_header(
        &self,
        id: &'static str,
        label_key: &str,
        count: usize,
        cx: &mut Context<Self>,
    ) -> (bool, AnyElement) {
        let key = format!("section:{id}");
        let expanded = !self.collapsed.contains(&key);
        let header = h_flex()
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
            .child(count.to_string())
            .on_click(cx.listener(move |this, _, _, cx| this.toggle_collapsed(key.clone(), cx)))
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
        let theme = cx.theme();
        let target = leaf.target;
        h_flex()
            .id(id)
            .h(px(ROW_HEIGHT))
            .pl(px(8.0 + indent(depth) + 14.0))
            .pr_2()
            .gap_1p5()
            .text_sm()
            .cursor_pointer()
            .hover(|s| s.bg(theme.list_hover))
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
            .when_some(leaf.detail, |this, detail| {
                this.child(
                    div()
                        .flex_shrink_0()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(detail),
                )
            })
            .when_some(target, |this, oid| {
                this.on_click(cx.listener(move |this, _, _, cx| this.select_commit(oid, cx)))
            })
            .into_any_element()
    }

    fn folder_row(
        &self,
        depth: usize,
        key: String,
        name: String,
        expanded: bool,
        count: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        h_flex()
            .id(SharedString::from(format!("folder-{key}")))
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
        rows: &mut Vec<AnyElement>,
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
                } => rows.push(self.folder_row(base_depth + depth, key, name, expanded, count, cx)),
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
        rows: &mut Vec<AnyElement>,
        cx: &mut Context<Self>,
    ) {
        let branches = &snapshot.refs.branches;
        let names: Vec<&str> = branches.iter().map(|b| b.name.as_str()).collect();
        let tree = flatten(&names, &self.collapsed, "local", filter);
        if !filter.is_empty() && tree.is_empty() {
            return;
        }
        let (expanded, header) = self.section_header("local", "left.local", branches.len(), cx);
        rows.push(header);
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
                    icon: IconName::GitBranch,
                    name,
                    detail,
                    target: Some(b.target),
                    current: b.is_head,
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
        rows: &mut Vec<AnyElement>,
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
        rows.push(header);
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
            rows.push(self.folder_row(0, key, remote.name.clone(), open, own.len(), cx));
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
                    icon: IconName::Cloud,
                    name,
                    detail: None,
                    target: Some(own[index].target),
                    current: false,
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
        rows: &mut Vec<AnyElement>,
        cx: &mut Context<Self>,
    ) {
        if items.is_empty() {
            return;
        }
        let names: Vec<&str> = items.iter().map(|(n, _)| *n).collect();
        let tree = flatten(&names, &self.collapsed, id, filter);
        if !filter.is_empty() && tree.is_empty() {
            return;
        }
        let (expanded, header) = self.section_header(id, label_key, items.len(), cx);
        rows.push(header);
        if expanded {
            self.push_tree(
                id,
                tree,
                0,
                |index, name| Leaf {
                    icon,
                    name,
                    detail: None,
                    target: Some(items[index].1),
                    current: false,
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
        rows: &mut Vec<AnyElement>,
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
        rows.push(header);
        if expanded {
            for (ix, leaf) in items.into_iter().enumerate() {
                let row_id = SharedString::from(format!("{id}-{ix}"));
                rows.push(self.leaf_row(row_id, 0, leaf, cx));
            }
        }
    }
}
