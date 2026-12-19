//! Página de inicio y gestor de repos (REPO-02, TAB-02).
//!
//! Se muestra sin pestañas abiertas o al pulsar «+». Lista los repos
//! conocidos agrupados en favoritos, grupos del usuario y recientes, con
//! búsqueda difusa, alias y acciones por fila.

#![allow(clippy::too_many_lines, reason = "funciones de render declarativas")]

use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use freekraken_db::Database;
use freekraken_db::repo_groups::{self, GroupLayout};
use freekraken_db::repositories::{self, Repository};
use freekraken_fuzzy::Fuzzy;
use freekraken_git_cli::GitCli;
use freekraken_i18n::{t, t_with};
use freekraken_ui::ButtonHint as _;
use freekraken_ui::IconName;
use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::input::{Input, InputEvent, InputState};
use gpui::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui::component::{
    ActiveTheme as _, Disableable as _, Icon, Selectable as _, Sizable as _, h_flex, v_flex,
};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, AppContext as _, Context, Entity, Focusable as _, InteractiveElement as _,
    IntoElement, ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _,
    Subscription, Window, div, px,
};

use crate::Workspace;
use crate::actions::OpenRepository;
use crate::bulk::BulkAction;

const PAGE_WIDTH: f32 = 720.0;
/// Acción de una entrada del menú de un grupo.
type GroupAction = Rc<dyn Fn(&mut Workspace, &mut Context<Workspace>)>;
/// Colores que se ofrecen para un grupo (los primeros de la paleta de
/// carriles).
const GROUP_COLORS: usize = 8;

/// Qué se está editando en línea.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EditKind {
    Alias,
    Group,
}

/// Estado de la página de inicio.
pub(crate) struct HomeState {
    pub open: bool,
    pub repos: Vec<Repository>,
    pub groups: Vec<String>,
    /// Orden, color y visibilidad de los grupos (REPO-03).
    pub layouts: Vec<GroupLayout>,
    /// Mostrar también los grupos ocultos.
    pub show_hidden: bool,
    pub filter: Entity<InputState>,
    pub editing: Option<(i32, EditKind)>,
    pub edit_input: Entity<InputState>,
    /// Rama, distancia y cambios de cada repo, por su id (REPO-04).
    pub summaries: std::collections::HashMap<i32, freekraken_git_cli::RepoSummary>,
    _subscriptions: [Subscription; 2],
}

impl HomeState {
    pub fn new(window: &mut Window, cx: &mut Context<Workspace>) -> Self {
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder(t("home.search")));
        let edit_input = cx.new(|cx| InputState::new(window, cx));
        let subscriptions = [
            cx.subscribe(&filter, |_, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            }),
            cx.subscribe_in(
                &edit_input,
                window,
                |this, _, event: &InputEvent, window, cx| match event {
                    InputEvent::PressEnter { .. } => this.commit_edit(window, cx),
                    InputEvent::Blur => {
                        this.home.editing = None;
                        cx.notify();
                    }
                    InputEvent::Change | InputEvent::Focus => {}
                },
            ),
        ];
        Self {
            open: false,
            repos: Vec::new(),
            groups: Vec::new(),
            layouts: Vec::new(),
            show_hidden: false,
            filter,
            editing: None,
            edit_input,
            summaries: std::collections::HashMap::new(),
            _subscriptions: subscriptions,
        }
    }
}

/// Grupo del gestor que se arrastra por su cabecera.
#[derive(Clone)]
struct DraggedGroup {
    name: String,
    title: SharedString,
}

impl gpui::Render for DraggedGroup {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        h_flex()
            .h(px(24.))
            .px_2()
            .gap_1()
            .rounded(px(6.))
            .border_1()
            .border_color(cx.theme().border)
            .bg(cx.theme().background)
            .text_xs()
            .child(Icon::new(IconName::Folder).xsmall())
            .child(self.title.to_uppercase())
    }
}

