//! «Ver todos los archivos» (STAGE-02): bajo la lista de cambios, todos
//! los archivos del repo en `HEAD`, en árbol de carpetas y con el filtro de
//! la lista. Los cambiados llevan su letra; un clic abre el historial del
//! archivo y el menú contextual, el blame o el editor.

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use freekraken_diff_view::status_color;
use freekraken_git::{FileStatus, Oid};
use freekraken_i18n::{t, t_with};
use freekraken_repo_state::Repository;
use freekraken_ui::IconName;
use gpui::component::menu::{ContextMenuExt as _, PopupMenu, PopupMenuItem};
use gpui::component::{ActiveTheme as _, Icon, Sizable as _, h_flex, v_flex};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement as _,
    ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _, Window, div,
    px, uniform_list,
};

use crate::Workspace;
use crate::tree::{TreeRow, flatten};

/// Prefijo de las carpetas plegadas de esta lista.
const PREFIX: &str = "wip-all";
/// Filas visibles antes de desplazarse.
const MAX_VISIBLE: usize = 20;
const ROW_HEIGHT: f32 = 24.0;
const INDENT: f32 = 12.0;

/// Archivos de `HEAD` de un repo, para el commit en que se leyeron.
pub(crate) struct TrackedFiles {
    head: Oid,
    /// `None` mientras se leen.
    paths: Option<Arc<[String]>>,
}

impl Workspace {
    /// Muestra u oculta todos los archivos bajo la lista de cambios.
    pub fn toggle_all_files(&mut self, cx: &mut Context<Self>) {
        self.daily.all_files = !self.daily.all_files;
        if self.daily.all_files
            && let Some(repo) = self.active_repo()
        {
            self.refresh_tracked_files(&repo, cx);
        }
        cx.notify();
    }

    pub fn is_showing_all_files(&self) -> bool {
        self.daily.all_files
    }