/// Sección de la lista.
struct Section {
    title: SharedString,
    rows: Vec<usize>,
    /// Grupo (espacio de trabajo) al que pertenece, con sus acciones en lote.
    group: Option<String>,
    /// Color del grupo (índice de la paleta de carriles).
    color: Option<usize>,
    /// El grupo está oculto (se ve porque se pidió mostrar los ocultos).
    hidden: bool,
}

/// Si `path` sigue siendo un repo: tiene `.git` (carpeta o archivo de un
/// worktree) o es un repo bare.
pub(crate) fn looks_like_repo(path: &std::path::Path) -> bool {
    path.join(".git").exists() || (path.join("HEAD").is_file() && path.join("objects").is_dir())
}

impl Workspace {
    /// Muestra la página de inicio (la pestaña «+»).
    pub fn show_home(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.home.open = true;
        self.reload_repos(cx);
        let focus = self.home.filter.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        cx.notify();
    }

    pub fn is_home_open(&self) -> bool {
        self.home.open || self.active.is_none()
    }

    /// Repos conocidos (para tests y la paleta).
    pub fn known_repos(&self) -> &[Repository] {
        &self.home.repos
    }

    /// Vuelve a leer la lista de repos de la base.
    pub fn reload_known_repos(&mut self, cx: &mut Context<Self>) {
        self.reload_repos(cx);
    }

    pub(crate) fn reload_repos(&mut self, cx: &mut Context<Self>) {
        let db = self.services.db.clone();
        let task = cx.background_executor().spawn(async move {
            let mut repos = repositories::all(&db)?;
            // Una carpeta que ya no es un repo (borrada, o sin `.git`) se
            // marca como no disponible.
            for repo in &mut repos {
                let missing = !looks_like_repo(std::path::Path::new(&repo.path));
                if missing != repo.missing {
                    repositories::set_missing(&db, repo.id, missing)?;
                    repo.missing = missing;
                }
            }
            let groups = repositories::groups(&db)?;
            let layouts = repo_groups::arrange(&groups, &repo_groups::saved(&db)?);
            Ok::<_, freekraken_db::DbError>((repos, groups, layouts))
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok((repos, groups, layouts)) => {
                        // El alias se ve también en las pestañas.
                        for tab in &mut this.tabs {
                            if let Some(repo) = repos.iter().find(|r| Some(r.id) == tab.db_id) {
                                tab.alias.clone_from(&repo.alias);
                            }
                        }
                        this.home.repos = repos;
                        this.home.groups = groups;
                        this.home.layouts = layouts;
                        this.refresh_repo_summaries(cx);
                    }
                    Err(err) => tracing::warn!(%err, "no se pudo leer la lista de repos"),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Lee en segundo plano la rama, la distancia al upstream y los cambios
    /// de los repos de la lista (REPO-04). Se refresca al abrir el gestor.
    fn refresh_repo_summaries(&mut self, cx: &mut Context<Self>) {
        // En los tests no se lanzan procesos desde la UI.
        if !self.services.watch_files || !self.is_home_open() {
            return;
        }
        let repos: Vec<(i32, GitCli)> = self
            .home
            .repos
            .iter()
            .filter(|r| !r.missing)
            .map(|r| (r.id, self.base_git(std::path::Path::new(&r.path))))
            .collect();
        let task = cx.background_spawn(async move {
            repos
                .into_iter()
                .filter_map(|(id, git)| Some((id, git.repo_summary().ok()?)))
                .collect::<std::collections::HashMap<_, _>>()
        });
        cx.spawn(async move |this, cx| {
            let summaries = task.await;
            let _ = this.update(cx, |this, cx| {
                this.home.summaries = summaries;
                cx.notify();
            });
        })
        .detach();
    }

    /// Ejecuta un cambio en la base fuera del hilo de la UI y recarga la lista.
    pub(crate) fn update_repo(
        &mut self,
        change: impl FnOnce(&Database) -> freekraken_db::Result<()> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        let db = self.services.db.clone();
        let task = cx.background_executor().spawn(async move { change(&db) });
        cx.spawn(async move |this, cx| {
            if let Err(err) = task.await {
                tracing::warn!(%err, "no se pudo actualizar el repo");
            }
            let _ = this.update(cx, |this, cx| {
                this.reload_repos(cx);
            });
        })
        .detach();
    }

    fn start_edit(&mut self, id: i32, kind: EditKind, window: &mut Window, cx: &mut Context<Self>) {
        let current = self
            .home
            .repos
            .iter()
            .find(|r| r.id == id)
            .and_then(|r| match kind {
                EditKind::Alias => r.alias.clone(),
                // Un grupo nuevo se escribe desde cero.
                EditKind::Group => None,
            })
            .unwrap_or_default();
        let placeholder = match kind {
            EditKind::Alias => t("home.alias_placeholder"),
            EditKind::Group => t("home.group_placeholder"),
        };
        self.home.editing = Some((id, kind));
        self.home.edit_input.update(cx, |input, cx| {
            input.set_placeholder(placeholder, window, cx);
            input.set_value(current, window, cx);
        });
        let focus = self.home.edit_input.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        cx.notify();
    }

    fn commit_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((id, kind)) = self.home.editing.take() else {
            return;
        };
        let value = self.home.edit_input.read(cx).value().trim().to_owned();
        let value = (!value.is_empty()).then_some(value);
        self.update_repo(
            move |db| match kind {
                EditKind::Alias => repositories::set_alias(db, id, value.as_deref()),
                EditKind::Group => match value {
                    Some(group) => repositories::add_to_group(db, id, &group),
                    None => Ok(()),
                },
            },
            cx,
        );
        let focus = self.home.filter.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        cx.notify();
    }

    /// Secciones visibles según el filtro.
    fn home_sections(&self, cx: &gpui::App) -> Vec<Section> {
        let repos = &self.home.repos;
        let query = self.home.filter.read(cx).value();
        if !query.trim().is_empty() {
            let keys: Vec<String> = repos
                .iter()
                .map(|r| format!("{} {}", r.display_name(), r.path))
                .collect();
            let rows = Fuzzy::for_paths()
                .rank(&query, keys.iter().map(String::as_str))
                .into_iter()
                .map(|m| m.index)
                .collect();
            return vec![Section {
                title: t("home.results").into(),
                rows,
                group: None,
                color: None,
                hidden: false,
            }];
        }
        let mut sections = Vec::new();
        let favorites: Vec<usize> = (0..repos.len()).filter(|&i| repos[i].favorite).collect();
        if !favorites.is_empty() {
            sections.push(Section {
                title: t("home.favorites").into(),
                rows: favorites,
                group: None,
                color: None,
                hidden: false,
            });
        }
        let visible_group = |name: &str| {
            self.home
                .layouts
                .iter()
                .find(|g| g.name == name)
                .is_none_or(|g| !g.hidden)
        };
        for layout in &self.home.layouts {
            if layout.hidden && !self.home.show_hidden {
                continue;
            }
            let group = &layout.name;
            let rows: Vec<usize> = (0..repos.len())
                .filter(|&i| !repos[i].favorite && repos[i].in_group(group))
                .collect();
            // Un grupo con todos sus repos en favoritos sigue mostrando su
            // cabecera para las acciones en lote.
            let any = repos.iter().any(|r| r.in_group(group));
            if any {
                sections.push(Section {
                    title: group.clone().into(),
                    rows,
                    group: Some(group.clone()),
                    color: layout.color,
                    hidden: layout.hidden,
                });
            }
        }
        // Sin grupo, o solo en grupos ocultos (para no perderlos de vista).
        let rest: Vec<usize> = (0..repos.len())
            .filter(|&i| {
                !repos[i].favorite
                    && (repos[i].groups.is_empty()
                        || (!self.home.show_hidden
                            && !repos[i].groups.iter().any(|g| visible_group(g))))
            })
            .collect();
        if !rest.is_empty() {
            sections.push(Section {
                title: t("home.recent").into(),
                rows: rest,
                group: None,
                color: None,
                hidden: false,
            });
        }
        sections
    }

    pub(crate) fn render_home(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let sections = self.home_sections(cx);
        let empty = self.home.repos.is_empty();
        v_flex()
            .id("home")
            .size_full()
            .items_center()
            .overflow_y_scroll()
            .child(
                v_flex()
                    .w(px(PAGE_WIDTH))
                    .max_w_full()
                    .px_4()
                    .py_8()
                    .gap_4()
                    .child(
                        h_flex()
                            .gap_3()
                            .flex_wrap()
                            .child(
                                Icon::new(IconName::FolderGit2)
                                    .size(px(32.))
                                    .text_color(theme.primary),
                            )
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w(px(240.))
                                    .child(div().text_xl().child(t(if self.tabs.is_empty() {
                                        "empty.title"
                                    } else {
                                        "empty.title_more"
                                    })))
                                    .child(
                                        div()
                                            .text_sm()
                                            .text_color(theme.muted_foreground)
                                            .child(t("empty.subtitle")),
                                    ),
                            )
                            .child(
                                Button::new("home-open")
                                    .primary()
                                    .icon(Icon::new(IconName::FolderOpen))
                                    .label(t("empty.open"))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.on_open_repository(&OpenRepository, window, cx);
                                    })),
                            )
                            .child(
                                Button::new("home-clone")
                                    .outline()
                                    .icon(Icon::new(IconName::Download))
                                    .label(t("empty.clone"))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.open_clone_dialog(window, cx);
                                    })),
                            )
                            .child(
                                Button::new("home-create")
                                    .outline()
                                    .icon(Icon::new(IconName::FolderPlus))
                                    .label(t("empty.create"))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.init_repository(window, cx);
                                    })),
                            )
                            .child(
                                Button::new("home-tutorial")
                                    .ghost()
                                    .icon(Icon::new(IconName::GraduationCap))
                                    .label(t("empty.tutorial"))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.open_tutorial(window, cx);
                                    })),
                            ),
                    )
                    .when(!empty, |this| {
                        this.child(
                            Input::new(&self.home.filter)
                                .prefix(Icon::new(IconName::Search).xsmall()),
                        )
                    })
                    .when(empty, |this| {
                        this.child(
                            div()
                                .py_6()
                                .text_sm()
                                .text_color(theme.muted_foreground)
                                .child(t("empty.no_recent")),
                        )
                    })
                    .children(sections.into_iter().enumerate().map(|(s, section)| {
                        let dark = theme.is_dark();
                        let dragged = section.group.clone().map(|name| DraggedGroup {
                            name,
                            title: section.title.clone(),
                        });
                        v_flex()
                            .gap_1()
                            .child(
                                h_flex()
                                    .id(("home-section", s))
                                    .debug_selector(move || format!("home-section-{s}"))
                                    .gap_1()
                                    .min_h_6()
                                    // Los grupos se reordenan arrastrando su
                                    // cabecera sobre la de otro (REPO-03).
                                    .when_some(dragged, |this, dragged| {
                                        let target = dragged.name.clone();
                                        this.on_drag(dragged, |group, _, _, cx| {
                                            cx.new(|_| group.clone())
                                        })
                                        .drag_over::<DraggedGroup>(|style, _, _, cx| {
                                            style.border_b_2().border_color(cx.theme().primary)
                                        })
                                        .on_drop(
                                            cx.listener(
                                                move |this, dragged: &DraggedGroup, _, cx| {
                                                    this.drop_repo_group(
                                                        &dragged.name,
                                                        &target,
                                                        cx,
                                                    );
                                                },
                                            ),
                                        )
                                    })
                                    .when_some(section.color, |this, color| {
                                        this.child(
                                            div()
                                                .size(px(8.))
                                                .rounded_full()
                                                .bg(freekraken_ui::lane_color(color, dark)),
                                        )
                                    })
                                    .child(
                                        div()
                                            .flex_1()
                                            .text_xs()
                                            .text_color(theme.muted_foreground)
                                            .when(section.hidden, gpui::Styled::italic)
                                            .child(section.title.to_uppercase()),
                                    )
                                    .children(
                                        section
                                            .group
                                            .as_deref()
                                            .map(|group| self.render_bulk_actions(s, group, cx)),
                                    )
                                    .children(section.group.as_deref().map(|group| {
                                        self.render_group_menu(
                                            s,
                                            group,
                                            section.color,
                                            section.hidden,
                                            cx,
                                        )
                                    })),
                            )
                            .children(
                                section
                                    .rows
                                    .iter()
                                    .map(|&ix| self.render_repo_row(s, ix, cx)),
                            )
                    }))
                    .children(self.render_hidden_groups_toggle(cx)),
            )
    }

    /// «Grupos ocultos (N)»: muestra u oculta los grupos ocultos.
    fn render_hidden_groups_toggle(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let hidden = self.home.layouts.iter().filter(|g| g.hidden).count();
        if hidden == 0 || !self.home.filter.read(cx).value().trim().is_empty() {
            return None;
        }
        Some(
            Button::new("home-hidden-groups")
                .ghost()
                .xsmall()
                .icon(Icon::new(if self.home.show_hidden {
                    IconName::Eye
                } else {
                    IconName::EyeOff
                }))
                .label(t_with(
                    "home.hidden_groups",
                    &[("count", &hidden.to_string())],
                ))
                .selected(self.home.show_hidden)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.home.show_hidden = !this.home.show_hidden;
                    cx.notify();
                }))
                .into_any_element(),
        )
    }

    /// Menú de un grupo: orden, color y ocultar (REPO-03).
    fn render_group_menu(
        &self,
        section: usize,
        group: &str,
        color: Option<usize>,
        hidden: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let view = cx.entity();
        let group = group.to_owned();
        let position = self.home.layouts.iter().position(|g| g.name == group);
        let last = self.home.layouts.len().saturating_sub(1);
        let dark = cx.theme().is_dark();
        Button::new(("home-group-menu", section))
            .ghost()
            .xsmall()
            .icon(Icon::new(IconName::Ellipsis))
            .hint(t("home.group_menu"))
            .dropdown_menu(move |menu, _, _| {
                let action = |label: String, disabled: bool, f: GroupAction| {
                    let view = view.clone();
                    PopupMenuItem::new(label)
                        .disabled(disabled)
                        .on_click(move |_, _, cx| {
                            let f = f.clone();
                            view.update(cx, |this, cx| f(this, cx));
                        })
                };
                let g = group.clone();
                let mut menu = menu
                    .item(action(
                        t("home.group_up"),
                        position.is_none_or(|p| p == 0),
                        Rc::new(move |this, cx| this.move_repo_group(&g, -1, cx)),
                    ))
                    .item({
                        let g = group.clone();
                        action(
                            t("home.group_down"),
                            position.is_none_or(|p| p >= last),
                            Rc::new(move |this, cx| this.move_repo_group(&g, 1, cx)),
                        )
                    })
                    .separator()
                    .label(t("home.group_color"));
                {
                    let g = group.clone();
                    let view = view.clone();
                    menu = menu.item(
                        PopupMenuItem::new(t("home.group_no_color"))
                            .checked(color.is_none())
                            .on_click(move |_, _, cx| {
                                let g = g.clone();
                                view.update(cx, |this, cx| this.set_repo_group_color(&g, None, cx));
                            }),
                    );
                }
                for n in 0..GROUP_COLORS {
                    let g = group.clone();
                    let view = view.clone();
                    let swatch = freekraken_ui::lane_color(n, dark);
                    menu = menu.item(
                        PopupMenuItem::element(move |_, _| {
                            h_flex()
                                .gap_2()
                                .child(div().size(px(10.)).rounded_full().bg(swatch))
                                .child(t_with("home.color_n", &[("n", &(n + 1).to_string())]))
                        })
                        .checked(color == Some(n))
                        .on_click(move |_, _, cx| {
                            let g = g.clone();
                            view.update(cx, |this, cx| {
                                this.set_repo_group_color(&g, Some(n), cx);
                            });
                        }),
                    );
                }
                let g = group.clone();
                menu.separator().item(action(
                    t(if hidden {
                        "home.group_show"
                    } else {
                        "home.group_hide"
                    }),
                    false,
                    Rc::new(move |this, cx| this.set_repo_group_hidden(&g, !hidden, cx)),
                ))
            })
            .into_any_element()
    }

    /// Acciones en lote de un grupo: abrir todos, fetch y pull.
    fn render_bulk_actions(
        &self,
        section: usize,
        group: &str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if let Some((_, done, total)) = self.bulk_progress(group) {
            return div()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(t_with(
                    "bulk.progress",
                    &[("done", &done.to_string()), ("total", &total.to_string())],
                ))
                .into_any_element();
        }
        let busy = self.bulk.is_some();
        let button =
            |id: &'static str, icon: IconName, label: &str, tip: &str, action: BulkAction| {
                let group = group.to_owned();
                Button::new((id, section))
                    .ghost()
                    .xsmall()
                    .icon(Icon::new(icon))
                    .label(t(label))
                    .tooltip(t_with(tip, &[("group", &group)]))
                    .disabled(busy)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.run_bulk(&group, action, window, cx);
                    }))
            };
        h_flex()
            .gap_1()
            .child(button(
                "bulk-open",
                IconName::FolderOpen,
                "bulk.open",
                "bulk.open_tip",
                BulkAction::Open,
            ))
            .child(button(
                "bulk-fetch",
                IconName::RefreshCw,
                "bulk.fetch",
                "bulk.fetch_tip",
                BulkAction::Fetch,
            ))
            .child(button(
                "bulk-pull",
                IconName::ArrowDownToLine,
                "bulk.pull",
                "bulk.pull_tip",
                BulkAction::Pull,
            ))
            .child({
                let view = cx.entity();
                let group = group.to_owned();
                Button::new(("bulk-more", section))
                    .ghost()
                    .xsmall()
                    .icon(Icon::new(IconName::Settings))
                    .hint(t("bulk.more"))
                    .disabled(busy)
                    .dropdown_menu(move |menu, _, _| {
                        type GroupAction =
                            fn(&mut Workspace, String, &mut Window, &mut Context<Workspace>);
                        let entries: [(&str, GroupAction); 5] = [
                            ("bulk.clone_many", Workspace::prompt_bulk_clone),
                            ("bulk.locate", Workspace::locate_group),
                            ("bulk.rename_group", Workspace::prompt_rename_group),
                            ("bulk.remove_repos", Workspace::confirm_remove_group_repos),
                            ("bulk.delete_group", Workspace::confirm_delete_group),
                        ];
                        entries.into_iter().fold(menu, |menu, (key, action)| {
                            let (view, group) = (view.clone(), group.clone());
                            menu.item(PopupMenuItem::new(t(key)).on_click(move |_, window, cx| {
                                let group = group.clone();
                                view.update(cx, |this, cx| action(this, group, window, cx));
                            }))
                        })
                    })
            })
            .into_any_element()
    }

    fn render_repo_row(&self, section: usize, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let repo = &self.home.repos[ix];
        let id = repo.id;
        let favorite = repo.favorite;
        let path = PathBuf::from(&repo.path);
        let group_name = format!("repo-row-{section}-{ix}");
        let editing = self.home.editing.filter(|(edit_id, _)| *edit_id == id);
        let groups: Arc<[String]> = self.home.groups.iter().cloned().collect();
        let current_groups = repo.groups.clone();
        let row_id = SharedString::from(group_name.clone());

        let name: AnyElement = match editing {
            Some(_) => div()
                .w(px(220.))
                .child(Input::new(&self.home.edit_input).xsmall())
                .into_any_element(),
            None => div()
                .flex_shrink_0()
                .max_w(px(260.))
                .truncate()
                .child(repo.display_name().to_owned())
                .into_any_element(),
        };

        h_flex()
            .id(row_id)
            .group(group_name.clone())
            .h(px(32.))
            .gap_2()
            .px_2()
            .rounded(theme.radius)
            .text_sm()
            .cursor_pointer()
            .hover(|s| s.bg(theme.list_hover))
            .when(repo.missing, |this| this.opacity(0.5))
            .on_click(cx.listener(move |this, _, window, cx| {
                if this.home.editing.is_none() {
                    this.open_paths(vec![path.clone()], window, cx);
                }
            }))
            .child(
                Button::new(("home-fav", ix))
                    .ghost()
                    .xsmall()
                    .icon(
                        Icon::new(if favorite {
                            IconName::StarFill
                        } else {
                            IconName::Star
                        })
                        .when(favorite, |icon| icon.text_color(theme.warning)),
                    )
                    .hint(if favorite {
                        t("home.unfavorite")
                    } else {
                        t("home.favorite")
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.update_repo(
                            move |db| repositories::set_favorite(db, id, !favorite),
                            cx,
                        );
                    })),
            )
            .child(name)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(repo.path.clone()),
            )
            .when_some(self.home.summaries.get(&id), |this, summary| {
                this.child(repo_indicators(summary, cx))
            })
            .when(repo.missing, |this| {
                // Solo se mira el disco para los marcados, que son pocos.
                let key = if std::path::Path::new(&repo.path).is_dir() {
                    "home.not_a_repo"
                } else {
                    "home.missing"
                };
                this.child(div().text_xs().text_color(theme.danger).child(t(key)))
            })
            .child(
                h_flex()
                    .gap_0p5()
                    .invisible()
                    .group_hover(group_name, gpui::Styled::visible)
                    .child(
                        Button::new(("home-alias", ix))
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(IconName::Pencil))
                            .hint(t("home.rename"))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.start_edit(id, EditKind::Alias, window, cx);
                            })),
                    )
                    .child({
                        let view = cx.entity();
                        Button::new(("home-group", ix))
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(IconName::Folders))
                            .hint(t("home.group"))
                            .dropdown_menu(move |menu, _, _| {
                                let mut menu = menu;
                                for group in groups.iter() {
                                    let view = view.clone();
                                    let name = group.clone();
                                    // Un repo puede estar en varios grupos:
                                    // cada uno se marca o desmarca.
                                    let member = current_groups.contains(group);
                                    menu = menu.item(
                                        PopupMenuItem::new(group.clone()).checked(member).on_click(
                                            move |_, _, cx| {
                                                let name = name.clone();
                                                view.update(cx, |this, cx| {
                                                    this.update_repo(
                                                        move |db| {
                                                            if member {
                                                                repositories::remove_from_group(
                                                                    db, id, &name,
                                                                )
                                                            } else {
                                                                repositories::add_to_group(
                                                                    db, id, &name,
                                                                )
                                                            }
                                                        },
                                                        cx,
                                                    );
                                                });
                                            },
                                        ),
                                    );
                                }
                                if !groups.is_empty() {
                                    menu = menu.separator();
                                }
                                let new_view = view.clone();
                                let none_view = view.clone();
                                menu.item(PopupMenuItem::new(t("home.new_group")).on_click(
                                    move |_, window, cx| {
                                        new_view.update(cx, |this, cx| {
                                            this.start_edit(id, EditKind::Group, window, cx);
                                        });
                                    },
                                ))
                                .item(
                                    PopupMenuItem::new(t("home.no_group"))
                                        .disabled(current_groups.is_empty())
                                        .on_click(move |_, _, cx| {
                                            none_view.update(cx, |this, cx| {
                                                this.update_repo(
                                                    move |db| repositories::clear_groups(db, id),
                                                    cx,
                                                );
                                            });
                                        }),
                                )
                            })
                    })
                    .child(self.render_remove_menu(ix, cx)),
            )
            .into_any_element()
    }

    /// Menú para quitar un repo de la lista o mover su carpeta a la
    /// papelera; si falta en disco, localizarlo o volver a clonarlo
    /// (REPO-06, REPO-07).
    fn render_remove_menu(&self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let repo = &self.home.repos[ix];
        let id = repo.id;
        let missing = repo.missing;
        let path = PathBuf::from(&repo.path);
        let view = cx.entity();
        Button::new(("home-remove", ix))
            .ghost()
            .xsmall()
            .icon(Icon::new(if missing {
                IconName::TriangleAlert
            } else {
                IconName::Trash
            }))
            .hint(t("home.remove_menu"))
            .dropdown_menu(move |menu, _, _| {
                let mut menu = menu;
                if missing {
                    let v = view.clone();
                    menu = menu.item(
                        PopupMenuItem::new(t("home.locate"))
                            .icon(IconName::FolderSearch)
                            .on_click(move |_, window, cx| {
                                v.update(cx, |this, cx| this.locate_repo(id, window, cx));
                            }),
                    );
                    let v = view.clone();
                    let p = path.clone();
                    menu = menu.item(
                        PopupMenuItem::new(t("home.reclone"))
                            .icon(IconName::Download)
                            .on_click(move |_, window, cx| {
                                let p = p.clone();
                                v.update(cx, |this, cx| this.reclone_repo(id, &p, window, cx));
                            }),
                    );
                    menu = menu.separator();
                } else {
                    let v = view.clone();
                    let p = path.clone();
                    menu = menu.item(
                        PopupMenuItem::new(t("home.repair"))
                            .icon(IconName::Wrench)
                            .on_click(move |_, window, cx| {
                                let p = p.clone();
                                v.update(cx, |this, cx| this.repair_worktrees(p, window, cx));
                            }),
                    );
                    menu = menu.separator();
                }
                let v = view.clone();
                menu = menu.item(
                    PopupMenuItem::new(t("home.remove_list"))
                        .icon(IconName::X)
                        .on_click(move |_, _, cx| {
                            v.update(cx, |this, cx| {
                                this.update_repo(move |db| repositories::remove(db, id), cx);
                            });
                        }),
                );
                if !missing {
                    let v = view.clone();
                    let p = path.clone();
                    menu = menu.item(
                        PopupMenuItem::new(t("home.trash"))
                            .icon(IconName::Trash)
                            .on_click(move |_, window, cx| {
                                let p = p.clone();
                                v.update(cx, |this, cx| this.trash_repo(id, p, window, cx));
                            }),
                    );
                }
                menu
            })
            .into_any_element()
    }
}