    /// Lee en segundo plano los archivos de `HEAD` si cambió desde la
    /// última vez (y solo con la lista visible).
    pub(crate) fn refresh_tracked_files(
        &mut self,
        repo: &Entity<Repository>,
        cx: &mut Context<Self>,
    ) {
        if !self.daily.all_files {
            return;
        }
        let Some(head) = repo
            .read(cx)
            .snapshot()
            .and_then(|snapshot| snapshot.refs.head.oid())
        else {
            return;
        };
        let id = repo.entity_id();
        if self
            .daily
            .tracked
            .get(&id)
            .is_some_and(|files| files.head == head)
        {
            return;
        }
        self.daily
            .tracked
            .insert(id, TrackedFiles { head, paths: None });
        let reader = repo.read(cx).reader().clone();
        let task = cx.background_spawn(async move {
            reader.tree_paths(head).map_or_else(
                |err| {
                    tracing::warn!(%err, "no se pudieron leer los archivos del repo");
                    Arc::from([])
                },
                |paths| {
                    paths
                        .iter()
                        .map(|p| p.to_string_lossy().replace('\\', "/"))
                        .collect::<Arc<[String]>>()
                },
            )
        });
        cx.spawn(async move |this, cx| {
            let paths = task.await;
            let _ = this.update(cx, |this, cx| {
                if let Some(files) = this.daily.tracked.get_mut(&id)
                    && files.head == head
                {
                    files.paths = Some(paths);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Sección «Todos los archivos» del repo activo.
    pub(crate) fn render_all_files(&self, filter: &str, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let Some(repo) = self.active_repo() else {
            return div().into_any_element();
        };
        let snapshot = repo.read(cx).snapshot().cloned();
        let head = snapshot.as_ref().and_then(|s| s.refs.head.oid());
        let paths = self
            .daily
            .tracked
            .get(&repo.entity_id())
            .and_then(|files| files.paths.clone());
        let header = |count: Option<usize>| {
            let text = match count {
                Some(count) => t_with("wip.all_files_count", &[("count", &count.to_string())]),
                None => t("wip.all_files_title"),
            };
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(text.to_uppercase())
        };
        let (Some(head), Some(paths)) = (head, paths) else {
            return v_flex()
                .gap_1()
                .child(header(None))
                .child(
                    div()
                        .px_1()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(t("graph.loading")),
                )
                .into_any_element();
        };
        // Estado de los que tienen cambios, para marcarlos.
        let changed: std::collections::HashMap<String, FileStatus> =
            snapshot.as_ref().map_or_default(|s| {
                s.working
                    .unstaged
                    .iter()
                    .chain(&s.working.staged)
                    .map(|f| (f.path.to_string_lossy().replace('\\', "/"), f.status))
                    .collect()
            });
        let refs: Vec<&str> = paths.iter().map(String::as_str).collect();
        let rows: Rc<[TreeRow]> = flatten(&refs, &self.daily.collapsed, PREFIX, filter).into();
        let total = paths.len();
        if rows.is_empty() {
            return v_flex()
                .gap_1()
                .child(header(Some(total)))
                .child(
                    div()
                        .px_1()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(t("wip.none")),
                )
                .into_any_element();
        }
        #[allow(clippy::cast_precision_loss, reason = "pocas filas visibles")]
        let height = rows.len().min(MAX_VISIBLE) as f32 * ROW_HEIGHT;
        let view = cx.entity();
        let list = uniform_list("wip-all-files", rows.len(), move |range, _, cx| {
            range
                .filter_map(|ix| {
                    Some(match rows.get(ix)? {
                        TreeRow::Folder {
                            depth,
                            key,
                            name,
                            expanded,
                            count,
                        } => folder_row(&view, ix, *depth, key, name, *expanded, *count, cx),
                        TreeRow::Leaf { depth, index, name } => {
                            let path = paths.get(*index)?;
                            file_row(
                                &view,
                                ix,
                                *depth,
                                name,
                                path,
                                changed.get(path).copied(),
                                head,
                                cx,
                            )
                        }
                    })
                })
                .collect()
        })
        .w_full()
        .h(px(height));
        v_flex()
            .gap_1()
            .child(header(Some(total)))
            .child(list)
            .into_any_element()
    }
}

#[allow(clippy::too_many_arguments, reason = "datos de la fila")]
fn folder_row(
    view: &Entity<Workspace>,
    ix: usize,
    depth: usize,
    key: &str,
    name: &str,
    expanded: bool,
    count: usize,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    let (key, view) = (key.to_owned(), view.clone());
    #[allow(clippy::cast_precision_loss, reason = "profundidad pequeña")]
    let indent = depth as f32 * INDENT;
    h_flex()
        .id(("wip-all-folder", ix))
        .h(px(ROW_HEIGHT))
        .w_full()
        .gap_1()
        .pl(px(indent))
        .rounded(theme.radius)
        .text_xs()
        .cursor_pointer()
        .hover(|s| s.bg(theme.list_hover))
        .on_click(move |_, _, cx| {
            let key = key.clone();
            view.update(cx, |this, cx| this.toggle_wip_folder(key, cx));
        })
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
                .text_color(theme.muted_foreground),
        )
        .child(div().flex_1().min_w_0().truncate().child(name.to_owned()))
        .child(
            div()
                .text_color(theme.muted_foreground)
                .child(count.to_string()),
        )
        .into_any_element()
}

#[allow(clippy::too_many_arguments, reason = "datos de la fila")]
fn file_row(
    view: &Entity<Workspace>,
    ix: usize,
    depth: usize,
    name: &str,
    path: &str,
    status: Option<FileStatus>,
    head: Oid,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    #[allow(clippy::cast_precision_loss, reason = "profundidad pequeña")]
    let indent = depth as f32 * INDENT;
    let relative = PathBuf::from(path);
    let tooltip: SharedString = path.to_owned().into();
    let on_click = {
        let (view, relative) = (view.clone(), relative.clone());
        move |_: &gpui::ClickEvent, window: &mut Window, cx: &mut App| {
            view.update(cx, |this, cx| {
                this.open_file_history(head, relative.clone(), window, cx);
            });
        }
    };
    let menu_view = view.clone();
    h_flex()
        .id(("wip-all-file", ix))
        .h(px(ROW_HEIGHT))
        .w_full()
        .gap_2()
        .px_1()
        .pl(px(indent + 4.))
        .rounded(theme.radius)
        .text_xs()
        .cursor_pointer()
        .hover(|s| s.bg(theme.list_hover))
        .on_click(on_click)
        .tooltip(move |window, cx| {
            gpui::component::tooltip::Tooltip::new(tooltip.clone()).build(window, cx)
        })
        .child(
            div()
                .w(px(12.))
                .flex_shrink_0()
                .font_weight(gpui::FontWeight::BOLD)
                .when_some(status, |this, status| {
                    this.text_color(status_color(status, cx))
                        .child(status.letter().to_string())
                }),
        )
        .child(
            Icon::new(IconName::FileText)
                .xsmall()
                .text_color(theme.muted_foreground),
        )
        .child(div().flex_1().min_w_0().truncate().child(name.to_owned()))
        .context_menu(move |menu, _, _| file_menu(&menu_view, menu, &relative, head))
        .into_any_element()
}

/// Menú de un archivo de la lista completa.
fn file_menu(view: &Entity<Workspace>, menu: PopupMenu, path: &Path, head: Oid) -> PopupMenu {
    type Action = Rc<dyn Fn(&mut Workspace, &mut Window, &mut Context<Workspace>)>;
    let item = |label: String, action: Action| {
        let view = view.clone();
        PopupMenuItem::new(label).on_click(move |_, window, cx| {
            let action = action.clone();
            view.update(cx, |this, cx| action(this, window, cx));
        })
    };
    let p = path.to_path_buf();
    let rel = path.to_string_lossy().replace('\\', "/");
    menu.item(item(
        t("diff.history"),
        Rc::new({
            let p = p.clone();
            move |this, window, cx| this.open_file_history(head, p.clone(), window, cx)
        }),
    ))
    .item(item(
        t("diff.blame"),
        Rc::new({
            let p = p.clone();
            move |this, window, cx| this.open_blame(head, p.clone(), window, cx)
        }),
    ))
    .separator()
    .item(item(
        t("editor.edit_file"),
        Rc::new({
            let p = p.clone();
            move |this, window, cx| this.edit_file(&p, window, cx)
        }),
    ))
    .item(item(
        t("tools.open_in_editor"),
        Rc::new({
            let p = p.clone();
            move |this, window, cx| {
                let absolute = this
                    .active_tab()
                    .map(|tab| tab.repo.read(cx).path().join(&p));
                this.open_in_editor(absolute, window, cx);
            }
        }),
    ))
    .separator()
    .item(item(
        t("wip.copy_path"),
        Rc::new(move |_, _, cx| {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(rel.clone()));
        }),
    ))
    .item(item(
        t("wip.reveal"),
        Rc::new(move |this, _, cx| {
            if let Some(tab) = this.active_tab() {
                let full = tab.repo.read(cx).path().join(&p);
                cx.reveal_path(&full);
            }
        }),
    ))
}