/// Rama actual, distancia al upstream y si hay cambios (REPO-04).
fn repo_indicators(summary: &freekraken_git_cli::RepoSummary, cx: &gpui::App) -> AnyElement {
    let theme = cx.theme();
    h_flex()
        .flex_shrink_0()
        .gap_1p5()
        .text_xs()
        .text_color(theme.muted_foreground)
        .when_some(summary.branch.clone(), |this, branch| {
            this.child(
                h_flex()
                    .gap_0p5()
                    .max_w(px(160.))
                    .child(Icon::new(IconName::GitBranch).xsmall())
                    .child(div().truncate().child(branch)),
            )
        })
        .when_some(
            summary.ahead_behind.filter(|(a, b)| *a > 0 || *b > 0),
            |this, (ahead, behind)| {
                this.child(
                    div()
                        .child(format!("↑{ahead} ↓{behind}"))
                        .id("home-ab")
                        .tooltip(move |window, cx| {
                            gpui::component::tooltip::Tooltip::new(t_with(
                                "home.ahead_behind",
                                &[
                                    ("ahead", &ahead.to_string()),
                                    ("behind", &behind.to_string()),
                                ],
                            ))
                            .build(window, cx)
                        }),
                )
            },
        )
        .when(summary.is_dirty(), |this| {
            this.child(
                div()
                    .text_color(theme.warning)
                    .child(freekraken_i18n::t_count(
                        "home.changes",
                        summary.total_changes(),
                        &[],
                    )),
            )
        })
        .into_any_element()
}
